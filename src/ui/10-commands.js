    async function mutate(path, body = {}, project = body.project??state.selectedProject) {
      const result = await api(path, { project,method: 'POST', body: JSON.stringify(body) });
      await refresh();
      return result;
    }

    for (const dialog of document.querySelectorAll('dialog')) {
      const title = $('h2', dialog), header = document.createElement('div'), close = document.createElement('button');
      header.className = 'dialog-header'; close.className = 'dialog-close'; close.type = 'button';
      close.dataset.close = dialog.id; close.setAttribute('aria-label', `Close ${title.textContent}`); close.textContent = '×';
      title.tabIndex = 0; title.before(header); header.append(title, close);
      let backdropPressed = false;
      const outside = event => {
        const rect = dialog.getBoundingClientRect();
        return event.clientX < rect.left || event.clientX > rect.right || event.clientY < rect.top || event.clientY > rect.bottom;
      };
      dialog.addEventListener('pointerdown', event => { backdropPressed = event.button === 0 && event.isPrimary && event.target === dialog && outside(event); });
      dialog.addEventListener('pointercancel', () => { backdropPressed = false; });
      dialog.addEventListener('close', () => { backdropPressed = false; });
      dialog.addEventListener('click', event => {
        const dismiss = backdropPressed && event.detail > 0 && event.target === dialog && outside(event);
        backdropPressed = false;
        if (dismiss) dialog.close('cancel');
      });
    }
    for (const [id, label] of [['agent-subscription-items','Agent subscriptions'],['agent-diagnostics-items','Coordination warnings'],['agent-lifecycle-items','Lifecycle changes']]) {
      $(`#${id}`).classList.add('history-list');
      const region = document.getElementById(id);
      region.tabIndex = 0; region.setAttribute('role', 'region'); region.setAttribute('aria-label', label);
    }
    function openDialog(dialog) {
      dialog._session = (dialog._session || 0) + 1;
      dialog.showModal();
      dialog.scrollTop = 0;
    }
    function dialogSubmission(form, extra=()=>null) {
      const dialog = form.closest('dialog'), session = dialog._session;
      const snapshot=()=>JSON.stringify([[...new FormData(form)],extra()]);
      const values = snapshot();
      const request = form._submission = (form._submission || 0) + 1;
      return {
        current: () => request === form._submission && dialog.open && dialog._session === session && values === snapshot(),
        latest: () => request === form._submission,
      };
    }

    async function browseFolder(path, more = false) {
      const request = ++state.folderRequest;
      const previous = more ? state.folder : null;
      if (!more) state.folder = null;
      $('#folder-use').disabled = true; $('#folder-error').textContent = '';
      $('#folder-more').disabled = true;
      try {
        const folder = await api(query('/folders', {hidden:$('#folder-hidden').checked ? 1 : 0, path, limit:pageSize, max_bytes:pageBytes,
          ...(previous ? {after:previous.next_after, revision:previous.revision} : {})}));
        if (request !== state.folderRequest) return;
        if (previous) folder.entries = [...previous.entries, ...folder.entries];
        state.folder = folder; $('#folder-path').textContent = folder.path;
        $('#folder-up').disabled = !folder.parent;
        $('#folder-list').innerHTML = folder.entries.map(e=>e.directory
          ? `<button type="button" class="folder-row" data-folder="${esc(e.path)}"><strong>▸</strong>${esc(e.name)}<span>Folder</span></button>`
          : `<div class="folder-row">${esc(e.name)}<span>File</span></div>`).join('') || '<div class="empty">Empty folder</div>';
        $('#folder-more').hidden = !folder.has_more;
        $('#folder-use').disabled = false;
      } catch (error) {
        if (request === state.folderRequest) {
          if (error.status === 409 && more) { await browseFolder(path); $('#folder-error').textContent = 'Folder contents changed. Reloaded its first page.'; }
          else $('#folder-error').textContent = error.message;
        }
      } finally { if (request === state.folderRequest) $('#folder-more').disabled = false; }
    }
    function memberPicker(root, existing = [], includeUser = false) {
      root._existingMembers = existing;
      const agents = state.agents.filter(a=>!existing.includes(a.id)).sort((a,b) => a.id - b.id);
      const sameProject = root.dataset.project===String(state.selectedProject);
      const previous = sameProject ? checked(root,'member') : [];
      const search = sameProject ? $('[data-member-search]', root)?.value || '' : '';
      const userSelected = sameProject ? ($('[name=include_user]',root)?.checked ?? true) : true;
      root.dataset.project=state.selectedProject;
      root.innerHTML = `<label>Find members <input type="search" data-member-search placeholder="Name, ID or group"></label>
        ${includeUser ? '<label class="inline-check" style="margin:12px 0"><input type="checkbox" name="include_user" checked> Include me in this thread</label>' : ''}
        <div class="filter-actions"><button type="button" class="small" data-member-pick="active">Active agents</button><button type="button" class="small" data-member-pick="all">All agents</button><button type="button" class="small" data-member-pick="none">Clear</button></div>
        <div class="member-list">${agents.map(a=>`<label data-member-row data-search="${esc(`${a.name || ''} ${a.id} ${a.group || ''}`.toLowerCase())}"><input type="checkbox" name="member" value="${a.id}" data-state="${esc(a.state)}"><span><strong>${esc(a.name || `Agent #${a.id}`)}</strong><br><span class="meta">#${a.id} · ${esc(a.state || 'State unavailable')} · ${a.harness && a.model ? `${esc(a.harness)} / ${esc(a.model)}` : 'Details exceed the preview budget'}${a.group ? ` · ${esc(a.group)}` : ''}</span></span></label>`).join('') || '<div class="empty">No agents to add yet</div>'}</div><button type="button" class="small" data-more="agents" hidden>Load more agents</button>`;
      root.querySelectorAll('[name=member]').forEach(input=>input.checked=previous.includes(input.value));
      $('[data-member-search]', root).value = search;
      root.querySelectorAll('[data-member-row]').forEach(row => row.hidden = !row.dataset.search.includes(search.toLowerCase()));
      if (includeUser) $('[name=include_user]',root).checked=userSelected;
      updatePaging();
    }
    function selectedMemberPicker(root, members) {
      const previous = checked(root, 'member');
      const ids = members.map(Number).filter(id => id !== 0).sort((a,b) => a-b);
      root.innerHTML = `<label>Find members <input type="search" data-member-search placeholder="Name, ID or group"></label><div class="member-list">${ids.map(id => {
        const agent = state.agents.find(a => a.id === id);
        const name = agent?.name || `Agent #${id}`;
        return `<label data-member-row data-search="${esc(`${name} ${id} ${agent?.group || ''}`.toLowerCase())}"><input type="checkbox" name="member" value="${id}"><span><strong>${esc(name)}</strong><br><span class="meta">#${id}${agent?.state ? ` · ${esc(agent.state)}` : ''}${agent?.group ? ` · ${esc(agent.group)}` : ''}</span></span></label>`;
      }).join('') || '<div class="empty">No agents available</div>'}</div>`;
      root.querySelectorAll('[name=member]').forEach(input => input.checked = previous.includes(input.value));
    }
    function addMemberPicker(thread) {
      const root = $('#add-member-picker'), live = !!thread.watch?.length;
      setText($('#members-title'), live ? 'Restore thread members' : 'Add thread members');
      setText($('#members-form button.primary'), live ? 'Restore members' : 'Add members');
      $('#members-help').hidden = !live;
      if (live) selectedMemberPicker(root, thread.excluded_members || []);
      else memberPicker(root, thread.members);
    }
    function removeMemberPicker(thread) {
      selectedMemberPicker($('#remove-member-picker'), thread.members || []);
      setText($('#remove-members-help'), thread.watch?.length ? 'Removed agents stay excluded from these live filters until explicitly added again.' : `Removed agents stop receiving this thread’s messages.${!thread.private && thread.joinable !== false ? ' They can join again because this thread is open.' : ''}`);
    }
    function threadOwnerOptions() {
      $('#thread-owner-options').innerHTML = state.agents.filter(agent => agent.project === state.selectedProject && agent.state !== 'replaced').sort((a,b) => a.id-b.id).map(agent => `<option value="${agent.id}" label="${esc(agent.name || `Agent #${agent.id}`)}${agent.state ? ` · ${esc(agent.state)}` : ''}"></option>`).join('');
      updatePaging();
    }
    document.addEventListener('input', event=> {
      if (!event.target.matches('[data-member-search]')) return;
      const root = event.target.closest('#thread-member-picker, #add-member-picker, #remove-member-picker');
      root.querySelectorAll('[data-member-row]').forEach(row=>row.hidden=!row.dataset.search.includes(event.target.value.toLowerCase()));
    });

    async function agentTransition(action, id) {
      const project=state.selectedProject,key=localKey(id,project);
      const fromDetails = action.closest('#agent-start');
      const agent = fromDetails ? detailStart : findAgent(id), kind = action.dataset.action;
      if (action.disabled || agentTransitions.has(key) || (agent?.stopping && kind !== 'keep-paused')) return;
      if (fromDetails && (!$('#agent-dialog').open || id !== selectedAgent || agent?.id !== id || agent.project !== project)) return;
      if (state.startupHold?.project_held && (kind === 'reopen' || kind === 'resume')) return;
      const retry = fromDetails ? agent.action === 'retry' : agent && agentStartAction(agent) === 'retry';
      const label = agent?.name ? `agent “${agent.name.length > 100 ? agent.name.slice(0,100) + '…' : agent.name}” (#${id})` : `agent #${id}`;
      const prompts = {
        'keep-paused': `Keep ${label} paused after usage recovers? Queued work will wait for an explicit resume.`,
        pause: `Pause ${label}? This stops its processes and releases its locks.`,
        close: `Close ${label}? This stops its processes and releases its locks. It cannot wake until reopened.`,
        reopen: `Reopen ${label}? This may start work and consume provider quota.`,
        resume: `${retry ? 'Retry' : 'Resume'} ${label}${retry ? ' with the same model' : ''}? This may start work and consume provider quota.`,
      };
      if (!confirmAgentAction(prompts[kind])) return;
      agentTransitions.add(key); action.disabled = true; renderAgents(); renderAgentStart();
      try {
        const result = await mutate(`/agents/${id}/${kind}`,{},project);
        if (!result.result_truncated && result.warnings?.length) toast(result.warnings.join('\n'));
      } catch (error) {
        if (fromDetails && id === selectedAgent && project === state.selectedProject) await refreshAgentDetails();
        throw error;
      } finally {
        agentTransitions.delete(key);
        if (!fromDetails && project === state.selectedProject) {
          const held = state.startupHold?.project_held && (kind === 'resume' || kind === 'reopen');
          action.disabled = !!held || (kind !== 'keep-paused' && !!findAgent(id)?.stopping);
        }
        renderAgents(); renderAgentStart();
      }
    }

    document.addEventListener('click', async event => {
      const copy = event.target.closest('[data-copy-target]');
      if (copy && !copy.disabled) {
        const target = document.getElementById(copy.dataset.copyTarget);
        if (target) await copyText(target.innerText, copy.dataset.copyLabel);
        return;
      }
      if (event.target.closest('#retry-connection')) {
        const button = $('#retry-connection'); if (button.disabled) return; button.disabled = true;
        try { await refresh(); } finally { button.disabled = false; } return;
      }
      if (event.target.closest('#back-to-threads')) {
        threadFocusOrigin = null;
        saveVisibleDraft(); rememberThreadScroll(); $('.thread-layout').classList.remove('conversation-open');
        const selected = $(`[data-thread="${state.selectedThread}"]`);
        (selected || $('#thread-search')).focus({preventScroll:true}); return;
      }
      const agentFilter = event.target.closest('[data-agent-filter]');
      if (agentFilter) {
        const disclosure = $('#agent-states');
        disclosure.open = false;
        if (disclosure.contains(agentFilter)) $('summary',disclosure).focus({preventScroll:true});
        await selectAgentCategory(agentFilter.dataset.agentFilter); return;
      }
      const exactAgent = event.target.closest('[data-exact-agent-id]');
      if (exactAgent) {
        if (Number(exactAgent.dataset.agentQuery) !== currentAgentQuery()?.id) return;
        $('#agent-search').focus({preventScroll:true});
        await setAgentSearch(`id:${exactAgent.dataset.exactAgentId}`);
        return;
      }
      const editFilter = event.target.closest('[data-edit-agent-filter]');
      if (editFilter) {
        if (Number(editFilter.closest('[data-agent-query]').dataset.agentQuery) !== currentAgentQuery()?.id) return;
        openFilterEditor(editFilter.dataset.editAgentFilter,currentAgentQuery().value.clauses[Number(editFilter.dataset.editAgentClause)]); return;
      }
      const editQuery = event.target.closest('[data-edit-agent-query]');
      if (editQuery) {
        if (Number(editQuery.closest('[data-agent-query]').dataset.agentQuery) !== currentAgentQuery()?.id) return;
        openFilterEditor(); return;
      }
      const clearAgentFilter = event.target.closest('[data-clear-agent-filter], [data-remove-agent-clause], #clear-agent-filters');
      if (clearAgentFilter) {
        const hadFocus = document.activeElement === clearAgentFilter;
        const key = clearAgentFilter.dataset.clearAgentFilter;
        const index = clearAgentFilter.dataset.removeAgentClause;
        if ((index != null || key === 'query') && Number(clearAgentFilter.closest('[data-agent-query]').dataset.agentQuery) !== currentAgentQuery()?.id) return;
        if (index == null && (!key || key === 'category')) { clearEntryHash(); state.agentFilter = 'all'; }
        const text = index != null ? currentAgentQuery().value.clauses.filter((_,i) => i !== Number(index)).map(clause => clause.text).join(' ') : key === 'category' ? state.agentSearch : '';
        const project = state.selectedProject, loading = setAgentSearch(text);
        if (hadFocus && document.activeElement === document.body && project === state.selectedProject && $('#page-overview').classList.contains('active')) {
          ($('#agent-filter-chips button') || $('#agent-filters > summary')).focus({preventScroll:true});
        }
        await loading;
        if (hadFocus && document.activeElement === document.body && project === state.selectedProject) ($('#agent-filter-chips button') || $('#agent-filters > summary')).focus({preventScroll:true});
        return;
      }
      const full = event.target.closest('[data-record], [data-record-path]');
      if (full) {
        clearContent($('#record-title'));clearContent($('#record-content'));
        const dialog = $('#record-dialog'); openDialog(dialog); const session = dialog._session,project=state.selectedProject;
        const current = () => dialog.open && dialog._session === session && project===state.selectedProject;
        const key = full.dataset.record, id = full.dataset.recordId;
        const installationLock = key==='installationLocks';
        const path = full.dataset.recordPath || scopedPath(`${installationLock ? collectionPath(key) : '/'+key}/${id}`,project);
        setText($('#record-title'), full.dataset.recordPath ? 'Result details' : `${installationLock ? 'Global lock' : key} #${id}`); setText($('#record-content'), 'Loading…');
        try {
          const value = await record(path, undefined, current);
          if (!current()) return;
          setText($('#record-content'), JSON.stringify(value, null, 2));
          const item = state[key]?.find(item => item.id === value.id);
          if (item) { Object.assign(item, value); delete item.truncated; if (installationLock) renderSharedLocks(); else render(); }
        } catch (error) { if (current()) setText($('#record-content'), error.message); }
        return;
      }
      const more = event.target.closest('[data-more]');
      if (more) {
        more.disabled = true;
        try {
          await loadCollection(more.dataset.more, true);
          if (more.dataset.more === 'installationLocks') { renderSharedLocks(); return; }
          render();
          if (more.dataset.more === 'projects' && $('#launch-dialog').open) {
            const select = $('#launch-project-select'), selected = select.value;
            select.innerHTML = projectOptions(selected);
          }
          if (more.dataset.more === 'configs' && $('#config-select')) {
            const select = $('#config-select'), selected = select.value;
            select.innerHTML = state.configs.map(c => `<option value="${c.id}">${esc(c.name || `Config #${c.id}`)}</option>`).join('') + (state.editor.project == null ? '' : '<option value="custom">Custom</option>');
            select.value = selected;
          }
          if (more.dataset.more === 'agents') {
            if ($('#thread-dialog').open) memberPicker($('#thread-member-picker'));
            if ($('#members-dialog').open && state.thread?.id === Number($('#members-form').dataset.memberThread)) addMemberPicker(state.thread);
            if ($('#thread-owner-dialog').open && state.thread?.id === Number($('#thread-owner-form').dataset.ownerThread)) threadOwnerOptions();
          }
        } catch (error) { toast(error.message, true); }
        finally { updatePaging(); }
        return;
      }
      if (event.target.closest('#thread-older')) { await olderMessages(); return; }
      if(event.target.closest('#thread-newer')){await newerMessages();return;}
      if(event.target.closest('#thread-live')){await openThreadReference(state.selectedThread);return;}
      if(event.target.closest('#open-message-search')){openMessageSearch('all');return;}
      if(event.target.closest('#thread-message-search')){openMessageSearch('thread');return;}
      if(event.target.closest('[data-close-search]')){$('#message-search-dialog').close();return;}
      if(event.target.closest('#message-search-more')){await searchMessages('more');return;}
      if(event.target.closest('#message-search-previous')){await searchMessages('previous');return;}
      if(event.target.closest('#message-search-all')){const form=$('#message-search-form');form.elements.scope.value='all';form.elements.threads.value='';syncMessageSearchScope();await searchMessages();return;}
      if(event.target.closest('#message-search-clear-filters')){
        const form=$('#message-search-form');
        for(const key of ['tag','sender','threads','from','to']){
          const input=form.elements[key];
          input.value='';
          // WebKit can retain an invalid datetime-local state after a programmatic clear.
          input.setCustomValidity('');
        }
        form.dispatchEvent(new Event('input',{bubbles:true}));
        return;
      }
      const searchResult=event.target.closest('[data-message-result]');
      if(searchResult){$('#message-search-dialog').close();await openThreadReference(Number(searchResult.dataset.resultThread),{message:Number(searchResult.dataset.messageResult)});return;}
      const reference=event.target.closest('[data-copy-message-reference], [data-copy-message-link], #receipt-reference, #receipt-link');
      if(reference){
        const dialog=reference.closest('#message-receipts-dialog');
        const thread=dialog?recipientPage.thread:state.selectedThread;
        const id=dialog?recipientPage.message:Number(reference.dataset.copyMessageReference||reference.dataset.copyMessageLink);
        const link=reference.hasAttribute('data-copy-message-link')||reference.id==='receipt-link';
        await copyText(link?referenceLink(thread,id,dialog?recipientPage.project:state.selectedProject):`thread #${thread}, message #${id}`,link?'Message link':'Message reference',true);return;
      }
      if(event.target.closest('#copy-thread-link')){await copyText(referenceLink(state.selectedThread),'Thread link',true);return;}
      if(event.target.closest('#thread-filter-members-more')){await loadThreadMemberPicker(true);return;}
      if(event.target.closest('#thread-filters-clear')){$('#thread-search').value='';$('#thread-search-id').value='';$('#thread-member-filter').value='';$('#thread-member-match').value='all';renderThreadMemberPicker();await applyThreadFilters();return;}
      if(event.target.closest('#view-agent-launches') && selectedAgent) {
        const id=selectedAgent;
        $('#agent-dialog').close();closeThreadDialogs();clearEntryHash();
        state.agentFilter='all'; setAgentsCollapsed(false);
        if(!$('#page-overview').classList.contains('active')) $('[data-page=overview]').click();
        await setAgentSearch('launched_by:'+id);
        $('#agent-search').focus();
        return;
      }
      if(event.target.closest('#agent-threads-more')){await loadAgentThreads(true);return;}
      const agentThread=event.target.closest('[data-agent-thread]');
      if(agentThread){$('#agent-dialog').close();await openThreadReference(Number(agentThread.dataset.agentThread),{focusPane:true});return;}
      if(event.target.closest('#agent-threads-view-all')){
        const id=selectedAgent;$('#agent-dialog').close();closeThreadDialogs();$('#thread-search').value='';$('#thread-search-id').value='';$('#thread-member-filter').value=String(id);$('#thread-member-match').value='all';state.threadFilter='all';storeValue('thread-filter','all');$('#thread-search-filters').open=true;renderThreadMemberPicker();$('[data-page=threads]').click();await applyThreadFilters();return;
      }
      const receipts=event.target.closest('[data-message-receipts], [data-message-details]');
      if (receipts && state.thread) {
        const id=Number(receipts.dataset.messageReceipts || receipts.dataset.messageDetails);
        recipientPage={project:state.thread.project,thread:state.thread.id,message:id,pages:[null]};
        setText($('#message-receipts-title'),`Message #${id} details`);
        const head=receipts.closest('.message-head');
        setText($('#receipt-sent'),`Sent ${$('time',head).textContent}`);
        setReceiptHeading($('[data-message-receipts]',head).textContent);
        clearContent($('#receipt-items'));setText($('#receipt-status'),'Loading recipients…');
        for(const id of ['receipt-more','receipt-prev','receipt-retry'])document.getElementById(id).hidden=true;
        openDialog($('#message-receipts-dialog'));await loadRecipientPage();return;
      }
      if(event.target.closest('#receipt-more')){await loadRecipientPage('next');return;}
      if(event.target.closest('#receipt-prev')){await loadRecipientPage('prev');return;}
      if(event.target.closest('#receipt-retry')){await loadRecipientPage('retry');return;}
      const copyMessage = event.target.closest('[data-copy-message]');
      if (copyMessage) {
        const text = messageText(copyMessage.dataset.copyMessage);
        if (typeof text === 'string') await copyText(text, 'Message');
        return;
      }
      if (event.target.closest('#lifecycle-older')) {await loadAgentLifecycle(selectedAgent,agentRequest,true);return;}
      if (event.target.closest('#diagnostics-older')) {await loadAgentDiagnostics(selectedAgent,agentRequest,true);return;}
      if (event.target.closest('#subscriptions-more')) {await loadAgentSubscriptions(selectedAgent,agentRequest,true);return;}
      const cancelSubscription=event.target.closest('[data-cancel-subscription]');
      if(cancelSubscription) {
        const id=Number(cancelSubscription.dataset.cancelSubscription), agent=selectedAgent, request=agentRequest,project=state.selectedProject,key=localKey(id,project);
        if(cancelingSubscriptions.has(key) || agent==null || !$('#agent-dialog').open || agentSubscriptions?.id!==agent || agentSubscriptions.items.find(item=>item.id===id)?.state!=='active')return;
        cancelingSubscriptions.add(key); renderAgentSubscriptions();
        try {
          const result=await api(`/subscriptions/${id}/cancel`,{project,method:'POST',body:JSON.stringify({agent:0})});
          if(project===state.selectedProject && request===agentRequest && agentSubscriptions?.id===agent && result.id===id && ['resolved','canceled'].includes(result.state)) {
            const item=agentSubscriptions.items.find(item=>item.id===id); if(item)Object.assign(item,result);
            if(agent===selectedAgent && request===agentRequest)renderAgentSubscriptions();
          }
          if(agent===selectedAgent && request===agentRequest && $('#agent-dialog').open)await refreshAgentDetails();
        } catch(error) {if(agent===selectedAgent && request===agentRequest)toast(error.message,true);}
        finally {cancelingSubscriptions.delete(key);if(agent===selectedAgent && request===agentRequest)renderAgentSubscriptions();}
        return;
      }
      const close = event.target.closest('[data-close]');
      if (close) { document.getElementById(close.dataset.close).close('cancel'); return; }
      const pick = event.target.closest('[data-member-pick]');
      if (pick) {
        const root = pick.closest('#thread-member-picker, #add-member-picker'), dialog = root.closest('dialog'), session = dialog._session, project = state.selectedProject;
        const request = root._pickRequest = (root._pickRequest || 0) + 1;
        const current = () => project === state.selectedProject && dialog.open && session === dialog._session && request === root._pickRequest;
        try {
          if (pick.dataset.memberPick !== 'none') {
            while (current() && state.pages.agents?.has_more) await loadCollection('agents', true);
            if (!current()) return;
            renderAgents(); updatePaging();
            memberPicker(root, root._existingMembers);
          }
          root.querySelectorAll('[name=member]').forEach(input=>input.checked=pick.dataset.memberPick==='all' || (pick.dataset.memberPick==='active' && ['working','idle'].includes(input.dataset.state)));
        } catch (error) { if (current()) toast(error.message,true); }
        return;
      }
      const folder = event.target.closest('[data-folder]');
      if (folder) { await browseFolder(folder.dataset.folder); return; }
      if (event.target.closest('#browse-project')) { openDialog($('#folder-dialog')); await browseFolder($('#project-form [name=path]').value.trim() || undefined); return; }
      if (event.target.closest('#folder-home')) { await browseFolder(state.folder?.home); return; }
      if (event.target.closest('#folder-up')) { if(state.folder?.parent) await browseFolder(state.folder.parent); return; }
      if (event.target.closest('#folder-more')) { await browseFolder(state.folder?.path, true); return; }
      if (event.target.closest('#folder-use')) { if(state.folder) { $('#project-form [name=path]').value=state.folder.path; $('#folder-dialog').close(); } return; }
      const usage = event.target.closest('[data-usage]');
      if (usage) { clearContent($('#usage-details'));state.usageProvider=usage.dataset.usage; renderUsage(); openDialog($('#usage-dialog')); return; }
      const checkUsage = event.target.closest('[data-check-usage]');
      if (checkUsage) {
        const provider = checkUsage.dataset.checkUsage;
        if (pendingUsage.has(provider)) return;
        pendingUsage.add(provider); checkUsage.disabled = true;
        try { await mutate('/usage/check', {provider}); toast('Usage check scheduled'); } catch(error) {toast(error.message,true);}
        finally { pendingUsage.delete(provider); renderUsage(); } return;
      }
      const threadFilter = event.target.closest('[data-thread-filter]');
      if(threadFilter) { clearEntryHash(); state.threadFilter=threadFilter.dataset.threadFilter; storeValue('thread-filter',state.threadFilter); await applyThreadFilters(); return; }
      if (event.target.closest('#close-thread')) {
        dismissConversation(); return;
      }
      if (event.target.closest('#copy-closed-draft')) {
        if (state.thread?.closed) await copyText(threadDraft(state.thread.project,state.thread.id),'Draft',true);
        return;
      }
      if (event.target.closest('#change-thread-access')) {
        if (!state.thread || state.thread.watch?.length) return;
        const form=$('#thread-access-form');
        form.dataset.originalAccess=threadAccessMode(state.thread);
        form.elements.access.value=form.dataset.originalAccess;
        renderAccessChoice();openDialog($('#thread-access-dialog'));return;
      }
      const closure=event.target.closest('#toggle-thread-closed');
      if (closure && state.thread) {
        const {id,project,closed}=state.thread;
        if (!closed && !confirm('Close this thread to new messages for everyone? You can reopen it later.')) return;
        closure.disabled=true;
        try {await mutate(`/threads/${id}/${closed?'reopen':'close'}`,{},project);}
        catch(error){toast(error.message,true);}
        finally{closure.disabled=false;}
        return;
      }
      if(event.target.closest('#thread-membership')) {
        const thread = state.thread, id = state.selectedThread;
        const key=thread&&localKey(id,thread.project);
        if (!thread || thread.id !== id || pendingMembership.has(key)) return;
        pendingMembership.add(key); $('#thread-membership').disabled = true;
        try { await mutate(`/threads/${id}/user`, {joined:!thread.members?.includes(0)},thread.project); } catch(error) {toast(error.message,true);}
        finally { pendingMembership.delete(key); if (state.selectedThread === id && state.selectedProject===thread.project && $('#thread-membership')) $('#thread-membership').disabled = false; } return;
      }
      if(event.target.closest('#add-thread-members')) {
        if (!state.thread || state.thread.id !== state.selectedThread) return;
        if ($('#members-form').dataset.memberThread !== String(state.thread.id) || $('#members-form').dataset.memberProject !== String(state.selectedProject)) $('#add-member-picker').replaceChildren();
        addMemberPicker(state.thread);
        Object.assign($('#members-form').dataset, {memberThread:state.thread.id, memberProject:state.selectedProject});
        openDialog($('#members-dialog')); return;
      }
      if(event.target.closest('#remove-thread-members')) {
        if (!state.thread || state.thread.id !== state.selectedThread) return;
        if ($('#remove-members-form').dataset.memberThread !== String(state.thread.id) || $('#remove-members-form').dataset.memberProject !== String(state.selectedProject)) $('#remove-member-picker').replaceChildren();
        removeMemberPicker(state.thread);
        Object.assign($('#remove-members-form').dataset, {memberThread:state.thread.id, memberProject:state.selectedProject});
        openDialog($('#remove-members-dialog')); return;
      }
      if(event.target.closest('#change-thread-owner')) {
        if (!state.thread || state.thread.id !== state.selectedThread) return;
        const form = $('#thread-owner-form');
        if (form.dataset.ownerThread !== String(state.thread.id) || form.dataset.ownerProject !== String(state.selectedProject)) form.reset();
        Object.assign(form.dataset, {ownerThread:state.thread.id, ownerProject:state.selectedProject});
        setText($('#thread-owner-current'), `Current owner: ${threadAgentName(state.thread.owner)}`);
        threadOwnerOptions(); openDialog($('#thread-owner-dialog')); return;
      }
      if(event.target.closest('#copy-thread')) {
        const reference = `thread #${state.selectedThread}`;
        try { await navigator.clipboard.writeText(reference); toast(`Copied ${reference}`); }
        catch (_) { toast(`Reference: ${reference}`); }
        return;
      }
      if(event.target.closest('#thread-unread')) {if(state.thread?.messageWindow){await openThreadReference(state.selectedThread);return;} $('#messages').scrollTop = $('#messages').scrollHeight; await markThreadRead(); return; }
      if (event.target.closest('#save-config-as')) {
        if (state.saving || state.configLoading) return;
        if ($('#settings-form').reportValidity()) {
          try {
            collectSettings(); $('#config-form').reset();
            $('#config-save-copy').textContent = state.project ? 'The current settings will be saved and used by this project.' : 'The current settings will be saved for reuse.';
            openDialog($('#config-dialog'));
          }
          catch (error) { toast(error.message, true); }
        }
        return;
      }
      if (event.target.closest('#remove-config')) {
        if (state.saving || state.configLoading) return;
        const config = state.configs.find(c => c.id === state.editor.config);
        if (!config || !confirm(`Remove config “${config.name}”?`)) return;
        setSettingsBusy(true);
        try {
          await api(`/configs/${config.id}/remove`, { method: 'POST', body: '{}' });
          state.editor = null; await refresh();
        } catch (error) { toast(error.message, true); }
        finally { setSettingsBusy(false); syncSettings(true); }
        return;
      }
      const addModel = event.target.closest('[data-add-model]');
      if (addModel) {
        const root = addModel.closest('[data-harness]');
        const input = $('[name=add_model]', root);
        try {
          const id = customModel(input.value);
          const existing = [...root.querySelectorAll('[name=allowed_model]')].find(x => x.value === id);
          if (existing) existing.checked = true;
          else $('.model-options', root).insertAdjacentHTML('beforeend', modelCheckbox(root.dataset.harness, id, true));
          input.value = ''; syncHarnessChoices(root); updateSettingsDirty();
        } catch (error) { toast(error.message, true); }
        return;
      }
      if (event.target.closest('#add-retry-rule')) {
        $('#retry-rules').insertAdjacentHTML('beforeend', retryRule());
        syncRetryChoices($('#retry-rules').lastElementChild);
        updateSettingsDirty();
        return;
      }
      if (event.target.closest('[data-remove-retry]')) {
        event.target.closest('[data-retry-rule]').remove(); updateSettingsDirty(); return;
      }
      if (event.target.closest('#discard-agent-config')) {
        const root=$('#agent-config'), saved=root._savedConfig;
        setAgentConfigFields(root,saved.model,saved.effort);
        root._configConflict=false;
        $('[name=agent_continue]',root).checked=false; $('[name=agent_continuation]',root).value='';
        syncAgentContinuation();updateAgentConfigActions(root);return;
      }
      const saveAgentConfig = event.target.closest('#save-agent-config');
      if (saveAgentConfig) {
        const root = $('#agent-config'), model = $('[name=agent_model]', root);
        const session = root._configurationSession,project=state.selectedProject,agent=selectedAgent,agentRevision=agentRequest;
        if (![...root.querySelectorAll('input,select,textarea')].every(control=>control.reportValidity())) return;
        if (saveAgentConfig.disabled) return;
        const current=()=>project===state.selectedProject && agent===selectedAgent && agentRevision===agentRequest && session===root._configurationSession && root.contains(saveAgentConfig);
        root._configWriteEpoch=(root._configWriteEpoch||0)+1;
        root.dataset.saving='true';updateAgentConfigActions(root);
        let reload=false;
        try {
          const checkbox = $('[name=agent_continue]', root), text = $('[name=agent_continuation]', root), draft = text.value;
          const request = {id:selectedAgent, if_config:{...root._savedConfig}, model:model.value === '__custom__' ? customModel($('[name=agent_custom_model]',root).value) : model.value, effort:$('[name=agent_effort]',root).value};
          if (checkbox.checked) {
            if (root.dataset.continuationAllowed !== 'true') throw new Error('Continuation requires a working agent that is not finishing with done.');
            if (!draft.trim()) throw new Error('Enter a continuation instruction.');
            request.continuation = draft.trim();
          }
          const path=projectPath('/agent-config',project);
          const save = body => api(path, {method:'POST',body:JSON.stringify(body)});
          try { await save(request); }
          catch (error) {
            if (!current() || error.status !== 409 || !error.message.startsWith('Previous crashes for ') || !confirm(`${error.message}\n\nHave you reviewed these failures and want to acknowledge them?`)) throw error;
            await save({...request, ack_crashes:true});
          }
          if (!current()) return;
          root._savedConfig={model:request.model,effort:request.effort};
          if (request.continuation && text.value === draft) { checkbox.checked = false; text.value = ''; syncAgentContinuation(); }
          toast(request.continuation ? 'Configuration saved; one continuation queued' : 'Model and effort saved'); reload=true;
        } catch (error) {
          if (!current()) return;
          if (error.status===409 && error.message.startsWith('Agent configuration changed elsewhere')) {root._configConflict=true;reload=true;}
          toast(error.message,true);
        } finally {
          if (current()) {root.dataset.saving='false'; root._configWriteEpoch++; updateAgentConfigActions(root);}
        }
        if (reload) await refresh();
        return;
      }
      const open = event.target.closest('[data-open]');
      if (open) {
        if (open.dataset.open === 'launch-dialog') {
          if (!state.projects.length) {
            toast('Add a project folder before launching an agent.'); openDialog($('#project-dialog')); return;
          }
          $('#launch-project-select').innerHTML = projectOptions(state.selectedProject);
          setLaunchProject();
        }
        if (open.dataset.open === 'thread-dialog' && !state.project) { toast('Add a project first.', true); return; }
        if (open.dataset.open === 'thread-dialog') {
          if ($('#thread-member-picker').dataset.project !== String(state.selectedProject)) $('#thread-form [name=include_user]').checked = true;
          memberPicker($('#thread-member-picker')); syncThreadAccess();
        }
        openDialog(document.getElementById(open.dataset.open));
        return;
      }
      const page = event.target.closest('[data-page]');
      if (page) {
        if (event.isTrusted) clearEntryHash();
        $('#all-projects-link').removeAttribute('aria-current');
        $('#mobile-all-projects-link').removeAttribute('aria-current');
        if (page.dataset.page !== 'overview' && allAgentPages) stopLoadingAgents();
        const previous=$('.page.active');
        if (previous?.id === 'page-threads' && page.dataset.page !== 'threads') { threadFocusOrigin = null; rememberThreadScroll(); }
        if(previous)previous._scrollTop=window.scrollY;
        document.querySelectorAll('[data-page]').forEach(x => {
          x.classList.toggle('active', x === page);
          if (x === page) x.setAttribute('aria-current', 'page'); else x.removeAttribute('aria-current');
        });
        document.querySelectorAll('.page').forEach(x => x.classList.toggle('active', x.id === `page-${page.dataset.page}`));
        setText($('#current-view'), page.dataset.page==='application'?'Application settings':page.dataset.page==='storage'?'Storage & archives':page.dataset.page==='settings'?'Project settings':page.dataset.page==='usage'?'Usage history':page.textContent.trim().split(' ')[0]);
        syncMobileDock(page.dataset.page);
        window.scrollTo({top:$(`#page-${page.dataset.page}`)._scrollTop||0,behavior:'instant'});
        if (compactNavigation.matches) { applySidebar(true); $('#main-content').focus({preventScroll:true}); }
        if (page.dataset.page === 'threads' && state.selectedThread) { restoreThreadScroll(); await refreshThread(false); }
        if (page.dataset.page === 'overview') await refresh();
        if (page.dataset.page === 'application') await loadServerSettings();
        if (!installationRoute) syncHistoryPanels();
        if (page.dataset.page === 'storage') renderStorage();
        if (page.dataset.page === 'issues') {
          if(installationRoute) {
            try { await loadCollection('projects'); } catch(error) {toast(error.message,true);}
          }
          syncIssues();
        }
        syncProjectDataPanel();
        return;
      }
      const thread = event.target.closest('[data-thread]');
      if (thread) {
        const id = Number(thread.dataset.thread);
        if (id !== state.selectedThread) {
          resetThread(); state.selectedThread = id;
          $('#thread-main').innerHTML = `<div class="thread-header"><button type="button" id="close-thread" aria-label="Dismiss conversation pane" aria-keyshortcuts="Escape" title="Dismiss conversation pane (Esc)"><svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M5 5l14 14M19 5 5 19"/></svg><span class="visually-hidden">×</span></button><h2>Thread #${id}</h2></div><div class="empty" role="status">Loading conversation…</div>`;
        }
        $('.thread-layout').classList.add('conversation-open');
        restoreThreadScroll();
        renderThreads();
        threadFocusOrigin = document.activeElement;
        if (state.thread?.id === id) {
          if ($('#back-to-threads')?.getClientRects().length) $('.thread-layout').scrollIntoView({block:'start'});
          focusOpenedThread();
        }
        await refreshThread();
        await markThreadRead(); return;
      }
      const action = event.target.closest('[data-action]');
      if (!action) return;
      try {
        const id = Number(action.dataset.id);
        if (action.dataset.action === 'another-model') {
          if (findAgent(id)?.stopping || agentTransitions.has(localKey(id))) return;
          const project=state.selectedProject,agent=await record(projectPath(`/agents/${id}`,project));
          if (project!==state.selectedProject||!action.isConnected) return;
          $('#launch-project-select').innerHTML=projectOptions(agent.project);
          Object.assign(launchPermissions,permissionSelection());launchPermissions.generation++;clearContent($('#launch-permission-rules'));
          const dialog = $('#launch-dialog'); openDialog(dialog);
          const session = dialog._session; await setLaunchProject();
          if (!dialog.open || dialog._session !== session) return;
          if([...$('#launch-harness').options].some(o=>o.value===agent.harness)) {$('#launch-harness').value=agent.harness;setLaunchChoices();}
          $('#launch-form [name=task]').value=agent.task || '';
        } else if (action.dataset.action === 'details') {
          await showAgentDetails(id);
        } else if (['pause','keep-paused','resume','close','reopen'].includes(action.dataset.action)) {
          await agentTransition(action, id);
        } else if (action.dataset.action === 'disable-lock' || action.dataset.action === 'enable-lock') {
          await changeLockAvailability(action);
        } else if (action.dataset.action === 'edit-lock-access') {
          await openLockForm(id);
        } else if (action.dataset.action === 'free-global-lock') {
          if (confirm(`Free shared lock “${action.dataset.name}” for all participating projects?`)) await mutate('/locks/free',{global:true,name:action.dataset.name});
        } else if (action.dataset.action === 'free-lock') {
          if (state.locks.find(lock => lock.name === action.dataset.name)?.holder_stopping) return;
          if (confirm(`Free lock “${action.dataset.name}”?`)) await mutate('/locks/free', { project: state.selectedProject, name: action.dataset.name });
        }
      } catch (error) { toast(error.message, true); }
    });
