    function bindOlderScroll(box, button, cursor, load) {
      box.addEventListener('scroll',()=>{
        const top=Math.max(0,box.scrollTop), previous=box._timelineTop;
        box._timelineTop=top;
        if (top>Math.min(240,box.clientHeight/2)) { delete box._olderCursor; return; }
        const key=cursor();
        if (top<previous && !document.hidden && (!document.querySelector('dialog[open]')||box.closest('dialog[open]')) && box.getClientRects().length && !button.hidden && !button.disabled && key!=null && box._olderCursor!==key) {
          box._olderCursor=key;
          void load();
        }
      });
    }
    function resetAgentLog() {
      agentLog=null;
      clearContent($('#log-rows')); clearContent($('#log-error')); $('#log-error').hidden=true;
      $('#log-state').hidden=false;setText($('#log-state'),'Loading activity…');
      $('#log-older').hidden=true;$('#log-older').disabled=false;
      $('#log-summary').hidden=true;clearContent($('#log-summary'));
      $('#log-tasks').hidden=true;$('#log-tasks').open=false;clearContent($('#log-task-list'));
      delete $('#agent-log')._olderCursor;
    }
    const activityKinds={input:'acom input',compaction:'Compaction',task:'Background task', failure:'Error', turn:'Turn', unknown:'Unrecognized event', tool:'Tool', message:'Message', status:'Status', thinking:'Thinking', usage:'Usage'};
    function activityRow(row,detail) {
      const kind=activityKinds[row.kind]||row.kind, open=!!detail?.open;
      const phase=row.phase==='info'?'':' · '+row.phase;
      const updated=row.updated_at||row.at, seconds=updated-row.at;
      let elapsed='';
      if (seconds>0 && ['tool','task','thinking','turn'].includes(row.kind)) {
        elapsed=seconds<60?`${seconds}s`:`${Math.floor(seconds/60)}m ${seconds%60}s`;
      }
      let controls='';
      if (open) {
        if (detail.error) controls+=`<p class="inline-error" role="status">${esc(detail.error)}</p>`;
        if (detail.loading) controls+='<p class="meta" role="status">Loading details…</p>';
        else if (detail.changed||detail.revision<row.revision) controls+='<button type="button" class="small" data-reload-activity>Update details</button>';
        else if (detail.more||detail.error) controls+=`<button type="button" class="small" data-more-activity>${detail.error?'Retry details':'Load more details'}</button>`;
      }
      return [String(row.id),`<article class="log-row" data-activity-id="${row.id}" data-revision="${row.revision}" data-kind="${esc(row.kind)}" data-phase="${esc(row.phase)}">
        <div class="log-meta" data-part="metadata"><span class="log-kind">${row.turn&&row.kind==="input"?`Turn ${Number(row.turn)} · `:""}${esc(kind+phase)}</span><time>${esc(when(updated))}</time>${elapsed?`<span>${elapsed}</span>`:''}</div>
        <p class="log-title" data-part="title">${esc(row.title)}</p>${row.has_detail?`<button type="button" data-part="toggle" class="small" data-toggle-activity aria-expanded="${open}" aria-controls="activity-detail-${row.id}">${open?'Hide details':'Show details'}</button><div data-part="detail" id="activity-detail-${row.id}" ${open?'':'hidden'}>${open?`<pre class="log-text">${esc(detail.text)}</pre>${controls}`:''}</div>`:''}</article>`];
    }
    function renderAgentLog(first=false, prepend=false) {
      const box=$('#agent-log'),list=$('#log-rows'),log=agentLog;
      if (!log || !box.getClientRects().length) return;
      if (hasSelectedText(box)) {log.deferred=true;return;}
      log.deferred=false;
      const follow=first||(!prepend && box.scrollHeight-box.scrollTop-box.clientHeight<28);
      preserveTimeline(box,list,()=>{
        $('#log-state').hidden=log.rows.size>0;
        if (!log.rows.size) setText($('#log-state'),'No activity yet.');
        if (!log.more && document.activeElement===$('#log-older')) box.focus({preventScroll:true});
        $('#log-older').hidden=!log.more;
        const rows=[...log.rows.values()].sort((a,b)=>a.id-b.id);
        syncViews(list,rows.map(r=>activityRow(r,log.details.get(r.id))));
      },follow);
    }
    document.addEventListener('selectionchange',()=>{
      if (agentLog?.deferred && !hasSelectedText($('#agent-log'))) renderAgentLog();
    });
    function showActivitySummary(summary) {
      const parts=[];
      if (summary?.reply_finished) parts.push('Reply finished');
      if (summary?.background_task_count) parts.push(`${fmt(summary.background_task_count)} background task${summary.background_task_count===1?'':'s'}`);
      if (summary?.pending_messages>0) parts.push(`${fmt(summary.pending_messages)} pending message${summary.pending_messages===1?'':'s'}`);
      if(summary?.pending_messages>0&&summary.reply_finished&&summary.background_task_count)parts.push('Awaiting a hook, explicit check or next eligible turn');
      const latest=summary?.latest;
      if(latest?.title && !parts.length)parts.push(`Last reported · ${latest.title} · ${when(latest.updated_at||latest.at)}`);
      const node=$('#log-summary');setText(node,parts.join(' · '));node.hidden=!parts.length;
      const tasks=summary?.background_tasks||[],group=$('#log-tasks');
      group.hidden=!tasks.length;
      if (!tasks.length) group.open=false;
      const rows=tasks.map(task=>`<li><code>${esc(task.id)}</code> · ${esc(task.title)}</li>`);
      if(tasks.length && summary.background_task_count>tasks.length)rows.push(`<li>${fmt(summary.background_task_count-tasks.length)} more</li>`);
      setHTML($('#log-task-list'),rows.join(''));
    }
    async function loadAgentLog(id,request,older=false) {
      const project=state.selectedProject;
      const current=()=>request===agentRequest && id===selectedAgent && project===state.selectedProject && $('#agent-dialog').open && !$('#agent-section-activity').hidden;
      if (!current()) return;
      if (logLoading?.request===request) {
        const active=logLoading;
        if (older&&!active.older) {
          active.queuedOlder??=active.promise.then(()=>current()&&loadAgentLog(id,request,true));
          return active.queuedOlder;
        }
        return active.promise;
      }
      const button=$('#log-older'),flight={request,older};logLoading=flight;
      if (older) {button.disabled=true;setText(button,'Loading older activity…');}
      flight.promise=(async()=>{
        let reset=false;
        while (current()) {
          const previous=agentLog;
          if (older&&!previous?.more) return;
          const cursor=previous ? older ? {before:previous.before} : {after:previous.after} : {};
          try {
            const part=await api(query(`/agents/${id}/log`,{...cursor,...(previous?.generation?{generation:previous.generation}:{}),limit:100,max_bytes:pageBytes}),{project});
            if (!current()) return;
            if (!Array.isArray(part.items))throw new Error('Invalid activity page.');
            const log=previous||{rows:new Map(),details:new Map()};
            log.generation=part.generation;
            if (!previous||older) {log.before=part.next_before;log.more=part.has_more;}
            if (older) log.readingHistory=true;
            if (!older) log.after=part.next_after;
            for (const row of part.items) {
              if (cursor.after!=null && log.more && row.id<log.before) continue;
              const old=log.rows.get(row.id);
              if (!old||row.revision>=old.revision) log.rows.set(row.id,row);
            }
            // A tab following live output can stay open for days. Its older rows remain pageable.
            const box=$('#agent-log');
            if (!log.readingHistory && log.rows.size>300 && box.scrollHeight-box.scrollTop-box.clientHeight<28 &&
                !hasSelectedText(box) && ![...log.details.values()].some(detail=>detail.open)) {
              const ids=[...log.rows.keys()].sort((a,b)=>a-b);
              for(const id of ids.slice(0,-200)){log.rows.delete(id);log.details.delete(id);}
              log.before=ids.at(-200);log.more=true;
            }
            agentLog=log;$('#log-error').hidden=true;
            if (part.items.length || !previous || older || log.deferred) renderAgentLog(!previous,older);
            showActivitySummary(part.summary);
            // Later polls continue from this revision even if new output arrives faster than a page.
            if (cursor.after!=null && part.has_more && !(part.next_after>cursor.after))throw new Error('Activity cursor did not advance.');
            return;
          } catch(error) {
            if (!current()) return;
            if (!reset && error.status===409 && previous) {resetAgentLog();older=false;reset=true;continue;}
            const node=$('#log-error');setText(node,`Activity unavailable: ${error.message}`);node.hidden=false;
            if(!agentLog)$('#log-state').hidden=true;
            return;
          }
        }
      })();
      try {await flight.promise;} finally {
        if (logLoading===flight) {logLoading=null;button.disabled=false;setText(button,'Load older activity');}
      }
    }
    const olderActivity=()=>loadAgentLog(selectedAgent,agentRequest,true);
    $('#log-older').addEventListener('click',olderActivity);
    bindOlderScroll($('#agent-log'),$('#log-older'),()=>agentLog?.before,olderActivity);
    $('#log-rows').addEventListener('click',async event=>{
      const button=event.target.closest('button'),node=button?.closest('[data-activity-id]');
      if (!node||!agentLog) return;
      const id=Number(node.dataset.activityId),revision=Number(node.dataset.revision),log=agentLog;
      let detail=log.details.get(id);
      if (button.hasAttribute('data-toggle-activity')&&detail?.open) {
        detail.open=false;renderAgentLog(false,true);node.querySelector('[data-toggle-activity]')?.focus({preventScroll:true});return;
      }
      if (!detail||button.hasAttribute('data-reload-activity')||(!detail.open&&detail.revision!==revision)) {
        detail={text:'',offset:0,more:true,revision};log.details.set(id,detail);
      }
      detail.open=true;
      if(detail.loading||!detail.more||(button.hasAttribute('data-toggle-activity')&&detail.offset>0)){renderAgentLog(false,true);return;}
      const project=state.selectedProject,agent=selectedAgent,request=agentRequest;
      detail.loading=true;detail.error=null;renderAgentLog(false,true);
      try {
        const page=await api(query(`/agents/${agent}/log/${id}`,{offset:detail.offset,generation:log.generation,revision:detail.revision,max_bytes:pageBytes}),{project});
        if(typeof page.text!=='string'||page.has_more&&!(page.next_offset>detail.offset))throw new Error('Activity detail cursor did not advance.');
        detail.text+=page.text;detail.offset=page.next_offset;detail.more=page.has_more;detail.revision=page.revision;
      } catch(error) {
        detail.changed=error.status===409;
        detail.error=detail.changed?'This entry changed. Reload its details to continue.':error.message;
        if(detail.changed&&log===agentLog)await loadAgentLog(agent,request);
      }
      finally {
        detail.loading=false;
        if(log===agentLog&&$('#agent-dialog').open) {
          renderAgentLog(false,true);
          if(!button.isConnected && document.activeElement===document.body && detail.open && node.isConnected) {
            (node.querySelector('[data-more-activity],[data-reload-activity]') || node.querySelector('[data-toggle-activity]'))?.focus({preventScroll:true});
          }
        }
      }
    });

    let backups=null,backupTarget=null;
    function resetBackups() {
      backups?.destroy();backups=null;backupTarget=null;
      clearContent($('#backup-items'));setText($('#backup-status'),'');
      $('#backup-help').hidden=true;$('#backups-more').hidden=true;
    }
    function loadBackups() {
      if(!agentPanelOpen('backups')||!$('#agent-dialog').open)return;
      const agent=selectedAgent,project=state.selectedProject,target=backupTarget;
      resetBackups();
      backups=window.AcomBackupHistory.directory($('#agent-backups'),{
        agent,project,target,when,
        request:(path,options)=>api(path,{...options,project}),
        command:(session,revision)=>`acom storage recover ${projectCommandArgs(project)}${revision?' --revision '+revision:''} -- ${agent} ${shellArg(session)} "$HOME"/${shellArg('acom-recovered-'+session+(revision?'-r'+revision:''))}`,
        copy:id=>{const button=document.createElement('template');button.innerHTML=copyButton(id,'Recovery command');return button.content;}
      });
    }
    $('#backups-refresh').addEventListener('click',loadBackups);
    $('#agent-backups').addEventListener('toggle',loadBackups);

    function agentFieldRoot(key) {
      const section = key==='task' ? 'overview-task'
        : ['state','status','status_text','problem','subscription_start_error','failure_kind','pause_reason','paused_by','wake_reason','waiting','stopping','retry','delegated-retries','replacement_request','replacement_start','continuation'].includes(key) ? 'overview-attention'
        : ['launched_at','paused_at','ended_at','wake_queued_at','last_output_at'].includes(key) ? 'overview-time'
        : ['group','harness','launched_by','replacement','running_configuration'].includes(key) ? 'overview-identity'
        : ['token_usage','total_tokens','fresh_in','cache_write','cache_read','output','context','context_tokens','context_updated_at','turns'].includes(key) ? 'usage'
        : ['locks','lost_locks'].includes(key) ? 'coordination'
        : ['id','name','project','project_name','project_path','model','effort','limits','session','session_id','pid','conversation_history','activity_command'].includes(key) ? 'configuration' : 'overview-attention';
      return $(`[data-agent-fields="${section}"]`);
    }
    function updateAgentDetails(fields) {
      const root = $('#agent-details');
      const existing = new Map([...root.querySelectorAll('dt')].map(term => [term.dataset.key, [term, term.nextElementSibling]]));
      for (const {key,label,content} of fields) {
        let pair = existing.get(key);
        if (!pair) {
          pair = [document.createElement('dt'),document.createElement('dd')];
          pair[0].dataset.key = key; pair[0].textContent = label; agentFieldRoot(key).append(...pair);
        }
        deferredRemovals.delete(pair[0]);
        if (!pair[1].querySelector('.detail-value')) {
          pair[1].innerHTML = `<span class="detail-value" id="agent-field-${esc(key)}"></span>${copyButton(`agent-field-${key}`, label.charAt(0).toUpperCase() + label.slice(1))}`;
        }
        setHTML($('.detail-value', pair[1]), content);
        $('.copy-button', pair[1]).hidden = content === '—' || !content;
        existing.delete(key);
      }
      for (const pair of existing.values()) {
        if (pair.some(hasSelectedText)) deferredRemovals.set(pair[0],pair);
        else {deferredRemovals.delete(pair[0]);pair.forEach(node=>node.remove());}
      }
      $('#agent-task-empty').hidden=!!$('#agent-overview-task dt');
      $('.agent-time-card').hidden=!$('#agent-overview-time dt');
    }

    $('#agent-dialog').addEventListener('close', () => {
      if ($('#agent-dialog').open) return;
      setAgentStart(null);
      const entry=permissionDrafts.get(localKey(selectedAgent));
      if(entry){
        entry.lockGrants={...entry.lockGrants,open:false,items:[],page:null,loading:false,error:''};
        // A saved draft can be fetched on demand. Never pin detached editor
        // nodes or a large delegation history for every agent ever inspected.
        entry.advanced.view=null;
        entry.sourceKey=null;entry.records=null;entry.sources=null;
        if(!entry.saving&&!entry.notify&&!permissionDirty(entry))permissionDrafts.delete(localKey(selectedAgent));
      }
      resetBackups();selectedAgent=null;agentRequest++;
    });
    $('#agent-dialog').addEventListener('keydown',event=>{if(event.key==='Enter'&&event.target.matches('input:not([type=checkbox])'))event.preventDefault();});
    document.addEventListener('close', event => {
      const feedback = $('#toast');
      if (event.target.contains(feedback)) ([...document.querySelectorAll('dialog[open]')].at(-1) || document.body).append(feedback);
      markThreadRead();
    }, true);
    document.addEventListener('visibilitychange', markThreadRead);
    window.addEventListener('focus', markThreadRead);
