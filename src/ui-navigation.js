/* Shared local navigation. Switching panels keeps their DOM, drafts and selections intact. */
(() => {
  'use strict';
  const compactNavigation = matchMedia('(max-width: 800px), (max-width: 1000px) and (pointer: coarse)');
  function orient(root) {
    root.setAttribute('aria-orientation', compactNavigation.matches ? 'horizontal' : 'vertical');
  }
  compactNavigation.addEventListener('change', () => document.querySelectorAll('.section-tabs').forEach(orient));
  function tabs(root, items, {selected=items[0]?.id, onSelect=()=>{}}={}) {
    root.classList.add('section-tabs');
    root.setAttribute('role','tablist');
    orient(root);
    const buttons=items.map(({id,label,panel})=>{
      const button=document.createElement('button');
      button.type='button';button.id=`${root.id}-${id}`;button.textContent=label;
      button.setAttribute('role','tab');button.setAttribute('aria-controls',panel.id);
      panel.setAttribute('role','tabpanel');panel.setAttribute('aria-labelledby',button.id);
      panel.tabIndex=0;
      button.addEventListener('click',()=>select(id));
      button.addEventListener('keydown',event=>{
        const index=buttons.indexOf(button);
        const vertical = root.getAttribute('aria-orientation') === 'vertical';
        const nextKey = vertical ? 'ArrowDown' : 'ArrowRight';
        const prevKey = vertical ? 'ArrowUp' : 'ArrowLeft';
        const next=event.key==='Home'?0:event.key==='End'?items.length-1:event.key===nextKey?(index+1)%items.length:event.key===prevKey?(index+items.length-1)%items.length:null;
        if(next===null)return;
        event.preventDefault();buttons[next].focus();select(items[next].id);
      });
      return button;
    });
    root.replaceChildren(...buttons);
    let current;
    function select(id, {notify=true}={}) {
      if(!items.some(item=>item.id===id))return;
      const changed=current!==id;current=id;
      items.forEach((item,index)=>{
        const active=item.id===id;
        item.panel.hidden=!active;
        buttons[index].setAttribute('aria-selected',String(active));buttons[index].tabIndex=active?0:-1;
      });
      if(changed&&notify)onSelect(id);
    }
    select(items.some(item=>item.id===selected)?selected:items[0]?.id,{notify:false});
    return {select,get selected(){return current;}};
  }
  function revealInvalid(form, reveal) {
    let pending=false;
    form.addEventListener('invalid',event=>{
      if(pending)return;
      pending=true;
      // Native validation emits an event for every invalid control before focusing the first.
      setTimeout(()=>pending=false,0);
      reveal(event.target);
    },true);
  }
  // A fixed list of destinations. Filtering it never starts a server search or
  // invokes a control, and navigation reuses the same paths as the sidebar.
  function jumpMenu(button, dialog, open, destinations) {
    const input=dialog.querySelector('[role=combobox]');
    const list=dialog.querySelector('[role=listbox]');
    const empty=dialog.querySelector('[role=status]');
    let matches=[], selected=0;

    function highlight(index) {
      if (!matches.length) {input.removeAttribute('aria-activedescendant');return;}
      selected=(index+matches.length)%matches.length;
      [...list.children].forEach((node,i)=>node.setAttribute('aria-selected',String(i===selected)));
      const active=list.children[selected];
      input.setAttribute('aria-activedescendant',active.id);
      active.scrollIntoView({block:'nearest'});
    }
    function choose(index) {
      if (!matches[index]) return;
      dialog.close();
      matches[index].go();
    }
    function filter() {
      const terms=input.value.trim().toLowerCase().split(/\s+/);
      matches=destinations.filter(({title,section,keywords})=>{
        const text=[title,section,keywords].join(' ').toLowerCase();
        return terms.every(term=>text.includes(term));
      });
      const titleMatch=entry=>terms.every(term=>entry.title.toLowerCase().includes(term));
      matches.sort((a,b)=>Number(titleMatch(b))-Number(titleMatch(a)));
      list.replaceChildren(...matches.map(({title,section},i)=>{
        const item=document.createElement('div');
        item.setAttribute('role','option');
        item.id='jump-option-'+i;
        const label=document.createElement('span'), meta=document.createElement('span');
        label.textContent=title;meta.textContent=section;meta.className='meta';
        item.append(label,meta);
        item.onclick=()=>choose(i);
        return item;
      }));
      empty.hidden=!!matches.length;
      highlight(0);
    }
    function show(){
      input.value='';
      open(dialog);
      filter();
      input.focus({preventScroll:true});
    }
    button.addEventListener('click',show);
    input.addEventListener('input',filter);
    input.addEventListener('keydown',event=>{
      if(event.isComposing)return;
      if(event.key==='ArrowDown'||event.key==='ArrowUp'){
        event.preventDefault();
        highlight(selected+(event.key==='ArrowUp'?-1:1));
      }else if(event.key==='Enter'){
        event.preventDefault();
        if(!event.repeat)choose(selected);
      }
    });
    document.addEventListener('keydown',event=>{
      if(event.key.toLowerCase()!=='k'||!(event.ctrlKey||event.metaKey)||event.shiftKey||event.altKey
        ||event.repeat||event.isComposing||event.defaultPrevented||document.querySelector('dialog[open]')
        ||event.target.closest?.('input,textarea,select,[contenteditable]'))return;
      event.preventDefault();
      show();
    });
  }
  // During navigation WebKit can still report a visible document after it
  // stops accepting fetches. Wait for a frame and recheck the active view.
  function pollVisible(delay, ready, read) {
    let frame = null;
    const eligible = () => document.visibilityState === 'visible' && ready();
    const timer = setInterval(() => {
      if (frame !== null || !eligible()) return;
      frame = requestAnimationFrame(() => {
        frame = null;
        if (eligible()) read();
      });
    }, delay);
    return () => {
      clearInterval(timer);
      if (frame !== null) cancelAnimationFrame(frame);
    };
  }
  // DOM order need not match modal order, and disabling the focused button
  // can leave document.body active while a nested dialog is still on top.
  let dialogLayer = 0;
  function openDialog(dialog) {
    if (!dialog.open) dialog._layer = ++dialogLayer;
    dialog._session = (dialog._session || 0) + 1;
    dialog.showModal();
    dialog.scrollTop = 0;
  }
  function activeDialog() {
    let top = null;
    for (const dialog of document.querySelectorAll('dialog[open]')) {
      if (!top || dialog._layer > top._layer) top = dialog;
    }
    return top;
  }
  // Trigger once per cursor and only when moving toward that end. Scrolling
  // away and back permits another attempt after a failed request.
  function pageNearEdge(box, button, cursor, top, previous, fromTop = false) {
    const gap = box.scrollHeight - box.clientHeight - top;
    const key = fromTop ? '_olderCursor' : '_nextCursor';
    if ((fromTop ? top : gap) > Math.min(fromTop ? 320 : 240, box.clientHeight / 2)) {
      delete box[key];
      return;
    }
    if ((fromTop ? top >= previous || gap <= 1 : top <= previous) ||
        cursor == null || cursor === box[key] || document.hidden || button.hidden ||
        button.disabled || button.getAttribute('aria-busy') === 'true' || !button.getClientRects().length) return;
    const dialog = activeDialog();
    if (dialog && !dialog.contains(box)) return;
    box[key] = cursor;
    button.click();
  }
  function bindPageScroll(box, button, cursor, {fromTop = false} = {}) {
    const target = box === document.scrollingElement ? document : box;
    box._timelineTop = box.scrollTop;
    const scroll = () => {
      const top = Math.max(0, box.scrollTop), previous = box._timelineTop;
      box._timelineTop = top;
      pageNearEdge(box, button, cursor(), top, previous, fromTop);
    };
    target.addEventListener('scroll', scroll, {passive:true});
    return () => target.removeEventListener('scroll', scroll);
  }
  // A changed snapshot invalidates its cursor. Rebuild the window the
  // reader already opened before publishing any rows from the new revision.
  async function readPages({page, more, current, cursorPage = false, limit, read, progress}) {
    const cursor = row => cursorPage ? row.next_cursor : row.next_before;
    const fetchPage = async previous => {
      if (previous && cursor(previous) == null) throw new Error('Missing collection cursor');
      const position = !previous ? {since:more ? null : page?.revision} : cursorPage
        ? {cursor:previous.next_cursor, revision:previous.revision}
        : {before:previous.next_before, through:previous.through, revision:previous.revision};
      const next = await read(position);
      if (previous && next.has_more && cursor(next) === cursor(previous)) throw new Error('Collection cursor did not advance');
      return next;
    };
    for (let attempt = 0; attempt < 3 && current(); attempt++) {
      try {
        const direct = more && page?.has_more && attempt === 0;
        const first = await fetchPage(direct ? page : null);
        if (!current() || first.unchanged) return first;
        const items = direct ? [...page.items, ...first.items] : [...first.items];
        const target = progress ? Infinity : direct ? items.length : (page?.items.length || 0) + (more ? limit : 0);
        let next = first;
        while (next.has_more && items.length < target) {
          progress?.(items.length, next.total);
          next = await fetchPage(next);
          if (!current()) return;
          items.push(...next.items);
        }
        return {first, next, direct, items:[...new Map(items.map(item => [item.id, item])).values()]};
      } catch (error) { if (!current()) return; if (error.status !== 409 || attempt === 2) throw error; }
    }
  }
  window.acomNavigation=Object.freeze({compactNavigation,tabs,revealInvalid,jumpMenu,pollVisible,openDialog,activeDialog,pageNearEdge,bindPageScroll,readPages});
})();
