    document.addEventListener('submit', async event => {
      if (event.target.id !== 'message-form') return;
      event.preventDefault();
      const form = event.target, button = $('button[type=submit]', form);
      const editorSession = replyEditor.open && replyEditor._session;
      const { draftProject: project, draftThread: thread } = form.dataset, text = $('[name=text]', form).value;
      const key = draftKey(project, thread), edits = draftEdits.get(key) || 0;
      if (form.hidden || pendingSends.has(key) || !text.trim()) return;
      const previous = [...outgoingMessages.values()].filter(message => message.project === project && message.thread === Number(thread) && message.text === text && ['failed','unconfirmed'].includes(message.delivery));
      if (previous.some(message => message.delivery === 'unconfirmed') && !confirm('Delivery is unconfirmed. This message may already be saved. Have you checked the conversation and want to send it again?')) return;
      previous.forEach(message => outgoingMessages.delete(message.id));
      const tags = form.elements.tags.value.trim()?form.elements.tags.value.split(',').map(s=>s.trim()):[];
      const outgoing = {tags,id:`pending-${++outgoingSequence}`,project,thread:Number(thread),sender:0,text,at:Date.now()/1000,delivery:'sending',after:state.thread?.id === Number(thread) ? state.thread.messages.at(-1)?.id || 0 : 0};
      outgoingMessages.set(outgoing.id, outgoing);
      pendingSends.add(key);
      saveDraft(project, thread, text);
      button.disabled = true;
      showReplyDelivery(form, deliveryLabels.sending);
      syncMessageBubbles();
      try {
        const result = await api('/messages', { project,method: 'POST', body: JSON.stringify({ thread: Number(thread), text, ...(tags.length?{tags}:{}) }),signal:AbortSignal.timeout(60000) });
        if (!Number.isSafeInteger(result.id) || result.id < 1) throw new Error('Delivery unconfirmed: the server response did not contain a message ID. Check the conversation before retrying.');
        outgoing.serverId = result.id; outgoing.delivery = null;
        syncMessageBubbles();
        const unchanged = (draftEdits.get(key) || 0) === edits && threadDraft(project, thread) === text;
        if (unchanged) { draftEntry(project,thread).tags=''; saveDraft(project, thread, ''); }
        const current = $('#message-form');
        if (unchanged && current?.dataset.draftProject === project && current.dataset.draftThread === thread && $('[name=text]', current).value === text) {
          current.reset();
          $('details', current).open = false;
          if (current === form && editorSession === replyEditor._session) restoreReply();
        }
        showReplyDelivery(form, unchanged ? 'Message sent.' : 'Message sent. Your newer edits are still here.');
        void refresh();
        if (result.result_truncated && result.counts?.not_woken) toast(`Message sent; ${fmt(result.counts.not_woken)} agents weren't woken. See the completed-action result below.`);
        else if (result.not_woken?.length) toast(result.not_woken.map(x => `Agent ${x.agent} wasn't woken: ${x.reason}.`).join('\n'));
      } catch (error) {
        outgoing.delivery = error.status >= 400 && error.status < 500 && error.status !== 408 ? 'failed' : 'unconfirmed';
        syncMessageBubbles();
        if (!showReplyDelivery(form, deliveryLabels[outgoing.delivery] + ' ' + error.message, true)) toast(error.message, true);
      }
      finally {
        pendingSends.delete(key); button.disabled = false;
        const current = $('#message-form');
        if (current?.dataset.draftProject === project && current.dataset.draftThread === thread) $('button[type=submit]', current).disabled = false;
      }
    });
    const agentViews = [
      ['Agent views', '.state-shortcuts > .filter-actions', [['all','All'],['active','Active'],['attention','Needs attention'],['finished','Finished']]],
      ['Agent states', '#agent-states .filter-actions', [['working','Working'],['idle','Idle'],['paused','Paused'],['crashed','Crashed']]],
      ['Finished states', '#agent-states .filter-actions', [['done','Done'],['closed','Closed'],['replaced','Replaced']]],
    ];
    const categoryOptions = new Map();
    for (const [group, selector, categories] of agentViews) {
      const options = document.createElement('optgroup');
      options.label = group;
      for (const [value, label] of categories) {
        const option = new Option(label, value);
        options.append(option);
        categoryOptions.set(value, {option, label});
        $(selector).insertAdjacentHTML('beforeend', `<button type="button" class="small" data-agent-filter="${value}" aria-pressed="false">${label} <span data-agent-count="${value}">—</span></button>`);
      }
      $('#compact-agent-view').append(options);
    }
    $('#compact-agent-view').addEventListener('change', event => selectAgentCategory(event.target.value));
    const threadSortOptions=['latest_message','newest','oldest','title'];
    state.threadSort=threadSortOptions.includes(stored('acom:thread-sort')) ? stored('acom:thread-sort') : 'latest_message';
    $('.thread-tools').insertAdjacentHTML('beforeend',`<label class="thread-sort"><span class="visually-hidden">Sort threads</span><select title="Sort threads" id="thread-sort">${[['latest_message','Latest message'],['newest','Newest thread'],['oldest','Oldest thread'],['title','Title A–Z']].map(([key,label])=>`<option value="${key}"${state.threadSort===key?' selected':''}>${label}</option>`).join('')}</select></label><p class="meta" id="thread-sort-status" role="status"></p>`);
    $('#thread-sort').addEventListener('change',async event=>{
      const sort=event.target.value;if(!threadSortOptions.includes(sort))return;
      state.threadSort=sort;storeValue('acom:thread-sort',sort);
      const loading=loadCollection('threads');renderThreads();updatePaging();
      try {await loading;} catch (error) {toast(error.message,true);}
      renderThreads();updatePaging();
    });
    function savePreference(key, value) {
      showPreferenceStatus(storeValue(key, value), 'Saved in this browser.');
    }
    const browserPreferenceKeys = ['acom:theme', 'acom:message-layout', 'acom:thread-focus', 'acom:confirm-agent-actions'];
    function updateBrowserDefaultsButton() {
      $('#browser-defaults').disabled = themePreference.value === 'system' && layoutPreference.value === 'auto' &&
        threadFocusPreference.value === 'auto' && state.confirmAgentActions;
    }
    function showPreferenceStatus(saved, text) {
      updateBrowserDefaultsButton();
      const status = $('#preferences-status');
      status.textContent = saved ? text : 'Applies in this tab only: browser storage is unavailable. This preference may reset when you reload.';
      status.classList.toggle('inline-error', !saved);
    }
    $('#browser-defaults').addEventListener('click', () => {
      applyTheme('system'); applyMessageLayout('auto'); applyThreadFocus('auto');
      state.confirmAgentActions = true;
      $('#confirm-agent-actions').checked = true;
      const saved = browserPreferenceKeys.map(key => storeValue(key, null));
      showPreferenceStatus(saved.every(Boolean), 'Browser defaults restored.');
    });
    updateBrowserDefaultsButton();
    $('#confirm-agent-actions').checked = state.confirmAgentActions;
    $('#confirm-agent-actions').addEventListener('change', event => {
      state.confirmAgentActions = event.target.checked;
      savePreference('acom:confirm-agent-actions', String(state.confirmAgentActions));
    });
    window.addEventListener('storage', event => {
      if (event.key !== null && !browserPreferenceKeys.includes(event.key)) return;
      if (event.key === null || event.key === 'acom:theme') applyTheme(stored('acom:theme'));
      if (event.key === null || event.key === 'acom:message-layout') applyMessageLayout(stored('acom:message-layout'));
      if (event.key === null || event.key === 'acom:thread-focus') applyThreadFocus(stored('acom:thread-focus'));
      if (event.key === null || event.key === 'acom:confirm-agent-actions') {
        state.confirmAgentActions = stored('acom:confirm-agent-actions') !== 'false';
        $('#confirm-agent-actions').checked = state.confirmAgentActions;
      }
      updateBrowserDefaultsButton();
      setText($('#preferences-status'),'');
    });
    $('#agent-filter-builder').addEventListener('input', event => {
      if (!event.target.matches('[data-filter-value]')) return;
      const node = findFilterNode(event.target.closest('[data-filter-node]').dataset.filterNode);
      const value = node?.values.find(value => value.id === Number(event.target.closest('[data-filter-value-row]').dataset.filterValueRow));
      if (!value) return;
      value.text = event.target.value; value.ungrouped = false; changeFilterDraft();
    });
    $('#agent-filter-builder').addEventListener('change', event => {
      const node = findFilterNode(event.target.closest('[data-filter-node]')?.dataset.filterNode); if (!node) return;
      if (event.target.matches('[data-filter-op]')) node.op = event.target.value;
      else if (event.target.matches('[data-filter-exclude]')) node.negations = event.target.checked ? 1 : 0;
      else if (event.target.matches('[data-filter-field]')) {
        node.field = event.target.value;
        if (node.field !== 'group') node.values.forEach(value => { value.ungrouped = false; });
      } else return;
      changeFilterDraft(event.target.matches('[data-filter-field]'));
    });
    $('#agent-filter-builder').addEventListener('click', event => {
      const button = event.target.closest('button'); if (!button || button.disabled) return;
      const node = findFilterNode(button.closest('[data-filter-node]')?.dataset.filterNode); if (!node) return;
      let focus;
      if (button.matches('[data-add-filter-condition]')) {
        const child = {id:++filterNodeSequence,kind:'clause',field:'group',values:[newFilterValue()],negations:0};
        node.children.push(child); focus = `#filter-field-${child.id}`;
      } else if (button.matches('[data-add-filter-group]')) {
        const group = newFilterGroup(); node.children.push(group); focus = `#filter-op-${group.id}`;
      } else if (button.matches('[data-remove-filter-node]')) {
        function remove(parent) {
          const index = parent.children?.indexOf(node) ?? -1;
          if (index >= 0) { parent.children.splice(index,1); focus = `#filter-op-${parent.id}`; return true; }
          return (parent.children || []).some(remove);
        }
        remove(state.agentFilterDraft.root);
      } else if (button.matches('[data-add-filter-alternative]')) {
        const value = newFilterValue(); node.values.push(value); focus = `#filter-value-${value.id}`;
      } else {
        const id = Number(button.closest('[data-filter-value-row]')?.dataset.filterValueRow), index = node.values?.findIndex(value => value.id === id);
        if (!(index >= 0)) return;
        if (button.matches('[data-remove-filter-alternative]')) { node.values.splice(index,1); focus = `#filter-field-${node.id}`; }
        else if (button.matches('[data-filter-ungrouped]')) { node.values[index].ungrouped = !node.values[index].ungrouped; focus = node.values[index].ungrouped ? `#filter-field-${node.id}` : `#filter-value-${id}`; }
        else return;
      }
      changeFilterDraft(true); $(focus)?.focus();
    });
    $('#cancel-agent-filter').addEventListener('click', () => { clearFilterSelection(); resetFilterEditor(); $('#agent-filter-builder [data-filter-op]')?.focus({preventScroll:true}); });
    $('#apply-agent-filter').addEventListener('click', async () => {
      const draft = state.agentFilterDraft;
      if ($('#apply-agent-filter').disabled || !draft) return;
      const revision = draft.revision, context = filterContextRevision, project = state.selectedProject, base = state.agentSearch, text = serializeFilterNode(draft.root).text;
      const current = () => state.agentFilterDraft === draft && draft.revision === revision && state.selectedProject === project && state.agentSearch === base && filterContextRevision === context;
      draft.pending = true; draft.error = null; renderFilterEditor();
      try {
        const value = await record(query('/agent-query',{search:text}),undefined,current);
        if (!current() || !value) return;
        clearTimeout(agentSearchTimer); agentSearchTimer = null;
        state.agentSearch = text; $('#agent-search').value = text; filterContextRevision++;
        state.agentQuery = {raw:text,id:++agentQuerySequence,value};
        draft.base = text; draft.dirty = false;
        await refreshAgentBrowser();
      } catch (error) { if (current()) draft.error = error.message; }
      finally { draft.pending = false; renderFilterEditor(); }
    });
    $('#agent-search').addEventListener('input', () => {
      filterContextRevision++;
      if (allAgentPages) stopLoadingAgents();
      state.agentSearch = $('#agent-search').value;
      renderAttention();
      clearTimeout(agentSearchTimer);
      agentSearchTimer = setTimeout(() => { agentSearchTimer = null; refreshAgentBrowser(); }, 200);
      renderAgents(); updatePaging();
    });
    for(const selector of ['#thread-search','#thread-search-id','#thread-member-filter'])$(selector).addEventListener('input',()=>{
      if(selector==='#thread-search')$('#thread-search-id').value='';
      if(selector==='#thread-search-id')$('#thread-search').value='';
      clearTimeout(threadSearchTimer);threadSearchTimer=setTimeout(()=>{threadSearchTimer=null;void applyThreadFilters();renderThreadMemberPicker();},200);
    });
    $('#thread-member-match').addEventListener('change',()=>void applyThreadFilters());
    $('#thread-search-filters').addEventListener('toggle',()=>{if($('#thread-search-filters').open)void loadThreadMemberPicker();});
    $('#thread-filter-member-search').addEventListener('input',()=>{clearTimeout(memberSearchTimer);memberSearchTimer=setTimeout(()=>void loadThreadMemberPicker(),200);});
    $('#thread-filter-members-picker').addEventListener('change',event=>{
      const input=event.target.closest('[data-thread-member]');if(!input)return;
      delete $('#thread-filter-members-picker')._renderedHTML;
      let ids;try{ids=new Set((idList($('#thread-member-filter').value)||'').split(',').filter(Boolean).map(Number));}catch(_){ids=new Set();}
      if(input.checked)ids.add(Number(input.dataset.threadMember));else ids.delete(Number(input.dataset.threadMember));
      $('#thread-member-filter').value=[...ids].sort((a,b)=>a-b).join(',');void applyThreadFilters();
    });
    $('#agent-subscriptions').insertAdjacentHTML('beforebegin','<details id="agent-threads"><summary>Threads <span id="agent-threads-count"></span></summary><div id="agent-threads-items" role="region" aria-label="Agent thread memberships" tabindex="0"></div><p class="inline-error" id="agent-threads-error" hidden role="status"></p><div class="actions"><button type="button" class="small" id="agent-threads-more" hidden>More threads</button><button type="button" class="small" id="agent-threads-view-all">View all in Threads</button></div></details>');
    $('#agent-threads').addEventListener('toggle',()=>{if($('#agent-threads').open)void loadAgentThreads();});
    bindPageScroll($('#folder-list'), $('#folder-more'), () => state.folder?.next_after);
    bindPageScroll($('#thread-filter-members-picker'), $('#thread-filter-members-more'), () => threadMemberPage?.next_before);
    bindPageScroll($('#agent-lifecycle-items'), $('#lifecycle-older'), () => agentLifecycle?.events.at(-1)?.id);
    bindPageScroll($('#agent-diagnostics-items'), $('#diagnostics-older'), () => agentDiagnostics?.events.at(-1)?.id);
    bindPageScroll($('#agent-subscription-items'), $('#subscriptions-more'), () => agentSubscriptions?.next_before);
    bindPageScroll($('#agent-threads-items'), $('#agent-threads-more'), () => agentThreads?.next_cursor);
    bindPageScroll($('#activity'), $('[data-more=activity]'), () => state.pages.activity?.next_before);
    bindPageScroll($('.thread-list'), $('[data-more=threads]'), () => state.pages.threads?.next_cursor);
    document.addEventListener('keydown', event => {
      if (event.target.matches('#message-form textarea') && event.key === 'Enter' && (event.ctrlKey || event.metaKey) && !event.isComposing) {
        event.preventDefault(); const form = event.target.form;
        if (!$('button[type=submit]', form).disabled) form.requestSubmit($('button[type=submit]', form));
      }
    });
    document.addEventListener('input', event => {
      if (event.target.matches('#message-form textarea,#message-form [name=tags]')) {
        const form = event.target.form, key = draftKey(form.dataset.draftProject, form.dataset.draftThread);
        draftEdits.set(key, (draftEdits.get(key) || 0) + 1);
        draftEntry(form.dataset.draftProject, form.dataset.draftThread).tags=form.elements.tags.value;
        saveVisibleDraft(false);
      }
    });

    function settingsFailure(message,control) {
      const error=new Error(message);error.control=control;throw error;
    }
    function showSettingsError(error) {
      const control=error.control;
      if (control?.isConnected) {
        const section=control.closest('.settings-section');
        if (section) settingsTabs?.select(section.id.slice('settings-'.length));
        for (let parent=control.parentElement;parent&&parent!==$('#settings-form');parent=parent.parentElement) if(parent.tagName==='DETAILS')parent.open=true;
        control.focus({preventScroll:true});control.scrollIntoView({block:'center'});
      }
      toast(error.message,true);
    }
    function collectSettings() {
      const form = $('#settings-form');
      const next = structuredClone(state.editor.settings);
      if (state.editor.config === 'default') return next;
      form.querySelectorAll('[data-harness]').forEach(root => {
        const h = next.harnesses[root.dataset.harness];
        h.enabled = $('[name=enabled]', root).checked;
        h.model = $('[name=model]', root).value; h.effort = $('[name=effort]', root).value;
        h.models = checked(root, 'allowed_model'); h.efforts = checked(root, 'allowed_effort');
        if (h.model === '__custom__') {
          const input=$('[name=custom_model]', root);
          try {h.model = customModel(input.value);} catch(error) {settingsFailure(error.message,input);}
          if (!h.models.includes(h.model)) h.models.push(h.model);
        }
        const flags=$('[name=flags]', root);
        try {h.flags = parseFlags(flags.value);} catch(error) {settingsFailure(error.message,flags);}
      });
      form.querySelectorAll('[data-limit]').forEach(root => {
        const [kind, name] = root.dataset.limit.split('.');
        const target = name ? (next.limits[kind][name] ??= {soft:null,hard:null}) : next.limits[kind];
        const numberOrNull = input => input.value.trim() === '' ? null : Number(input.value);
        target.soft = numberOrNull($('[name=soft]', root)); target.hard = numberOrNull($('[name=hard]', root));
      });
      function optionalCount(root,name,min,max=4294967295) {
        const input=root.querySelector('[name="'+name+'"]');
        if (input.validity.badInput) settingsFailure('Enter a whole number for '+input.labels[0].textContent.trim()+'.',input);
        if (input.value==='') return null;
        const value=Number(input.value);
        if (!Number.isInteger(value)||value<min||value>max) settingsFailure(input.labels[0].textContent.trim()+' must be a whole number from '+min+' to '+max+'.',input);
        return value;
      }
      for (const key of ['max_agents_created','delegated_crash_retries']) {
        const count=optionalCount(form,key,0);
        if (count==null) delete next.limits[key]; else next.limits[key]=count;
      }
      const thresholds={};
      for (const section of form.querySelectorAll('[data-crash-provider]')) {
        const provider=section.dataset.crashProvider;
        const unresolved=optionalCount(section,'unresolved',1), failures=optionalCount(section,'failures',1), window_secs=optionalCount(section,'window_secs',1);
        if ((failures==null)!==(window_secs==null)) settingsFailure(provider+' needs both a failure count and a window length.',section.querySelector(`[name=${failures==null?'failures':'window_secs'}]`));
        if (unresolved!=null || failures!=null) thresholds[provider]={unresolved,failures,window_secs};
      }
      if (Object.keys(thresholds).length) next.limits.provider_crashes=thresholds; else delete next.limits.provider_crashes;
      next.max_lock_ttl_secs = Number($('[name=max_lock_ttl_secs]', form).value);
      if (!Number.isInteger(next.max_lock_ttl_secs) || next.max_lock_ttl_secs < 1 || next.max_lock_ttl_secs > 4294967295) settingsFailure('Maximum lock TTL must be a positive whole number of seconds (at most 4294967295).',$('[name=max_lock_ttl_secs]',form));
      next.auto_resume = $('[name=auto_resume]', form).checked;
      next.done_closes = $('[name=done_closes]', form).checked;
      next.allow_agent_model_change = $('[name=allow_agent_model_change]', form).checked;
      next.allow_agent_effort_change = $('[name=allow_agent_effort_change]', form).checked;
      next.crash_retries = Object.create(null);
      form.querySelectorAll('[data-retry-rule]').forEach(root => {
        const selected = (name, custom) => {
          const input=$('[name='+name+']',root),customInput=$('[name='+custom+']',root);
          if(input.value!=='__custom__')return input.value;
          try{return customModel(customInput.value);}catch(error){settingsFailure(error.message,customInput);}
        };
        const source = selected('retry_source','retry_custom_source');
        if (Object.hasOwn(next.crash_retries, source)) settingsFailure(`Only one retry rule is allowed for ${source}.`,$('[name=retry_source]',root));
        const sameModelRetries = Number($('[name=same_model_retries]', root).value);
        if (!Number.isInteger(sameModelRetries) || sameModelRetries < 0 || sameModelRetries > 4294967295) settingsFailure('Same-model retries must be a whole number from 0 to 4294967295.',$('[name=same_model_retries]',root));
        const rule = {harness:$('[name=retry_harness]',root).value,model:selected('retry_model','retry_custom_model'),same_model_retries:sameModelRetries};
        const target = next.harnesses[rule.harness];
        if (source === rule.model) settingsFailure('Choose a different replacement model.',$('[name=retry_model]',root));
        if (!target?.enabled || !target.models.includes(rule.model)) settingsFailure('Enable the retry provider and allow its model in Models & providers.',$('[name=retry_model]',root));
        next.crash_retries[source] = rule;
      });
      next.preference_limits = {guidance_bytes:optionalCount(form,'guidance_bytes',1,10485760),compact_bytes:optionalCount(form,'compact_bytes',1,10485760)};
      next.prompts = Object.fromEntries(Object.keys(promptOccasions).map(name=>[name,$(`[name=prompt_${name}]`,form).value]));
      return next;
    }
    function settingsFingerprint(value) {
      return JSON.stringify(value, (key, v) => {
        if (Array.isArray(v)) return ['models', 'efforts'].includes(key) ? [...v].sort() : v;
        return v && typeof v === 'object' ? Object.fromEntries(Object.keys(v).sort().map(k => [k, v[k]])) : v;
      });
    }
    function settingsFormFingerprint() {
      return JSON.stringify([...new FormData($('#settings-form'))].filter(([name]) => !['add_model', 'config_name'].includes(name)));
    }
    function updateSettingsDirty() {
      if (!state.editor || state.configLoading) return;
      try { state.editor.dirty = settingsFingerprint(collectSettings()) !== state.editor.baseline; }
      catch (_) { state.editor.dirty = settingsFormFingerprint() !== state.editor.formBaseline; }
      const name = $('[name=config_name]', $('#settings-form'))?.value.trim();
      state.editor.dirty ||= name != null && name !== state.editor.name;
      state.editor.pending = !!state.project && state.editor.config !== state.project.config;
      setSettingsControls();
    }
    function setSettingsControls() {
      const busy = state.saving, loading = !!state.configLoading, readOnly = state.editor?.config === 'default';
      $('.settings-panel').classList.toggle('save-pending',!!(busy || state.editor?.dirty || state.editor?.pending));
      setText($('#settings-save-state'), busy ? 'Saving…' : loading ? 'Loading configuration…' : state.editor?.dirty ? 'Unsaved changes' : state.editor?.pending ? 'Selection not applied' : readOnly ? 'Default · read-only' : 'All changes saved');
      $('#settings-form').setAttribute('aria-busy', String(busy || loading));
      $('#settings-form').querySelectorAll('input, select, textarea, button').forEach(el => el.disabled = el.getAttribute('role')==='tab' ? false : busy || (loading && el.id !== 'config-select' && el.dataset.more !== 'configs') || (readOnly && !el.dataset.more && !['config-select','save-config-as','prompt-preview-open','prompt-rules-open'].includes(el.id)));
      for (const id of ['prompt-preview-open','prompt-rules-open','wake-rules-open','permission-bulk-open']) {const button=document.getElementById(id); if(button)button.disabled= !state.selectedProject;}
      $('[form="settings-form"]').disabled = busy || loading || !(state.editor?.dirty || state.editor?.pending);
      $('#config-form button.primary').disabled = busy || loading;
      const config = state.configs.find(c => c.id === state.editor?.config);
      let saveLabel = 'Save project settings';
      if (state.editor?.pending && !state.editor.dirty) saveLabel = 'Apply configuration';
      else if (config && config.id !== 'default') {
        const affected = new Set(config.projects || []);
        if (state.editor.project) affected.add(state.editor.project);
        saveLabel = state.editor.dirty && !config.truncated && affected.size
          ? `Save for ${affected.size} project${affected.size === 1 ? '' : 's'}` : 'Save shared configuration';
      }
      setText($('[form="settings-form"]'), saveLabel);
      if ($('#remove-config')) $('#remove-config').disabled = busy || loading || !!config?.projects.length;
    }
    function setSettingsBusy(busy) {
      state.saving = busy;
      $('#project-select').disabled = busy || !state.projects.length;
      document.querySelectorAll('[data-open="project-dialog"]').forEach(button => { button.disabled = busy; });
      $('#remove-project').disabled = busy || !state.project || state.project.truncated || pendingProjectRemovals.has(state.project.id) || (state.project.agents ?? state.pages.agents?.total ?? state.agents.length) > 0;
      $('#project-form button.primary').disabled = busy;
      setSettingsControls();
    }
    async function saveConfig(name) {
      if (state.saving || state.configLoading) throw new Error('Wait for the current configuration request to finish before saving.');
      const editor = state.editor;
      const next = collectSettings();
      const originalConfig=editor.config;
      const dirty=editor.dirty;
      setSettingsBusy(true);
      toast('Saving settings…');
      try {
        let config = originalConfig, committed=false, created=false;
        let configName=editor.name;
        if (name !== undefined) {
          const result = await api('/configs', { method: 'POST', body: JSON.stringify({ name, settings: next }) });
          config = result.id;configName=name;committed=created=true;
        } else if (config != null && config !== 'default') {
          const rename = $('[name=config_name]', $('#settings-form'))?.value.trim();
          if (settingsFingerprint(next) !== editor.baseline || (rename != null && rename !== editor.name)) {
            await api(`/configs/${config}`, { method: 'PUT', body: JSON.stringify({ settings: next, ...(rename == null ? {} : { name: rename }) }) });
            configName=rename??editor.name;committed=true;
          }
        }
        if (committed) {
          const cached=state.configs.find(item=>item.id===config);
          if (cached) Object.assign(cached,{name:configName,settings:structuredClone(next)});
          else state.configs.push({id:config,name:configName,settings:structuredClone(next),projects:[]});
          Object.assign(editor,{config,settings:structuredClone(next),name:configName,dirty:false,pending:editor.project!=null&&state.project?.config!==config});
          renderSettings();
        }
        const needsBinding=editor.project!=null&&(config==null?dirty||editor.pending:state.project?.config!==config);
        if (needsBinding) {
          try {
            await api(`/projects/${editor.project}/config`, { method: 'PUT', body: JSON.stringify(config == null ? { custom: next } : { config }) });
          } catch(error) {
            if (committed) {
              const partial=new Error(`${created?'Configuration created':'Configuration saved'}, but project application could not be confirmed: ${error.message}. Check the applied configuration, then retry Apply configuration if needed.`);
              partial.partialConfig=true;throw partial;
            }
            throw error;
          }
        }
        state.editor = { project: editor.project, config, dirty: false, pending: false };
        await refresh();
      } finally { setSettingsBusy(false); }
      syncSettings(true); toast('Settings saved');
    }
    function updateServerDraft() {
      serverSettings.dirty=settingsFingerprint(serverSettingsDraft())!==settingsFingerprint(serverSettings.value);
      serverSettings.error=null;renderServerSettings();
    }
    $('#server-settings-form').addEventListener('input',updateServerDraft);
    $('#server-settings-defaults').addEventListener('click',()=>{
      $('#server-settings-form').reset();
      updateServerDraft();
    });
    $('#server-settings-reset').addEventListener('click',async()=>{
      if (serverSettings.saving) return;
      serverSettings.dirty=false;serverSettings.conflict=false;serverSettings.error=null;
      renderServerSettings();await loadServerSettings(true);
    });
    $('#server-settings-form').addEventListener('submit',async event=>{
      event.preventDefault();
      if (!serverSettings.value||serverSettings.saving||serverSettings.loading||!serverSettings.dirty||serverSettings.conflict||!event.currentTarget.reportValidity()) return;
      const next=serverSettingsDraft();serverSettings.saving=true;serverSettings.error=null;renderServerSettings();
      try {
        const value=await api('/global-settings',{method:'PUT',body:JSON.stringify({settings:next,if_settings:serverSettings.value})});
        Object.assign(serverSettings,{value,dirty:false,conflict:false,revision:null});
      } catch (error) {
        if (error.status===409) serverSettings.conflict=true;
        else serverSettings.error=error.message;
      }
      finally {serverSettings.saving=false;renderServerSettings();}
    });
    $('#settings-form').addEventListener('submit', async event => {
      event.preventDefault();
      try { await saveConfig(); } catch (error) { showSettingsError(error); }
    });
    $('#config-form').addEventListener('submit', async event => {
      event.preventDefault();
      const form = event.currentTarget;
      const submission = dialogSubmission(form);
      try {
        await saveConfig(new FormData(form).get('name').trim());
        if (submission.current()) { $('#config-dialog').close(); form.reset(); }
      } catch (error) {
        if(error.partialConfig&&submission.current()){$('#config-dialog').close();form.reset();}
        showSettingsError(error);
      }
    });

    const agentTabs=window.acomNavigation.tabs($('#agent-tabs'), ['overview','activity','usage','coordination','configuration'].map(id=>({id,label:id.charAt(0).toUpperCase()+id.slice(1),panel:$(`#agent-section-${id}`)})), {
      onSelect:id=>{ $('.agent-sections').scrollTop=0; if(id==='configuration' && permissionEntry()?.loaded)renderPermissionEditor(); refreshAgentDetails(); syncHistoryPanels(); }
    });
    for(const [id,icon] of Object.entries({overview:'overview',activity:'activity',usage:'usage',coordination:'chat',configuration:'settings'})){
      document.getElementById('agent-tabs-'+id).insertAdjacentHTML('afterbegin',svgIcon(icon));
    }
    for(const [id,icon] of Object.entries({'agent-jump-activity':'activity','agent-jump-backups':'archive','agent-jump-issues':'warning'})){
      $(`#${id}`).insertAdjacentHTML('afterbegin',svgIcon(icon));
    }
    $('#agent-jump-activity').addEventListener('click',()=>{
      agentTabs.select('activity');
      $('#agent-tabs-activity').focus();
    });
    $('#agent-jump-backups').addEventListener('click',()=>{
      agentTabs.select('configuration');
      $('#agent-backups').open=true;
      $('#agent-backups > summary').focus();
      $('#agent-backups').scrollIntoView({block:'start'});
    });
    $('#agent-jump-issues').addEventListener('click',()=>{
      const agent=selectedAgent, project=state.selectedProject;
      $('#agent-dialog').close();
      $('[data-page=issues]').click();
      if (agent && project) issuesView?.showAgent(project, agent);
      $('#page-issues').tabIndex=-1;
      $('#page-issues').focus({preventScroll:true});
    });
    window.acomNavigation.revealInvalid($('#agent-dialog form'),control=>{
      const panel=control.closest('[role=tabpanel]');
      if(panel)agentTabs.select(panel.id.replace('agent-section-',''));
    });

    function jumpDestinations(){
      const destinations=[];
      const add=(section,title,keywords,go)=>destinations.push({section,title,keywords,go});
      function show(page,focus){
        clearEntryHash();
        $('[data-page="'+page+'"]').click();
        const target=focus && $(focus);
        if(target) {
          if(!target.matches('input,button,[tabindex]'))target.tabIndex=-1;
          target.focus({preventScroll:true});
          target.scrollIntoView({block:'center'});
        }
      }
      function settings(tab,open){
        show('settings');
        const button=$('#settings-jump-'+tab);
        if(!button){toast('Project settings are still loading.',true);return;}
        button.click();button.focus();
        if(open)$(open)?.click();
      }
      if(!installationRoute) {
        add('Overview','Find agents','search filters roster',()=>{
          if($('#agent-panel-body').hidden)$('#toggle-agents').click();
          show('overview','#agent-search');
        });
        add('Threads','Conversations','thread messages inbox',()=>show('threads'));
        add('Threads','Search messages','find history',()=>{show('threads');$('#open-message-search').click();});
        add('Project','Launch agent','helper schedule',()=>$('[data-open="launch-dialog"]').click());
        add('Overview','Project locks','resource lease',()=>show('overview','#locks'));
        add('Overview','Global locks','resource shared access',()=>show('overview','#global-lock-panel'));
        add('Overview','Recent activity','events history',()=>show('overview','#activity'));
        add('Project settings','Models & providers','effort harness codex claude',()=>settings('models'));
        add('Project settings','Limits','thresholds safeguards creation budget quota',()=>settings('limits'));
        add('Project settings','Locks & behavior','ttl close done pause',()=>settings('behavior'));
        add('Project settings','Project permissions','bulk grants delegate controls rules',()=>settings('behavior','#permission-bulk-open'));
        add('Project settings','Recovery','retries crash resume',()=>settings('recovery'));
        add('Project settings','Prompt guidance','instructions preferences byte limits compaction wakes',()=>settings('prompts'));
        add('Project','Usage history','tokens metrics charts',()=>show('usage','#usage-page-title'));
        add('Usage history','Turn accounting','tokens cost weights model notes',()=>{show('usage');$('#cost-open').click();});
      }
      add('Workspace','All projects','directory dashboard',()=>$('#all-projects-link').click());
      add('Help','User guide','start tutorial documentation manual learn topics troubleshooting',()=>$('#user-guide').click());
      add('Installation','Application settings','browser theme server polling',()=>show('application','#application-title'));
      add('Installation','Issues','incidents errors warnings failed backups versions',()=>show('issues','#page-issues h1'));
      add('Installation','Storage & archives','disk cleanup logs backups retention receipts trash age history export import compact core data largest',()=>show('storage','#storage-page-title'));
      return destinations;
    }
    if(/Mac|iPhone|iPad/.test(navigator.platform))$('#jump-open kbd').textContent='⌘ K';
    window.acomNavigation.jumpMenu($('#jump-open'),$('#jump-dialog'),openDialog,jumpDestinations());

    document.querySelectorAll('#all-projects-link,#mobile-all-projects-link').forEach(link => link.addEventListener('click', event => {
      if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
      if ((state.editor?.dirty || serverSettings.dirty) && !confirm('Discard unsaved settings?')) event.preventDefault();
    }));
    if (installationRoute) {
      $('.dashboard-directory').before($('#usage').closest('.usage-bar'));
      renderUsage();
      $('#page-overview').classList.remove('active');
      $('#page-dashboard').classList.add('active');
      $('[data-page="overview"]').classList.remove('active');
      $('[data-page="overview"]').removeAttribute('aria-current');
      $('#all-projects-link').setAttribute('aria-current','page');
      $('#mobile-all-projects-link').setAttribute('aria-current','page');
      setText($('#current-view'), 'All projects');
      document.title = 'All projects · acom';
    } else {
      resetThread();
      if (entryHash === '#threads-unread' && !initialThreadReference.thread && !initialThreadReference.message) $('[data-page="threads"]').click();
    }
    refresh(true).then(async()=>{
      const issueId=/^#issue-([1-9]\d*)$/.exec(entryHash)?.[1];
      if(issueId && !installationRoute && location.hash===entryHash){
        try {
          const item=await api(query('/issues/'+issueId,{project:state.selectedProject}),{global:true});
          if(location.hash===entryHash && item.project===state.selectedProject && !selectedAgent){
            history.replaceState(null,'',location.pathname+location.search);
            inspectIssue(item);
          }
        }catch(error){toast(error.message,true);}
        return;
      }
      const reference=initialThreadReference;initialThreadReference=null;
      if(installationRoute || reference?.project!==state.selectedProject)return;
      try{
        if(reference.message&&!reference.thread){const message=await record(query('/messages/'+entityId(reference.message),{agent:0}));if(reference.project!==state.selectedProject)return;reference.thread=message.thread;}
        if(reference.thread)await openThreadReference(reference.thread,{message:reference.message});
      }catch(error){toast(error.message,true);}
    }).catch(e => toast(e.message, true));
    window.acomNavigation.pollVisible(2000, () => !refreshPending, () => refresh(false));
    setInterval(updateWaitTimers, 1000);
