    // Preserve the message being read when reflow changes the length of earlier messages.
    function changeReadingWidth(change) {
      const visible = $('#messages')?.getClientRects().length;
      if (visible) rememberThreadScroll();
      change();
      if (visible) {
        // Apply a width-dependent metadata switch before measuring the anchor.
        if (layoutPreference.value === 'auto') applyMessageLayout('auto');
        restoreThreadScroll();
      }
    }
    function savePanelPreference(key, value) {
      if (!storeValue(key, value)) toast('Layout applies to this tab only. Browser storage is unavailable.', true);
    }
    const threadLayout = $('.thread-layout');
    threadLayout.dataset.collapsed = String(stored('acom:thread-list-collapsed') === 'true');
    function bindThreadListToggle() {
      const toggle = $('#thread-list-toggle');
      function update() {
        const collapsed = threadLayout.dataset.collapsed === 'true';
        toggle.title = collapsed ? 'Show thread list' : 'Hide thread list';
        toggle.setAttribute('aria-label', toggle.title);
        toggle.setAttribute('aria-expanded', String(!collapsed));
      }
      update();
      toggle.addEventListener('click', () => {
        changeReadingWidth(() => {
          threadLayout.dataset.collapsed = String(threadLayout.dataset.collapsed !== 'true');
          update();
        });
        savePanelPreference('acom:thread-list-collapsed', threadLayout.dataset.collapsed);
      });
    }

    function bindColumnResizer(name, min, max, reserve) {
      const handle = $('#' + name + '-resizer');
      const panel = document.getElementById(handle.getAttribute('aria-controls'));
      const container = handle.parentElement;
      const property = '--' + name + '-width', key = 'acom:' + name + '-width';
      const width = () => Math.round(panel.getBoundingClientRect().width);
      const limit = () => Math.max(min, Math.min(max, container.clientWidth - reserve));
      const clamp = value => Math.max(min, Math.min(limit(), Math.round(value)));
      const initial = Number(stored(key));
      if (Number.isInteger(initial) && initial >= min && initial <= max) container.style.setProperty(property, initial + 'px');
      // CSS limits the rendered width without overwriting the choice for larger windows.
      container.style.setProperty('--column-min', min + 'px');
      container.style.setProperty('--column-max', max + 'px');
      container.style.setProperty('--column-reserve', reserve + 'px');
      handle.title = 'Drag or use the arrow keys to resize. Double-click or press Enter to reset.';
      handle.setAttribute('aria-description', handle.title);
      handle.setAttribute('aria-valuemin', min);
      function announce() {
        if (!handle.getClientRects().length) return;
        handle.setAttribute('aria-valuemax', limit());
        handle.setAttribute('aria-valuenow', width());
      }
      const sizes = new ResizeObserver(announce);
      sizes.observe(panel);
      sizes.observe(container);
      let drag;
      function apply(value) {
        changeReadingWidth(() => container.style.setProperty(property, value));
        announce();
      }
      function save() {
        const size = container.style.getPropertyValue(property);
        savePanelPreference(key, size ? String(parseInt(size, 10)) : null);
      }
      function setWidth(value) {
        apply(value === null ? '' : clamp(value) + 'px');
        save();
      }
      handle.addEventListener('dblclick', () => setWidth(null));
      handle.addEventListener('keydown', event => {
        if (drag || event.ctrlKey || event.metaKey || event.altKey) return;
        const step = event.shiftKey ? 1 : 16;
        switch (event.key) {
          case 'ArrowLeft': setWidth(width() - step); break;
          case 'ArrowRight': setWidth(width() + step); break;
          case 'Home': setWidth(min); break;
          case 'End': setWidth(limit()); break;
          case 'Enter': setWidth(null); break;
          default: return;
        }
        event.preventDefault();
      });
      handle.addEventListener('pointerdown', event => {
        if (drag || !event.isPrimary || event.button !== 0) return;
        handle.setPointerCapture(event.pointerId);
        drag = {id:event.pointerId, x:event.clientX, width:width(), before:container.style.getPropertyValue(property)};
        handle.classList.add('dragging');
      });
      function draw() {
        drag.frame = null;
        const next = clamp(drag.width + drag.delta);
        if (next !== width()) apply(next + 'px');
      }
      handle.addEventListener('pointermove', event => {
        if (event.pointerId !== drag?.id) return;
        drag.delta = event.clientX - drag.x;
        drag.frame ??= requestAnimationFrame(draw);
      });
      function finish(event) {
        if (event.pointerId !== drag?.id) return;
        if (drag.frame != null) {
          cancelAnimationFrame(drag.frame);
          if (event.type === 'pointerup') draw();
        }
        const previous = drag.before;
        drag = null;
        handle.classList.remove('dragging');
        if (previous === container.style.getPropertyValue(property)) return;
        if (event.type === 'pointerup') save();
        else apply(previous);
      }
      handle.addEventListener('pointerup', finish);
      handle.addEventListener('lostpointercapture', finish);
      handle.addEventListener('pointercancel', finish);
    }
    bindColumnResizer('sidebar', 204, 420, 592);
    bindColumnResizer('thread-list', 256, 560, 336);

    const replyEditor = $('#reply-editor');
    function showReplyDelivery(form, text, error = false) {
      if (!replyEditor.open || !replyEditor.contains(form)) return false;
      const status = $('#reply-delivery');
      status.hidden = !text;
      status.classList.toggle('inline-error', error);
      status.textContent = text;
      return true;
    }
    // Each layout wraps text differently. Keep the reader's position independent
    // of the caret, which may be much further down an unfinished draft.
    function rememberReplyPosition(field) {
      const distance = field.scrollHeight - field.clientHeight;
      if (distance > 0) field._progress = field.scrollTop / distance;
      else if (field.selectionEnd !== field._caret) field._progress = field.selectionEnd / Math.max(field.value.length, 1);
      field._caret = field.selectionEnd;
    }
    function restoreReplyPosition(field) {
      field.scrollTop = (field._progress || 0) * (field.scrollHeight - field.clientHeight);
    }
    function expandReply() {
      const form = $('#message-form');
      if (!form || form.hidden || replyEditor.open) return;
      const field = form.elements.text;
      const selection = [field.selectionStart, field.selectionEnd, field.selectionDirection];
      rememberReplyPosition(field);
      field.onscroll = () => {
        if (replyEditor.open) rememberReplyPosition(field);
      };
      // Leave the timeline the same height and move the real form so edits, tags
      // and in-flight saves still have a single owner.
      const space = document.createElement('div');
      space.style.flex = '0 0 ' + form.getBoundingClientRect().height + 'px';
      form.replaceWith(space);
      replyEditor._space = space;
      replyEditor.append(form);
      setText($('#reply-editor-title'), 'Reply to ' + $('.thread-heading h2').textContent);
      openDialog(replyEditor);
      showReplyDelivery(form, $('button[type=submit]', form).disabled ? deliveryLabels.sending : '');
      field.focus({preventScroll:true});
      field.setSelectionRange(...selection);
      restoreReplyPosition(field);
    }
    function restoreReply() {
      if (replyEditor.open) replyEditor.close();
      const form = $('#message-form', replyEditor);
      if (!form) return;
      const space = replyEditor._space;
      replyEditor._space = null;
      form.elements.text.onscroll = null;
      if (!space?.isConnected) { form.remove(); return; }
      space.replaceWith(form);
      restoreReplyPosition(form.elements.text);
      if (document.activeElement === document.body) $('#expand-reply').focus({preventScroll:true});
    }
    replyEditor.addEventListener('beforetoggle', event => {
      if (event.newState === 'closed') rememberReplyPosition($('#message-form textarea', replyEditor));
    });
    replyEditor.addEventListener('close', () => {
      if (!replyEditor.open) restoreReply();
    });

    // Some mobile browsers move or shorten only the visual viewport for a
    // keyboard. Keep pinch zoom independent of the layout viewport.
    if (window.visualViewport) {
      let frame;
      function updateViewport() {
        frame = null;
        const view = window.visualViewport;
        const keyboard = compactNavigation.matches && view.scale === 1 && innerHeight - view.height > 60;
        const style = document.documentElement.style;
        style.setProperty('--visible-height', keyboard ? view.height + 'px' : '');
        style.setProperty('--visible-top', keyboard ? view.offsetTop + 'px' : '');
        document.documentElement.toggleAttribute('data-keyboard', keyboard);
      }
      const schedule = () => { frame ??= requestAnimationFrame(updateViewport); };
      visualViewport.addEventListener('resize', schedule);
      visualViewport.addEventListener('scroll', schedule);
      window.addEventListener('resize', schedule);
      updateViewport();
    }
