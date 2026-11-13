/* Shared local navigation. Switching panels keeps their DOM, drafts and selections intact. */
(() => {
  'use strict';
  function tabs(root, items, {selected=items[0]?.id, onSelect=()=>{}}={}) {
    root.classList.add('section-tabs');
    root.setAttribute('role','tablist');
    const buttons=items.map(({id,label,panel})=>{
      const button=document.createElement('button');
      button.type='button';button.id=`${root.id}-${id}`;button.textContent=label;
      button.setAttribute('role','tab');button.setAttribute('aria-controls',panel.id);
      panel.setAttribute('role','tabpanel');panel.setAttribute('aria-labelledby',button.id);
      panel.tabIndex=0;
      button.addEventListener('click',()=>select(id));
      button.addEventListener('keydown',event=>{
        const index=buttons.indexOf(button);
        const next=event.key==='Home'?0:event.key==='End'?items.length-1:event.key==='ArrowRight'?(index+1)%items.length:event.key==='ArrowLeft'?(index+items.length-1)%items.length:null;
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
  window.acomNavigation=Object.freeze({tabs,revealInvalid});
})();
