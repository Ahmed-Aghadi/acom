    // Thread senders need not be in either loaded roster. Keep only the fields
    // needed for the current action, not the task or the full detail record.
    let detailStart = null;
    function setAgentStart(agent) {
      const action = agent && agentStartAction(agent);
      detailStart = action ? {
        id:agent.id, project:agent.project, name:agent.name, stopping:agent.stopping,
        action, replacement:!!agent.replacement_start, reason:agent.pause_reason,
      } : null;
      renderAgentStart();
    }
    function renderAgentStart() {
      const panel = $('#agent-start'), button = $('button',panel), agent = detailStart;
      const unavailable = !agent || agent.id !== selectedAgent || agent.project !== state.selectedProject || !$('#agent-dialog').open;
      const pending = !unavailable && agentTransitions.has(localKey(agent.id));
      const held = state.startupHold?.project_held;
      const blocked = !!(agent?.stopping || held);
      if (document.activeElement === button && (unavailable || (blocked && !pending))) {
        $('#agent-overview-title').focus({preventScroll:true});
      }
      if (unavailable) {
        panel.hidden = true;
        button.removeAttribute('aria-disabled');
        button.disabled = true;
        delete button.dataset.id;
        delete button.dataset.action;
        clearContent($('#agent-start-note'));
        return;
      }
      panel.hidden = false;
      const reopen = agent.action === 'reopen', retry = agent.action === 'retry';
      button.dataset.id = agent.id;
      button.dataset.action = reopen ? 'reopen' : 'resume';
      button.disabled = blocked && !pending;
      if (pending !== button.hasAttribute('aria-disabled')) {
        if (pending) button.setAttribute('aria-disabled','true');
        else button.removeAttribute('aria-disabled');
      }
      setText(button, retry ? 'Retry same model' : (reopen ? 'Reopen ' : 'Resume ') + (agent.replacement ? 'replacement' : 'agent'));
      setText($('#agent-start-note'), pending ? 'Updating agent…'
        : agent.stopping ? 'Waiting for this agent’s processes to stop.'
        : held ? 'Allow starts in this project first.'
        : agent.replacement ? 'Replacement startup is waiting for you to continue.'
        : reopen ? 'Messages wait until you reopen this agent.'
        : retry ? 'Retrying starts a new turn with the same model.'
        : agent.reason === 'restart' ? 'A server shutdown or restart interrupted this turn. Resume to continue.'
        : agent.reason === 'limit' ? 'This agent reached a limit. Resuming depends on available capacity.'
        : 'Messages wait until you resume this agent.');
    }

    async function showAgentDetails(id,issue=null) {
      selectedAgent = id; agentRequest++; $('#view-agent-launches').hidden=true;
      setAgentStart(null);
      agentThreads=null;$('#agent-threads').open=false;clearContent($('#agent-threads-items'));$('#agent-threads-count').textContent='';$('#agent-threads-more').hidden=true;$('#agent-threads-error').hidden=true;
      resetAgentLog();
      resetBackups();
      $('#agent-backups').open=false;
      backupTarget=issue?.session && issue.code.startsWith('native.') ? issue : null;
      agentLifecycle = null; $('#agent-lifecycle').open=false; clearContent($('#agent-lifecycle-items')); $('#agent-lifecycle-error').hidden=true; $('#lifecycle-older').hidden=true;
      agentDiagnostics=null; $('#agent-diagnostics').open=false; clearContent($('#agent-diagnostics-items')); $('#agent-diagnostics-error').hidden=true; $('#diagnostics-older').hidden=true;
      agentSubscriptions=null; $('#agent-subscriptions').open=false; clearContent($('#agent-subscription-items')); $('#agent-subscriptions-error').hidden=true; $('#subscriptions-more').hidden=true;
      $('#agent-permissions').open=false;clearContent($('#permission-rules'));$('#permission-status').textContent='';
      $('#agent-subscription-count').textContent=''; clearContent($('#agent-coordination-warning')); $('#agent-coordination-warning').hidden=true;
      $('#agent-title').textContent = `Agent #${id}`;$('#agent-identity').textContent='';
      document.querySelectorAll('[data-agent-fields]').forEach(root=>clearContent(root)); $('#agent-config').replaceChildren();
      $('#agent-task-empty').hidden=true;$('.agent-time-card').hidden=true;
      $('#agent-detail-status').textContent = 'Loading…';
      agentTabs.select(backupTarget?'configuration':'overview',{notify:false});
      openDialog($('#agent-dialog'));
      if(backupTarget) {
        $('#agent-backups').open=true;
        $('#agent-backups > summary').focus();
        $('#agent-backups').scrollIntoView({block:'start'});
      }
      await refreshAgentDetails();
    }
    function refreshAgentDetails() {
      const id = selectedAgent, request = agentRequest;
      if (id == null || !$('#agent-dialog').open) return;
      if (agentLoading?.request === request) {
        const flight = agentLoading;
        flight.next ??= flight.done.then(() => {
          if (request === agentRequest) return refreshAgentDetails();
        });
        return flight.next;
      }
      const flight = {request};
      agentLoading = flight;
      flight.done = readAgentDetails(id, request, state.selectedProject).finally(() => {
        if (agentLoading === flight) agentLoading = null;
      });
      return flight.done;
    }
    async function readAgentDetails(id, request, project) {
      // A detail read that overlaps a save may contain the old requested configuration.
      const configEpoch=$('#agent-config')._configWriteEpoch;
      try {
        const current = () => request === agentRequest && id === selectedAgent && $('#agent-dialog').open;
        const [a] = await Promise.all([record(projectPath(`/agents/${id}`,project), undefined, current), !$('#agent-section-activity').hidden ? loadAgentLog(id, request) : null]);
        if (request !== agentRequest || id !== selectedAgent || !$('#agent-dialog').open) return;
        rememberWaiting(a);
        for (const summary of [state.agents.find(item => item.id === id), state.agentBrowser.find(item => item.id === id)]) if (summary?.truncated && a.project === state.selectedProject) {
          Object.assign(summary, {initial_start:null,initial_start_pending:false}, a, {replacement_pending:!!a.replacement_request, replacement_start_pending:!!a.replacement_start,
            task_preview:a.task?.slice(0,400), problem_preview:a.problem?.slice(0,400), has_problem:!!a.problem,
            model_unavailable:modelUnavailable(a)});
          delete summary.truncated; renderAgents();
        }
        setText($('#agent-title'), `${a.name || 'Agent'} · #${a.id}`);
        $('#agent-dialog').dataset.agentState=a.state;
        setText($('#agent-identity'),[agentStateLabel(a),a.harness,a.running_configuration?.model||a.model].filter(Boolean).join(' · '));
        setAgentStart(a);
        const display = (key, value) => {
          if(key==='activity_command'&&value)return `acom log ${a.id} ${projectCommandArgs(project)}`;
          return key === 'paused_by' ? pauseActor(value) : key === 'pause_reason' && manualPause(a) ? 'manual' : key === 'launched_by' ? who(value) : key.endsWith('_at') ? when(value) : value ?? '—';
        };
        const fieldOrder=['task','state','status','status_text','group','harness','problem','subscription_start_error','failure_kind','pause_reason','paused_by','launched_by','launched_at','paused_at','ended_at','wake_queued_at','wake_reason','last_output_at','turns','context','context_tokens','context_updated_at','model','effort','limits','id','name','project','project_name','project_path','session','session_id','pid','conversation_history','activity_command'];
        const fields = Object.entries(a).filter(([k,v]) => fieldOrder.includes(k) && (!['problem','subscription_start_error','failure_kind','pause_reason','paused_by','paused_at','ended_at','wake_queued_at','wake_reason'].includes(k) || v!=null&&v!=='') && !Array.isArray(v) && (v == null || typeof v !== 'object')).sort(([a],[b])=>fieldOrder.indexOf(a)-fieldOrder.indexOf(b)).map(([key,value]) => ({key,label:['model','effort'].includes(key) ? `next-turn ${key}` : key.replaceAll('_',' '),content:esc(display(key, value))}));
        const launcher = fields.find(field=>field.key==='launched_by');
        if (launcher && a.launched_by>0) {
          if (a.predecessor===a.launched_by) launcher.label='Replaces';
          launcher.content = `<button type="button" class="small" data-action="details" data-id="${esc(a.launched_by)}">Agent #${esc(a.launched_by)}</button>`;
        }
        $('#view-agent-launches').hidden = !(a.launch_count>0);
        if (a.launch_count>0) setText($('#view-agent-launches'),`View launches (${fmt(a.launch_count)})`);
        fields.push({key:'token_usage',label:'Token usage',content:tokenUsageState(a)}, {key:'total_tokens',label:'Total tokens',content:tokenTotal(a)}, ...[['fresh_in','Fresh input'],['cache_write','Cache writes'],['cache_read','Cache reads'],['output','Output']].map(([key,label]) => ({key,label,content:tokenField(a,key,label)})));
        if (a.waiting) fields.push({key:'waiting',label:'waiting',content:waitingDescription(a)});
        const subscriptions = a.subscriptions || {active:0,pending:0};
        if(Array.isArray(a.threads))setText($('#agent-threads-count'),`(${fmt(a.threads.length)})`);
        setText($('#agent-subscription-count'), `(${fmt(subscriptions.active)} active · ${fmt(subscriptions.pending)} pending events)`);
        const warning = $('#agent-coordination-warning'); warning.hidden = !a.diagnostics?.suspected_loop;
        if (!warning.hidden) setHTML(warning, `<strong>Suspected coordination loop reported</strong><div class="meta">Advisory only; no automatic intervention.</div>${(a.diagnostics.items || []).map(item=>`<div class="meta">#${esc(item.id)} · ${esc(when(item.at))} · ${esc(item.details?.summary || 'Inspect coordination history for the observed pattern.')}</div>`).join('')}`);
        if (a.stopping) fields.push({key:'stopping',label:'stop cleanup',content:'Stopping processes. Locks are released only after cleanup finishes.'});
        fields.push({key:'running_configuration',label:'current turn',content:a.running_configuration ? `${esc(a.harness)} / ${esc(a.running_configuration.model)} / effort ${esc(a.running_configuration.effort)}` : '— (no running turn)'});
        fields.push({key:'locks',label:'locks held',content:a.locks?.map(esc).join(', ') || '—'}, {key:'lost_locks',label:'locks lost',content:a.lost_locks?.map(x => `${esc(when(x.at))} · ${esc(x.text)}`).join('<br>') || '—'});
        const retryStatus = a.retry?.blocked ? `${a.retry.handled ? 'Stopped' : 'Waiting'}: ${esc(a.retry.blocked)}` : a.retry?.replacement ? '' : a.retry?.handled ? 'Retry attempt handled' : 'Pending; requires a configured rule and available limits';
        const retryEffort = a.retry?.effort ? a.retry.effort === a.effort ? ` · effort ${esc(a.retry.effort)}` : ` · failed effort ${esc(a.retry.effort)}; requested effort ${esc(a.effort)}` : '';
        const eligible = a.retry && !a.retry.handled && a.retry.eligible_at ? `<br>Earliest retry: ${esc(when(a.retry.eligible_at))}` : '';
        if (a.delegated_crash_retries) fields.push({key:'delegated-retries',label:'delegated recovery',content:`${esc(a.delegated_crash_retries.used)} / ${esc(a.delegated_crash_retries.limit)} attempts used in this incident`});
        if (a.retry) fields.push({key:'retry',label:'crash recovery',content:`${esc(a.retry.source)} · Same-model retries: ${esc(a.retry.same_model_attempts ?? 0)}${retryEffort}${retryStatus ? `<br>${retryStatus}` : ''}${eligible}`});
        const replacement = a.replacement ?? a.retry?.replacement;
        if (replacement) fields.push({key:'replacement',label:'replacement',content:`<button type="button" class="small" data-action="details" data-id="${esc(replacement)}">Replacement agent #${esc(replacement)}</button>`});
        if (a.replacement_request) fields.push({key:'replacement_request',label:'pending replacement',content:`${esc(a.replacement_request.harness)} / ${esc(a.replacement_request.model)}<br>${a.replacement_request.blocked ? `Waiting: ${esc(a.replacement_request.blocked)}` : 'A new provider session after the current turn exits'}`});
        if (a.initial_start) fields.push({key:'initial_start',label:'first launch',content:replacementSummary(a)});
        if (a.replacement_start) fields.push({key:'replacement_start',label:'replacement waiting',content:replacementSummary(a)});
        if (a.continuation) fields.push({key:'continuation',label:'pending continuation',content:`${esc(a.continuation.text)}<br>${a.continuation.blocked ? `Waiting: ${esc(a.continuation.blocked)}` : 'One turn after the current turn succeeds'}`});
        updateAgentDetails(fields);
        updateWaitTimers();
        const permissions=permissionEntry(id,project);permissions.readOnly=a.state==='replaced';
        if ($('#agent-permissions').open) permissionControls();
        syncHistoryPanels();
        if (a.state === 'replaced') $('#agent-config').replaceChildren();
        else if (!$('#agent-config').hasChildNodes()) renderAgentConfig(a);
        const configRoot = $('#agent-config'), blocked = !!a.replacement_request;
        configRoot.dataset.firstStart = String(!!a.replacement_start);
        setText($('#agent-config-title'), blocked ? 'Source configuration (locked)' : a.replacement_start ? 'First-session configuration' : 'Next-turn configuration');
        setText($('#agent-config-explainer'), blocked ? 'Source configuration is read-only while a replacement is queued. Pause or Close before ownership transfers cancels the request. Your unsaved configuration draft is kept here.' : a.replacement_start ? 'This replacement has not started its first provider session. Saved model and effort are checked when startup is attempted. Saving alone does not start or resume it; paused or closed startup stays suspended. Continuation is unavailable before the first session.' : 'The current turn is not interrupted. Saving model or effort alone does not start a turn. This keeps the same provider and native session. A different provider requires a new agent supplied with this agent’s history.');
        setText($('#save-agent-config'), a.replacement_start ? 'Apply to first session' : 'Apply to next turn');
        if (blocked && configRoot.dataset.configurationBlocked !== 'true') configRoot._replacementDisabled = new Map([...configRoot.querySelectorAll('input,select,textarea,button')].map(control => [control, control.disabled]));
        else if (!blocked && configRoot._replacementDisabled) {
          for (const [control, disabled] of configRoot._replacementDisabled) control.disabled = disabled;
          configRoot._replacementDisabled = null;
        }
        configRoot.dataset.configurationBlocked = String(blocked);
        configRoot.dataset.continuationAllowed = String(a.state === 'working' && !a.done_req && !a.replacement_start && !blocked);
        syncAgentContinuation();
        for (const id of ['agent-continuation-toggle','agent-continuation-copy']) if ($(`#${id}`)) $(`#${id}`).hidden = blocked || !!a.replacement_start;
        if (blocked || a.replacement_start) {
          $('[data-agent-continuation]', configRoot)?.setAttribute('hidden','');
          if ($('[name=agent_continue]', configRoot)) $('[name=agent_continue]', configRoot).disabled = true;
        }
        if (blocked) configRoot.querySelectorAll('input,select,textarea,button').forEach(control => control.disabled = true);
        if ($('#save-agent-config')) {
          if (configEpoch===configRoot._configWriteEpoch && configRoot.dataset.saving!=='true') receiveAgentConfig(configRoot, a.model, a.effort);
          updateAgentConfigActions(configRoot);
        }
        setText($('#agent-detail-status'), 'Live updates');
        $('#agent-detail-status').title=`Last refreshed ${new Date().toLocaleTimeString()}`;
        await Promise.all([agentPanelOpen('lifecycle') ? loadAgentLifecycle(id, request) : null, agentPanelOpen('diagnostics') ? loadAgentDiagnostics(id, request) : null, agentPanelOpen('subscriptions') ? loadAgentSubscriptions(id, request) : null, agentPanelOpen('permissions') ? loadPermissions(id,request) : null,agentPanelOpen('threads')?loadAgentThreads():null]);
      } catch (error) {
        if (request === agentRequest && $('#agent-dialog').open) {
          setAgentStart(null);
          setText($('#agent-detail-status'), `Updates unavailable: ${error.message}. Retrying automatically.`);
        }
      }
    }

    const agentPanelOpen = id => { const node=$(`#agent-${id}`);return node.open&&!node.closest('[role=tabpanel]').hidden; };
    let logLoading = null;
    async function loadAgentLifecycle(id, request, older = false) {
      return loadAgentHistory(id, request, older, false);
    }
    async function loadAgentDiagnostics(id, request, older = false) {
      return loadAgentHistory(id, request, older, true);
    }
    async function loadAgentHistory(id, request, older, diagnostics) {
      const project=state.selectedProject;
      const key = diagnostics ? 'diagnostics' : 'lifecycle', kind = diagnostics ? 'coordination.suspected-loop' : 'agent.state';
      const current = () => id === selectedAgent && request === agentRequest && $('#agent-dialog').open && agentPanelOpen(key);
      if (!current() || (diagnostics ? diagnosticsLoading : lifecycleLoading)?.request === request) return;
      const flight = {id,request}; if (diagnostics) diagnosticsLoading=flight; else lifecycleLoading=flight;
      $(`#${key}-older`).disabled = true;
      try {
        const cached = diagnostics ? agentDiagnostics : agentLifecycle, previous = cached?.id === id ? cached : null;
        const cursor = previous?.events.length ? older ? {before:previous.events.at(-1).id} : {after:previous.events[0].id} : {};
        let page = await api(query('/history',{agent:id,kind,limit:30,max_bytes:pageBytes,...cursor}),{project});
        if (!current()) return;
        let replace = !previous?.events.length;
        // A burst beyond one page restarts at the latest window; never leave a hidden gap.
        if (!older && cursor.after && page.has_more) {page=await api(query('/history',{agent:id,kind,limit:30,max_bytes:pageBytes}),{project});replace=true;}
        if (!current()) return;
        let events = [...new Map([...(replace ? [] : previous.events),...page.events].map(event=>[event.id,event])).values()].sort((a,b)=>b.id-a.id);
        const windowSize = Math.max(30,previous?.events.length || 0), trimmed = !older && events.length>windowSize;
        if (trimmed) events=events.slice(0,windowSize);
        const next = {id,events,has_more:older || replace ? page.has_more : previous.has_more || trimmed};
        if (diagnostics) agentDiagnostics=next; else agentLifecycle=next;
        setHTML($(`#agent-${key}-items`),events.length ? events.map(event=>`<div class="event"><time>${when(event.at)}</time><div>#${event.id} · ${event.truncated ? `<button type="button" class="small" data-record="history" data-record-id="${event.id}">Load ${diagnostics ? 'warning' : 'state change'}</button>` : diagnostics ? `${esc(event.details?.summary || 'Suspected coordination loop')}<div class="meta">${[['agents',event.details?.agents],['subscriptions',event.details?.subscriptions],['events',event.details?.events]].filter(([,ids])=>ids?.length).map(([label,ids])=>`${label}: ${ids.map(id=>`#${esc(id)}`).join(', ')}`).join(' · ')}</div>` : `${esc(event.details?.from || '—')} → ${esc(event.details?.to || '—')}`}</div></div>`).join('') : `<p class="meta">No ${diagnostics ? 'coordination warnings' : 'lifecycle changes'} recorded.</p>`);
        $(`#${key}-older`).hidden=!next.has_more; $(`#agent-${key}-error`).hidden=true;
      } catch(error) {if(current()) {setText($(`#agent-${key}-error`),`${diagnostics ? 'Coordination' : 'Lifecycle'} updates unavailable: ${error.message}. Retrying automatically.`);$(`#agent-${key}-error`).hidden=false;}}
      finally {if(diagnosticsLoading===flight)diagnosticsLoading=null;if(lifecycleLoading===flight)lifecycleLoading=null;if(current())$(`#${key}-older`).disabled=false;}
    }
    $('#agent-lifecycle').addEventListener('toggle',()=>{if($('#agent-lifecycle').open&&selectedAgent!=null)loadAgentLifecycle(selectedAgent,agentRequest);});
    $('#agent-diagnostics').addEventListener('toggle',()=>{if($('#agent-diagnostics').open&&selectedAgent!=null)loadAgentDiagnostics(selectedAgent,agentRequest);});
    function subscriptionCondition(item) {
      const watch = item.watch || {}, parts = [];
      if (watch.agents) parts.push(`${watch.agents === 'all' ? 'all project agents' : `agents ${watch.agents.map(id=>`#${id}`).join(', ')}`} · ${watch.context_above ? `context above ${fmt(watch.context_above)} tokens` : watch.states?.length ? `states: ${watch.states.join(', ')}` : 'state changes'}${watch.status_text ? ' · status text' : ''}`);
      if (watch.lock) parts.push(`${watch.lock.global?'Global lock':'Project lock'} ${watch.lock.name} available`);
      if (watch.usage) { const usage=watch.usage, condition=usage.condition==='reset-due' ? 'estimated reset due (unconfirmed)' : `${usage.condition} ${usage.percent}%`; parts.push(`${usage.provider} / ${usage.window}: ${condition}`); }
      if (!parts.length) parts.push(item.mode === 'once' ? 'Own notifications' : 'Event subscription');
      return parts.join(' · ');
    }
    function subscriptionCompletion(item) {
      if (!item.completion) return '';
      if (item.mode === 'once' && item.state === 'resolved') return item.completion.kind === 'timeout' ? 'Deadline reached.' : `Resolved early by ${item.completion.summary || item.completion.kind}; timeout canceled.`;
      return item.completion.summary || item.completion.kind;
    }
    function renderAgentSubscriptions() {
      if (!agentSubscriptions || agentSubscriptions.id !== selectedAgent) return;
      setHTML($('#agent-subscription-items'), agentSubscriptions.items.length ? agentSubscriptions.items.map(item=>`<div class="event" data-subscription="${esc(item.id)}"><time>${esc(when(item.created_at))}</time><div><strong>${item.mode === 'once' ? 'Deferred wait' : 'Subscription'} #${esc(item.id)}</strong> · ${esc(item.state || 'details required')}<div>${item.truncated ? `<button type="button" class="small" data-record="subscriptions" data-record-id="${esc(item.id)}">Load full subscription</button>` : esc(subscriptionCondition(item))}</div>${item.deadline ? `<div class="meta">${item.state === 'active' ? 'Deadline' : 'Original deadline'}: ${esc(when(item.deadline))}</div>` : ''}${item.completion ? `<div>${esc(subscriptionCompletion(item))}${item.completed_at ? ` · ${esc(when(item.completed_at))}` : ''}</div>` : ''}${item.state === 'active' ? `<button type="button" class="small" data-cancel-subscription="${esc(item.id)}" aria-label="Cancel ${item.mode === 'once' ? 'deferred wait' : 'subscription'} #${esc(item.id)}"${cancelingSubscriptions.has(localKey(item.id)) ? ' disabled' : ''}>${cancelingSubscriptions.has(localKey(item.id)) ? 'Canceling…' : 'Cancel'}</button>` : ''}</div></div>`).join('') : '<p class="meta">No subscriptions or deferred waits.</p>');
      $('#subscriptions-more').hidden=!agentSubscriptions.has_more;
    }
    async function loadAgentSubscriptions(id, request, more = false) {
      const project=state.selectedProject;
      const current = () => id === selectedAgent && request === agentRequest && $('#agent-dialog').open && agentPanelOpen('subscriptions');
      if (!current() || subscriptionsLoading?.request === request) return;
      const flight = {id,request}; subscriptionsLoading=flight; $('#subscriptions-more').disabled=true;
      try {
        const previous = agentSubscriptions?.id === id ? agentSubscriptions : null;
        for (let attempt=0;attempt<3;attempt++) {
          try {
            const direct=more && previous?.has_more && attempt===0;
            let page=await api(query('/subscriptions',{agent:id,limit:30,max_bytes:pageBytes,...(direct ? {before:previous.next_before,through:previous.through,revision:previous.revision} : {since:!more ? previous?.revision : null})}),{project});
            if (!current()) return;
            if (page.unchanged) {$('#agent-subscriptions-error').hidden=true;return;}
            let items=direct ? [...previous.items,...page.items] : [...page.items];
            const target=direct ? items.length : Math.max(previous?.items.length || 0,more ? (previous?.items.length || 0)+30 : 0);
            while(page.has_more && items.length<target) {
              const before=page.next_before;
              if (before==null) throw new Error('Missing subscription cursor');
              page=await api(query('/subscriptions',{agent:id,limit:30,max_bytes:pageBytes,before,through:page.through,revision:page.revision}),{project});
              if (!current()) return;
              if(page.has_more && page.next_before===before)throw new Error('Subscription cursor did not advance');
              items.push(...page.items);
            }
            agentSubscriptions={...page,id,items:[...new Map(items.map(item=>[item.id,item])).values()]};
            renderAgentSubscriptions(); $('#agent-subscriptions-error').hidden=true; return;
          } catch(error) {if(!current())return;if(error.status!==409 || attempt===2)throw error;}
        }
      } catch(error) {if(current()){setText($('#agent-subscriptions-error'),`Subscriptions unavailable: ${error.message}. Retrying automatically.`);$('#agent-subscriptions-error').hidden=false;}}
      finally {if(subscriptionsLoading===flight)subscriptionsLoading=null;if(current())$('#subscriptions-more').disabled=false;}
    }
    $('#agent-subscriptions').addEventListener('toggle',()=>{if($('#agent-subscriptions').open&&selectedAgent!=null)loadAgentSubscriptions(selectedAgent,agentRequest);});
