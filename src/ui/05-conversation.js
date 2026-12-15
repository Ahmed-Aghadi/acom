    let threadMemberPage = null, messageTarget = null;
    function renderThreads() {
      const page = threadListPage();
      const confirmed = !!page.revision && !page.revalidate;
      const error = state.threadFilterError || page.error;
      const busy = !!page.pending || (!confirmed && !error);
      const threads = page.items;
      $('#thread-list').setAttribute('aria-busy', String(busy));
      const status = error ? (threads.length ? `Showing the last available list. ${error}` : error)
        : page.retrying ? 'The thread list changed. Retrying…'
        : page.revalidate && threads.length ? 'Showing saved threads. Checking for updates…'
        : page.pending && confirmed && threads.length ? 'Updating results…' : '';
      setText($('#thread-sort-status'), status);
      setText($('#thread-count'), page.total != null && (threads.length || (confirmed && !error)) ? fmt(page.total) : '');
      const filterCount=Number(state.threadListFilter.id!=null)+Number(state.threadListFilter.members!=null);
      setText($('#thread-search-filters > summary'),`Thread filters${filterCount?` (${filterCount} active)`:''}`);
      document.querySelectorAll('[data-thread-filter]').forEach(b => {
        const active = b.dataset.threadFilter === state.threadFilter;
        b.classList.toggle('active', active); b.setAttribute('aria-pressed', String(active));
      });
      if (threads.length) keepThreadListReading(()=>syncViews($('#thread-list'),threads.map(threadRow)));
      else {
        const label = error ? 'Thread list unavailable.'
          : !confirmed || page.retrying ? 'Loading threads…'
          : Object.keys(state.threadListFilter).length ? 'No threads match these filters.'
          : state.threadFilter === 'unread' ? 'No unread messages in this project'
          : state.threadFilter === 'mine' ? 'No threads you’ve joined. Choose All to browse other threads.'
          : state.threadFilter === 'agents' ? 'No agent-only threads in this project.'
          : 'No threads in this project yet.';
        const canCreate=confirmed&&!error&&!page.retrying&&!Object.keys(state.threadListFilter).length&&state.threadFilter!=='unread';
        setHTML($('#thread-list'), `<div class="empty thread-empty">${canCreate?`<span class="empty-symbol"><svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M20 11.5a7.5 7.5 0 0 1-7.5 7.5H7l-4 2V8.5a7.5 7.5 0 0 1 7.5-7.5h2A7.5 7.5 0 0 1 20 8.5"/><path d="M19 17v6m-3-3h6"/></svg></span>`:''}<strong>${esc(label)}</strong>${canCreate?'<p>Use New above to start a conversation in this project.</p>':''}</div>`);
      }
    }

    const threadListClock=new Intl.DateTimeFormat(undefined,{month:'short',day:'numeric',year:'numeric',hour:'numeric',minute:'2-digit'});
    function threadRow(t) {
      const joined = typeof t.user_member === 'boolean' ? t.user_member : Array.isArray(t.members) ? t.members.includes(0) : null;
      const selected = state.selectedThread === t.id;
      const facts = [
        `Thread #${t.id}`,
        messageCountLabel(t.messages),
        Array.isArray(t.members) ? `${fmt(t.members.length)} member${t.members.length === 1 ? '' : 's'}` : 'See members in Details',
        ...(t.closed ? ['Closed'] : []), threadAccess(t),
      ];
      const lastDate=t.last_at ? new Date(t.last_at*1000) : null;
      const hasLast=lastDate && Number.isFinite(lastDate.getTime());
      const last = hasLast ? threadListClock.format(lastDate) : t.messages === 0 ? 'No messages yet' : 'Message time unavailable';
      const lastTitle = hasLast ? `Last message ${when(t.last_at)}` : last;
      return [`thread:${localKey(t.id,t.project)}`, `<button class="thread-row ${selected ? 'active' : ''}" data-thread="${t.id}"${selected ? ' aria-current="true"' : ''}>
        <span class="thread-row-top"><strong data-part="title">${esc(t.title || `Thread #${t.id}`)}</strong>${t.unread ? `<span data-part="unread" class="pill unread">${fmt(t.unread)} unread</span>` : ''}</span>
        <span class="thread-row-context"><span data-part="participation" class="pill ${joined ? 'idle' : ''}">${joined == null ? 'Membership unavailable' : joined ? 'You’re a member' : 'Agent-only'}</span><span data-part="last-message" class="meta" title="${esc(lastTitle)}">${esc(last)}</span></span>
        <span data-part="summary" class="meta">${facts.map(fact=>`<span class="thread-fact">${esc(fact)}</span>`).join(' ')}</span></button>`];
    }

    function messageCountLabel(count) {
      return count == null ? 'Message count unavailable' : `${fmt(count)} message${count === 1 ? '' : 's'}`;
    }

    function threadAccess(thread) {
      if (thread.truncated && (typeof thread.private !== 'boolean' || typeof thread.joinable !== 'boolean')) return 'Access unavailable';
      return thread.private ? 'Private · members only' : thread.joinable === false ? 'Public · no self-join' : 'Public · open to join';
    }
    function threadAgentName(id) {
      if (!Number.isSafeInteger(id) || id < 0) return 'unavailable';
      if (id === 0) return 'you';
      const name = state.agents.find(agent=>agent.id===id)?.name ?? state.agentBrowser.find(agent=>agent.id===id && agent.project===state.selectedProject)?.name;
      return name ? `#${id} ${name}` : `#${id}`;
    }
    function agentReference(id, label) {
      if (!Number.isSafeInteger(id) || id <= 0) return esc(label);
      return `<button type="button" class="agent-reference" data-action="details" data-id="${id}" aria-haspopup="dialog" title="View details for agent #${id}">${esc(label)}</button>`;
    }
    function memberNames(ids, interactive = false) {
      if (!Array.isArray(ids)) return 'Member list unavailable';
      return ids.map(id => interactive ? agentReference(id, threadAgentName(id)) : esc(threadAgentName(id))).join(', ') || 'no members';
    }
    const threadHistoryOpen=box=>box.isConnected&&!!box.closest('#page-threads.active #thread-details[open] #thread-history[open]');
    function showThreadEvents(t) {
      const box=$('#thread-events'),list=$('#thread-event-rows'),latest=t.events||[];
      let view=box._history;
      if (!view) {
        view=box._history={rows:new Map(latest.map(e=>[e.id,e])),more:!!t.events_more,project:t.project,thread:t.id};
        const older=()=>loadThreadEvents(box,true);
        $('#thread-events-older').addEventListener('click',older);
        bindPageScroll(box, $('#thread-events-older'), () => list.firstElementChild?.dataset.viewKey, { fromTop: true });
        const onOpen=()=>{
          if (!threadHistoryOpen(box)||state.thread?.id!==view.thread||state.thread.project!==view.project)return;
          showThreadEvents(state.thread);
          if(!view.opened){box.scrollTop=box.scrollHeight;box._timelineTop=box.scrollTop;view.opened=true;}
        };
        $('#thread-history').addEventListener('toggle',onOpen);
        $('#thread-details').addEventListener('toggle',onOpen);
        renderThreadEvents(box,true);
      }
      const last=latest.at(-1)?.id||0;
      if(view.rows.has(last)||!last)return;
      // Keep the initial history preview current before the browser fires its toggle event.
      if(!view.opened||!view.rows.size) {
        view.rows=new Map(latest.map(e=>[e.id,e]));view.more=!!t.events_more;
        renderThreadEvents(box,true);return;
      }
      if(!threadHistoryOpen(box))return;
      const overlap=latest.some(e=>view.rows.has(e.id));
      if (overlap||!t.events_more) {
        latest.forEach(e=>view.rows.set(e.id,e));renderThreadEvents(box);return;
      }
      void loadThreadEvents(box,false);
    }
    function renderThreadEvents(box,first=false,older=false) {
      const view=box._history,list=$('#thread-event-rows',box),button=$('#thread-events-older',box);
      preserveTimeline(box,list,()=>{
        if (!view.more && document.activeElement===button)box.focus({preventScroll:true});
        button.hidden=!view.more;
        syncViews(list,[...view.rows.values()].sort((a,b)=>a.id-b.id).map(e=>[String(e.id),`<div class="event"><time>${esc(when(e.at))}</time><div>${threadEventHtml(e)}</div></div>`]));
        $('#thread-events-empty',box).hidden=!!view.rows.size;
      },first||(!older && box.scrollHeight-box.scrollTop-box.clientHeight<28));
    }
    async function loadThreadEvents(box,older) {
      const view=box._history,button=$('#thread-events-older',box),errorNode=$('#thread-events-error',box);
      const current = () => threadHistoryOpen(box) && view.project === state.selectedProject && view.thread === state.selectedThread;
      if (!current() || !view.rows.size || (older && !view.more)) return;
      const flight = startPageRequest(button, view, older);
      if (!flight) return;
      view.loading = true;
      if(older)setText(button,'Loading older changes…');
      try {
        const rows=$('#thread-event-rows',box);
        const cursor=Number((older?rows.firstElementChild:rows.lastElementChild).dataset.viewKey);
        const page=await api(query(`/threads/${view.thread}/events`,{[older?'before':'after']:cursor,limit:50,max_bytes:pageBytes}),{project:view.project});
        if (!current()) return;
        if (page.has_more && !page.items.some(e=>older?e.id<cursor:e.id>cursor))throw new Error('History cursor did not advance.');
        page.items.forEach(e=>view.rows.set(e.id,e));if(older)view.more=page.has_more;
        renderThreadEvents(box,false,older);errorNode.hidden=true;
      }catch(error){if(threadHistoryOpen(box)){setText(errorNode,error.message);errorNode.hidden=false;}}
      finally { view.loading=false; setText(button,'Load older changes'); finishPageRequest(flight, current); }
    }

    function threadEventHtml(event) {
      // Thread history summaries are generated by the server. Link its agent IDs only.
      return esc(event.summary || event.kind).replace(/\bagent #(\d+)\b/gi, (label, id) => agentReference(Number(id), label));
    }

    function entityId(value, zero = false) {
      if(!/^\d+$/.test(String(value)) || !Number.isSafeInteger(Number(value)) || Number(value)<(zero?0:1))throw new Error(`Enter a whole ${zero?'nonnegative':'positive'} ID.`);
      return Number(value);
    }
    function idList(value) {
      if(!value.trim())return null;
      const ids=[...new Set(value.split(',').map(id=>entityId(id.trim(),true)))];
      if(ids.length>64)throw new Error('Select at most 64 IDs.');
      return ids.sort((a,b)=>a-b).join(',');
    }
    function resetThreadFilters() {
      clearTimeout(threadSearchTimer); clearTimeout(memberSearchTimer);
      state.threadListFilter = {}; state.threadFilterError = null; threadMemberPage = null;
      for (const selector of ['#thread-search','#thread-search-id','#thread-member-filter','#thread-filter-member-search']) $(selector).value = '';
      $('#thread-member-match').value = 'all';
      if (state.selectedProject && $('#thread-search-filters').open) void loadThreadMemberPicker();
      else clearContent($('#thread-filter-members-picker'));
    }
    async function applyThreadFilters() {
      try {
        if(!$('#thread-search-id').checkValidity())throw new Error('Enter a positive whole thread ID.');
        const members=idList($('#thread-member-filter').value),id=$('#thread-search-id').value,search=$('#thread-search').value;
        state.threadListFilter={...(id?{id:entityId(id)}:search?{search}:{}),...(members?{members,member_match:$('#thread-member-match').value}:{})};
        state.threadFilterError=null;
      } catch (error) { state.threadFilterError=error.message; renderThreads(); return; }
      const loading=loadCollection('threads');
      renderThreads();
      await loading.then(renderThreads,renderThreads);
    }
    function renderThreadMemberPicker() {
      let selected;try{selected=new Set((idList($('#thread-member-filter').value)||'').split(',').filter(Boolean).map(Number));}catch(_){selected=new Set();}
      const agents=threadMemberPage?.project===state.selectedProject?threadMemberPage.items:[];
      const list = $('#thread-filter-members-picker');
      syncScrollList(list, [{id:0,name:'You'},...agents].map(agent => [String(agent.id), `<label><input type="checkbox" data-thread-member="${agent.id}">${esc(agent.name)} · #${agent.id}</label>`]));
      list.querySelectorAll('[data-thread-member]').forEach(input => input.checked = selected.has(Number(input.dataset.threadMember)));
      $('#thread-filter-members-more').hidden = !threadMemberPage?.has_more;
    }
    async function loadThreadMemberPicker(more = false) {
      const project = state.selectedProject, search = $('#thread-filter-member-search').value;
      const same = threadMemberPage?.project === project && threadMemberPage.search === search;
      if (!project || (more && (!same || !threadMemberPage.has_more)) || (same && threadMemberPage.pending)) return;
      const page = threadMemberPage = same ? threadMemberPage : {project, search, items:[]};
      const current = () => threadMemberPage === page && project === state.selectedProject && search === $('#thread-filter-member-search').value;
      if (!same) {
        clearContent($('#thread-filter-members-picker'));
        renderThreadMemberPicker();
      }
      page.pending = $('#thread-filter-members-more').disabled = true;
      try {
        const scope = projectPath(query('/agents', {search:search?`"${search.replaceAll('\\','\\\\').replaceAll('"','\\"')}"`:null}), project);
        const result = await readListWindow(scope, page, more, current);
        if (!current() || !result || result.unchanged) return;
        Object.assign(page, result.next, {items:result.items});
        renderThreadMemberPicker();
      } catch (error) {
        if (current()) toast(error.message, true);
      } finally {
        page.pending = false;
        if (threadMemberPage === page) $('#thread-filter-members-more').disabled = false;
      }
    }
    function referenceLink(thread,message,project=state.selectedProject) {
      const url=new URL('/',location.href);url.searchParams.set('project',project);url.searchParams.set('thread',thread);
      if(message!=null)url.searchParams.set('message',message);
      return url.href;
    }
    async function openThreadReference(thread,{message=null,focusPane=false}={}) {
      try{thread=entityId(thread);if(message!=null)message=entityId(message);}catch(error){toast(error.message,true);return;}
      const project=state.selectedProject;
      if(!project)return;
      resetThread();state.selectedThread=thread;
      const key = localKey(thread,project);
      if (message == null && threadWindows.get(key)?.messageWindow) threadWindows.delete(key);
      messageTarget=message==null?null:{thread,message,project};
      $('#thread-main').innerHTML='<div class="thread-header"><button type="button" id="close-thread" aria-label="Dismiss conversation pane" aria-keyshortcuts="Escape" title="Dismiss conversation pane (Esc)"><svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M5 5l14 14M19 5 5 19"/></svg><span class="visually-hidden">×</span></button></div><div class="empty" role="status">Loading conversation…</div>';
      $('[data-page=threads]').click();
      if (focusPane) threadFocusOrigin = document.activeElement;
      await refreshThread();
      if(project!==state.selectedProject||thread!==state.selectedThread)return;
      const url=new URL(location.href);url.searchParams.set('thread',thread);if(message!=null)url.searchParams.set('message',message);else url.searchParams.delete('message');history.replaceState(null,'',url);
      renderThreads();
    }
    async function loadAgentThreads(more=false) {
      const id = selectedAgent, request = agentRequest, project = state.selectedProject;
      const current = () => id != null && project === state.selectedProject && id === selectedAgent && request === agentRequest && $('#agent-dialog').open && agentPanelOpen('threads');
      const previous = agentThreads?.id === id && agentThreads.project === project ? agentThreads : null;
      const source = state.revisions?.threads;
      if (!current() || (more && !previous?.has_more) || (!more && source != null && previous?.source === source)) return;
      const flight = startPageRequest($('#agent-threads-more'), request, more);
      if (!flight) return;
      const page = agentThreads = previous || {id, project, items:[]};
      page.pending = true;
      try {
        const scope = projectPath(query('/threads', {members:id, sort:'latest_message'}), project);
        const result = await readListWindow(scope, page, more, current, {cursorPage:true});
        if (!current() || !result) return;
        if (!result.unchanged) {
          Object.assign(page, result.next, {items:result.items});
          setText($('#agent-threads-count'), `(${fmt(page.total)})`);
          syncScrollList($('#agent-threads-items'), page.items.map(thread => [String(thread.id), `<button type="button" class="small" data-agent-thread="${thread.id}">Thread #${thread.id} · ${esc(thread.title||'Title unavailable')}</button>`]), '<p class="meta">Not currently a member of any threads.</p>');
          $('#agent-threads-more').hidden = !page.has_more;
        }
        page.source = source;
        $('#agent-threads-error').hidden = true;
      } catch (error) {
        if (current()) {
          setText($('#agent-threads-error'), error.message);
          $('#agent-threads-error').hidden = false;
        }
      } finally {
        page.pending = false;
        finishPageRequest(flight, current);
      }
    }
    const messageMarkdown = (() => {
      try {
        const md = window.markdownit({html:false, breaks:true, linkify:false, typographer:false, maxNesting:20});
        md.disable('image');
        const validate = md.validateLink;
        md.validateLink = url => /^(https?:\/\/|mailto:)/i.test(url) && validate(url);
        md.renderer.rules.link_open = (tokens, index, options, env, renderer) => {
          tokens[index].attrSet('target', '_blank');
          tokens[index].attrSet('rel', 'noopener noreferrer');
          return renderer.renderToken(tokens, index, options);
        };
        md.renderer.rules.fence = md.renderer.rules.code_block = (tokens, index) => `<pre tabindex="0" aria-label="Code block"><code>${esc(tokens[index].content)}</code></pre>\n`;
        md.renderer.rules.table_open = () => '<div class="message-table" tabindex="0" role="region" aria-label="Scrollable table"><table>\n';
        md.renderer.rules.table_close = () => '</table></div>\n';
        return md;
      } catch (_) { return null; }
    })();
    function renderMessageText(value) {
      const text = String(value ?? ''), plain = () => `<span class="message-plain">${esc(text)}</span>`;
      if (!messageMarkdown || text.length > 65536) return plain();
      try {
        const env = {}, tokens = messageMarkdown.parse(text, env);
        let count = 0;
        for (const token of tokens) {
          count += 1 + (token.children?.length || 0);
          // Near the parser's depth cap it can omit content; preserve the full source instead.
          if (count > 8192 || token.level >= 18 || token.children?.some(child => child.level >= 18)) return plain();
        }
        return messageMarkdown.renderer.render(tokens, messageMarkdown.options, env).trimEnd();
      } catch (_) { return plain(); }
    }
    function receiptLabel(counts) {
      if (!counts || (!counts.notified && !counts.fetched)) return 'Recipients';
      const {total, notified, fetched, both} = counts;
      const count = (n, label) => n === total ? `All ${fmt(total)} ${label}` : `${fmt(n)}/${fmt(total)} ${label}`;
      if (!fetched) return count(notified,'notified');
      if (!notified || (notified === both && notified === fetched)) return count(fetched,'fetched');
      return `${count(notified,'notified')} · ${count(fetched,'fetched')}`;
    }

    const visibleReceiptMessages=new Set();
    const receiptVisibility=new IntersectionObserver(entries=>{
      for(const {target,isIntersecting} of entries) {
        if(isIntersecting && target.isConnected)visibleReceiptMessages.add(target);
        else visibleReceiptMessages.delete(target);
      }
    });
    let receiptScope = null, recipientPage = null;
    function setReceiptHeading(summary) {
      setText($('#receipt-heading'), summary === 'Recipients' ? summary : `Recipients · ${summary}`);
    }
    async function refreshVisibleReceipts(thread) {
      if (receiptScope?.pending || !$('#messages')?.getClientRects().length) return;
      const rows = [...visibleReceiptMessages].filter(node => node.isConnected && node.dataset.message);
      if (!rows.length) return;
      const scope = receiptScope ??= {pending:false, revisions:new Map()};
      const activeKeys = new Set();
      scope.pending = true;
      try {
        for (let start = 0; start < rows.length; start += 64) {
          const group = rows.slice(start, start + 64);
          const ids = group.map(row => Number(row.dataset.message)).sort((a,b) => a-b).join(',');
          activeKeys.add(ids);
          const page = await api(query(`/threads/${thread.id}/message-receipts`, {ids, since:scope.revisions.get(ids)}), {project:thread.project});
          if (receiptScope !== scope) return;
          if (page.unchanged) continue;
          const counts = new Map(page.items.map(m => [m.id,m.receipts]));
          for (const node of group) {
            const id = Number(node.dataset.message);
            if (!counts.has(id) || !node.isConnected) continue;
            const summary=receiptLabel(counts.get(id));
            setText($('[data-message-receipts]',node),summary);
            if (recipientPage?.message===id && recipientPage.project===thread.project && recipientPage.thread===thread.id && $('#message-receipts-dialog').open) setReceiptHeading(summary);
          }
          scope.revisions.set(ids,page.revision);
        }
        for (const key of scope.revisions.keys()) if (!activeKeys.has(key)) scope.revisions.delete(key);
      } catch (_) {
        scope.revisions.clear();
      } finally {
        scope.pending = false;
      }
    }

    async function loadRecipientPage(direction='refresh') {
      const view=recipientPage,dialog=$('#message-receipts-dialog');
      if (!view || !dialog.open) return;
      // A navigation click takes precedence over a background refresh.
      if (view.pending && (direction === 'refresh' || view.pending !== 'refresh')) return;
      const serial=view.serial=(view.serial||0)+1;
      const current=()=>view===recipientPage && dialog.open && serial===view.serial;
      const stack=view.pages.slice(),last=view.result;
      if(direction==='next' && last?.has_more)stack.push(last.next_before);
      if(direction==='prev' && stack.length>1)stack.pop();
      const before=stack.at(-1);
      view.pending=direction;
      if(direction!=='refresh')for(const id of ['receipt-more','receipt-prev','receipt-retry'])document.getElementById(id).disabled=true;
      try{
        const result=await api(query(`/messages/${view.message}/receipts`,{before,limit:25,max_bytes:pageBytes,since:!before&&direction==='refresh'?last?.revision:null}),{project:view.project});
        if(!current())return;
        if(!result.unchanged) {
          view.result=result;view.pages=stack;
          const stamp = value => value == null ? 'No time recorded' : when(value);
          const rows = result.items.map(recipient => {
            const details = recipient.truncated ? 'Details exceed the preview budget.' :
              `Notified: ${esc(stamp(recipient.notified_at))}<br>Fetched: ${esc(stamp(recipient.fetched_at))}<br>Work mark: ${esc(recipient.mark)}${recipient.quiet_source?`<br>Quiet at send · ${esc(recipient.quiet_source)}`:''}${recipient.followup_pending?'<br>Follow-up pending until this turn ends':''}`;
            return `<div data-recipient="${esc(recipient.id)}"><strong>${agentReference(recipient.id, `#${recipient.id}${recipient.name ? ` ${recipient.name}` : ''}`)}</strong><div class="meta">${details}</div></div>`;
          });
          if (direction==='next'||direction==='prev') clearContent($('#receipt-items'));
          setHTML($('#receipt-items'),rows.join(''));
          $('#receipt-prev').hidden=stack.length===1;$('#receipt-more').hidden=!result.has_more;
        }
        const shown=view.result;
        setText($('#receipt-status'),shown.total?`Page ${stack.length} · ${fmt(shown.total)} agent recipient${shown.total===1?'':'s'}`:'No agent recipients when sent.');
        $('#receipt-retry').hidden=true;
      }catch(error){
        if(current()){setText($('#receipt-status'),error.message);$('#receipt-retry').hidden=false;}
      }finally{
        if(current()){
          view.pending=null;
          for(const id of ['receipt-more','receipt-prev','receipt-retry'])document.getElementById(id).disabled=false;
        }
      }
    }

    const deliveryLabels = {
      sending:'Sending…',
      failed:'Failed · Not sent. Your text is kept here for retry.',
      unconfirmed:'Delivery unconfirmed · Check the conversation before retrying.',
    };
    function messageHtml(m, includeText = true) {
      const local = typeof m.id === 'string';
      const delivery = deliveryLabels[m.delivery] || '';
      const reference=local?'':`<span class="message-reference" data-message-id="${esc(m.id)}"><button type="button" data-copy-message-reference="${esc(m.id)}" aria-label="Copy reference for message #${esc(m.id)}" title="Copy message reference">#${esc(m.id)}</button><button type="button" data-copy-message-link="${esc(m.id)}" aria-label="Copy message link" title="Copy message link">${svgIcon('link')}</button></span>`;
      const receipts=local?'':`<button type="button" class="receipt-button" data-message-receipts="${esc(m.id)}" aria-haspopup="dialog" title="View recipient details for message #${esc(m.id)}">${esc(receiptLabel(m.receipts))}</button>`;
      const details=local?'':`<button type="button" class="message-details-button" data-message-details="${esc(m.id)}" aria-haspopup="dialog" aria-label="Details for message #${esc(m.id)}">Details</button>`;
      return `<div class="message ${Number(m.sender) === 0 ? 'user' : ''} ${m.delivery || ''}" ${local ? 'data-pending-message' : 'data-message'}="${esc(m.id)}"><div class="message-head"><span class="message-author"><span class="message-avatar" aria-hidden="true">${Number(m.sender) === 0 ? 'Y' : 'A'}</span>${Number(m.sender) === 0 ? 'you' : agentReference(m.sender, `agent ${m.sender}`)}${m.outside_membership ? ' · <span class="pill">Outside your membership</span>' : ''}</span><time>${when(m.at)}</time><span class="message-tools">${reference}<button type="button" class="copy-button small" data-copy-message="${esc(m.id)}" aria-label="Copy message" title="Copy message">${svgIcon('copy')}</button>${details}</span>${receipts}</div><div class="message-bubble">${m.tags?.length?`<div class="meta message-tags">${m.tags.map(tag=>esc('#'+tag)).join(' ')}</div>`:''}<div class="message-text">${includeText ? renderMessageText(m.text) : ''}</div>${delivery ? `<div class="message-delivery" role="status">${delivery}</div>` : ''}</div></div>`;
    }
    function messageText(id) {
      return state.thread?.messages.find(message => String(message.id) === id)?.text ?? [...outgoingMessages.values()].find(message => message.project===state.selectedProject&&message.thread===state.selectedThread&&(message.id === id || String(message.serverId) === id))?.text;
    }
    function syncUnreadDivider(thread, messages) {
      if (thread.unreadBoundary == null && thread.unread > 0 && thread.members?.includes(0)) {
        const first = thread.first_unread > (thread.last_read || 0) ? thread.first_unread
          : thread.messages.find(message => message.sender !== 0 && !message.outside_membership && message.id > (thread.last_read || 0))?.id;
        if (first != null) thread.unreadBoundary = first;
      }
      const first = thread.unreadBoundary != null && $(`[data-message="${thread.unreadBoundary}"]`, messages);
      let divider = $('[data-unread-divider]', messages);
      if (!first) { divider?.remove(); return; }
      if (!divider) {
        divider = document.createElement('div');
        divider.className = 'unread-divider'; divider.dataset.unreadDivider = '';
        divider.setAttribute('role', 'separator'); divider.setAttribute('aria-label', 'New messages');
        divider.textContent = 'New messages';
      }
      if (divider.nextElementSibling !== first) messages.insertBefore(divider, first);
    }
    function syncMessageBubbles(thread = state.thread) {
      const messages = $('#messages');
      if (!thread || !messages || state.selectedThread !== thread.id || state.selectedProject !== thread.project) return;
      const outgoing = [...outgoingMessages.values()].filter(message => message.project === thread.project && message.thread === thread.id);
      const byId = new Map(thread.messages.map(message => [message.id, message]));
      for (const message of outgoing) {
        if (message.serverId && byId.has(message.serverId)) {
          byId.set(message.serverId, {...byId.get(message.serverId),localId:message.id});
          outgoingMessages.delete(message.id);
        }
        else if (message.serverId) byId.set(message.serverId, {...message,id:message.serverId,delivery:null,localId:message.id});
      }
      const visible = !!messages.getClientRects().length;
      const atBottom = visible ? followsLatest(messages, thread) : messages._followLatest;
      const anchor = visible && !atBottom ? readingAnchor(messages,messages.getBoundingClientRect().top) : null;
      const top = anchor?.getBoundingClientRect().top;
      $('#thread-older').hidden = thread.oldestReached || thread.total <= thread.messages.length;
      const items = [...byId.values()].sort((a,b) => a.id - b.id);
      const nodes = new Map([...messages.children].filter(node => node.dataset.message || node.dataset.pendingMessage).map(node => [node.dataset.message || node.dataset.pendingMessage, node]));
      const inFlight = outgoing.filter(message => message.delivery === 'sending');
      // A polled user message has no request identity until POST returns its ID.
      // Briefly defer new user bubbles rather than guessing from equal text.
      const shown = items.filter(message => message.sender !== 0 || !inFlight.some(send => message.id > send.after) || nodes.has(String(message.id)));
      shown.push(...outgoing.filter(message => !message.serverId));
      if (shown.length) $('.empty', messages)?.remove();
      for (const message of shown) {
        const local = typeof message.id === 'string';
        let node = nodes.get(String(message.id)) || (message.localId && nodes.get(message.localId));
        const header = JSON.stringify([message.id,message.sender,message.at,message.outside_membership,message.delivery]);
        if (node) {
          if (node._messageHeader === header) continue;
          if (local) node.dataset.pendingMessage = message.id;
          else { node.dataset.message = message.id; delete node.dataset.pendingMessage; }
          node.classList.remove('sending','failed','unconfirmed');
          if (message.delivery) node.classList.add(message.delivery);
          const template = document.createElement('template'); template.innerHTML = messageHtml(message, false);
          setHTML($('.message-head', node), $('.message-head', template.content).innerHTML);
          const delivery = $('.message-delivery', node), next = $('.message-delivery', template.content);
          if (next) { if (delivery) setText(delivery, next.textContent); else $('.message-bubble', node).append(next); }
          else delivery?.remove();
          node._messageHeader = header;
          if (!local) {
            receiptVisibility.observe(node);
            const before = [...messages.children].find(child => child !== node && (child.dataset.pendingMessage || Number(child.dataset.message) > message.id)) || null;
            if (node.nextElementSibling !== before) {
              const selection = getSelection();
              const selected = selection?.anchorNode && (node.contains(selection.anchorNode) || node.contains(selection.focusNode)) ? [selection.anchorNode,selection.anchorOffset,selection.focusNode,selection.focusOffset] : null;
              if (messages.moveBefore) messages.moveBefore(node, before);
              else messages.insertBefore(node, before);
              if (selected) selection.setBaseAndExtent(...selected);
            }
          }
        } else {
          const before = !local && [...messages.children].find(child => child.dataset.pendingMessage || Number(child.dataset.message) > message.id);
          if (before) before.insertAdjacentHTML('beforebegin', messageHtml(message));
          else messages.insertAdjacentHTML('beforeend', messageHtml(message));
          const added = before ? before.previousElementSibling : messages.lastElementChild;
          added._messageHeader = header;
          if (!local)receiptVisibility.observe(added);
          messageSizes.observe(added); messageSizes.observe($('.message-head', added));
        }
      }
      const known = new Set(shown.map(message => String(message.id)));
      for (const node of messages.querySelectorAll('[data-pending-message]')) if (!known.has(node.dataset.pendingMessage)) {
        messageSizes.unobserve(node); messageSizes.unobserve($('.message-head', node)); node.remove();
      }
      syncUnreadDivider(thread, messages);
      if (visible && atBottom) messages.scrollTop = messages.scrollHeight;
      else if (visible && anchor?.isConnected) messages.scrollTop += anchor.getBoundingClientRect().top - top;
    }

    let threadRequest = 0, threadLoading = null;
    async function refreshThread(showError = true) {
      const selected = state.selectedThread, project=state.selectedProject;
      if (selected == null) return;
      if (threadLoading?.selected === selected && threadLoading.project === project && threadLoading.request === threadRequest) return threadLoading.promise;
      const request = ++threadRequest;
      const current = () => request === threadRequest && selected === state.selectedThread && project===state.selectedProject;
      const flight = {selected, project, request}; threadLoading = flight;
      flight.promise = (async () => {
      try {
        if (state.thread?.id === selected) state.thread.loadingNew = true;
        const open = state.thread?.id === selected ? state.thread : null;
        const metadataRevision = state.revisions?.threads;
        let metadata = open;
        if (!metadata || metadata.metadataRevision !== metadataRevision || metadata.resume) {
          metadata = await record(projectPath(`/threads/${selected}/metadata`,project), undefined, current);
          if (!current()) return;
        }
        const target=messageTarget?.project===project&&messageTarget.thread===selected?messageTarget:null;
        const key = localKey(selected, project);
        let cached = !open && !target ? threadWindows.get(key) : null;
        if (cached && (cached.created_at !== metadata.created_at || cached.messages.at(-1).id > metadata.latest_message)) {
          threadWindows.delete(key);
          cached = null;
        }
        const existing = open || cached;
        const missingUnread = existing && !existing.messageWindow && metadata.first_unread != null && metadata.first_unread <= (existing.messages.at(-1)?.id || 0) && !existing.messages.some(m => m.id === metadata.first_unread);
        const openingCursor = metadata.first_unread == null ? {through:metadata.latest_message} : {after:metadata.first_unread-1, through:metadata.latest_message};
        let cursor = existing && !missingUnread ? existing.resume || {after:existing.messages.at(-1)?.id || 0} : openingCursor;
        while (current()) {
        let page;
        if (target) {
          page = await api(query(`/threads/${selected}/messages/context`, {message:target.message, agent:0, limit:pageSize, max_bytes:pageBytes}), {project});
        } else if (existing?.messageWindow || (cached && !missingUnread && cached.messages.at(-1).id === metadata.latest_message)) {
          page = {items:[], total:existing.total, has_more:false};
        } else {
          page = await api(query(`/threads/${selected}/messages`, {...cursor, limit:pageSize, max_bytes:pageBytes}), {project});
        }
        if (!current()) return;
        if (cached && !state.thread && !missingUnread && page.has_more && page.total - cached.total > maxCachedMessages) {
          if (cached.scroll) {
            cached = {...cached, messageWindow:true, windowThrough:page.through, windowNewer:true};
          } else if (openingCursor.after == null || openingCursor.after > cursor.after) {
            cached = null;
            cursor = openingCursor;
            continue;
          }
        }
        const t = {...metadata, metadataRevision};
        const incoming = [];
        for (const message of page.items) {
          const full = message.truncated ? await record(projectPath(`/messages/${message.id}?agent=0`,project), message, current) : message;
          if (!current()) return;
          incoming.push(full);
        }
        incoming.sort((a,b) => a.id - b.id);
        const previous = state.thread?.id === t.id ? state.thread : null;
        const loaded = previous || cached;
        t.unreadBoundary = previous?.unreadBoundary;
        const sameThread = previous && $('#messages');
        const messagesById = new Map((loaded?.messages || []).map(m => [m.id, m]));
        incoming.forEach(m => messagesById.set(m.id, m));
        t.messages = [...messagesById.values()].sort((a,b) => a.id - b.id);
        const forward = cursor.after != null;
        t.messageWindow=!!target||!!loaded?.messageWindow;
        t.windowNewer=target?page.has_newer:loaded?.windowNewer;
        t.windowThrough=target?page.through:loaded?.windowThrough;
        t.targetMessage=target?.message||loaded?.targetMessage;
        t.resume = !t.messageWindow && forward && page.has_more ? {after:page.next_after, through:page.through} : null;
        if (t.resume && !(t.resume.after > (cursor.after || 0))) throw new Error('Message cursor did not advance');
        t.loadingNew = true;
        t.oldestReached = target?!page.has_older:loaded?.oldestReached || (!forward && !page.has_more);
        t.total = page.total;
        t.unread = (metadata.unread || 0) + t.messages.filter(m => m.id > metadata.latest_message && m.sender !== 0 && !m.outside_membership && t.members?.includes(0)).length;
        if (previous && (t.last_read || 0) < (previous.last_read || 0)) {
          t.last_read = previous.last_read;
          t.unread = Math.max(previous.unread, t.messages.filter(m => m.sender !== 0 && !m.outside_membership && m.id > t.last_read).length);
        }
        if (!sameThread) {
          saveVisibleDraft();
          messageSizes.disconnect();
          $('#thread-main').innerHTML = `<div class="thread-header"><div class="thread-title-row"><button type="button" id="thread-list-toggle" aria-controls="thread-directory">${svgIcon('panel')}</button><button type="button" id="back-to-threads" aria-label="All threads" title="All threads"><svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="m14 5-7 7 7 7M7 12h14"/></svg></button><div class="thread-heading"><span class="thread-kicker" aria-hidden="true">Conversation</span><span class="thread-context"></span><h2>${esc(t.title)}</h2></div></div><p class="meta" id="thread-summary"></p><details id="thread-details"><summary aria-label="Thread details" title="Thread details"><span>Details</span>${svgIcon('info')}</summary><div class="thread-details-content"><div class="meta" id="thread-metadata"></div><p class="meta launch-project" id="thread-watch" hidden></p><div class="thread-detail-group"><h3>Share</h3><div class="actions"><button type="button" id="copy-thread">Copy reference</button></div></div><div class="thread-detail-group"><h3>Participants</h3><div class="actions"><button type="button" id="thread-membership"></button><button type="button" id="add-thread-members">Add members</button><button type="button" id="remove-thread-members">Remove members</button></div></div><div class="thread-detail-group"><h3>Manage thread</h3><div class="actions"><button type="button" id="change-thread-access">Change access</button><button type="button" id="toggle-thread-closed"></button><button type="button" id="change-thread-owner">Change owner</button></div></div><details id="thread-history" hidden><summary>Thread history</summary><div id="thread-events" role="region" aria-label="Thread history" tabindex="0"><button type="button" class="small" id="thread-events-older" hidden>Load older changes</button><p id="thread-events-empty" class="meta">No thread changes yet.</p><p id="thread-events-error" class="inline-error" role="status" hidden></p><div id="thread-event-rows"></div></div></details></div></details><button type="button" id="close-thread" aria-label="Dismiss conversation pane" aria-keyshortcuts="Escape" title="Dismiss conversation pane (Esc)"><svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><path d="M5 5l14 14M19 5 5 19"/></svg><span class="visually-hidden">×</span></button><p class="inline-error" id="thread-read-error" role="status" hidden></p></div>
            <div class="actions"><button type="button" class="small" id="thread-newer" hidden>Load newer messages</button><span class="meta launch-project" id="thread-catchup" role="status"></span><button type="button" class="small" id="thread-live" hidden>Jump to latest</button><button type="button" class="small" id="thread-unread" hidden></button></div>
            <div class="messages" id="messages" role="region" aria-label="Conversation messages" tabindex="0"><button type="button" class="small" id="thread-older" hidden>Load older messages</button>${emptyState('chat', 'No messages yet', 'Start the conversation with a message.')}</div>
            <p id="thread-readonly" class="meta" hidden>This thread is closed to new messages.<button type="button" id="copy-closed-draft" class="small" hidden>Copy saved draft</button></p><form class="composer" id="message-form" data-draft-project="${t.project}" data-draft-thread="${t.id}"><textarea name="text" aria-label="Message" placeholder="Message" rows="1" required></textarea>
              <button id="expand-reply" type="button" aria-haspopup="dialog" aria-controls="reply-editor" title="Expand reply box" aria-label="Expand reply box">${svgIcon('expand')}</button>
              <button type="submit" class="primary"${pendingSends.has(draftKey(t.project, t.id)) ? ' disabled' : ''}>Send</button><span class="composer-hint"><span class="send-shortcut">Enter for a new line · Ctrl / ⌘ + Enter to send</span><details><summary title="Message tags">${svgIcon('tag')}<span>Tags</span></summary><input type="text" aria-label="Optional message tags" name="tags" placeholder="Separate tags with commas" maxlength="400"></details></span></form>`;
          $('.thread-layout').classList.add('conversation-open');
          bindThreadListToggle();
          $('#expand-reply').addEventListener('click', expandReply);
          $('#message-form textarea').value = threadDraft(t.project, t.id);
          const draft=draftEntry(t.project,t.id);
          const tags=$('#message-form [name=tags]'); tags.value=draft.tags||''; tags.closest('details').open=!!tags.value;
          renderDraftStatus(draft);void loadServerDraft(draft,true);
          const messages = $('#messages');
          messages.scrollTop = messages.scrollHeight;
          messages._followLatest = !t.messageWindow;
          messageSizes.observe(messages);
          messages.addEventListener('scroll', () => {
            if (!messages.getClientRects().length) return;
            const top = Math.max(0, messages.scrollTop);
            const previous = messages._lastScrollTop;
            messages._lastScrollTop = top;
            // The browser can deliver scroll before the resize notification.
            // A bottom-aligned reader is still following during that gap.
            const shrinking = messages._lastHeight > messages.clientHeight;
            messages._followLatest = followsLatest(messages) ||
              (shrinking && messages._followLatest && messages.scrollHeight - top - messages._lastHeight < 36);
            const thread = state.thread;
            pageNearEdge(messages, $('#thread-older'), thread?.messages[0]?.id, top, previous, true);
            if (thread?.messageWindow && thread.windowNewer) {
              pageNearEdge(messages, $('#thread-newer'), thread.messages.at(-1)?.id, top, previous);
            }
            markThreadRead();
          });
          for (const summary of document.querySelectorAll('#thread-details > summary, #thread-history > summary')) {
            summary.addEventListener('click', event => {
              // Resize and restore together so a later frame cannot undo a reader's navigation.
              const follow = messages._followLatest && !hasSelectedText(messages), top = messages.scrollTop;
              event.preventDefault();
              const disclosure = summary.parentElement;
              disclosure.open = !disclosure.open;
              messages.scrollTop = follow ? messages.scrollHeight : top;
              messages._lastScrollTop = messages.scrollTop;
              messages._followLatest = follow;
            });
          }
          if (compactNavigation.matches && $('#page-threads').classList.contains('active')) $('.thread-layout').scrollIntoView({block:'start'});
        } else {
          setText($('.thread-header h2', $('#thread-main')), t.title);
        }
        $('.thread-header h2', $('#thread-main')).title = t.title;
        $('.thread-header h2', $('#thread-main')).tabIndex = 0;
        if(!$('#thread-message-search'))$('.thread-title-row').insertAdjacentHTML('beforeend',`<button type="button" class="small" id="thread-message-search" aria-label="Find messages in this thread">${svgIcon('search')}<span>Find</span></button>`);
        if(!$('#copy-thread-link'))$('#copy-thread').insertAdjacentHTML('afterend','<button type="button" id="copy-thread-link">Copy link</button>');
        const membership = Array.isArray(t.members) ? t.members.includes(0) ? 'You’re a member' : 'You’re viewing an agent-only thread' : 'Membership unavailable';
        const summary = `Thread #${t.id} · ${t.closed ? 'Closed · ' : ''}${threadAccess(t)}${t.watch?.length ? ' · Live' : ''} · ${Array.isArray(t.members) ? `${fmt(t.members.length)} member${t.members.length === 1 ? '' : 's'}` : 'Member count unavailable'} · ${membership}`;
        setText($('.thread-context'), [`#${t.id}`, t.private ? 'Private' : null, state.project?.name].filter(Boolean).join(' · '));
        setText($('#thread-summary'), summary);
        $('#thread-summary').title = summary;
        setHTML($('#thread-metadata'), `${messageCountLabel(t.total)}${t.messageWindow ? ' at history snapshot' : ''} · Owner: ${agentReference(t.owner, threadAgentName(t.owner))} · Members: ${memberNames(t.members, true)}`);
        if ($('#thread-owner-dialog').open && Number($('#thread-owner-form').dataset.ownerThread) === t.id) setText($('#thread-owner-current'), `Current owner: ${threadAgentName(t.owner)}`);
        setText($('#thread-membership'), t.members?.includes(0) ? 'Leave thread' : 'Join thread');
        $('#thread-membership').disabled = pendingMembership.has(localKey(t.id,t.project));
        const live = !!t.watch?.length;
        if (t.closed) restoreReply();
        $('#message-form').hidden = !!t.closed;
        $('#thread-readonly').hidden = !t.closed;
        $('#change-thread-access').hidden = live;
        setText($('#toggle-thread-closed'), t.closed ? 'Reopen thread' : 'Close thread');
        $('#add-thread-members').hidden = live && !t.excluded_members?.length;
        setText($('#add-thread-members'), live ? 'Restore members' : 'Add members');
        $('#remove-thread-members').disabled = !t.members?.some(id => Number(id) !== 0);
        $('#thread-watch').hidden = !live;
        setText($('#thread-watch'), live ? `Live filters: ${t.watch.join(', ')}. Agent membership updates automatically.` : '');
        $('#thread-history').hidden = !live && !t.events?.length;
        showThreadEvents(t);
        state.thread = t;
        syncMessageBubbles(t);
        updateUnread(t.id, t.project, t.unread, previous?.unread);
        $('#thread-newer').hidden=!t.messageWindow||!t.windowNewer;
        $('#thread-live').hidden=!t.messageWindow;
        setText($('#thread-catchup'),t.messageWindow?'History view · Read status unchanged.':t.resume ? 'Loading new messages…' : '');
        if (cached?.messageWindow && !sameThread && cached.targetMessage) $(`[data-message="${cached.targetMessage}"]`, $('#messages'))?.classList.add('message-target');
        if(target){
          const node=$(`[data-message="${target.message}"]`,$('#messages'));
          if(node){node.classList.add('message-target');const box=$('#messages');box.scrollTop+=node.getBoundingClientRect().top-box.getBoundingClientRect().top-(box.clientHeight-node.clientHeight)/2;box._followLatest=false;messageTarget=null;}
        }
        if (!sameThread) {
          threadWindows.delete(key);
          const box = $('#messages');
          box._lastHeight = box.clientHeight;
          if (cached?.scroll) {
            box._followLatest = false;
            box._hiddenScroll = cached.scroll;
            restoreThreadScroll();
          } else if (!target) {
            box.scrollTop = box.scrollHeight;
          }
        }
        if (!sameThread || target) $('#messages')._lastScrollTop = $('#messages').scrollTop;
        if (!sameThread) focusOpenedThread();
        if (!t.resume) break;
        cursor = t.resume;
        }
        if (!current()) return;
        state.thread.loadingNew = false;
        void loadServerDraft(draftEntry(project,selected));
        markThreadRead();
        void loadRecipientPage();
        void refreshVisibleReceipts(state.thread);
      } catch (error) {
        if (current()) {
          if (state.thread) { state.thread.loadingNew = false; setText($('#thread-catchup'), 'Message updates unavailable. Retrying automatically.'); }
          if (showError) toast(error.message, true);
          if (!state.thread) setText($('#thread-main .empty'), `Conversation unavailable: ${error.message}. Retrying automatically.`);
        }
      }
      })();
      try { await flight.promise; }
      finally { if (threadLoading === flight) threadLoading = null; }
    }

    async function olderMessages() {
      const t = state.thread, messages = $('#messages'), button = $('#thread-older');
      const before = t?.messages[0]?.id;
      if (!before || !messages || !button || button.hidden || button.getAttribute('aria-busy') === 'true') return;
      const current = () => state.thread?.id === t.id && state.selectedThread === t.id && state.selectedProject === t.project && messages === $('#messages');
      messages._olderCursor = before;
      button.setAttribute('aria-busy', 'true');
      setText(button, 'Loading history…');
      try {
        const page = await api(query(`/threads/${t.id}/messages`, {before, limit:pageSize, max_bytes:pageBytes}),{project:t.project});
        if (!current()) return;
        if (page.has_more && !page.items.some(m => m.id < before)) throw new Error('Older message cursor did not advance');
        const incoming = new Map();
        for (const m of page.items) {
          if (m.id >= before || incoming.has(m.id)) continue;
          incoming.set(m.id, m.truncated ? await record(projectPath(`/messages/${m.id}?agent=0`,t.project), m, current) : m);
          if (!current()) return;
        }
        const known = new Set(state.thread.messages.map(m => m.id));
        const added = [...incoming.values()].filter(m => !known.has(m.id)).sort((a,b) => a.id - b.id);
        const anchor = readingAnchor(messages, messages.getBoundingClientRect().top);
        const anchorTop = anchor?.getBoundingClientRect().top;
        button.insertAdjacentHTML('afterend', added.map(message => messageHtml(message)).join(''));
        for (const message of added) {
          const node = $(`[data-message="${message.id}"]`, messages);
          receiptVisibility.observe(node);
          messageSizes.observe(node); messageSizes.observe($('.message-head', node));
        }
        state.thread.messages = [...added, ...state.thread.messages].sort((a,b) => a.id - b.id);
        syncUnreadDivider(state.thread, messages);
        state.thread.oldestReached ||= !page.has_more || state.thread.total <= state.thread.messages.length;
        if (state.thread.oldestReached && document.activeElement === button) messages.focus({preventScroll:true});
        button.hidden = state.thread.oldestReached;
        setText(button, 'Load older messages');
        if (anchor) messages.scrollTop += anchor.getBoundingClientRect().top - anchorTop;
        messages._lastScrollTop = messages.scrollTop;
      } catch (error) {
        if (current()) {
          setText(button, 'Retry older messages');
          toast(error.message, true);
        }
      } finally { button.removeAttribute('aria-busy'); }
    }

    async function newerMessages() {
      const t=state.thread,messages=$('#messages'),button=$('#thread-newer');
      if(!t?.messageWindow||!t.windowNewer||!messages||button.disabled)return;
      const current=()=>state.thread?.id===t.id&&state.thread.messageWindow&&messages===$('#messages')&&t.project===state.selectedProject;
      const after = t.messages.at(-1)?.id || 0;
      messages._nextCursor = after;
      button.disabled=true;
      try{
        const page=await api(query(`/threads/${t.id}/messages`,{after,through:t.windowThrough,limit:pageSize,max_bytes:pageBytes}),{project:t.project});
        if(!current())return;
        if (page.has_more && !page.items.some(message => message.id > after)) throw new Error('Newer message cursor did not advance');
        const incoming=[];
        for(const item of page.items){incoming.push(item.truncated?await record(projectPath(`/messages/${item.id}?agent=0`,t.project),item,current):item);if(!current())return;}
        const latest=state.thread;
        latest.messages=[...new Map([...latest.messages,...incoming].map(item=>[item.id,item])).values()].sort((a,b)=>a.id-b.id);
        latest.windowNewer=page.has_more;
        messages._followLatest=false;syncMessageBubbles(latest);button.hidden=!latest.windowNewer;
      }catch(error){if(current())toast(error.message,true);}finally{if(current())button.disabled=false;}
    }

    function updateUnread(id, project, unread, previous) {
      const summary = state.threads.find(t => t.id === id);
      const p = state.projects.find(p => p.id === project) || (state.project?.id===project ? state.project : null);
      const delta = unread - (summary?.unread ?? previous ?? unread);
      if (p) p.unread = Math.max(0, (p.unread || 0) + delta);
      if (state.unreadTotal != null) state.unreadTotal = Math.max(0, state.unreadTotal + delta);
      if (summary) summary.unread = unread;
      if(summary&&state.threadFilter==='unread'&&unread===0){
        const previousPage=state.pages.threads,items=state.threads.filter(thread=>thread.id!==id);
        state.threads=items;
        if(previousPage){state.pages.threads={...previousPage,items,loaded:items.length,total:Math.max(0,(previousPage.total||0)-1),revision:null,sourceRevision:null,pending:null,next_cursor:null};void loadCollection('threads').then(renderThreads,renderThreads);}
      }
      if (state.thread?.id === id && state.thread.project===project && $('#thread-unread')) {
        $('#thread-unread').hidden = !unread;
        setText($('#thread-unread'), `${fmt(unread)} unread · Jump to latest`);
      }
      renderProject(); renderStats(); renderThreads();
    }

    async function markThreadRead() {
      const t = state.thread, messages = $('#messages');
      const through = t?.messages?.at(-1)?.id || 0;
      if (!t?.unread || t.messageWindow || messageTarget || t.loadingNew || t.resume || through <= (t.last_read || 0) || reading.has(localKey(t.id,t.project)) || !messages || !messages.getClientRects().length ||
          !$('#page-threads').classList.contains('active') || document.visibilityState !== 'visible' ||
          !document.hasFocus() || $('dialog[open]') || messages.scrollHeight - messages.scrollTop - messages.clientHeight >= 36) return;
      reading.add(localKey(t.id,t.project));
      try {
        const read = await api(`/threads/${t.id}/read`, { project:t.project,method: 'POST', body: JSON.stringify({ message: through }) });
        if (state.thread?.id === t.id&&state.thread.project===t.project) {
          const previous = state.thread.unread;
          state.thread.last_read = Math.max(state.thread.last_read || 0, read.last_read);
          // Messages can arrive after the snapshot or while this request is pending.
          state.thread.unread = Math.max(read.unread, state.thread.messages.filter(m => m.sender !== 0 && !m.outside_membership && m.id > state.thread.last_read).length);
          $('#thread-read-error').hidden = true;
          updateUnread(t.id, t.project, state.thread.unread, previous);
        }
      } catch (error) {
        if (state.thread?.id === t.id&&state.thread.project===t.project) {
          setText($('#thread-read-error'), `Couldn't save read status: ${error.message}. Retrying automatically.`);
          $('#thread-read-error').hidden = false;
        }
      } finally { reading.delete(localKey(t.id,t.project)); }
    }
