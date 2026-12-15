    const reading = new Map();

    async function unreadOpeningPage({id, project, first_unread:message, latest_message:through}) {
      // Context is centered. For a short unread tail, even allowing for
      // project-wide ID gaps, avoid fetching a whole page of older replies.
      const limit = Math.min(pageSize, 2 * (through - message + 1));
      const page = await api(query(`/threads/${id}/messages/context`, {message, agent:0, limit, max_bytes:pageBytes}), {project});
      // If the tail changed, fall back to paging through the original snapshot.
      if (page.through !== through) return null;
      const start = page.items.findIndex(m => m.id === message);
      if (start < 0) throw new Error('Unread message missing from context');
      const previous = page.items[start - 1];
      return {
        ...page, items:page.items.slice(previous && !previous.truncated ? start - 1 : start),
        has_more:page.has_newer, next_after:page.newest,
      };
    }

    // Message IDs are project-wide. The next incoming reply can be several
    // IDs away, with own and outside-membership messages in between.
    function nextReply(thread, after) {
      const rows = thread.messages;
      let low = 0, high = rows.length;
      while (low < high) {
        const mid = Math.floor((low + high) / 2);
        if (rows[mid].id <= after) low = mid + 1;
        else high = mid;
      }
      while (low < rows.length && (rows[low].sender === 0 || rows[low].outside_membership)) low++;
      return low;
    }

    function firstUnreadId(thread, seen = 0) {
      const after = Math.max(thread.last_read || 0, seen);
      return thread.first_unread > after ? thread.first_unread : thread.messages[nextReply(thread, after)]?.id;
    }

    function firstUnreadNode(box, thread, seen) {
      if (!thread?.unread) return null;
      const id = firstUnreadId(thread, seen);
      return id ? $(`[data-message="${id}"]`, box) : null;
    }

    function positionFirstUnread(box, seen) {
      const thread = state.thread;
      if (!box?.getClientRects().length || thread?.messageWindow) return false;
      const row = firstUnreadNode(box, thread, seen);
      if (!row) {
        // Another device may have read beyond the end of our cached pages.
        box._alignUnread = !!(thread.unread && thread.resume);
        box._lastScrollTop = box.scrollTop;
        return false;
      }
      const previous = row.previousElementSibling;
      const start = previous?.matches('[data-unread-divider]') ? previous : row;
      const context = Math.min(80, box.clientHeight * .16);
      box.scrollTop += start.getBoundingClientRect().top - box.getBoundingClientRect().top - context;
      box._lastScrollTop = box.scrollTop;
      // Match the live scroll threshold. A small first page may still count
      // as following the tail even when there is room below the divider.
      box._followLatest = followsLatest(box, thread);
      box._alignUnread = !!thread.resume && box._followLatest;
      return true;
    }

    function syncUnreadNavigation(box, thread) {
      const button = $('#thread-first-unread');
      const row = firstUnreadNode(box, thread);
      const area = box.getBoundingClientRect(), rect = row?.getBoundingClientRect();
      button.hidden = !thread.unread || (!thread.messageWindow && (!rect || (rect.bottom > area.top && rect.top < area.bottom)));
      if (!button.hidden) setText(button, thread.messageWindow ? 'First unread' : (rect.bottom <= area.top ? '↑ First unread' : '↓ First unread'));
    }

    function visibleReadThrough(box, thread, after) {
      const area = box.getBoundingClientRect();
      let through = after;
      for (let i = nextReply(thread, after); i < thread.messages.length; i++) {
        const message = thread.messages[i];
        const row = $(`[data-message="${message.id}"]`, box);
        const bounds = row?.getBoundingClientRect();
        // Do not cross a skipped reply or count the start of a long one.
        if (bounds && bounds.bottom > area.bottom + 1) break;
        if (!bounds || bounds.bottom <= area.top) {
          if (message.sender === 0 || message.outside_membership) continue;
          break;
        }
        through = message.id;
      }
      return through;
    }

    function markThreadRead({latest = false} = {}) {
      const t = state.thread, box = $('#messages');
      if (!t?.unread || !box?.getClientRects().length) return;
      syncUnreadNavigation(box, t);
      // A live poll can overlap an explicit jump through the already loaded
      // snapshot. Never jump across an incomplete page sequence.
      if (t.messageWindow || messageTarget || (t.loadingNew && !latest) || t.resume || !t.members?.includes(0) ||
          !$('#page-threads').classList.contains('active') || document.visibilityState !== 'visible' ||
          !document.hasFocus() || $('dialog[open]') || box.closest('[inert]')) return;
      const saved = t.last_read || 0;
      const key = localKey(t.id, t.project);
      const pending = reading.get(key);
      const after = Math.max(saved, box._seenThrough || 0);
      const through = latest ? t.messages.at(-1)?.id : visibleReadThrough(box, t, after);
      if (!(through > saved)) return;
      box._seenThrough = through;
      if (pending) {
        pending.box = box;
        pending.through = Math.max(pending.through, through);
        if (!latest) return;
        pending.latest = true;
        if (!pending.timer) return;
        clearTimeout(pending.timer);
        return saveReadProgress(pending);
      }
      // Only queue a position observed in this focused view. A delayed save
      // must never inspect a different thread or include a later arrival.
      return scheduleReadProgress({key, box, project:t.project, id:t.id, through, latest});
    }

    function scheduleReadProgress(job) {
      reading.set(job.key, job);
      const delay = job.latest ? 0 : (job.box._nextRead || 0) - performance.now();
      if (delay > 0) job.timer = setTimeout(() => saveReadProgress(job), delay);
      else return saveReadProgress(job);
    }

    async function saveReadProgress(job) {
      const {key, box, project, id, through} = job;
      job.timer = null;
      job.latest = false;
      const current = () => job.box === $('#messages') && state.thread?.id === id && state.thread.project === project;
      box._nextRead = performance.now() + 300;
      let read;
      try {
        read = await api(`/threads/${id}/read`, {project, method:'POST', body:JSON.stringify({message:through}), signal:AbortSignal.timeout(15000)});
        if (!Number.isSafeInteger(read.last_read) || read.last_read < through || !Number.isSafeInteger(read.unread) || read.unread < 0) {
          throw new Error('Invalid read receipt');
        }
        if (current()) {
          const thread = state.thread;
          $('#thread-read-error').hidden = true;
          if (read.last_read >= (thread.last_read || 0)) {
            const previous = thread.unread;
            thread.last_read = read.last_read;
            // Messages can arrive after the snapshot or while the save is pending.
            thread.unread = Math.max(read.unread, thread.messages.filter(m => m.sender !== 0 && !m.outside_membership && m.id > thread.last_read).length);
            updateUnread(id, project, thread.unread, previous);
            syncUnreadNavigation(job.box, thread);
          }
        }
      } catch (error) {
        if (current() && (state.thread.last_read || 0) < through) {
          setText($('#thread-read-error'), `Couldn't save read status: ${error.message}. Retrying automatically.`);
          $('#thread-read-error').hidden = false;
        }
        return;
      } finally { reading.delete(key); }
      if (job.through > read.last_read) return scheduleReadProgress(job);
    }
