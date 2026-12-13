(function () {
  'use strict';

  const styleId='acom-backup-history-style';
  if(!document.getElementById(styleId)) {
    const style=document.createElement('style');
    style.id=styleId;
    style.textContent=`
      .abh{border-top:1px solid var(--line);margin-top:12px;padding-top:12px;color:var(--ink);min-width:0}
      .abh button{min-height:32px;padding:5px 10px}
      .abh-toggle{font-weight:600;color:var(--accent)!important}
      .abh-body{display:grid;gap:14px;padding:12px 0 4px;min-width:0}
      .abh-note,.abh-status,.abh-meta{color:var(--muted);font-size:12px;overflow-wrap:anywhere}
      .abh-status[role=alert]{color:var(--danger)}
      .abh-heading{font-size:13px;font-weight:600;margin:0 0 7px}
      .abh-list{display:grid;gap:7px;min-width:0}
      .abh-revision{display:block;width:100%;text-align:left;white-space:normal;overflow-wrap:anywhere}
      .abh-revision[aria-pressed=true]{border-color:var(--accent);background:var(--surface)}
      .abh-change,.abh-recovery,.abh-cleanup,.abh-compare{border:1px solid var(--line);border-radius:8px;padding:10px;min-width:0;overflow-wrap:anywhere}
      .abh-change{display:grid;gap:6px}
      .abh-kind{font-weight:600}
      .abh-actions{display:flex;flex-wrap:wrap;align-items:center;gap:8px}
      .abh-compare-grid{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:10px}
      .abh-compare-grid pre,.abh-recovery code{display:block;max-width:100%;overflow:auto;padding:8px;background:var(--surface);border-radius:5px;font:12px/1.5 var(--mono);white-space:pre-wrap;overflow-wrap:anywhere}
      .abh-compare-grid pre{max-height:220px}
      .abh-compare-grid mark{color:inherit;background:color-mix(in srgb,var(--warn,#d97706) 26%,transparent);border-bottom:2px solid var(--warn,#d97706)}
      .abh-compare-grid summary{cursor:pointer;color:var(--accent);font-size:12px;padding:4px 0}
      .abh-compare-grid details{min-width:0}
      .abh-cleanup input{max-width:100%;padding:6px;border:1px solid var(--line);border-radius:5px;background:var(--panel);color:var(--ink)}
      .abh-cleanup .abh-delete{color:var(--danger)}
      @media(max-width:600px){.abh-compare-grid{grid-template-columns:minmax(0,1fr)}}`;
    document.head.appendChild(style);
  }

  const element=(tag,className,text)=>{
    const node=document.createElement(tag);
    if(className)node.className=className;
    if(text!==undefined)node.textContent=String(text);
    return node;
  };
  const add=(parent,...children)=>{for(const child of children)if(child)parent.appendChild(child);return parent;};
  const validId=value=>Number.isSafeInteger(Number(value))&&Number(value)>0?Number(value):null;
  const count=(value,unit)=>Number.isSafeInteger(value)&&value>=0
    ? value.toLocaleString()+' '+unit+(value===1?'':'s')
    : (unit==='byte'?'size':unit+' count')+' unavailable';
  const bytes=value=>count(value,'byte');
  const time=value=>{
    const date=new Date(Number.isFinite(value)?value*1000:NaN);
    const label=Number.isFinite(date.valueOf())?date.toLocaleString(undefined,{dateStyle:'medium',timeStyle:'short'}):'Date unavailable';
    const node=element('time','',label);
    if(Number.isFinite(date.valueOf()))node.dateTime=date.toISOString();
    return node;
  };
  const pathPart=value=>encodeURIComponent(String(value));
  const kinds={added:'Added file',append:'Append',rewrite:'Rewrite',truncation:'Truncation',truncate:'Truncation',sidecar_difference:'Sidecar difference',sidecar:'Sidecar difference',removal:'Removed file',removed:'Removed file'};
  const labelKind=value=>kinds[value]||String(value||'Change').replaceAll('_',' ');
  const toHexText=hex=>{
    if(typeof hex!=='string'||hex.length%2||!/^(?:[0-9a-f]{2})*$/i.test(hex))return '';
    const octets=new Uint8Array(hex.match(/../g)?.map(pair=>parseInt(pair,16))||[]);
    return new TextDecoder('utf-8',{fatal:false}).decode(octets);
  };

  function mount(root,options) {
    if(!(root instanceof Element))throw new TypeError('History root is required');
    const {project,agent,session,request,recoverCommand,issue}=options||{};
    const changeId=validId(issue?.change_id);
    const issueChange=row=>changeId!=null && row.id===changeId
      && row.revision===issue.revision && row.before_revision===issue.previous;
    if(!project||!validId(agent)||!session||typeof request!=='function'||typeof recoverCommand!=='function')throw new TypeError('History context is incomplete');
    const base=`/agents/${agent}/backups/${pathPart(session)}`;
    const shell=element('section','abh');
    const toggle=element('button','abh-toggle','Review versions');
    toggle.type='button';toggle.setAttribute('aria-expanded','false');
    const body=element('div','abh-body');body.hidden=true;
    add(shell,toggle,body);root.appendChild(shell);
    const state={open:false,dead:false,epoch:0,loading:false,revLoading:false,changeLoading:false,revisions:[],changes:[],revNext:null,changeNext:null,revMore:false,changeMore:false,loaded:false,selected:null,targetChecked:false,missing:false,error:'',preview:null,confirmText:'',compare:null,compareKey:null,compareLoading:false,pruning:false};
    const current=epoch=>!state.dead&&state.epoch===epoch;
    const status=(message,alert=false)=>{const node=element('p','abh-status',message);node.setAttribute('role',alert?'alert':'status');return node;};
    const button=(name,action,key)=>{const node=element('button','',name);node.type='button';if(key)node.dataset.key=key;node.addEventListener('click',action);return node;};
    const pagePath=(kind,after)=>`${base}/${kind}?limit=20&max_bytes=16000${after!=null?`&after=${encodeURIComponent(after)}`:''}`;
    const selectedRow=()=>state.revisions.find(row=>Number(row.revision)===state.selected);
    function preserve(render) {
      const active=document.activeElement;
      const key=shell.contains(active)?active.dataset.key:null;
      const selection=active instanceof HTMLInputElement?{start:active.selectionStart,end:active.selectionEnd}:null;
      render();
      if(key&&shell.isConnected){
        const replacement=shell.querySelector(`[data-key="${CSS.escape(key)}"]`);
        replacement?.focus({preventScroll:true});
        if(selection&&replacement instanceof HTMLInputElement)replacement.setSelectionRange(selection.start,selection.end);
      }
    }
    function render() {
      if(state.dead)return;
      toggle.setAttribute('aria-expanded',String(state.open));
      toggle.textContent=state.open?'Hide versions':'Review versions';
      body.hidden=!state.open;
      if(!state.open)return;
      body.replaceChildren();
      add(body,element('p','abh-note','A routine append updates the current backup. A rewrite, truncation, or removed file retains the earlier revision. Dates show when each copy was captured.'));
      if(state.error)add(body,status(state.error,true));
      if(state.loading&&!state.loaded)add(body,status('Loading versions…'));
      if(!state.loaded)return;
      const revSection=element('section','');add(revSection,element('h4','abh-heading','Revisions'));
      const revList=element('div','abh-list');
      if(!state.revisions.length)add(revList,status('No revisions available.'));
      for(const row of [...state.revisions].sort((a,b)=>Number(b.revision)-Number(a.revision))) {
        const id=validId(row.revision);if(!id)continue;
        const chosen=id===state.selected,latest=id===Number(state.latest);
        const name=`Revision ${id} · ${latest?'Latest revision':'Older revision'} · ${bytes(row.bytes)}`;
        const pick=button('',()=>{state.selected=id;state.missing=false;state.preview=null;state.confirmText='';preserve(render);},`rev-${id}`);
        pick.className='abh-revision';pick.setAttribute('aria-pressed',String(chosen));
        const meta=element('span','abh-meta');add(meta,time(row.captured_at),document.createTextNode(` · ${row.complete?'Complete':'In progress'} · ${count(row.files,'file')}`));
        add(pick,element('span','',name),document.createElement('br'),meta);
        add(revList,pick);
      }
      if(state.revMore){const more=button('Load more revisions',()=>void load('revisions',true),'more-revisions');more.disabled=state.revLoading;add(revList,more);}
      add(revSection,revList);add(body,revSection);
      if(state.missing)add(body,status(state.targetChecked?'Selection no longer available. This revision may have been cleaned up.':'Checking the selected revision…',state.targetChecked));
      const changeSection=element('section','');add(changeSection,element('h4','abh-heading','Changes between revisions'));
      const changeList=element('div','abh-list');
      if(changeId && !state.loading && !state.changes.some(issueChange) && !state.error)
        add(changeList,status('The change linked to this issue is no longer available. Check retained revisions before recovery.',true));
      else if(!state.changes.length&&!state.loading&&!state.error)add(changeList,status('No retained changes.'));
      for(const row of state.changes) {
        const revision=validId(row.revision),before=validId(row.before_revision);
        if(!revision)continue;
        const card=element('div','abh-change');
        const kind=labelKind(row.kind);
        if(issueChange(row))add(card,element('strong','','Change linked to the issue'));
        add(card,element('div','abh-kind',`${kind} · Revision ${before||'?'} → ${revision}`));
        add(card,element('div','abh-meta',String(row.path||'File')));
        const sizes=element('div','abh-meta',`Before ${bytes(row.old_bytes)} · After ${bytes(row.new_bytes)} · First changed byte ${Number(row.first_difference||0).toLocaleString()}`);
        add(card,sizes);
        const dates=element('div','abh-meta');add(dates,document.createTextNode('Before '),time(row.before_captured_at),document.createTextNode(' · After '),time(row.after_captured_at));add(card,dates);
        const key=`${revision}:${row.path}`;
        if(before===revision)add(card,status(kind+' updated this revision in place. The earlier bytes were not retained for comparison.'));
        else if(row.comparable===false)add(card,status('The earlier revision is no longer retained. The change record remains available.'));
        else add(card,button(`Compare revision ${revision} · ${row.path}`,()=>void compare(row),`compare-${row.id||key}`));
        if(state.compareKey===key) {
          if(state.compareLoading)add(card,status('Loading bytes around this change…'));
          if(state.compare?.error)add(card,status(state.compare.error,true));
          if(state.compare?.data)add(card,renderCompare(state.compare.data,row));
        }
        add(changeList,card);
      }
      if(state.changeMore){const more=button('Load more changes',()=>void load('changes',true),'more-changes');more.disabled=state.changeLoading;add(changeList,more);}
      add(changeSection,changeList);add(body,changeSection);
      const selected=selectedRow();
      if(selected) {
        const recovery=element('section','abh-recovery');
        add(recovery,element('h4','abh-heading',`Recover revision ${state.selected}`));
        add(recovery,element('p','abh-note','This command verifies the selected backup and extracts it to a new directory. Stop any writer and restore files separately before resuming the provider session.'));
        const command=String(recoverCommand(state.selected));
        const code=element('code','',command);code.dataset.recoveryCommand='';add(recovery,code);
        const copy=button('Copy recovery command',async()=>{try{await navigator.clipboard.writeText(command);copy.textContent='Copied';}catch{copy.textContent='Copy unavailable; select the command above.';}},'copy-recovery');
        add(recovery,copy);add(body,recovery);
        if(state.selected!==Number(state.latest))add(body,renderCleanup());
      }
    }
    // Highlight the differing span in the two displayed excerpts only. Work in
    // Unicode code points so a shared surrogate never splits a character.
    function excerpts(data) {
      const before=Array.from(toHexText(data.before_hex)),after=Array.from(toHexText(data.after_hex));
      const length=Math.min(before.length,after.length);
      let prefix=0,suffix=0;
      while(prefix<length && before[prefix]===after[prefix])prefix++;
      while(suffix<length-prefix && before.at(-1-suffix)===after.at(-1-suffix))suffix++;
      return [before,after].map(chars=>{
        const pre=element('pre',''),end=chars.length-suffix;
        pre.append(chars.slice(0,prefix).join(''));
        if(end>prefix)pre.append(element('mark','',chars.slice(prefix,end).join('')));
        pre.append(chars.slice(end).join(''));
        return pre;
      });
    }
    function renderCompare(data,change) {
      const box=element('section','abh-compare');
      add(box,element('h5','abh-heading',`Bytes around first change at byte ${Number(data.first_difference||0).toLocaleString()}`));
      const grid=element('div','abh-compare-grid'),[before,after]=excerpts(data);
      for(const [side,hex,start,size,revision] of [['Before',data.before_hex,data.before_start,data.old_bytes,data.before_revision],['After',data.after_hex,data.after_start,data.new_bytes,data.revision]]) {
        const column=element('div','');
        add(column,element('strong','',`${side} · revision ${revision||'none'} · ${bytes(size)} · byte ${Number(start||0).toLocaleString()}`));
        if(typeof hex==='string'&&hex.length) {
          const raw=element('details','');
          add(raw,element('summary','','Exact hexadecimal bytes'),element('pre','',hex));
          add(column,element('div','abh-meta','UTF-8 excerpt'),side==='Before'?before:after,raw);
        } else add(column,status(side==='After'&&['removal','removed'].includes(change.kind)?'File absent after this revision.':'No bytes in this window.'));
        add(grid,column);
      }
      add(box,grid);return box;
    }
    function renderCleanup() {
      const box=element('section','abh-cleanup');
      add(box,element('h4','abh-heading','Clean up older revisions'));
      add(box,element('p','abh-note',`Preview deleting retained revisions through revision ${state.selected}. The latest revision remains. This cannot be undone.`));
      if(!state.preview||state.preview.through!==state.selected) {
        add(box,button(`Preview cleanup through revision ${state.selected}`,()=>void previewCleanup(state.selected),'preview-cleanup'));
        return box;
      }
      const preview=state.preview;
      const amount=Number.isFinite(preview.releasable_payload_bytes)
        ?`This releases ${bytes(preview.releasable_payload_bytes)} of compressed data. SQLite may keep that space for reuse.`
        :'Shared data can reduce the space released.';
      add(box,element('p','abh-meta',`${count(preview.versions,'revision')} · ${bytes(preview.bytes)} before compression. Latest revision ${preview.latest_revision} will be kept. ${amount}`));
      const label=element('label','','Type DELETE to confirm');
      const input=element('input','');input.type='text';input.autocomplete='off';input.setAttribute('aria-label','Type DELETE to confirm');input.dataset.key='cleanup-confirm';input.value=state.confirmText;
      const confirm=button('Delete older revisions',()=>void commitCleanup(preview),'delete-cleanup');confirm.className='abh-delete';confirm.disabled=state.confirmText!=='DELETE'||state.pruning||!preview.preview_token;
      input.addEventListener('input',()=>{state.confirmText=input.value;confirm.disabled=input.value!=='DELETE'||state.pruning||!preview.preview_token;});
      add(label,input);add(box,label,confirm);
      return box;
    }
    async function load(kind,more=false,epoch=state.epoch) {
      if(!current(epoch))return;
      const isRev=kind==='revisions';
      const loadingKey=isRev?'revLoading':'changeLoading';
      if(state[loadingKey])return;
      const cursor=more?(isRev?state.revNext:state.changeNext):null;
      if(more&&cursor==null)return;
      state[loadingKey]=true;
      preserve(render);
      try {
        const page=await request(pagePath(kind,cursor));
        if(!current(epoch))return;
        const incoming=Array.isArray(page.items)?page.items:[];
        const target=isRev?state.revisions:state.changes;
        const seen=new Set(target.map(row=>String(isRev?row.revision:row.id)));
        for(const row of incoming) {
          const key=String(isRev?row.revision:row.id);
          if(!seen.has(key)){target.push(row);seen.add(key);}
        }
        if(isRev) {
          state.revMore=Boolean(page.has_more&&page.next_after!=null&&page.next_after!==cursor);
          state.revNext=state.revMore?page.next_after:null;
          if(validId(page.latest_revision))state.latest=Number(page.latest_revision);
          else if(!state.latest&&target.length)state.latest=Number(target[0].revision);
        } else {
          if(changeId)target.sort((a,b)=>Number(issueChange(b))-Number(issueChange(a)));
          state.changeMore=Boolean(page.has_more&&page.next_after!=null&&page.next_after!==cursor);
          state.changeNext=state.changeMore?page.next_after:null;
        }
        if(isRev&&state.selected==null)state.selected=state.latest||null;
        if(isRev)state.missing=state.selected!=null&&!selectedRow();
        state.loaded=true;
        preserve(render);
      } catch(error) {
        if(current(epoch)){state.error=`Versions unavailable: ${error.message||error}`;state.loaded=true;preserve(render);}
      } finally {
        if(current(epoch)){state[loadingKey]=false;preserve(render);}
      }
    }
    async function loadIssueChange(epoch) {
      if(!changeId||!state.changeMore||state.changes.some(issueChange))return;
      // Seek only the recorded row. A prune can move the next available ID
      // forward, so never substitute that row for the requested evidence.
      try {
        const page=await request(base+'/changes?limit=1&max_bytes=16000&after='+(changeId-1));
        if(!current(epoch)||state.changes.some(issueChange))return;
        const found=page.items?.find(issueChange);
        if(found)state.changes.unshift(found);
      } catch(error) {
        if(current(epoch))state.error='Linked change unavailable: '+(error.message||error);
      }
    }
    async function loadInitial() {
      const epoch=++state.epoch;
      state.error='';state.loading=true;state.loaded=false;preserve(render);
      await Promise.all([load('revisions',false,epoch),load('changes',false,epoch)]);
      if(current(epoch))await loadIssueChange(epoch);
      if(current(epoch)){
        state.loading=false;state.loaded=true;preserve(render);
        if(state.selected!=null&&!selectedRow())await loadTarget(state.selected,epoch);
      }
    }
    async function loadTarget(revision,epoch=state.epoch) {
      if(!current(epoch)||selectedRow())return;
      state.targetChecked=false;state.missing=true;preserve(render);
      try {
        const page=await request(`${base}/revisions?limit=1&max_bytes=16000&after=${revision-1}`);
        if(!current(epoch)||state.selected!==revision)return;
        const found=page.items?.find(row=>Number(row.revision)===revision);
        if(found&&!selectedRow())state.revisions.push(found);
        state.missing=!selectedRow();state.targetChecked=true;preserve(render);
      } catch(error) {
        if(current(epoch)&&state.selected===revision){state.error=`Selected revision unavailable: ${error.message||error}`;state.targetChecked=true;preserve(render);}
      }
    }
    async function compare(row) {
      const key=`${row.revision}:${row.path}`;
      state.compareKey=key;state.compare=null;state.compareLoading=true;preserve(render);
      const epoch=state.epoch;
      try {
        const query=new URLSearchParams({revision:String(row.revision),path:String(row.path),before:'256',after:'256'});
        const result=await request(`${base}/compare?${query}`);
        if(current(epoch)&&state.compareKey===key)state.compare={data:result};
      } catch(error) {
        if(current(epoch)&&state.compareKey===key)state.compare={error:`Comparison unavailable: ${error.message||error}`};
      } finally {
        if(current(epoch)&&state.compareKey===key){state.compareLoading=false;preserve(render);}
      }
    }
    async function previewCleanup(through) {
      const epoch=state.epoch;state.error='';
      try {
        const preview=await request(`${base}/prune`,{method:'POST',body:JSON.stringify({through,confirm:false})});
        if(current(epoch)&&state.selected===through){
          if(Number(preview.through)!==through||!validId(preview.latest_revision)||typeof preview.preview_token!=='string'||!preview.preview_token)throw new Error('Invalid cleanup preview');
          state.preview=preview;state.confirmText='';preserve(render);
        }
      } catch(error) {if(current(epoch)){state.error=`Cleanup preview unavailable: ${error.message||error}`;preserve(render);}}
    }
    async function commitCleanup(preview) {
      if(!state.preview||state.preview!==preview||state.pruning)return;
      const epoch=state.epoch;state.pruning=true;state.error='';
      try {
        await request(`${base}/prune`,{method:'POST',body:JSON.stringify({through:preview.through,confirm:true,preview_token:preview.preview_token})});
        if(current(epoch)){state.preview=null;state.confirmText='';state.pruning=false;state.missing=true;await refresh();}
      } catch(error) {
        if(current(epoch)){state.pruning=false;state.preview=null;state.confirmText='';state.error=`Cleanup outcome unavailable: ${error.message||error}. Refresh the revisions and inspect current state before another preview.`;preserve(render);}
      }
    }
    function refresh() {
      state.epoch++;
      state.revisions=[];state.changes=[];state.revNext=null;state.changeNext=null;state.revMore=false;state.changeMore=false;state.revLoading=false;state.changeLoading=false;state.loaded=false;state.targetChecked=false;state.preview=null;state.confirmText='';state.compare=null;state.compareKey=null;
      if(state.open)return loadInitial();
      preserve(render);return Promise.resolve();
    }
    function open(revision) {
      if(revision!==undefined) {
        const id=validId(revision);
        if(!id)throw new TypeError('Revision must be a positive ID');
        state.selected=id;state.missing=false;state.targetChecked=false;
      }
      state.open=true;
      if(!state.loaded&&!state.loading)return loadInitial();
      if(state.loading){preserve(render);return Promise.resolve();}
      state.missing=state.selected!=null&&!selectedRow();
      preserve(render);return state.missing?loadTarget(state.selected):Promise.resolve();
    }
    function destroy() {state.dead=true;state.epoch++;shell.remove();}
    toggle.addEventListener('click',()=>{if(state.open){state.open=false;preserve(render);}else void open();});
    return {open,refresh,destroy};
  }
  // Append each fetched session once. Rebuilding earlier rows on "Load more"
  // would detach a selected comparison, its controls and any pending requests.
  function directory(host, {agent,project,request,command,copy,when,target}) {
    const status=host.querySelector('#backup-status'), help=host.querySelector('#backup-help');
    const more=host.querySelector('#backups-more'), refresh=host.querySelector('#backups-refresh');
    const items=host.querySelector('#backup-items'), panels=new Map();
    let disposed=false,loading=false,after=null,targetInfo=null;
    function history(session,node) {
      const issue=target?.session===session?target.details:null;
      const panel=mount(node,{agent,project,session,request,issue,recoverCommand:revision=>command(session,revision)});
      panels.set(session,panel);
      return panel;
    }
    if(target?.session) {
      const lead=element('div','log-row');
      add(lead,element('strong','',`Session ${target.session} · Issue #${target.id}`));
      // An issue can open a revision before the session list arrives. Leave
      // space for that session's metadata without replacing the live panel.
      targetInfo=element('div','');
      lead.append(targetInfo);
      items.append(lead);
      void history(target.session,lead).open(target.details?.revision);
    }
    async function load() {
      if(disposed||loading)return;
      loading=true;more.disabled=refresh.disabled=true;
      status.textContent='Checking for backups…';
      try{
        const params=new URLSearchParams({limit:10});
        if(after!=null)params.set('after',after);
        const page=await request(`/agents/${agent}/backups?${params}`);
        if(disposed)return;
        if(page.has_more && !(page.next_after>Number(after)))throw new Error('Backup list did not advance. Refresh to start over.');
        for(const item of page.items){
          if(help.hidden){
            const resume=item.provider==='claude'?'claude --resume SESSION':'codex resume SESSION';
            help.textContent=`Run the recovery command on this server to verify and extract a backup into a new directory under your home. To resume, stop any writer to that session, restore the extracted files under the provider home, then run ${resume} from the original project.`;
            help.hidden=false;
          }
          const atTarget=targetInfo && item.session===target.session;
          if(!atTarget && panels.has(item.session))continue;
          const node=atTarget ? targetInfo : element('div','log-row');
          const detail=item.status==='in_progress'?'In progress · captured through this time':item.status==='captured'?'Captured at turn end':item.status;
          add(node,element('div','log-kind',[item.provider,item.provider_version,detail].filter(Boolean).join(' · ')),
            element('div','meta',`${when(item.captured_at)} · ${count(item.files,'file')} · ${bytes(item.bytes)}`));
          if(Number.isFinite(item.retained_history_payload_bytes)&&item.retained_history_payload_bytes>0){
            add(node,element('div','meta',`${bytes(item.retained_history_payload_bytes)} of compressed history · Data shared with other sessions is counted here too.`));
          }
          const line=element('div','copy-line'), code=element('code','log-title',command(item.session));
          code.id='backup-command-'+item.id;
          add(line,code,copy(code.id));node.append(line);
          if(item.transcript){
            const path=element('p','meta','Original path: ');
            path.append(element('code','',item.transcript));node.append(path);
          }
          if(atTarget) targetInfo=null;
          else {
            items.append(node);
            history(item.session,node);
          }
        }
        after=page.next_after;
        more.hidden=!page.has_more;
        status.textContent=items.childElementCount?'':'No native session backup available.';
      }catch(error){
        if(!disposed)status.textContent=`Backups unavailable: ${error.message}`;
      }finally{
        loading=false;
        if(!disposed)more.disabled=refresh.disabled=false;
      }
    }
    more.addEventListener('click',load);
    void load();
    return {destroy(){
      disposed=true;more.removeEventListener('click',load);
      for(const panel of panels.values())panel.destroy();
      more.disabled=refresh.disabled=false;
    }};
  }

  window.AcomBackupHistory={mount,directory};
})();
