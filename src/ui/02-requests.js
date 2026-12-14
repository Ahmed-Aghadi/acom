    async function api(path, options = {}) {
      const {project:context,global:globalContext,...requestOptions}=options;
      let bodyProject;
      if (typeof options.body==='string') {try {bodyProject=JSON.parse(options.body)?.project;} catch (_) {}}
      if(!globalContext)path=scopedPath(path,context??bodyProject);
      options=requestOptions;
      const reading = !options.method || options.method === 'GET';
      let response, text;
      try {
        response = await fetch(path, { headers: { 'Content-Type': 'application/json' }, ...(reading ? {signal:AbortSignal.timeout(15000)} : {}), ...options });
        const serverTime = Date.parse(response.headers.get('Date'));
        if (Number.isFinite(serverTime)) serverClock = {seconds:serverTime/1000,received:performance.now()};
        text = await response.text();
      } catch (error) {
        if (reading) throw error;
        throw new Error(`Response unavailable. The action may have completed. Inspect current state before retrying. ${error.message}`);
      }
      let body;
      try { body = JSON.parse(text); } catch (_) {}
      if (!response.ok) {
        const error = new Error(body?.error || text || `${response.status} ${response.statusText}`);
        error.status = response.status; throw error;
      }
      if (!body || typeof body !== 'object' || Array.isArray(body)) {
        throw new Error(reading ? 'Invalid server response: expected a JSON object.' : 'Invalid server response. The action may have completed. Inspect current state before retrying.');
      }
      stampWaiting(body); body.items?.forEach(stampWaiting);
      if (body?.result_truncated) {
        const counts = Object.entries(body.counts || {}).map(([key, count]) => `${key.replaceAll('_',' ')}: ${fmt(count)}`).join(' · ');
        const notice = $('#result-notice'); notice.hidden = false;
        const receipt = typeof body.receipt_path === 'string' && /^\/(?:p\/[0-9a-f-]+\/receipts|global-receipts)\/[1-9]\d*$/.test(body.receipt_path) ? body.receipt_path : null;
        setHTML(notice, `Action completed. ${esc(counts)} ${receipt ? `<button type="button" class="small" data-record-path="${esc(receipt)}">Result details</button>` : `Full result details are unavailable. Inspect current state before retrying. ${esc(body.receipt_error || '')}`}`);
      }
      return body;
    }
    const pageSize = 50, pageBytes = 16000;
    function query(path, values) {
      const url = new URL(path, location.href);
      for (const [key, value] of Object.entries(values)) if (value != null) url.searchParams.set(key, value);
      return url.pathname + url.search;
    }
    async function record(path, value, current = () => true, options = {}) {
      path=scopedPath(path);
      for (let attempt = 0; attempt < 3; attempt++) {
        if (!current()) return null;
        const first = value ?? await api(path,options);
        if (!first.truncated) return first;
        let offset = 0, text = '', version = first.version;
        try {
          while (current()) {
            const part = await api(query(path, {offset, version, max_bytes:pageBytes}),options);
            if (!current()) return null;
            if (part.format !== 'json' || typeof part.chunk !== 'string' || part.offset !== offset) throw new Error('Invalid detail page');
            text += part.chunk; version = part.version;
            if (!part.has_more) return stampWaiting(JSON.parse(text));
            if (!(part.next_offset > offset)) throw new Error('Detail cursor did not advance');
            offset = part.next_offset;
          }
          return null;
        } catch (error) { if (error.status !== 409 || attempt === 2) throw error; value = null; }
      }
    }
    function collectionPath(key, project = state.selectedProject) {
      if (key==='installationLocks') return '/dashboard/global-locks';
      const path=key==='agentBrowser' ? query('/agents',{category:state.agentFilter,search:state.agentSearch,...agentOrderQuery()}) : key==='threads' ? query('/threads',{sort:state.threadSort,category:state.threadFilter,...state.threadListFilter}) : `/${key}`;
      return ['agents','agentBrowser','threads','locks','global-locks','activity'].includes(key)&&project ? projectPath(path,project) : path;
    }
    const threadListCache = new Map();
    function threadListPage(scope = collectionPath('threads')) {
      if (state.pages.threads?.scope === scope) return state.pages.threads;
      const saved = threadListCache.get(scope);
      if (saved) rememberThreadList(scope, saved);
      const page = saved ? {...saved, scope, loaded:saved.items.length, revalidate:true} : {scope, items:[], loaded:0};
      state.pages.threads = page;
      state.threads = page.items;
      clearContent($('#thread-list'));
      updatePaging();
      return page;
    }
    function rememberThreadList(scope, first) {
      threadListCache.delete(scope);
      threadListCache.set(scope, first);
      if (threadListCache.size > 8) threadListCache.delete(threadListCache.keys().next().value);
    }
    function threadListFailed(page, error) {
      page.error = error.message;
      if (error.status !== 403 && error.status !== 404) return;
      const path = page.scope.split('?')[0];
      for (const key of threadListCache.keys()) if (key.split('?')[0] === path) threadListCache.delete(key);
      Object.assign(page, {items:[], loaded:0, total:null, revision:null, revalidate:false, has_more:false});
      state.threads = page.items;
      clearContent($('#thread-list'));
    }
    async function loadCollection(key, more = false, batch = null) {
      const scope = collectionPath(key);
      if (key === 'agentBrowser' && (!await agentQuery() || scope !== collectionPath(key))) return;
      const page = key === 'threads' ? threadListPage(scope) : (state.pages[key] ||= {scope, items:[], loaded:0});
      if (batch && (batch !== allAgentPages || page !== batch.page || !page.has_more || page.scope !== scope)) return;
      if (['agents','agentBrowser','threads','locks','global-locks','activity'].includes(key)&&!state.selectedProject) {
        Object.assign(page,{scope,items:[],loaded:0,revision:'none',total:0,project_total:0,counts:{all:0,active:0,attention:0,finished:0,working:0,idle:0,paused:0,crashed:0,done:0,closed:0,replaced:0},has_more:false});
        state[key]=[];return;
      }
      if (page.scope !== scope) { state.pages[key] = {scope, items:[], loaded:0}; return loadCollection(key, more); }
      const sourceRevision = state.revisions?.[key === 'agentBrowser' ? 'agents' : key];
      const cursorPage=['threads','projects','configs'].includes(key) || (key === 'agentBrowser' && !!agentOrderQuery());
      if (!more && !page.revalidate && !page.error && !page.retrying && page.revision && sourceRevision!=null && sourceRevision === (['agents','agentBrowser'].includes(key)||cursorPage ? page.sourceRevision : page.revision)) return;
      const current = () => state.pages[key] === page && collectionPath(key) === scope && (!batch || batch === allAgentPages);
      if (page.pending) { try { await page.pending; } catch (error) { if (current() && error.status !== 409) throw error; } return more && current() ? loadCollection(key, true, batch) : undefined; }
      page.pending = (async () => {
        if (key === 'activity' && page.revision && !more) {
          let after = page.next_after || 0, through = null, revision = null, incoming = [], next;
          const windowSize = Math.max(page.loaded, pageSize);
          do {
            next = await api(query(scope, {after, through, limit:pageSize, max_bytes:pageBytes}));
            if (!current() || next.unchanged) return;
            revision ||= next.revision; through ??= next.through;
            incoming.push(...next.items);
            if (next.total - page.total > windowSize || (incoming.length >= windowSize && next.has_more)) {
              next = await api(query(scope, {limit:pageSize, max_bytes:pageBytes}));
              if (!current()) return;
              revision = next.revision; through = next.through; incoming = [...next.items];
              while (next.has_more && incoming.length < windowSize) {
                const before = next.next_before;
                next = await api(query(scope, {before, through, limit:pageSize, max_bytes:pageBytes}));
                if (!current()) return;
                if (next.has_more && next.next_before === before) throw new Error('Activity cursor did not advance');
                incoming.push(...next.items);
              }
              after = Math.max(0, ...incoming.map(item => item.id));
              break;
            }
            if (next.has_more && !(next.next_after > after)) throw new Error('Activity cursor did not advance');
            after = next.next_after ?? after;
          } while (next.has_more);
          const items = [...new Map([...page.items, ...incoming].map(item => [item.id, item])).values()].sort((a,b) => b.id - a.id).slice(0, windowSize);
          Object.assign(page, next, {items, loaded:items.length, revision, next_after:after, next_before:items.at(-1)?.id, has_more:next.total > items.length});
          state.activity = items; return;
        }
        const limit = key === 'installationLocks' ? 5 : pageSize;
        for (let attempt = 0; attempt < 3; attempt++) {
          try {
            const direct = more && page.has_more && attempt === 0;
            let next = await api(query(scope, {limit, max_bytes:pageBytes,
              ...(direct ? cursorPage ? {cursor:page.next_cursor,revision:page.revision} : {before:page.next_before, through:page.through, revision:page.revision} : {since:!more ? page.revision : null})}));
            if (!current()) return;
            if (next.unchanged) {
              page.sourceRevision = sourceRevision;
              return;
            }
            const first = next;
            let items = direct ? [...page.items, ...next.items] : [...next.items];
            const target = batch ? Infinity : direct ? items.length : Math.max(page.loaded, more ? page.loaded + limit : 0);
            while (next.has_more && items.length < target) {
              if (batch) setText($('#agent-load-progress'), `Loading ${fmt(items.length)} of ${fmt(next.total)}…`);
              const before = cursorPage ? next.next_cursor : next.next_before;
              if (before == null) throw new Error('Missing collection cursor');
              next = await api(query(scope, {...(cursorPage ? {cursor:before} : {before,through:next.through}), revision:next.revision, limit, max_bytes:pageBytes}));
              if (!current()) return;
              if (next.has_more && (cursorPage ? next.next_cursor : next.next_before) === before) throw new Error('Collection cursor did not advance');
              items.push(...next.items);
            }
            items = [...new Map(items.map(item => [item.id, item])).values()];
            const changed = page.revision !== next.revision;
            Object.assign(page, next, {items, loaded:items.length, sourceRevision});
            if (key === 'threads' && !direct) rememberThreadList(scope, first);
            if (key === 'activity') { page.next_after = Math.max(0, ...items.map(item => item.id)); page.next_before = items.at(-1)?.id; }
            if (key === 'configs') {
              const wanted = [state.editor?.config, state.project?.config];
              for (const config of state.configs) if (wanted.includes(config.id) && !items.some(item => item.id === config.id)) {
                const retained = {...config}; if (changed) delete retained.settings;
                items = [...items, retained];
              }
            }
            state[key] = items;
            if (key === 'agents' || key === 'agentBrowser') items.forEach(rememberWaiting);
            return;
          } catch (error) { if (!current()) return; if (error.status !== 409 || attempt === 2) throw error; }
        }
      })();
      try { await page.pending; page.retrying = false; page.error = null; page.revalidate = false; }
      catch (error) {
        if (!current()) return;
        if (error.status === 409) page.retrying = true;
        else if (key === 'threads') {
          threadListFailed(page,error);
          if (error.status !== 400) throw error;
        }
        else { page.error = error.message; throw error; }
      }
      finally { page.pending = null; updatePaging(); if (key === 'threads' && current() && $('#page-threads').classList.contains('active')) renderThreads(); }
    }
    function updatePaging() {
      document.querySelectorAll('[data-more]').forEach(button => {
        const page = state.pages[button.dataset.more];
        button.hidden = !page?.has_more || (button.dataset.more === 'agentBrowser' && (page.scope !== collectionPath('agentBrowser') || !currentAgentQuery()?.value)); button.disabled = !!page?.pending || !!page?.revalidate;
      });
      const more = $('[data-more="agentBrowser"]'), all = $('#load-all-agents');
      all.hidden = !allAgentPages && more.hidden;
      all.parentElement.hidden = all.hidden && more.hidden;
      all.disabled = !allAgentPages && more.disabled;
      if (allAgentPages) more.disabled = true;
      setText(all, allAgentPages ? 'Stop loading' : state.agentFilter==='all' && !state.agentSearch ? 'Load all agents' : 'Load all matches');
    }
    async function configSettings(id, current = () => true) {
      const config = state.configs.find(c => c.id === id);
      if (config?.settings) return config.settings;
      const full = await record(`/configs/${id}`, undefined, current);
      if (!current()) return null;
      const cached = state.configs.find(c => c.id === id);
      if (cached) { Object.assign(cached, full); delete cached.truncated; }
      else state.configs.push(full);
      return full.settings;
    }

    function toast(message, error = false) {
      const el = $('#toast');
      ([...document.querySelectorAll('dialog[open]')].at(-1) || document.body).append(el);
      el.textContent = message;
      el.className = `toast show${error ? ' error' : ''}`;
      clearTimeout(toast.timer);
      toast.timer = setTimeout(() => el.className = 'toast', error ? 10000 : 5000);
    }

    const dashboard = installationRoute ? window.createProjectDashboard({api, onStatus(hold, page) {
      state.startupHold = hold;
      state.pauseEligible = page.pause_eligible;
      state.resumeEligible = page.resume_eligible;
      state.restartPaused = page.restart_paused;
      renderRestartResume();
    }}) : null;
    let installationRequest = 0;
    async function refreshInstallation() {
      const request = ++installationRequest;
      const current = () => request === installationRequest;
      const reads = [['projects', dashboard.refresh()]];
      if ($('#page-dashboard').classList.contains('active')) {
        reads.push(['account usage', record(query('/dashboard/usage',{since:state.limits?.revision}), undefined, current).then(value => {
          if (!value || !current()) return;
          if (!value.unchanged) state.limits = value;
          renderUsage();
        })], ['global locks', loadCollection('installationLocks').finally(renderSharedLocks)]);
      }
      const results = await Promise.allSettled(reads.map(([,read])=>read));
      if (!current()) return;
      const errors = results.flatMap((result,index)=>result.status==='rejected' ? [reads[index][0] + '. ' + result.reason.message] : []);
      $('#live-dot').classList.toggle('off', !!errors.length);
      setText($('#live-text'), errors.length ? 'connection error' : 'live');
      $('#connection-banner').hidden = !errors.length;
      if (errors.length) setText($('#connection-message'), 'Could not refresh ' + errors.join(' · ') + '. Retrying automatically.');
      if ($('#page-application').classList.contains('active')) await loadServerSettings(true);
      if ($('#page-storage').classList.contains('active')) { storageView.render(); syncProjectDataPanel(); }
    }
    const issuesPage=$('#page-issues');
    const issuesActive=()=>issuesPage.classList.contains('active');
    let issuesView,issueCheck=0,issuePollAt=0;
    async function refreshIssueCount(force=false) {
      if(!force && (Date.now()<issuePollAt || document.hidden)) return;
      issuePollAt=Date.now()+15000;
      const check=++issueCheck, badge=$('#issues-count');
      try {
        const counts=await api('/issues/summary',{global:true});
        if(check!==issueCheck)return;
        if(!Number.isSafeInteger(counts.open)||counts.open<0)throw new Error('Open count unavailable');
        badge.hidden=!counts.open;
        setText(badge,fmt(counts.open));
        badge.title=`${fmt(counts.open)} open across all projects`;
      }catch(error){
        if(check!==issueCheck)return;
        badge.hidden=false;setText(badge,'?');badge.title=`Issue count unavailable. ${error.message}`;
      }
    }
    function inspectIssue(item) {
      if(!item.project||!Number.isSafeInteger(item.agent)||item.agent<=0)return;
      if(item.project!==state.selectedProject){
        if ((state.editor?.dirty || serverSettings.dirty) && !confirm('Discard unsaved settings and switch projects?'))return;
        location.assign('/?project='+encodeURIComponent(item.project)+'#issue-'+item.id);
        return;
      }
      void showAgentDetails(item.agent,item);
    }
    function syncIssues() {
      if(!issuesActive())return;
      if(issuesView){issuesView.refresh();return;}
      issuesView=window.acomIssues.mount(issuesPage,{
        request:api,current:issuesActive,inspect:inspectIssue,projects:()=>state.projects,
        moreProjects:()=>state.pages.projects?.has_more,loadProjects:()=>loadCollection('projects',true),
        onChange:()=>refreshIssueCount(true)
      });
    }
    let refreshPending = 0;
    async function refresh(initial = false) {
      refreshPending++;
      void refreshIssueCount();
      try {
        if (installationRoute) await refreshInstallation(); else await refreshOverview(initial);
        syncIssues();
      }
      finally { refreshPending--; }
    }
    async function refreshOverview(initial = false) {
      const details = refreshAgentDetails();
      let healthy = false, overviewFetched = false, connectionError = null, panelErrors = [];
      const request = ++state.overviewRequest, project = state.selectedProject;
      const current = () => request === state.overviewRequest;
      try {
        const overview = await record(query('/overview', {project, since:state.overviewRevision}), undefined, current);
        if (!current()) return;
        overviewFetched = true;
        if (!overview.unchanged) {
          const selected = overview.project?.truncated ? await record(`/projects/${overview.project.id}`, undefined, current) : overview.project;
          if (!current()) return;
          state.project = selected;
          setSelectedProject(state.project?.id ?? null);
          state.compactingProject = overview.compacting ? state.selectedProject : null;
          state.compactionBackground = overview.compaction_background;
          state.limits = overview.limits; state.url = overview.url;
          state.unreadTotal = overview.unread_total;
          state.restartPaused = overview.restart_paused;
          state.pauseEligible = overview.pause_eligible; state.resumeEligible = overview.resume_eligible;
          state.projectActions = overview.project_actions;
          state.startupHold = overview.startup_hold;
          state.agentCounts = overview.agent_counts;
          state.resourceCounts = overview.resource_counts;
          state.overviewRevision = overview.revision;
          state.revisions = overview.revisions;
        }
        if (overview.compacting) {
          // An unchanged revision from before the job cannot restore panels
          // that were never fetched, for instance after reloading mid-job.
          state.overviewRevision = null;
          await loadCollection('projects');
          if (!current()) return;
          $('#live-dot').classList.remove('off');
          setText($('#live-text'),'live');
          $('#connection-banner').hidden = true;
          render();
          return;
        }
        const collections = ['projects','configs','agents','threads'];
        if ($('#page-overview').classList.contains('active')) {
          collections.push('locks','global-locks','activity');
          if (!agentSearchTimer && !allAgentPages && !$('#agent-panel-body').hidden) collections.push('agentBrowser');
        }
        const results = await Promise.allSettled(collections.map(key => loadCollection(key)));
        panelErrors = results.flatMap((result,index)=>result.status === 'rejected' ? [`${collections[index] === 'agentBrowser' ? 'agent results' : collections[index]}: ${result.reason.message}`] : []);
        if (request !== state.overviewRequest) return;
        for (const id of new Set([state.editor?.config, state.project?.config].filter(id => id != null))) {
          if (!state.configs.find(c => c.id === id)?.settings) await configSettings(id, current);
          if (request !== state.overviewRequest) return;
        }
        if (state.project && !state.projects.some(p => p.id === state.project.id)) state.projects = [...state.projects, state.project];
        if (!Object.keys(state.catalog).length) {
          const catalog = await record('/catalog', undefined, current);
          if (!current()) return;
          state.catalog = catalog;
        }
        if (!current()) return;
        const settingsRevision = `${state.selectedProject}:${state.revisions?.settings}`;
        if (settingsRevision !== state.settingsRevision) {
          const config = state.project ? state.project.config : 'default';
          const settings = config == null ? await record(query('/settings', {project:state.selectedProject}), undefined, current) : await configSettings(config, current);
          if (request !== state.overviewRequest) return;
          state.settings = settings; state.settingsRevision = settingsRevision;
        }
        if (state.project?.config != null && !state.configs.find(c => c.id === state.project.config)?.settings) {
          await configSettings(state.project.config, current);
        }
        if (request !== state.overviewRequest) return;
        $('[data-open="launch-dialog"]').disabled=false;
        healthy = true;
      } catch (error) { if (error.status === 409) healthy=true; else connectionError=error; }
      if (request !== state.overviewRequest) return;
      if (connectionError) {
        const page = threadListPage();
        if (!overviewFetched) threadListFailed(page,connectionError);
        else if (!page.revision || page.revalidate) page.error = connectionError.message;
      }
      $('#live-dot').classList.toggle('off', !healthy);
      setText($('#live-text'), healthy ? 'live' : 'connection error');
      $('#connection-banner').hidden = healthy && !panelErrors.length;
      setText($('#connection-message'), healthy ? panelErrors.length ? `Some views could not refresh. Their last available data is retained. Retrying automatically. ${panelErrors.join(' · ')}` : '' : `Connection interrupted. Your last view is still available. Retrying automatically. ${connectionError?.message || ''}`);
      render();
      syncSettings(initial);
      await Promise.all([
        state.selectedThread && $('#page-threads').classList.contains('active') ? refreshThread(false) : Promise.resolve(),
        $('#page-application').classList.contains('active') ? loadServerSettings() : Promise.resolve(),
        details,
      ]);
    }
