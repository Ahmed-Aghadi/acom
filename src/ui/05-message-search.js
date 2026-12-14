    const messageSearch = (() => {
      const form=$('#message-search-form'), dialog=$('#message-search-dialog');
      const results=$('#message-search-results'), more=$('#message-search-more'), previousButton=$('#message-search-previous');
      let sequence=0, pending=false, currentPage=null;
      function highlightSnippet(text,term) {
        if(!term)return esc(text);
        const source=String(text),lower=source.toLowerCase(),needle=term.toLowerCase(),starts=[],ends=[];let position=0;
        for(const char of source){const folded=char.toLowerCase();for(let i=0;i<folded.length;i++){starts.push(position);ends.push(position+char.length);}position+=char.length;}
        let offset=0,foldedOffset=0,html='',index;
        while((index=lower.indexOf(needle,foldedOffset))>=0){const start=starts[index],end=ends[index+needle.length-1];if(start>=offset){html+=esc(source.slice(offset,start))+`<mark>${esc(source.slice(start,end))}</mark>`;offset=end;}foldedOffset=index+needle.length;}
        return html+esc(source.slice(offset));
      }
      function openMessageSearch(scope='all') {
        if(!state.selectedProject){toast('Select a project first.',true);return;}
        form.elements.scope.querySelector('[value=thread]').disabled=!state.selectedThread;
        form.elements.scope.value=scope==='thread'&&state.selectedThread?'thread':'all';
        clearResults();
        syncMessageSearchScope();openDialog(dialog);form.elements.query.focus();
      }
      function syncMessageSearchScope() {
        form.elements.threads.disabled=form.elements.scope.value==='thread';
        form.elements.tag.disabled=form.elements.mode.value!=='text';
        form.elements.query.placeholder=form.elements.mode.value==='id'?'Exact message ID':form.elements.mode.value==='tag'?'Exact tag, case sensitive':'Literal text, including code';
        const count=['tag','sender','threads','from','to'].filter(key=>!form.elements[key].disabled&&form.elements[key].value!=='').length;
        setText($('#message-search-form > details > summary'),`More search filters${count?` (${count} set)`:''}`);
      }
      async function searchMessages(direction='new') {
        const project=state.selectedProject;
        if(!project||!form.reportValidity())return;
        let filters;
        try {
          const data=new FormData(form),mode=data.get('mode'),value=data.get('query');
          filters=mode==='id'?{id:entityId(value)}:mode==='tag'?{tag:value}:{text:value};
          if(mode==='text'&&data.get('tag'))filters.tag=data.get('tag');
          if(data.get('scope')==='thread'){if(!state.selectedThread)throw new Error('Open a thread first.');filters.thread=state.selectedThread;}
          else if(data.get('threads')?.trim()){filters.threads=idList(data.get('threads'));if(filters.threads.split(',').includes('0'))throw new Error('Thread IDs must be positive.');}
          if(data.get('sender')!=='')filters.sender=entityId(data.get('sender'),true);
          for(const key of ['from','to'])if(data.get(key)){const stamp=new Date(data.get(key)).getTime()/1000;if(!Number.isSafeInteger(stamp)||stamp<0)throw new Error('Enter a valid date.');filters[key]=stamp;}
          if(filters.from!=null&&filters.to!=null&&filters.from>filters.to)throw new Error('From must not be later than To.');
        }catch(error){setText($('#message-search-status'),error.message);return;}
        const scope=JSON.stringify([project,filters]);
        if (currentPage && currentPage.scope!==scope) clearResults();
        const previous=currentPage?.result;
        if (direction!=='new' && !previous) return;
        let bounds={};
        const history=direction==='new'?[]:currentPage.history.slice();
        if(direction==='more'){if(!previous?.has_more||pending)return;history.push(currentPage.bounds);bounds={before:previous.next_before,through:previous.through,revision:previous.revision};}
        else if(direction==='previous'){if(!history.length||pending)return;bounds=history.pop();}
        const request=++sequence;
        pending=true;
        const current=()=>request===sequence&&project===state.selectedProject&&dialog.open;
        results.setAttribute('aria-busy','true');setText($('#message-search-status'),'Searching complete stored history…');
        try {
          const result=await api(query('/messages/search',{...filters,...bounds,viewer:0,limit:pageSize,max_bytes:pageBytes}),{project});
          if(!current())return;
          // Cursor, history and rows describe the same successful response.
          currentPage={scope,result,history,bounds:{...bounds,through:result.through,revision:result.revision}};
          clearContent(results);
          setHTML(results,result.items.map(message=>`<button type="button" class="message-search-result" data-message-result="${message.id}" data-result-thread="${message.thread}"><strong>${esc(message.title)} · Thread #${message.thread} · Message #${message.id}</strong><span class="meta">${esc(who(message.sender))} · ${esc(when(message.at))}</span><div class="message-search-snippet">${highlightSnippet(message.snippet||'',filters.text)}</div></button>`).join('')||`<div class="empty">No messages match this search.${filters.id&&filters.thread?'<p><button type="button" id="message-search-all">Search all threads for this ID</button></p>':''}</div>`);
          results.scrollTop=0;setText($('#message-search-status'),`${fmt(result.total)} matching message${result.total===1?'':'s'} · Previews do not mark messages read.`);
          more.hidden=!result.has_more;previousButton.hidden=!currentPage.history.length;
        }catch(error){if(current()){
          setText($('#message-search-status'),`${error.message}${error.status===409?' Search again for current results.':''}`);
          more.hidden=error.status===409||!previous?.has_more;
          previousButton.hidden=error.status===409||!currentPage?.history.length;
        }}
        finally{if(request===sequence){pending=false;results.setAttribute('aria-busy','false');}}
      }
      form.addEventListener('submit',event=>{event.preventDefault();void searchMessages();});
      $('#message-search-form > details').insertAdjacentHTML('beforeend','<button type="button" class="small" id="message-search-clear-filters" style="margin-top:10px">Clear search filters</button>');
      function clearResults(status='Search complete stored history. Previews do not mark messages read.') {
        sequence++;
        pending=false;
        currentPage=null;
        clearContent(results);
        results.setAttribute('aria-busy','false');
        more.hidden=true;
        previousButton.hidden=true;
        setText($('#message-search-status'),status);
      }
      function reset() {
        if (dialog.open) dialog.close();
        clearResults();
      }
      form.addEventListener('input',()=>{
        clearResults('Search changed. Select Search to update results.');
        syncMessageSearchScope();
      });
      dialog.addEventListener('close',()=>{
        if (!dialog.open) clearResults();
      });
      dialog.addEventListener('keydown',event=>{if(event.key==='Escape'&&!event.isComposing){event.preventDefault();dialog.close('cancel');}});
      dialog.addEventListener('click',async event=>{
        if(event.target.closest('[data-close-search]')){dialog.close();return;}
        if(event.target.closest('#message-search-more')){await searchMessages('more');return;}
        if(event.target.closest('#message-search-previous')){await searchMessages('previous');return;}
        if(event.target.closest('#message-search-all')){form.elements.scope.value='all';form.elements.threads.value='';syncMessageSearchScope();await searchMessages();return;}
        if(event.target.closest('#message-search-clear-filters')){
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
        if(searchResult){dialog.close();await openThreadReference(Number(searchResult.dataset.resultThread),{message:Number(searchResult.dataset.messageResult)});return;}
      });
      return {open:openMessageSearch, reset};
    })();
