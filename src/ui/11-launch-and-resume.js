    async function releaseHold(scoped) {
      const project = scoped ? state.project : null;
      if (releasingHold || !state.startupHold?.active || (scoped && (!state.startupHold.project_held || !project || project.id !== state.selectedProject))) return;
      const scope = scoped ? `in project “${project.name}” (#${project.id})` : 'in all projects';
      if (!confirmAgentAction(`Allow starts ${scope}? Eligible work can start immediately and use provider quota. Manually paused agents stay paused.`)) return;
      releasingHold = true; renderStartupHold();
      try {
        const result = await mutate('/release-hold', scoped ? {project:project.id} : {});
        if (typeof result.active !== 'boolean' || result.project_held !== false || (!scoped && result.active)) throw new Error('Release unconfirmed. Check the startup hold before retrying.');
        toast(`Starts allowed ${scope}.`);
      } catch (error) { toast(error.message, true); }
      finally { releasingHold = false; renderStartupHold(); }
    }
    $('#release-project-hold').addEventListener('click', () => releaseHold(true));
    $('#release-global-hold').addEventListener('click', () => releaseHold(false));

    async function runBulkAction(action, scoped) {
      const project = scoped && state.project?.id === state.selectedProject ? {...state.project} : null;
      const count = scoped ? state.projectActions?.[action === 'pause' ? 'pause_eligible' : action === 'resume' ? 'resume_eligible' : 'restart_paused'] : action === 'pause' ? state.pauseEligible : action === 'resume' ? state.resumeEligible : state.restartPaused;
      if (bulkAction || (scoped && action !== 'pause' && state.startupHold?.project_held) || (scoped && !project) || !Number.isInteger(count) || count <= 0) return;
      const scope = scoped ? `in project “${project.name}” (#${project.id})` : 'across all projects';
      const noun = count === 1 ? 'agent' : 'agents';
      const prompt = action === 'pause' ? `Pause ${fmt(count)} eligible ${noun} ${scope}? This stops their processes and releases their locks.` : `Resume ${fmt(count)} ${action === 'restart' ? 'restart-paused' : 'paused'} ${noun} ${scope}? This may start work and consume provider quota.`;
      if (!confirmAgentAction(prompt)) return;
      bulkAction = {action, project:project?.id ?? null}; renderRestartResume();
      try {
        const result = await mutate(action === 'pause' ? '/pause-all' : action === 'resume' ? '/resume-all' : '/resume-restart', scoped ? {project:project.id} : {});
        const completed=result.counts?.ids,failed=result.counts?.errors;
        if(!Number.isSafeInteger(completed)||completed<0||!Number.isSafeInteger(failed)||failed<0)throw new Error('Action completed, but result counts are unavailable. Inspect current state before retrying.');
        const label=id=>{const name=state.projects.find(item=>item.id===id)?.name;return name?`Project “${name}” (#${id})`:`Project #${id}`;};
        const text=issue=>typeof issue==='string'?issue:issue?.error||issue?.message||JSON.stringify(issue);
        const issues=[...(result.results||[]).flatMap(item=>[...(item.warnings||[]),...(item.errors||[])].map(issue=>`${label(item.project)}: ${text(issue)}`)),...(result.errors||[]).map(issue=>`${label(issue.project)}: ${text(issue)}`)];
        if(result.result_truncated&&action==='restart')toast(`Restart-paused agents ${scope}: ${fmt(completed)} resumed, ${fmt(failed)} error${failed===1?'':'s'}. See the completed-action result below.`,failed>0);
        else toast([`${action==='pause'?'Paused':'Resumed'} ${fmt(completed)} ${action==='restart'?'restart-paused ':''}agents ${scope}.${failed?` ${fmt(failed)} error${failed===1?'':'s'}.`:''}`,...issues,...(result.result_truncated?['See the completed-action result below.']:[])].join('\n'),failed>0);
      } catch (e) { toast(e.message, true); }
      finally { bulkAction = null; renderRestartResume(); }
    }
    for (const [button, action, scoped] of [['pause-all','pause',false],['resume-all','resume',false],['resume-restart','restart',false],['pause-project','pause',true],['resume-project','resume',true],['resume-project-restart','restart',true]]) {
      $(`#${button}`).addEventListener('click', () => runBulkAction(action, scoped));
    }

    $('#launch-harness').addEventListener('change', setLaunchChoices);
    $('#launch-model').addEventListener('change', () => { showCustom($('#launch-model'), $('#launch-custom-row')); setLaunchEfforts(); showModelWarning(); });
    const sharedForm=$('#global-lock-form'), lockDialog=$('#global-lock-dialog');
    const lockSubmit=sharedForm.querySelector('[type=submit]');
    let lockDraft;
    const sameLockScope=(left,right)=>left==='all'||right==='all' ? left===right :
      Array.isArray(left)&&Array.isArray(right)&&left.length===right.length&&[...left].sort().every((id,i)=>id===right[i]);
    const draftScope=()=>sharedForm.elements.all.checked?'all':[...lockDraft.selected].sort();
    function lockProjectChoices(rebuild=true) {
      const draft=lockDraft;
      if (!draft) return;
      const all=sharedForm.elements.all.checked;
      $('#lock-scope').disabled=draft.loading||draft.saving;
      $('#lock-access-note').hidden=!draft.id;
      $('#lock-project-options').hidden=all;
      $('#lock-project-count').hidden=all;
      $('#lock-project-count').textContent=`${draft.selected.size} selected${draft.selected.size>200?' · Maximum 200 projects':''}`;
      $('#more-lock-projects').hidden=all||!state.pages.projects?.has_more;
      if (!all && rebuild) {
        setHTML($('#lock-project-options'),state.projects.map(p=>`<label><input type="checkbox" name="project" value="${esc(p.id)}" ${draft.selected.has(p.id)?'checked':''} ${!draft.id&&p.id===draft.project?'disabled':''}><span>${esc(p.name||p.id)}${p.id===draft.project?' (this project)':''}<span class="meta">${esc(p.path||p.id)}</span></span></label>`).join(''));
      }
      for (const input of $('#lock-definition').querySelectorAll('input')) input.disabled=!!draft.id||draft.saving;
      lockSubmit.disabled=draft.loading||draft.saving||(!all&&(!draft.selected.size||draft.selected.size>200))||
        (draft.id!=null&&sameLockScope(draft.initial,draftScope()));
    }
    function lockFormError(message) {
      $('#lock-form-error').textContent=message;
      $('#lock-form-error').hidden=!message;
    }
    function lockFormTitle(title) {
      $('#global-lock-title').textContent=title;
      lockDialog.querySelector('.dialog-close').setAttribute('aria-label',`Close ${title}`);
    }
    async function openLockForm(id=null) {
      const project=state.selectedProject;
      if (!project) return;
      sharedForm.reset();
      clearContent($('#lock-project-options'));
      lockFormError('');
      const draft=lockDraft={id,project,selected:new Set([project]),initial:null,loading:!!id,saving:false};
      $('#lock-definition').hidden=!!id;
      lockFormTitle(id?'Loading project access…':'Create a cross-project lock');
      lockSubmit.textContent=id?'Save access':'Create lock';
      lockProjectChoices();
      openDialog(lockDialog);
      if (!id) return;
      const current=()=>lockDialog.open&&draft===lockDraft&&project===state.selectedProject;
      try {
        const lock=await record(projectPath(`/global-locks/${id}`,project),undefined,current);
        if (!current()) return;
        if (!lock || typeof lock.name!=='string' || !(lock.projects==='all'||Array.isArray(lock.projects))) throw new Error('Could not read this lock’s project access.');
        draft.name=lock.name;
        sharedForm.elements.all.checked=lock.projects==='all';
        if (Array.isArray(lock.projects)) draft.selected=new Set(lock.projects);
        draft.initial=draftScope();
        draft.loading=false;
        lockFormTitle(`Project access · ${lock.name}`);
        lockProjectChoices();
      } catch(error) { if (current()) { lockFormTitle('Edit project access'); lockFormError(error.message); } }
    }
    $('#new-global-lock').onclick=()=>openLockForm();
    sharedForm.elements.all.onchange=()=>{ lockFormError(''); lockProjectChoices(); };
    $('#lock-project-options').onchange=event=>{
      const input=event.target;
      if (input.checked) lockDraft.selected.add(input.value); else lockDraft.selected.delete(input.value);
      lockFormError('');
      lockProjectChoices(false);
    };
    $('#more-lock-projects').onclick=async()=>{
      const draft=lockDraft;
      try { await loadCollection('projects',true); if(lockDialog.open&&lockDraft===draft) lockProjectChoices(); }
      catch(error) { if(lockDialog.open&&lockDraft===draft) lockFormError(error.message); }
    };
    sharedForm.onsubmit=async event=>{
      event.preventDefault();
      const draft=lockDraft;
      if (!draft||draft.project!==state.selectedProject||lockSubmit.disabled) return;
      const projects=draftScope(), data=new FormData(sharedForm);
      draft.saving=true;
      lockProjectChoices();
      lockFormError('');
      const current=()=>lockDraft===draft&&lockDialog.open&&state.selectedProject===draft.project;
      try {
        if (draft.id) {
          const saved=await mutate('/locks/access',{global:true,name:draft.name,projects,expected_projects:draft.initial},draft.project);
          if (typeof saved.changed!=='boolean'||!sameLockScope(saved.projects,projects)) throw new Error('Access update unconfirmed. Reopen the lock to check its current access.');
        } else {
          const saved=await mutate('/locks',{project:draft.project,global:true,name:data.get('name'),about:data.get('about'),max_ttl:Number(data.get('ttl')),projects},draft.project);
          if(saved.created!==true) throw new Error('Creation unconfirmed. Check the lock list before retrying.');
        }
        if (current()) { lockDialog.close(); toast(draft.id?'Project access saved.':'Shared lock created.'); }
      } catch(error) { if(current()) lockFormError(error.message); }
      finally { draft.saving=false; if(current()) lockProjectChoices(); }
    };

    $('#launch-project-select').addEventListener('change', setLaunchProject);
    const scheduled=$('#scheduled'),timing=$('#launch-timing');
    let scheduleRequest=0,schedulePage,scheduleProject=null,schedulePages=[{offset:0}],scheduleIndex=0;
    function syncTiming(){
      $('#launch-zone').textContent=Intl.DateTimeFormat().resolvedOptions().timeZone;
      for(const [id,key] of [['at','time'],['window','reset']]){
        $('#launch-'+id+'-row').hidden=timing.value!==key;
        $('#launch-'+id).required=timing.value===key;
      }
      $('#launch-form button.primary').textContent=timing.value==='now'?'Launch':'Schedule';
    }
    timing.onchange=syncTiming;
    function syncScheduledControls() {
      $('#scheduled-more').hidden=!schedulePage?.has_more;
      $('#scheduled-newer').hidden=scheduleIndex===0;
    }
    function renderScheduledRows(project,items) {
      const list=$('#scheduled-list');
      list.innerHTML=items.map(r=>`<div class="bulk-item"><b>#${r.id} · ${esc(r.name||r.model)} · ${esc(r.state)}</b>
          <p class="meta">${esc([when(r.due),r.provider,r.model,r.effort,r.window,who(r.launcher),r.assigned?'Agent #'+r.assigned:null,r.reason].filter(Boolean).join(' · '))}</p>
          ${r.state==='queued'?`<button type="button" class="small" data-cancel-launch="${r.id}">Cancel launch #${r.id}</button>`:''}</div>`).join('');
      for(const button of list.querySelectorAll('button'))button.onclick=async()=>{
        const id=button.dataset.cancelLaunch;
        const current=()=>button.isConnected&&project===scheduleProject&&project===$('#launch-project-select').value&&scheduled.open&&$('#launch-dialog').open;
        if(!current()||!confirm('Cancel scheduled launch #'+id+'?'))return;
        button.disabled=true;
        try{
          await api(projectPath('/launches/'+id+'/cancel',project),{method:'POST',body:'{}'});
          if(current())loadScheduled();
        }catch(error){if(current())$('#scheduled-status').textContent=error.message;}
      };
    }
    async function loadScheduled(direction='refresh'){
      const request=++scheduleRequest,project=$('#launch-project-select').value;
      const status=$('#scheduled-status'),list=$('#scheduled-list'),older=$('#scheduled-more'),newer=$('#scheduled-newer');
      if(scheduleProject!==project){
        scheduleProject=project;schedulePage=null;schedulePages=[{offset:0}];scheduleIndex=0;list.replaceChildren();
      }
      if(!scheduled.open||!project){
        schedulePage=null;schedulePages=[{offset:0}];scheduleIndex=0;list.replaceChildren();status.textContent='';syncScheduledControls();return;
      }
      if((direction==='older'&&!schedulePage?.has_more)||(direction==='newer'&&scheduleIndex===0))return;
      const currentPage=schedulePages[scheduleIndex];
      const target=direction==='older'
        ? {before:schedulePage.next_before,through:schedulePage.through,revision:schedulePage.revision,offset:currentPage.offset+schedulePage.items.length}
        : direction==='newer' ? schedulePages[scheduleIndex-1] : {offset:0};
      status.textContent=direction==='refresh'?'Loading launches…':`Loading ${direction} launches…`;
      older.disabled=newer.disabled=true;
      try{
        const result=await api(projectPath(query('/launches',{limit:10,...(target.before==null?{}:{before:target.before,through:target.through,revision:target.revision})}),project));
        if(request!==scheduleRequest||project!==$('#launch-project-select').value||!scheduled.open)return;
        if(direction==='older'){
          schedulePages=schedulePages.slice(0,scheduleIndex+1);schedulePages.push(target);scheduleIndex++;
        }else if(direction==='newer')scheduleIndex--;
        else{schedulePages=[target];scheduleIndex=0;}
        schedulePage=result;syncScheduledControls();
        status.textContent=result.items.length?`Showing ${target.offset+1}–${target.offset+result.items.length} of ${result.total}`:'No scheduled launches.';
        renderScheduledRows(project,result.items);
      }catch(error){
        if(request===scheduleRequest&&project===$('#launch-project-select').value&&scheduled.open){
          if(error.status===409&&direction!=='refresh'){
            status.textContent='Scheduled launches changed. Reloading newest…';
            void loadScheduled();
          }else{
            status.textContent=`Could not load ${direction==='refresh'?'':direction+' '}launches. ${error.message}`;
            syncScheduledControls();
          }
        }
      }finally{if(request===scheduleRequest){older.disabled=false;newer.disabled=false;}}
    }
    scheduled.ontoggle=()=>loadScheduled();
    $('#scheduled-refresh').onclick=()=>loadScheduled();
    $('#scheduled-more').onclick=()=>loadScheduled('older');
    $('#scheduled-newer').onclick=()=>loadScheduled('newer');
    async function setLaunchProject() {
      syncTiming();loadScheduled();
      syncLaunchHold();
      const project=$('#launch-project-select').value;
      if(launchPermissions.project!==project) {
        if(lockGrantCount(launchPermissions)||launchPermissions.groups.some(group=>Object.keys(group.actions).length||group.targets))toast('Delegated controls cleared for the new project.');
        launchPermissions.project=project;Object.assign(launchPermissions,permissionSelection());launchPermissions.generation++;clearContent($('#launch-permission-rules'));
      }
      renderLaunchPermissions();
      let p = state.projects.find(x => x.id === $('#launch-project-select').value);
      $('#launch-project').textContent = p ? `Agents will work in ${p.path}` : 'Select a project';
      const request = ++state.launchRequest;
      const button = $('#launch-form button.primary');
      button.disabled = true;
      state.launchSettings = null;
      try {
        if (!p) throw new Error('Select a project');
        if (p.truncated) {
          const full = await record(`/projects/${p.id}`);
          if (request !== state.launchRequest) return;
          Object.assign(p, full); delete p.truncated;
          $('#launch-project').textContent = `Agents will work in ${p.path}`;
        }
        const settings = await record(`/settings?project=${p.id}`);
        if (request !== state.launchRequest) return;
        state.launchSettings = settings;
        setLaunchHarnesses(); button.disabled = !$('#launch-harness').value;
        if (button.disabled) toast('No harnesses are enabled in this project’s config.', true);
      } catch (error) { if (request === state.launchRequest) toast(error.message, true); }
    }
    $('#project-select').addEventListener('change', async event => {
      if (!discardSettings()) { event.target.value = state.selectedProject ?? ''; return; }
      if (compactNavigation.matches) applySidebar(true);
      clearEntryHash(); state.editor = null;
      filterContextRevision++; setSelectedProject(event.target.value);
      messageSearch.sequence++;messageSearch.page=null;messageSearch.history=[];messageSearch.pending=false;
      if($('#message-search-dialog').open)$('#message-search-dialog').close();
      clearContent($('#message-search-results'));$('#message-search-status').textContent='Search complete stored history. Previews do not mark messages read.';
      state.threadListFilter={};state.threadFilterError=null;threadMemberPage=null;
      for(const selector of ['#thread-search','#thread-search-id','#thread-member-filter','#thread-filter-member-search'])$(selector).value='';
      $('#thread-member-match').value='all';renderThreadMemberPicker();
      state.projectActions = null;
      state.overviewRevision = null; state.settingsRevision = null;
      state.project = state.projects.find(p => p.id === state.selectedProject);
      clearTimeout(agentSearchTimer); agentSearchTimer = null;
      resetThread(); const navigation=$('#settings-jump'); navigation.remove(); $('#settings-form').replaceChildren(navigation); render(); await refresh();
    });
    $('#remove-project').addEventListener('click', async () => {
      const p = state.project;
      if (!p || pendingProjectRemovals.has(p.id)) return;
      if (!discardSettings()) return;
      if (!confirm(`Remove project “${p.name}” from acom? Its acom data moves to recoverable trash. Files in the project folder stay in place.`)) return;
      pendingProjectRemovals.add(p.id); renderProject();
      try {
        await api(`/projects/${p.id}/remove`, { method: 'POST', body: '{}' });
        if (state.selectedProject === p.id) {
          location.replace('/'); return;
        }
        await refresh();
      } catch (error) { toast(error.message, true); }
      finally { pendingProjectRemovals.delete(p.id); renderProject(); }
    });
    $('#settings-form').addEventListener('change', async event => {
      if (event.target.id === 'config-select') {
        if (state.saving) { event.target.value = state.editor.config ?? 'custom'; return; }
        if (!discardSettings()) { state.configLoading = null; event.target.value = state.editor.config ?? 'custom'; setSettingsControls(); return; }
        const config = event.target.value === 'custom' ? null : event.target.value;
        const project = state.selectedProject, select = event.target;
        const selection = state.configLoading = {project, config};
        const current = () => state.configLoading === selection && project === state.selectedProject && $('#config-select') === select && select.value === (config ?? 'custom').toString();
        setSettingsControls();
        try {
          const s = config == null && state.project?.config == null ? state.settings : await configSettings(config ?? 'default', current);
          if (!current()) return;
          state.configLoading = null;
          state.editor = { project: state.project?.id ?? null, config, settings: structuredClone(s), dirty: false, pending: !!state.project && config !== state.project.config };
          renderSettings();
        } catch (error) {
          if (current()) { select.value = state.editor.config ?? 'custom'; toast(error.message, true); }
        } finally {
          if (state.configLoading === selection) { state.configLoading = null; setSettingsControls(); }
        }
        return;
      }
      if (state.saving || state.configLoading) return;
      const retry = event.target.closest('[data-retry-rule]');
      if (retry) { syncRetryChoices(retry, event.target.name === 'retry_harness'); updateSettingsDirty(); return; }
      const root = event.target.closest('[data-harness]');
      if (root) {
        if (['allowed_model', 'allowed_effort'].includes(event.target.name)) syncHarnessChoices(root);
        if (event.target.name === 'model') { showCustom(event.target, $('[data-custom-default]', root)); syncDefaultEfforts(root); }
      }
      updateSettingsDirty();
    });
    $('#settings-form').addEventListener('input', event => {
      if (state.saving || state.configLoading) return;
      const retry = event.target.closest('[data-retry-rule]');
      if (retry && ['retry_custom_source', 'retry_custom_model'].includes(event.target.name)) syncRetryChoices(retry);
      if (event.target.id !== 'config-select') updateSettingsDirty();
    });
    $('#agent-config').addEventListener('input',event=>updateAgentConfigActions(event.currentTarget));
    $('#agent-config').addEventListener('change',event=>{
      const root=event.currentTarget;
      if (event.target.name==='agent_continue') syncAgentContinuation();
      if (event.target.name==='agent_model' || event.target.name==='agent_custom_model') {
        const model=$('[name=agent_model]',root);
        showCustom(model,$('[data-agent-custom-model]',root));
        const effort=$('[name=agent_effort]',root), values=agentEfforts(root,agentConfigDraft(root).model);
        setHTML(effort,options(values,values.includes(effort.value)?effort.value:'medium'));
      }
      updateAgentConfigActions(root);
    });
    function discardSettings() { return !state.editor?.dirty || confirm('Discard unsaved settings?'); }
    function setLaunchChoices() {
      const name = $('#launch-harness').value;
      const h = state.launchSettings?.harnesses?.[name];
      $('#launch-model').innerHTML = modelOptions(name, [...new Set([...(state.catalog[name] || []).map(x => x.id), ...(h?.models || [])])], h?.model);
      setLaunchEfforts(true);
      showCustom($('#launch-model'), $('#launch-custom-row'));
      showModelWarning();
    }
    function showModelWarning() {
      const model=$('#launch-model').value;
      const rejected=state.agents.find(a=>a.harness===$('#launch-harness').value && a.model===model && (a.model_unavailable || /not supported|not available|model.*not found/i.test(a.problem_preview ?? a.problem ?? '')));
      $('#launch-model-warning').hidden=!rejected;
      $('#launch-model-warning').textContent=rejected ? `A previous launch rejected ${model}: ${rejected.problem_preview ?? rejected.problem ?? 'Details unavailable'}. Check the harness version and account access, or choose another model explicitly.` : '';
    }
    function setLaunchEfforts(useDefault = false) {
      const name = $('#launch-harness').value;
      const h = state.launchSettings?.harnesses?.[name];
      const efforts = providerEfforts(name, $('#launch-model').value);
      const selected = useDefault ? h?.effort : $('#launch-effort').value;
      $('#launch-effort').innerHTML = options(efforts, efforts.includes(selected) ? selected : efforts.includes(h?.effort) ? h.effort : efforts.includes('medium') ? 'medium' : efforts[0]);
    }
    function setLaunchHarnesses() {
      $('#launch-harness').innerHTML = Object.entries(state.launchSettings?.harnesses || {}).filter(([,h]) => h.enabled).map(([name]) => `<option>${esc(name)}</option>`).join('');
      setLaunchChoices();
    }

    $('#launch-form').addEventListener('submit', async event => {
      event.preventDefault();
      const form = event.currentTarget;
      const button = event.submitter;
      // Unnamed permission inputs are deliberately absent from FormData. Keep the
      // draft even if a later edit is incomplete and cannot yet be submitted.
      const submission = dialogSubmission(form,()=>[
        launchPermissions.groups, launchPermissions.advanced.rows,
        ...lockGrantActions.map(action=>{
          const grant=launchPermissions.lockGrants[action];
          return [grant.all,[...grant.names]];
        })
      ]);
      const data = Object.fromEntries(new FormData(form));
      if (button) button.disabled = true;
      try {
        if (data.model === '__custom__') {
          data.model = customModel(data.custom_model);
        }
        delete data.custom_model;
        if(timing.value==='time')data.not_before=Math.floor(new Date($('#launch-at').value).getTime()/1000);
        if(timing.value==='reset')data.at_reset=$('#launch-window').value.trim();
        if (!data.launch_guidance.trim()) delete data.launch_guidance;
        const grants=permissionValue(launchPermissions);if(grants.length)data.grants=grants;
        let result;
        try { result = await mutate('/agents', data); }
        catch (error) {
          if (data.not_before||data.at_reset||!submission.current() || !/confirm|hard limit/i.test(error.message) || !confirm(`${error.message}\n\nLaunch anyway?`)) throw error;
          result = await mutate('/agents', {...data, force: true});
        }
        if (submission.current()) { $('#launch-dialog').close(); form.reset();syncTiming();scheduled.open=false; Object.assign(launchPermissions,permissionSelection());launchPermissions.generation++;clearContent($('#launch-permission-rules'));renderLaunchPermissions();$('#launch-permissions').open=false;setLaunchChoices(); }
        toast(result.schedule?'Launch #'+result.schedule+' queued. Review it in Launch → Scheduled launches.':result.result_truncated ? 'Agent launched. See the completed-action result below.' : ['Agent launched', ...(result.warnings || [])].join('\n'));
      } catch (error) { toast(error.message, true); }
      finally { if (button && submission.latest()) button.disabled = false; }
    });

    $('#thread-form').addEventListener('submit', async event => {
      event.preventDefault();
      const form = event.currentTarget;
      const button = event.submitter;
      const submission = dialogSubmission(form), project = state.selectedProject;
      const data = new FormData(form);
      if (button) button.disabled = true;
      try {
        const membership = $('#thread-mode').value === 'live' ? {watch:[...data.getAll('watch_state'), ...splitList(data.get('watch_groups') || '').map(group => `group:${group}`)]} : {members:[...data.getAll('member'),...splitList(data.get('members') || '')]};
        if (membership.watch && !membership.watch.length) throw new Error('Choose at least one state or group for live filters.');
        const access = data.get('access');
        const result = await mutate('/threads', { project, title: data.get('title'), ...membership, include_user: data.has('include_user'), private:access === 'private', joinable:access === 'open' });
        if (!submission.current() || project !== state.selectedProject) return;
        const id=result.id ?? result.thread_id;
        if (!Number.isSafeInteger(id) || id < 1) throw new Error('Thread creation unconfirmed. The action may have completed. Inspect the thread list before retrying.');
        $('#thread-dialog').close(); form.reset(); syncThreadAccess();
        if(!data.has('include_user')) {state.threadFilter='all';storeValue('thread-filter','all');renderThreads();}
        await openThreadReference(id,{focusPane:true});
      } catch (error) { toast(error.message, true); }
      finally { if (button && submission.latest()) button.disabled = false; }
    });

    function syncThreadMode() {
      const live = $('#thread-mode').value === 'live';
      for (const [id, disabled] of [['thread-fixed-members',live],['thread-live-filters',!live]]) {
        const root = document.getElementById(id);
        root.hidden = disabled;
        root.querySelectorAll('input, button').forEach(el => el.disabled = disabled);
      }
    }
    function syncThreadAccess() {
      const access = $('#thread-access').value, restricted = access !== 'open';
      $('#thread-mode option[value=live]').disabled = restricted;
      if (restricted) $('#thread-mode').value = 'fixed';
      $('#thread-mode-help').hidden = !restricted;
      setText($('#thread-access-help'), access === 'private' ? 'Only member agents can read it; you always have access. Only you or the thread owner can add members directly.' : access === 'invite' ? 'Anyone can read it. Only you or the thread owner can add members directly.' : 'Anyone can read this thread and join it.');
      syncThreadMode();
    }
    $('#thread-access').addEventListener('change', syncThreadAccess);
    $('#thread-mode').addEventListener('change', syncThreadMode);

    $('#folder-hidden').addEventListener('change',()=>browseFolder(state.folder?.path));
    $('#folder-form').addEventListener('submit', async event=> {
      event.preventDefault(); const form=event.currentTarget, button=event.submitter;
      if (!state.folder) return;
      const submission = dialogSubmission(form), parent = state.folder.path, request = state.folderRequest;
      if (button) button.disabled=true;
      try {
        const result=await api('/folders',{method:'POST',body:JSON.stringify({parent,name:new FormData(form).get('name')})});
        if (submission.current() && request === state.folderRequest && parent === state.folder?.path) {
          $('[name=name]',form).value=''; await browseFolder(result.path);
        }
      } catch(error) { if (submission.current() && request === state.folderRequest && parent === state.folder?.path) $('#folder-error').textContent=error.message; }
      finally {if(button && submission.latest()) button.disabled=false;}
    });
    $('#members-form').addEventListener('submit',async event=> {
      event.preventDefault(); const form = event.currentTarget, button = event.submitter, submission = dialogSubmission(form);
      const members=new FormData(form).getAll('member'), thread = Number(form.dataset.memberThread), project = form.dataset.memberProject;
      if (thread !== state.selectedThread || project !== state.selectedProject) return;
      if(!members.length) {toast('Choose at least one member.',true);return;}
      if (button) button.disabled = true;
      try {await mutate(`/threads/${thread}/members`,{members},project); if (submission.current() && thread === state.selectedThread && project === state.selectedProject) $('#members-dialog').close();} catch(error) {if (submission.current()) toast(error.message,true);}
      finally {if(button && submission.latest()) button.disabled=false;}
    });
    $('#remove-members-form').addEventListener('submit',async event=> {
      event.preventDefault(); const form = event.currentTarget, button = event.submitter, submission = dialogSubmission(form);
      const members=new FormData(form).getAll('member'), thread = Number(form.dataset.memberThread), project = form.dataset.memberProject;
      if (thread !== state.selectedThread || project !== state.selectedProject) return;
      if (!members.length) {toast('Choose at least one member.',true);return;}
      if (button) button.disabled = true;
      try {await mutate(`/threads/${thread}/members/remove`,{members},project); if (submission.current() && thread === state.selectedThread && project === state.selectedProject) $('#remove-members-dialog').close();} catch(error) {if (submission.current()) toast(error.message,true);}
      finally {if(button && submission.latest()) button.disabled=false;}
    });
    const threadAccessMode = t => t.private ? 'private' : t.joinable === false ? 'public-no-join' : 'public-open';
    function renderAccessChoice() {
      const form=$('#thread-access-form'), access=form.elements.access.value;
      const publish=form.dataset.originalAccess==='private' && access!=='private';
      const help = {
        private:'Only members and the project user can read this thread.',
        'public-no-join':'Project agents can read. The owner or user adds members.',
        'public-open':'Project agents can read and join.',
      };
      setText($('#thread-access-note'), publish ? 'All project agents will be able to read the entire conversation, including existing messages.' : help[access]);
      const save=$('button.primary',form);
      setText(save,publish?'Make public':'Save access');
      save.disabled=access===form.dataset.originalAccess;
    }
    $('#thread-access-form').elements.access.addEventListener('change',renderAccessChoice);
    $('#thread-access-form').addEventListener('submit',async event=>{
      event.preventDefault();
      if(!$('#thread-access-dialog').open || !state.thread)return;
      const form=event.currentTarget, {id,project}=state.thread, access=form.elements.access.value;
      const submission=dialogSubmission(form), button=$('button.primary',form);
      button.disabled=true;
      try {await mutate(`/threads/${id}/access`,{access,if_access:form.dataset.originalAccess},project);if(submission.current())$('#thread-access-dialog').close();}
      catch(error){
        if(submission.current()) {
          toast(error.message,true);
          if(error.status===409){$('#thread-access-dialog').close();await refresh();}
        }
      }
      finally{if(submission.current())renderAccessChoice();}
    });
    $('#thread-owner-form').addEventListener('submit',async event=> {
      event.preventDefault(); const form = event.currentTarget, button = event.submitter, submission = dialogSubmission(form);
      const owner = Number(new FormData(form).get('owner')), thread = Number(form.dataset.ownerThread), project = form.dataset.ownerProject;
      if (thread !== state.selectedThread || project !== state.selectedProject) return;
      if (!Number.isSafeInteger(owner) || owner < 1) {toast('Enter a positive agent ID.',true);return;}
      if (button) button.disabled = true;
      try {await mutate(`/threads/${thread}/owner`,{owner},project); if (submission.current() && thread === state.selectedThread && project === state.selectedProject) {$('#thread-owner-dialog').close();form.reset();}} catch(error) {if (submission.current()) toast(error.message,true);}
      finally {if(button && submission.latest()) button.disabled=false;}
    });

    $('#project-form').addEventListener('submit', async event => {
      event.preventDefault();
      const form = event.currentTarget;
      const button = event.submitter;
      const submission = dialogSubmission(form), project = state.selectedProject;
      if (button) button.disabled = true;
      try {
        if (!discardSettings()) return;
        const result = await api('/projects', { method: 'POST', body: JSON.stringify({ path: new FormData(form).get('path') }) });
        if (submission.current() && project === state.selectedProject) {
          if (installationRoute) { location.assign('/?project=' + encodeURIComponent(result.id)); return; }
          filterContextRevision++; setSelectedProject(result.id); state.overviewRevision = null; state.editor = null; resetThread();
        }
        await refresh();
        if (submission.current()) { $('#project-dialog').close(); form.reset(); }
      } catch (error) { toast(error.message, true); }
      finally { if (button && submission.latest()) button.disabled = false; }
    });
