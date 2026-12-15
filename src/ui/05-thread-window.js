    const threadWindows = new Map();
    let threadFocusOrigin = null;
    const maxCachedMessages = 500;
    function rememberThreadWindow() {
      const t = state.thread, box = $('#messages');
      if (!t || !box) return;
      const key = localKey(t.id, t.project);
      threadWindows.delete(key);
      if (t.resume || !t.messages.length) return;
      rememberThreadScroll();
      const scroll = !box._followLatest && box._hiddenScroll;
      const index = scroll ? t.messages.findIndex(m => String(m.id) === scroll.id) : -1;
      let start = index >= 0 ? index : t.messages.length - 1, end = start, remaining = 512 * 1024;
      const reserve = message => {
        const size = message.text?.length || 0;
        if (end - start >= maxCachedMessages || size > remaining) return false;
        remaining -= size;
        return true;
      };
      while (end < t.messages.length && reserve(t.messages[end])) end++;
      if (start === end) return;
      while (start > 0 && reserve(t.messages[start - 1])) start--;
      const later = end < t.messages.length;
      threadWindows.set(key, {
        messages:t.messages.slice(start,end), total:t.total, created_at:t.created_at,
        oldestReached:start === 0 && t.oldestReached, messageWindow:t.messageWindow || later,
        windowThrough:t.messageWindow ? t.windowThrough : t.messages.at(-1).id, windowNewer:t.windowNewer || later,
        targetMessage:t.targetMessage, scroll:index >= 0 ? scroll : null,
      });
      if (threadWindows.size > 8) threadWindows.delete(threadWindows.keys().next().value);
    }
    function resetThread() {
      threadFocusOrigin = null;
      openAtLatest = false;
      rememberThreadWindow();
      saveVisibleDraft();
      closeThreadDialogs();
      messageSizes.disconnect();
      receiptVisibility.disconnect();
      visibleReceiptMessages.clear();
      receiptScope = null;
      recipientPage = null;
      state.selectedThread = null; state.thread = null; threadRequest++;
      messageTarget=null;
      const url=new URL(location.href);url.searchParams.delete('thread');url.searchParams.delete('message');history.replaceState(null,'',url);
      $('.thread-layout').classList.remove('conversation-open');
      $('#thread-main').innerHTML = emptyState('chat', 'Select a thread', 'Open a conversation on the left, or create a new thread to bring your team together.');
    }
    function dismissConversation() {
      const id=state.selectedThread;
      resetThread();
      renderThreads();
      ($(`[data-thread="${id}"]`) || $('#thread-search')).focus({preventScroll:true});
    }
    function focusOpenedThread() {
      if (!threadFocusOrigin) return;
      const origin = threadFocusOrigin;
      threadFocusOrigin = null;
      const choice = threadFocusPreference.value;
      const reply = choice === 'always' || (choice === 'auto' && !compactNavigation.matches && !touchScreen.matches);
      const target = reply && !$('#message-form').hidden ? $('#message-form textarea') : $('#messages');
      const lostFocus = document.activeElement === document.body && !origin.getClientRects().length;
      if ((document.activeElement === origin || lostFocus) && target.getClientRects().length && !document.querySelector('dialog[open]')) {
        target.focus({preventScroll:true});
      }
    }
    document.addEventListener('keydown', event => {
      if (event.key !== 'Escape' || event.defaultPrevented || event.isComposing || event.repeat || $('dialog[open]')) return;
      if (compactNavigation.matches && document.documentElement.dataset.sidebarCollapsed === 'false') return;
      if (!$('#page-threads').classList.contains('active') || !state.selectedThread || !$('#close-thread')?.getClientRects().length) return;
      if (event.target.matches?.('select, input[list]') || event.target.matches?.('input[type=search]') && event.target.value) return;
      event.preventDefault();
      dismissConversation();
    });
    function closeThreadDialogs() {
      restoreReply();
      for (const id of ['members-dialog', 'remove-members-dialog', 'thread-owner-dialog', 'thread-access-dialog', 'message-receipts-dialog']) {
        const dialog = document.getElementById(id);
        dialog._session = (dialog._session || 0) + 1;
        if (dialog.open) dialog.close('cancel');
      }
    }
    function readingAnchor(messages, top) {
      const selection = getSelection();
      if (selection && !selection.isCollapsed) {
        const selected = selection.anchorNode?.parentElement?.closest('[data-message],[data-pending-message]');
        if (selected?.parentElement === messages) {
          const bounds = selected.getBoundingClientRect();
          if (bounds.bottom > top && bounds.top < top + messages.clientHeight) return selected;
        }
      }
      const rows = messages.children;
      let low = 0, high = rows.length;
      while (low < high) {
        const mid = Math.floor((low + high) / 2);
        if (rows[mid].getBoundingClientRect().bottom <= top) low = mid + 1;
        else high = mid;
      }
      while (low < rows.length && !rows[low].matches('[data-message],[data-pending-message]')) low++;
      return rows[low];
    }
    // The bottom of a history page is a continuation point, even when a
    // fast scroll reaches it before the next page has finished loading.
    function followsLatest(messages, thread = state.thread) {
      return !thread?.messageWindow && messages.scrollHeight - messages.scrollTop - messages.clientHeight < 36;
    }
    function rememberThreadScroll() {
      const messages = $('#messages');
      if (!messages?.getClientRects().length) return;
      const bounds = messages.getBoundingClientRect();
      const anchor = readingAnchor(messages,bounds.top);
      messages._followLatest = followsLatest(messages);
      messages._hiddenScroll = {top:messages.scrollTop, id:anchor?.dataset.message, offset:anchor ? anchor.getBoundingClientRect().top - bounds.top : 0};
    }
    function restoreThreadScroll() {
      const messages = $('#messages');
      if (!messages?.getClientRects().length) return;
      const saved = messages._hiddenScroll;
      if (messages._followLatest) {
        if (!saved || !positionFirstUnread(messages)) messages.scrollTop = messages.scrollHeight;
      }
      else if (saved) {
        messages.scrollTop = saved.top;
        const anchor = saved.id && $(`[data-message="${saved.id}"]`, messages);
        if (anchor) messages.scrollTop += anchor.getBoundingClientRect().top - messages.getBoundingClientRect().top - saved.offset;
      }
      messages._lastScrollTop = messages.scrollTop;
      delete messages._hiddenScroll;
    }
