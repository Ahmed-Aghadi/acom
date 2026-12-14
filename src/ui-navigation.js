/* Shared local navigation. Switching panels keeps their DOM, drafts and selections intact. */
(() => {
  'use strict';
  const wide = matchMedia('(min-width:801px)');
  function orient(root) {
    root.setAttribute('aria-orientation', wide.matches ? 'vertical' : 'horizontal');
  }
  wide.addEventListener('change', () => document.querySelectorAll('.section-tabs').forEach(orient));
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
  window.acomNavigation=Object.freeze({tabs,revealInvalid,jumpMenu,pollVisible});
})();
