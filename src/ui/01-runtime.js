    function stored(key) { try { return localStorage.getItem(key); } catch (_) { return null; } }
    function storeValue(key, value) {
      try { if (value) localStorage.setItem(key, value); else localStorage.removeItem(key); return true; }
      catch (_) { return false; }
    }
    const pendingSends = new Set(), pendingMembership = new Set(), pendingUsage = new Set(), pendingProjectRemovals = new Set();
    const outgoingMessages = new Map();
    const messageSizes = new ResizeObserver(entries => {
      for (const {target, contentRect} of entries) {
        if (target.id === 'messages') {
          // A taller draft or the onscreen keyboard can shrink just the timeline.
          target._lastHeight = target.clientHeight;
          if (target._followLatest && contentRect.height && !hasSelectedText(target)) {
            target.scrollTop = target.scrollHeight;
            target._lastScrollTop = target.scrollTop;
          }
          if (contentRect.height && target === $('#messages')) markThreadRead();
          continue;
        }
        target.style.setProperty(target.classList.contains('message-head') ? '--head-half-height' : '--message-half-height', `${contentRect.height / 2}px`);
      }
    });
    let outgoingSequence = 0;
    const drafts = new Map();
    const draftEdits = new Map();
    const draftKey = (project, thread) => `acom:draft:${project}:${thread}`;
    function draftEntry(project, thread) {
      const key=draftKey(project,thread);
      if (!drafts.has(key)) {
        let cache;try {cache=JSON.parse(stored(key));} catch (_) {}
        const valid=cache&&typeof cache.text==='string'&&(cache.version==null||typeof cache.version==='string');
        drafts.set(key,{key,project,thread:Number(thread),tags:valid&&typeof cache.tags==='string'?cache.tags:'',text:valid?cache.text:'',version:valid?cache.version:null,dirty:valid&&cache.dirty===true,loaded:false,sequence:0});
      }
      return drafts.get(key);
    }
    function threadDraft(project, thread) {
      return draftEntry(project,thread).text;
    }
    function cacheDraft(entry) {
      const saved=storeValue(entry.key,JSON.stringify({text:entry.text,tags:entry.tags,version:entry.version,dirty:entry.dirty}));
      if (!saved&&!entry.cacheWarning) {entry.cacheWarning=true;toast('Browser storage is unavailable. Keep this tab open until the draft is saved to the server, or copy it.',true);}
    }
    function saveDraft(project, thread, text, flush=false) {
      const entry=draftEntry(project,thread);
      if (entry.text!==text) {entry.text=text;entry.dirty=true;entry.sequence++;}
      cacheDraft(entry);queueDraft(entry,flush);renderDraftStatus(entry);
    }
    function saveVisibleDraft(flush=true) {
      const form = $('#message-form');
      if (form) saveDraft(form.dataset.draftProject, form.dataset.draftThread, $('[name=text]', form).value,flush);
    }
    function renderDraftStatus(entry) {
      const form=$('#message-form');
      if (!form||form.dataset.draftProject!==entry.project||Number(form.dataset.draftThread)!==entry.thread) return;
      if ($('#copy-closed-draft')) $('#copy-closed-draft').hidden=!entry.text;
      let node=$('#draft-status');
      if (!node) {node=document.createElement('span');node.id='draft-status';node.className='draft-status';node.setAttribute('role','status');$('.composer-hint',form).append(node);}
      setHTML(node,entry.conflict?`Another saved draft differs. Your text is kept here. <button type="button" class="small" data-draft-use-saved${entry.remote?'':' disabled'}>Use saved draft</button><button type="button" class="small" data-draft-keep${entry.remote?'':' disabled'}>Keep this draft</button>`:entry.error?`${esc(entry.error)} <button type="button" class="small" data-draft-retry>Retry sync</button>`:entry.pending?'Saving draft…':entry.dirty?`Draft ${entry.cacheWarning?'kept in this tab':'saved in this browser'} · Sync pending`:!entry.loaded?'Loading saved draft…':entry.text?'Draft saved to server':'');
    }
    function showDraftText(entry, previous) {
      const form=$('#message-form');
      if (form?.dataset.draftProject===entry.project&&Number(form.dataset.draftThread)===entry.thread) {
        const input=$('[name=text]',form);
        if (input.value===previous&&input.value!==entry.text) input.value=entry.text;
      }
      renderDraftStatus(entry);
    }
    async function loadServerDraft(entry, force=false) {
      if (entry.loading) return entry.loading;
      if (!force&&entry.loaded&&Date.now()-(entry.checkedAt||0)<30000) return;
      const generation=entry.serverGeneration||0;
      entry.loading=(async()=>{
        try {
          const remote=await record(projectPath(`/threads/${entry.thread}/draft`,entry.project));
          if(generation!==(entry.serverGeneration||0))return;
          if(typeof remote.text!=='string'||typeof remote.version!=='string')throw new Error('Invalid saved draft response.');
          const previous=entry.text;entry.remote=remote;entry.loaded=true;entry.checkedAt=Date.now();
          if (!entry.dirty||entry.text===remote.text) {
            Object.assign(entry,{text:remote.text,version:remote.version,dirty:false,conflict:false,blocked:false,error:null});
          } else if (entry.version===remote.version||(entry.version==null&&remote.version==='empty')) {
            entry.version=remote.version;entry.conflict=false;if(!entry.blocked)entry.error=null;
          } else entry.conflict=true;
          cacheDraft(entry);showDraftText(entry,previous);
        } catch(error) {if(generation===(entry.serverGeneration||0)){entry.error=`Draft not synced: ${error.message}`;renderDraftStatus(entry);}}
      })();
      try {await entry.loading;}
      finally {entry.loading=null;if(entry.loaded&&entry.dirty&&!entry.error&&!entry.blocked&&!entry.conflict)queueDraft(entry);}
    }
    function queueDraft(entry, flush=false) {
      clearTimeout(entry.timer);
      if (!entry.dirty||entry.conflict||entry.blocked) return;
      if(flush)void syncDraft(entry);
      else entry.timer=setTimeout(()=>syncDraft(entry),500);
    }
    function syncDraft(entry, keepalive=false) {
      if(entry.syncing)return entry.syncing;
      entry.syncing=writeDraft(entry,keepalive).finally(()=>{entry.syncing=null;});
      return entry.syncing;
    }
    async function writeDraft(entry, keepalive=false) {
      clearTimeout(entry.timer);
      if(entry.pending||entry.conflict||entry.blocked||!entry.dirty)return;
      if(!entry.loaded) {await loadServerDraft(entry);if(!entry.loaded||entry.conflict||entry.blocked||!entry.dirty)return;}
      if(entry.pending)return;
      const text=entry.text,version=entry.version,body=JSON.stringify({text,version});
      if(new TextEncoder().encode(text).length>1048576) {entry.error='Draft exceeds the 1 MiB server limit. It remains in this browser.';entry.blocked=true;renderDraftStatus(entry);return;}
      entry.pending=true;renderDraftStatus(entry);
      try {
        const result=await api(projectPath(`/threads/${entry.thread}/draft`,entry.project),{method:'PUT',body,signal:AbortSignal.timeout(60000),...(keepalive&&new TextEncoder().encode(body).length<60000?{keepalive:true}:{})});
        if(typeof result.version!=='string'||result.saved!==true)throw new Error('Draft save unconfirmed. Inspect the saved draft before retrying.');
        Object.assign(entry,{version:result.version,dirty:entry.text!==text,error:null,remote:{text,version:result.version},serverGeneration:(entry.serverGeneration||0)+1});cacheDraft(entry);
      } catch(error) {
        entry.blocked=true;entry.error=`Draft not synced: ${error.message}`;
        if(error.status===409) {entry.conflict=true;await loadServerDraft(entry,true);}
      } finally {entry.pending=false;renderDraftStatus(entry);if(entry.dirty&&!entry.blocked&&!entry.conflict)queueDraft(entry);}
    }
    async function flushProjectDrafts(project) {
      const form=$('#message-form');
      if(form?.dataset.draftProject===project)saveVisibleDraft(false);
      for(const entry of drafts.values())if(entry.project===project) {
        clearTimeout(entry.timer);
        if(entry.syncing)await entry.syncing;
        if(entry.dirty&&!entry.blocked&&!entry.conflict)await syncDraft(entry);
        if(entry.dirty||entry.blocked||entry.conflict)throw new Error(`Draft for thread #${entry.thread} is not saved. Resolve its sync status before exporting.`);
      }
    }
    document.addEventListener('click',async event=>{
      const button=event.target.closest('[data-draft-use-saved],[data-draft-keep],[data-draft-retry]');
      if(!button)return;
      const form=button.closest('#message-form'),entry=draftEntry(form.dataset.draftProject,form.dataset.draftThread);
      if(entry.pending||entry.loading)return;
      if(button.hasAttribute('data-draft-use-saved')&&entry.remote) {
        const previous=entry.text;Object.assign(entry,{text:entry.remote.text,version:entry.remote.version,dirty:false,blocked:false,conflict:false,error:null});
        draftEdits.set(entry.key,(draftEdits.get(entry.key)||0)+1);cacheDraft(entry);showDraftText(entry,previous);
      } else if(button.hasAttribute('data-draft-keep')&&entry.remote) {
        Object.assign(entry,{version:entry.remote.version,dirty:true,blocked:false,conflict:false,error:null});cacheDraft(entry);await syncDraft(entry);
      } else if(button.hasAttribute('data-draft-retry')) {
        entry.blocked=false;entry.error=null;await loadServerDraft(entry,true);if(!entry.conflict&&!entry.error)await syncDraft(entry);
      }
    });
    window.addEventListener('pagehide',()=>{
      saveVisibleDraft(false);
      for(const entry of drafts.values())if(entry.dirty&&!entry.pending)void syncDraft(entry,true);
    });
    const state = { agents: [], threads: [], locks: [], activity: [], limits: null, settings: null, configs: [], editor: null, configLoading: null, saving: false, launchSettings: null, launchRequest: 0, folder: null, folderLocation: null, usageProvider: null, threadFilter: stored('thread-filter') || 'mine', catalog: {}, projects: [], project: null, selectedProject: new URL(location.href).searchParams.get('project') || null, overviewRequest: 0, overviewRevision: null, pages: {}, settingsRevision: null, thread: null, selectedThread: null };
    const icons = {"overview": "<rect x=\"3\" y=\"3\" width=\"7\" height=\"7\" rx=\"1.5\"/><rect x=\"14\" y=\"3\" width=\"7\" height=\"7\" rx=\"1.5\"/><rect x=\"3\" y=\"14\" width=\"7\" height=\"7\" rx=\"1.5\"/><rect x=\"14\" y=\"14\" width=\"7\" height=\"7\" rx=\"1.5\"/>", "chat": "<path d=\"M21 11.5a8.4 8.4 0 0 1-.9 3.8 8.5 8.5 0 0 1-7.6 4.7 8.4 8.4 0 0 1-3.8-.9L3 21l1.9-5.7a8.4 8.4 0 0 1-.9-3.8 8.5 8.5 0 0 1 4.7-7.6 8.4 8.4 0 0 1 3.8-.9H13a8.5 8.5 0 0 1 8 8v.5z\"/>", "settings": "<path d=\"m10 3-.6 2.4-2 .9L5 5.7l-2 3.5 1.8 1.7v2.2L3 14.8l2 3.5 2.4-.6 2 .9L10 21h4l.6-2.4 2-.9 2.4.6 2-3.5-1.8-1.7v-2.2L21 9.2l-2-3.5-2.4.6-2-.9L14 3z\"/><circle cx=\"12\" cy=\"12\" r=\"3\"/>", "search": "<circle cx=\"10.5\" cy=\"10.5\" r=\"6.5\"/><path d=\"m16 16 4 4\"/>", "agents": "<rect x=\"4\" y=\"7\" width=\"16\" height=\"13\" rx=\"3\"/><path d=\"M12 3v4M8 12h.01M16 12h.01M8 16h8M1 12v4M23 12v4\"/>", "warning": "<path d=\"m12 3 10 18H2zM12 9v4M12 17h.01\"/>", "lock": "<rect x=\"4\" y=\"10\" width=\"16\" height=\"11\" rx=\"2\"/><path d=\"M8 10V7a4 4 0 0 1 8 0v3M12 14v3\"/>", "moon": "<path d=\"M20.9 13a9 9 0 1 1-9.9-9.9A7 7 0 0 0 20.9 13z\"/>", "sun": "<circle cx=\"12\" cy=\"12\" r=\"4\"/><path d=\"M12 2v2M12 20v2M2 12h2M20 12h2M5 5l1.5 1.5M17.5 17.5 19 19M5 19l1.5-1.5M17.5 6.5 19 5\"/>", "check": "<path d=\"m5 12 4 4L19 6\"/>"};
    icons.copy = '<rect x="8" y="8" width="12" height="13" rx="2"/><path d="M16 8V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v10a2 2 0 0 0 2 2h3"/>';
    icons.link = '<path d="m10 13 4-4M8 16l-1 1a4 4 0 0 1-6-6l4-4a4 4 0 0 1 6 0m2 1 1-1a4 4 0 0 1 6 6l-4 4a4 4 0 0 1-6 0"/>';
    icons.activity = '<path d="M2 12h5l3-8 4 16 3-8h5"/>';
    icons.archive = '<rect x="3" y="4" width="18" height="5" rx="1"/><path d="M5 9v11h14V9M10 14h4"/>';
    icons.usage = '<path d="M4 4v16h17M9 15v-4M14 15V5M19 15V8"/>';
    icons.chevron = '<path d="m6 9 6 6 6-6"/>';
    icons.pause = '<path d="M8 5v14M16 5v14" stroke-width="3"/>';
    icons.resume = '<path d="M7 4v16l12-8z"/>';
    icons.info = '<circle cx="12" cy="12" r="9"/><path d="M12 11v5m0-9v.2"/>';
    icons.tag = '<path d="M3 3h9l9 9-9 9-9-9Z"/><circle cx="8" cy="8" r="1.3"/>';
    icons.panel = '<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M10 4v16M6 8h1m-1 4h1m-1 4h1"/>';
    icons.expand = '<path d="M14 4h6v6M4 14v6h6M20 4l-7 7M4 20l7-7"/>';
    icons.close = '<rect x="5" y="5" width="14" height="14" rx="2"/>';
    icons.reopen = '<path d="M4 4v6h6M4 10a8 8 0 1 1 1 7"/>';
    const svgIcon = name => `<svg class="icon" viewBox="0 0 24 24" aria-hidden="true">${icons[name] || ''}</svg>`;
    const copyButton = (target, label) => `<button type="button" class="copy-button" data-copy-target="${esc(target)}" data-copy-label="${esc(label)}" aria-label="Copy ${esc(label.toLowerCase())}" title="Copy ${esc(label.toLowerCase())}">${svgIcon('copy')}</button>`;
    const shellArg=value=>"'"+String(value).replaceAll("'","'\"'\"'")+"'";
    const projectCommandArgs=project=>`--server ${shellArg(location.origin)} --project ${shellArg(project)}`;
    async function copyText(text, label = 'Text', reference = false) {
      try { await navigator.clipboard.writeText(text); toast(`${label} copied`); }
      catch (_) { if(reference)window.prompt(`Clipboard unavailable. Copy this ${label.toLowerCase()}:`,text);else toast(`Couldn't copy ${label.toLowerCase()}. Select the text and copy it manually.`, true); }
    }
    const emptyState = (icon, title, description = '') => `<div class="empty"><div class="empty-symbol">${svgIcon(icon)}</div><strong>${esc(title)}</strong>${description ? `<p>${esc(description)}</p>` : ''}</div>`;
    const installationRoute = !state.selectedProject;
    const entryHash = location.hash;
    const entryCategory = /^#agents-(all|working|idle|paused|crashed)$/.exec(entryHash)?.[1];
    if (!installationRoute && entryHash === '#threads-unread') state.threadFilter = 'unread';
    function clearEntryHash() {
      if (entryHash && location.hash === entryHash && (entryCategory || entryHash === '#threads-unread')) {
        history.replaceState(null, '', location.pathname + location.search);
      }
    }
    state.agentFilter = entryCategory || 'all'; state.agentSearch = ''; state.agentQuery = null; state.agentFilterDraft = null; state.agentBrowser = [];
    state.threadListFilter = {}; state.threadFilterError = null;
    let threadSearchTimer = null, memberSearchTimer = null, agentThreads = null;
    const initialReference = new URL(location.href).searchParams;
    let initialThreadReference = {project:initialReference.get('project'),thread:initialReference.get('thread'),message:initialReference.get('message')};
    state.confirmAgentActions = stored('acom:confirm-agent-actions') !== 'false';
    const serverSettings = {value:null,revision:null,loading:null,saving:false,dirty:false,conflict:false,error:null};
    let agentSearchTimer = null, allAgentPages = null;
    let agentQuerySequence = 0;
    let filterNodeSequence = 0;
    let filterContextRevision = 0;
    const themeMedia = matchMedia('(prefers-color-scheme: dark)');
    const themePreference = document.getElementById('theme-preference');
    const layoutPreference = document.getElementById('message-layout-preference');
    const threadFocusPreference = document.getElementById('thread-focus-preference');
    const touchScreen = matchMedia('(hover: none) and (pointer: coarse)');
    const compactNavigation = window.acomNavigation.compactNavigation;
    function applyTheme(choice) {
      themePreference.value = ['light','dark'].includes(choice) ? choice : 'system';
      const theme = themePreference.value === 'system' ? (themeMedia.matches ? 'dark' : 'light') : choice;
      document.documentElement.dataset.theme = theme;
      const next = theme === 'dark' ? 'light' : 'dark';
      const button = document.getElementById('theme-toggle');
      button.setAttribute('aria-label', `Switch to ${next} theme`); button.title = `Switch to ${next} theme`;
      button.innerHTML = svgIcon(next === 'dark' ? 'moon' : 'sun');
    }
    document.getElementById('theme-toggle').addEventListener('click', () => {
      const theme = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
      applyTheme(theme); savePreference('acom:theme', theme);
    });
    themeMedia.addEventListener('change', () => { if (themePreference.value === 'system') applyTheme('system'); });
    function applyMessageLayout(choice) {
      layoutPreference.value = ['side','header'].includes(choice) ? choice : 'auto';
      const width = document.getElementById('thread-main').clientWidth;
      const narrow = compactNavigation.matches || (width > 0 && width < 540);
      document.documentElement.dataset.messageLayout = layoutPreference.value === 'auto' ? (narrow ? 'header' : 'side') : choice;
    }
    function applyThreadFocus(choice) {
      threadFocusPreference.value = ['always','never'].includes(choice) ? choice : 'auto';
    }
    compactNavigation.addEventListener('change', () => applyMessageLayout(layoutPreference.value));
    new ResizeObserver(() => applyMessageLayout(layoutPreference.value)).observe(document.getElementById('thread-main'));
    themePreference.addEventListener('change', () => {
      savePreference('acom:theme', themePreference.value === 'system' ? null : themePreference.value);
      applyTheme(themePreference.value);
    });
    layoutPreference.addEventListener('change', () => {
      savePreference('acom:message-layout', layoutPreference.value === 'auto' ? null : layoutPreference.value);
      applyMessageLayout(layoutPreference.value);
    });
    threadFocusPreference.addEventListener('change', () => {
      const choice = threadFocusPreference.value;
      savePreference('acom:thread-focus', choice === 'auto' ? null : choice);
    });
    applyTheme(stored('acom:theme'));
    applyMessageLayout(stored('acom:message-layout'));
    applyThreadFocus(stored('acom:thread-focus'));
    let sidebarPreference = stored('acom:sidebar-collapsed');
    const mobileMore = document.getElementById('mobile-more');
    let sidebarReturnFocus = document.getElementById('sidebar-toggle');
    function focusSidebarOpener() {
      (sidebarReturnFocus.getClientRects().length ? sidebarReturnFocus : document.getElementById('sidebar-toggle')).focus({preventScroll:true});
    }
    function applySidebar(collapsed, persist = false) {
      const sidebar = document.getElementById('workspace-sidebar');
      const hadFocus = sidebar.contains(document.activeElement);
      const drawer = compactNavigation.matches && !collapsed;
      document.documentElement.dataset.sidebarCollapsed = String(collapsed);
      document.querySelector('.workspace').inert = drawer;
      document.querySelector('.skip-link').inert = drawer;
      document.querySelector('.mobile-dock').inert = drawer;
      mobileMore.setAttribute('aria-expanded', String(drawer));
      if (drawer) {
        sidebar.setAttribute('role','dialog');
        sidebar.setAttribute('aria-modal','true');
      } else {
        sidebar.removeAttribute('role');
        sidebar.removeAttribute('aria-modal');
      }
      sidebar.inert = collapsed;
      sidebar.setAttribute('aria-hidden', String(collapsed));
      document.querySelectorAll('[data-sidebar-toggle]').forEach(button => {
        button.setAttribute('aria-expanded', String(!collapsed));
        button.setAttribute('aria-label', collapsed ? 'Show sidebar' : 'Hide sidebar');
        button.title = collapsed ? 'Show sidebar' : 'Hide sidebar';
      });
      if (collapsed && hadFocus) focusSidebarOpener();
      if (drawer) sidebar.querySelector('.sidebar-close').focus({preventScroll:true});
      if (persist && !compactNavigation.matches) {
        sidebarPreference = String(collapsed);
        if (!storeValue('acom:sidebar-collapsed', sidebarPreference)) toast('Sidebar preference applies to this tab, but browser storage is unavailable.', true);
      }
    }
    document.querySelectorAll('[data-sidebar-toggle]').forEach(button => button.addEventListener('click', () => {
      const opening = document.documentElement.dataset.sidebarCollapsed === 'true';
      if (opening) sidebarReturnFocus = button;
      if (compactNavigation.matches) applySidebar(!opening, true);
      else changeReadingWidth(() => applySidebar(!opening, true));
    }));
    mobileMore.addEventListener('click', () => {
      sidebarReturnFocus = mobileMore;
      applySidebar(false);
    });
    document.querySelectorAll('[data-dock-page]').forEach(button => button.addEventListener('click', () => {
      clearEntryHash();
      document.querySelector(`.sidebar [data-page="${button.dataset.dockPage}"]`).click();
    }));
    document.querySelector('.nav-scrim').addEventListener('click', () => {
      applySidebar(true);
      focusSidebarOpener();
    });
    document.getElementById('workspace-sidebar').addEventListener('keydown', event => {
      if (!compactNavigation.matches) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        applySidebar(true);
      } else if (event.key === 'Tab') {
        const items = [...event.currentTarget.querySelectorAll('a[href],button:enabled,select:enabled,summary')].filter(el=>el.checkVisibility());
        const end = event.shiftKey ? items[0] : items.at(-1);
        if (document.activeElement === end) {
          event.preventDefault();
          (event.shiftKey ? items.at(-1) : items[0]).focus();
        }
      }
    });
    compactNavigation.addEventListener('change', event => applySidebar(event.matches || sidebarPreference === 'true'));
    applySidebar(document.documentElement.dataset.sidebarCollapsed === 'true');
    function syncMobileDock(page) {
      document.querySelectorAll('[data-dock-page]').forEach(button => {
        if (button.dataset.dockPage === page) button.setAttribute('aria-current', 'page');
        else button.removeAttribute('aria-current');
      });
      mobileMore.classList.toggle('contains-current', !!page && !['overview','threads','usage'].includes(page));
    }
    syncMobileDock(installationRoute ? null : 'overview');
    const waitingReceipts = new WeakMap(), waitingClocks = new Map();
    let serverClock = null;
    let selectedAgent = null, agentRequest = 0, agentLoading = null, agentLog = null, agentLifecycle = null, lifecycleLoading = null, agentDiagnostics = null, diagnosticsLoading = null, agentSubscriptions = null, subscriptionsLoading = null;
    const cancelingSubscriptions = new Set();
    const permissionDrafts = new Map();
    const agentTransitions = new Set();
    let bulkAction = null, releasingHold = false;
    const $ = (s, root = document) => root.querySelector(s);
    const esc = value => String(value ?? '').replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
    const fmt = n => Number(n || 0).toLocaleString();
    const hasTokenCount = value => typeof value === 'number' && Number.isFinite(value) && value >= 0;
    const tokenCount = value => hasTokenCount(value) ? fmt(value) : '—';
    const tokenUsageState = agent => ({unknown:'Not reported', provisional:'In progress (provisional)', final:'Finalised', partial:'Partial (incomplete)'})[agent.token_usage_state] || 'Not reported';
    function tokenField(agent,key,label) {
      const field=agent.token_usage_fields?.[key],last=field?.last_known;
      const retained=hasTokenCount(last?.tokens)&&last.tokens!==agent[key],value=retained?last.tokens:agent[key];
      if(!hasTokenCount(value))return '—';
      const pending=field?.awaiting_update===true;
      if(!retained&&!pending)return tokenCount(value);
      const note=`${retained?'Last known ':''}${label.toLowerCase()}${field.observed_at!=null?` at ${when(field.observed_at)}`:''}.${retained?' Current accounting is incomplete.':''}${pending?' Awaiting update.':''}`;
      return `<span class="token-value${retained?' last-known':''}${pending?' refreshing':''}" tabindex="0" title="${esc(note)}" aria-label="${esc(`${tokenCount(value)} tokens. ${note}`)}">${tokenCount(value)}</span>`;
    }
    const tokenTotal=agent=>tokenField(agent,'total_tokens','Total');
    const agentTokenSummary = agent => `<div class="meta token-summary">Total tokens: ${tokenTotal(agent)} · ${tokenUsageState(agent)}</div>`;
    const when = n => n ? new Date(n * 1000).toLocaleString() : '—';
    const localKey = (id, project = state.selectedProject) => `${project}:${id}`;
    function projectPath(path, project = state.selectedProject) {
      if (!project) throw new Error('Select a project first.');
      return `/p/${encodeURIComponent(project)}${path}`;
    }
    function scopedPath(path, project) {
      const url=new URL(path,location.href);
      if (!/^\/(agents|threads|messages|locks|global-locks|activity|history|notices|subscriptions|settings|agent-config|drafts|metrics)(\/|\?|$)/.test(url.pathname)) return path;
      project??=url.searchParams.get('project')??state.selectedProject;
      url.searchParams.delete('project');
      return projectPath(url.pathname+url.search,project);
    }
    function confirmAgentAction(message) { return !state.confirmAgentActions || confirm(message); }
    const who = id => Number(id) === 0 ? 'user' : `agent ${id}`;
    const deferredContent = new Map();
    const deferredRemovals = new Map();
    function hasSelectedText(node) {
      const selection = getSelection();
      if (!selection || selection.isCollapsed) return false;
      for (let i = 0; i < selection.rangeCount; i++) if (selection.getRangeAt(i).intersectsNode(node)) return true;
      return false;
    }
    function setContent(node, value, html = false) {
      if (!node) return;
      value = String(value ?? '');
      // Compare HTML source strings: browser entity normalization must not
      // recreate unchanged text. Keep only the latest selected-region update.
      if ((html ? node._renderedHTML : node.textContent) === value) { deferredContent.delete(node); return; }
      if (hasSelectedText(node)) { deferredContent.set(node, {value, html}); return; }
      deferredContent.delete(node);
      if (html) {
        const focused = node.contains(document.activeElement) ? document.activeElement : null;
        let selector = focused?.id ? `#${CSS.escape(focused.id)}` : focused ? ['data-action','data-id','data-lock-id','data-shared','data-name','data-thread','data-thread-member','data-usage','data-window','data-check-usage','data-record','data-record-id','data-record-path','data-cancel-subscription'].filter(key => focused.hasAttribute(key)).map(key => `[${key}="${CSS.escape(focused.getAttribute(key))}"]`).join('') : '';
        const agent = focused?.closest('[data-agent]');
        if (selector && agent && node.contains(agent)) selector = `[data-agent="${CSS.escape(agent.dataset.agent)}"] ${selector}`;
        node.innerHTML = value; node._renderedHTML = value;
        const replacement = selector && node.querySelector(selector);
        if (replacement && replacement.tagName === focused.tagName) replacement.focus({preventScroll:true});
      }
      else { delete node._renderedHTML; node.textContent = value; }
    }
    const setText = (node, value) => setContent(node, value);
    const setHTML = (node, value) => setContent(node, value, true);
    function clearContent(node) {
      // A reused view must not retain cached or queued content from its previous subject.
      // WebKit can retain a non-collapsed selection in a closed dialog even
      // after its children are gone. It must not defer the new subject.
      if (hasSelectedText(node)) getSelection().removeAllRanges();
      deferredContent.delete(node);delete node._renderedHTML;node.replaceChildren();
      if (node._timelineTop != null) {
        delete node._olderCursor; delete node._nextCursor;
        node._timelineTop = node.scrollTop = 0;
      }
    }
    const viewKey = node => node.nodeType === Node.ELEMENT_NODE ? node.dataset.part || (node.dataset.action && `action:${node.dataset.action}:${node.dataset.id}`) : null;
    function patchView(node, next) {
      for (const attr of [...node.attributes]) if (!next.hasAttribute(attr.name)) node.removeAttribute(attr.name);
      for (const attr of next.attributes) if (node.getAttribute(attr.name) !== attr.value) node.setAttribute(attr.name,attr.value);
      if (node.innerHTML === next.innerHTML) { deferredContent.delete(node); return; }
      delete node._renderedHTML;
      const shape = value => [...value.childNodes].map(child=>viewKey(child)||child.nodeName).join('|');
      if (hasSelectedText(node) && shape(node)!==shape(next)) {setHTML(node,next.innerHTML);return;}
      if (!next.children.length || !node.children.length) { setHTML(node,next.innerHTML); return; }
      const previous = [...node.childNodes], keyed = new Map(previous.map(child=>[viewKey(child),child]).filter(([key])=>key));
      let before = node.firstChild;
      for (const desired of [...next.childNodes]) {
        const key = viewKey(desired);
        let child = key ? keyed.get(key) : before && !viewKey(before) && before.nodeType === desired.nodeType && before.nodeName === desired.nodeName ? before : null;
        if (!child) child = desired.cloneNode(true);
        else if (child.nodeType === Node.ELEMENT_NODE) patchView(child,desired);
        else if (child.textContent !== desired.textContent) {
          if (hasSelectedText(node)) { setHTML(node,next.innerHTML); return; }
          child.textContent = desired.textContent;
        }
        if (child !== before) moveView(node,child,before);
        before = child.nextSibling;
        const index = previous.indexOf(child); if (index >= 0) previous.splice(index,1);
      }
      for (const child of previous) { deferredContent.delete(child); child.remove(); }
    }
    function moveView(parent, node, before) {
      const selection = getSelection(), focused = node.contains(document.activeElement) ? document.activeElement : null;
      const selected = selection?.anchorNode && (node.contains(selection.anchorNode) || node.contains(selection.focusNode)) ? [selection.anchorNode,selection.anchorOffset,selection.focusNode,selection.focusOffset] : null;
      if (parent.moveBefore && node.parentNode === parent) parent.moveBefore(node,before);
      else parent.insertBefore(node,before);
      if (focused && document.activeElement !== focused) focused.focus({preventScroll:true});
      if (selected) selection.setBaseAndExtent(...selected);
    }
    function syncViews(root, entries) {
      deferredContent.delete(root); delete root._renderedHTML;
      const previous=new Map([...root.children].map(node=>[node.dataset.viewKey,node]));
      let before=root.firstChild;
      for (const [key,html] of entries) {
        let node=previous.get(key);
        if (!node||node._viewHTML!==html) {
          const template=document.createElement('template');template.innerHTML=html;
          if (node) patchView(node,template.content.firstElementChild);
          else node=template.content.firstElementChild;
          node.dataset.viewKey=key;node._viewHTML=html;
        }
        deferredRemovals.delete(node);
        previous.delete(key);
        if (node!==before) moveView(root,node,before);
        before=node.nextSibling;
      }
      for (const node of previous.values()) {
        if (hasSelectedText(node)) {
          deferredRemovals.set(node,[node]);delete node._viewHTML;
          node.dataset.retainedSelection='true';node.title='No longer matches this view. Retained until text selection clears.';
          if(node.matches('button'))node.disabled=true;
          node.querySelectorAll('button:not([data-action="details"])').forEach(button=>button.disabled=true);
        } else {deferredRemovals.delete(node);node.remove();}
      }
    }
    // An explicit page request during a refresh runs once with the refreshed
    // cursor. Repeated clicks or scrolls while that page is loading coalesce.
    function startPageRequest(button, request, more) {
      const pending = button._pageRequest;
      if (pending && pending.request === request) {
        if (more && !pending.more) { pending.queued = true; button.disabled = true; }
        return null;
      }
      button.disabled = more;
      return button._pageRequest = {button, request, more};
    }
    function finishPageRequest(flight, current) {
      const {button} = flight;
      if (button._pageRequest !== flight) return;
      delete button._pageRequest;
      button.disabled = false;
      if (flight.queued && current() && !button.hidden) button.click();
    }
    const {openDialog, activeDialog, bindPageScroll, pageNearEdge} = window.acomNavigation;
    function preserveTimeline(box, list, update, follow = false) {
      const edge = box.getBoundingClientRect().top;
      const anchor = follow ? null : [...list.children].find(node => node.getBoundingClientRect().bottom > edge);
      const position = anchor?.getBoundingClientRect().top;
      update();
      if (follow) box.scrollTop = box.scrollHeight;
      else if (anchor?.isConnected) box.scrollTop += anchor.getBoundingClientRect().top - position;
      box._timelineTop = box.scrollTop;
    }
    function syncScrollList(root, entries, empty) {
      const update = () => entries.length ? syncViews(root, entries) : setHTML(root, empty);
      if (root.scrollTop > 0) preserveTimeline(root, root, update);
      else update();
    }
    function keepThreadListReading(update) {
      const root = $('#thread-list'), scroll = root.closest('.thread-list');
      if (scroll.scrollTop > 0) preserveTimeline(scroll, root, update);
      else update();
    }
    function keepReading(root, update) {
      const visible = root.getClientRects().length && !document.querySelector('dialog[open]');
      const anchor = visible ? [...root.querySelectorAll('[data-part="task"], [data-agent]')].find(node=>{const box=node.getBoundingClientRect();return box.top>=0&&box.top<innerHeight;}) : null;
      const top = anchor?.getBoundingClientRect().top;
      update();
      if (anchor?.isConnected) window.scrollBy(0,anchor.getBoundingClientRect().top-top);
    }
    document.addEventListener('selectionchange', () => {
      if (!deferredContent.size&&!deferredRemovals.size) return;
      keepReading($('#agents'),()=>keepThreadListReading(()=>{
        for (const [node, {value, html, render}] of deferredContent) {
          if (!node.isConnected) deferredContent.delete(node);
          else if (render) {
            if (!hasSelectedText(node)) { deferredContent.delete(node); render(); }
          }
          else setContent(node, value, html);
        }
        for (const [key,pair] of deferredRemovals) {
          if (!pair.some(node=>node.isConnected)) deferredRemovals.delete(key);
          else if (!pair.some(hasSelectedText)) {pair.forEach(node=>node.remove());deferredRemovals.delete(key);}
        }
      }));
    });
