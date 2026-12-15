    const permissionStates = {pause:['working','idle','done'],resume:['paused','crashed'],close:['working','idle','paused','done','crashed'],reopen:['closed']};
    const editStates=['working','idle','paused','done','closed','crashed'];
    const prefStates={'initial-guidance':['idle'],'initial-wake':['idle'],'edit-guidance':editStates,'edit-wake':editStates};
    const prefLabels={'initial-guidance':'Initial guidance','initial-wake':'Initial wakes','edit-guidance':'Edit guidance','edit-wake':'Edit wakes'};
    const permissionScopes = {launched:'Agents it launched',project:'All project agents',selected:'Selected agents'};
    const newPermissionGroup = (scope,targets='') => ({scope,targets,actions:{}});
    const lockGrantActions=['lock-disable','lock-enable'];
    const grantOptions=window.acomPermissionOptions,grantReview=window.acomGrantReview;
    function permissionSelection(grants=[]) {
      const lockGrants={open:false,items:[],page:null,loading:false,error:''};
      for (const action of lockGrantActions) {
        const grant=grants.find(rule=>rule.action===action);
        lockGrants[action]={all:grant?.scope==='project',names:new Set(grant?.locks||[])};
      }
      const basic=grants.filter(g=>!lockGrantActions.includes(g.action)&&!grantOptions.isAdvanced(g));
      return {groups:permissionGroups(basic),lockGrants,advanced:grantOptions.create(grants)};
    }
    function lockGrantCount(entry) {
      return lockGrantActions.filter(action=>entry.lockGrants[action].all||entry.lockGrants[action].names.size).length;
    }
    function permissionGroups(grants=[]) {
      const launched=newPermissionGroup('launched'), project=newPermissionGroup('project'), selections=new Map();
      for (const grant of grants) {
        const targets=(grant.agents||[]).join(', ');
        if (grant.scope==='selected' && !selections.has(targets)) selections.set(targets,newPermissionGroup('selected',targets));
        const group=grant.scope==='selected'?selections.get(targets):grant.scope==='launched'?launched:project;
        group.actions[grant.action]=[...new Set([...(group.actions[grant.action]||[]),...grant.states])].sort();
      }
      return [launched,project,...(selections.size?selections.values():[newPermissionGroup('selected')])];
    }
    function permissionEntry(id=selectedAgent, project=state.selectedProject) {
      if (id==null || !project) return null;
      const key=localKey(id,project);
      if (!permissionDrafts.has(key)) permissionDrafts.set(key,{id,project,...permissionSelection(),baseline:[],loaded:false,version:null,generation:0});
      return permissionDrafts.get(key);
    }
    function permissionTargetParts(text) {
      return text.trim().split(/[\s,]+/).filter(Boolean).map(part=>
        /^\d+$/.test(part)&&Number.isSafeInteger(Number(part)) ? String(Number(part)) : part);
    }
    function basicPermissionValue(entry) {
      const grants=new Map();
      for (const [index,group] of entry.groups.entries()) {
        const actions=Object.keys({...permissionStates,...prefStates}).filter(action=>group.actions[action]?.length);
        if (!actions.length) continue;
        const scope=group.scope;
        let agents;
        if (scope==='selected') {
          const parts=permissionTargetParts(group.targets);
          const fail=message=>{throw new Error(`Selected agents${entry.groups.length>3?' (set '+(index-1)+')':''}: ${message}`);};
          if (!parts.length || parts.some(part=>!/^\d+$/.test(part)||!Number.isSafeInteger(Number(part))||Number(part)<=0)) fail('enter positive agent IDs separated by commas or spaces.');
          agents=[...new Set(parts.map(Number))].sort((a,b)=>a-b);
          if (agents.length>200 || agents.includes(entry.id)) fail('select 1–200 other agents in this project.');
        }
        for (const action of actions) {
          const key=[scope,agents,action].join(':');
          const states=[...new Set([...(grants.get(key)?.states||[]),...group.actions[action]])].sort();
          grants.set(key,{action,scope,states,...(agents?{agents}:{})});
        }
      }
      for (const action of lockGrantActions) {
        const {all,names}=entry.lockGrants[action];
        if (all) grants.set(action,{action,scope:'project'});
        else if (names.size) {
          if (names.size>200) throw new Error('Choose at most 200 locks per action.');
          grants.set(action,{action,scope:'selected',locks:[...names].sort()});
        }
      }
      if (grants.size>64) throw new Error('At most 64 grants are allowed.');
      return [...grants.values()];
    }
    function permissionValue(entry) {
      const result=[...basicPermissionValue(entry),...grantOptions.value(entry.advanced)];
      if(result.length>64)throw new Error('At most 64 grants are allowed.');
      if(new TextEncoder().encode(JSON.stringify(result)).length>524288)throw new Error('Permissions exceed 512 KiB.');
      return result;
    }
    function savedPermissions(entry,grants) {
      const selection=permissionSelection(grants);
      entry.groups=selection.groups;
      entry.advanced=selection.advanced;
      for(const action of lockGrantActions)entry.lockGrants[action]=selection.lockGrants[action];
      entry.baseline=permissionValue(entry);
    }
    function permissionDirty(entry) {
      try {return JSON.stringify(permissionValue(entry))!==JSON.stringify(entry.baseline);}
      catch (_) {return true;}
    }
    function permissionControls() {
      const entry=permissionEntry(), panel=$('#agent-permissions');
      if (!entry) return;
      const notify=$('#permission-notify');
      notify.checked=!!entry.notify;notify.onchange=()=>entry.notify=notify.checked;
      notify.disabled=!!(entry.saving||entry.readOnly);
      const sources=$('#permission-sources');
      if(sources.grants!==entry.records){
        sources.grants=entry.records;
        grantReview.sources(sources,entry.records?.delegation,entry.sources||[],(row,button)=>withdrawGrant(entry,row,button));
      }
      const locked=!entry.loaded||entry.saving||entry.readOnly, dirty=permissionDirty(entry);
      let invalid='';try {permissionValue(entry);} catch(error) {invalid=error.message;}
      panel.setAttribute('aria-busy',String(!!(entry.loading||entry.saving)));
      $('#permission-rules').querySelectorAll('fieldset.grant-tools').forEach(field=>field.disabled=!!locked);
      sources.querySelectorAll('button').forEach(button=>button.disabled=!!locked);
      $('#permission-rules').querySelectorAll(':is(input,select,button):not(.grant-tools *)').forEach(control=>control.disabled=!!locked||control.hasAttribute('data-inherited')||control.hasAttribute('data-loading'));
      $('#permission-revoke').disabled=locked||!entry.advanced.rows.some(r=>r.enabled)&&!lockGrantCount(entry)&&!entry.groups.some(group=>Object.keys(group.actions).length||group.targets);
      $('#permission-save').disabled=locked||!dirty||!!invalid||entry.conflict;
      $('#permission-reset').disabled=!!entry.saving||(!dirty&&!entry.conflict&&!entry.error);
      setText($('#permission-reset'),entry.error && !dirty && !entry.conflict ? 'Retry loading' : 'Discard changes');
      setText($('#permission-save'),entry.saving?'Saving…':dirty&&entry.baseline.some(g=>g.action==='delegate')?'Review changes':'Save permissions');
      setText($('#permission-status'),entry.readOnly?`Replaced agents cannot receive permissions.${dirty?' Discard changes to view the saved permissions.':''}${entry.error?` ${entry.error}`:''}`:entry.error?entry.error:entry.conflict?'Permissions changed elsewhere. Discard changes to load the saved permissions.':!entry.loaded?'Loading permissions…':invalid?invalid:dirty?'Unsaved permissions.':entry.baseline.length?`${entry.baseline.length} saved grant${entry.baseline.length===1?'':'s'}.`:entry.sources?.length?'No direct grants. Live rules apply.':entry.records?.delegation?.received?.length?'No direct grants. Grants from other agents apply.':'No delegated permissions.');
      $('#permission-status').classList.toggle('inline-error',!!entry.error||!!entry.conflict);
    }
    const expandedPermissionGroups=new WeakMap();
    function permissionTargets(group) {
      return `<p class="meta">Selected workers keep their place in this grant when replaced.</p><label>Agent IDs <input data-permission-targets value="${esc(group.targets)}" placeholder="IDs separated by commas or spaces"></label>
        <details class="permission-picker"><summary>Choose from loaded agents</summary><label>Find agents <input type="search" data-permission-search placeholder="Name, ID or group"></label>
        <div class="member-list" role="region" aria-label="Permission targets" tabindex="0"></div>
        <button type="button" class="small" data-permission-more hidden>Load more agents</button></details>`;
    }
    function renderPermissionCandidates(node, agents, more) {
      const list = $('.member-list',node), button = $('[data-permission-more]',node);
      const selected = new Set(permissionTargetParts($('[data-permission-targets]',node).value));
      const search = $('[data-permission-search]',node).value.toLowerCase();
      syncScrollList(list, agents.map(agent => [String(agent.id), `<label data-permission-candidate data-search="${esc(`${agent.id} ${agent.name||''} ${agent.group||''}`.toLowerCase())}"><input type="checkbox" data-permission-target="${agent.id}"><span>#${agent.id} ${esc(agent.name||'')}<span class="meta"> · ${esc(agent.state)}</span></span></label>`]), '<p class="meta">No other loaded agents.</p>');
      list.querySelectorAll('[data-permission-target]').forEach(input => input.checked = selected.has(input.dataset.permissionTarget));
      list.querySelectorAll('[data-permission-candidate]').forEach(row => row.hidden = !row.dataset.search.includes(search));
      button.hidden = !more;
      if (list._timelineTop == null) bindPageScroll(list, button, () => state.pages.agents?.next_before);
    }
    function permissionMarkup(entry) {
      return entry.groups.map((group,index)=>{
        const selected=group.scope==='selected', count=Object.keys(group.actions).length;
        const open=expandedPermissionGroups.get(group)??(group.scope==='launched'||count>0&&(!selected||entry.groups.length===3));
        const name=permissionScopes[group.scope]+(selected&&entry.groups.length>3?` · Set ${index-1}`:'');
        const rows=options=>Object.entries(options).map(([action,states])=>{
          if(action.startsWith('initial-')&&group.scope!=='launched')return '';
          const chosen=group.actions[action]||[], label=prefLabels[action]||action[0].toUpperCase()+action.slice(1);
          return `<div class="permission-action" role="group" aria-label="${label}" data-action-row="${action}">
            <label class="inline-check permission-action-label"><input type="checkbox" data-permission-action="${action}" aria-label="All ${action} states"> ${label}</label>
            <div class="permission-states">${states.map(state=>`<label class="inline-check"><input type="checkbox" data-permission-state="${state}"${chosen.includes(state)?' checked':''}> ${action.startsWith('initial-')?'At launch':state}</label>`).join('')}</div></div>`;
        }).join('');
        return `<details class="permission-group" data-permission-group="${index}" data-scope="${group.scope}" data-generation="${entry.generation}"${open?' open':''}>
          <summary>${name}${selected?'<span class="meta" data-target-preview></span>':''}<span class="meta" data-permission-count></span></summary><div class="permission-body">
          ${selected?permissionTargets(group):''}
          <label class="inline-check permission-all"><input type="checkbox" data-permission-all> All lifecycle actions and states</label><div class="permission-head" aria-hidden="true"><span>Allowed action</span><span>When the target agent is</span></div>${rows(permissionStates)}
          <details data-pref-grants${Object.keys(group.actions).some(a=>prefStates[a])?' open':''}>
            <summary>Guidance and wake permissions</summary>
            <p class="meta">${group.scope==='launched'?'Initial permissions let this agent set a helper’s preferences at launch. ':''}Edit permissions allow changes when the target agent is in a checked state. Owner instructions take priority.</p>
            ${rows(prefStates)}
          </details>
          ${selected&&entry.groups.length>3?'<button type="button" class="small" data-remove-target-set>Remove this set</button>':''}
          ${selected&&index===entry.groups.length-1&&index<65?'<button type="button" class="small" data-add-target-set>Another set of agents</button>':''}
          </div></details>`;
      }).join('');
    }
    function targetPreview(node) {
      const ids=permissionTargetParts($('[data-permission-targets]',node).value).filter(id=>/^\d+$/.test(id)&&Number.isSafeInteger(Number(id)));
      const preview=ids.slice(0,3).map(id=>'#'+id).join(', ')+(ids.length>3?'…':'');
      setText($('[data-target-preview]',node),preview);
    }
    function syncPermissionChecks(group) {
      function mark(control,inputs) {
        const checked=inputs.filter(input=>input.checked).length;
        control.checked=checked===inputs.length;
        control.indeterminate=checked>0&&!control.checked;
        return checked>0;
      }
      let count=0;
      for (const row of group.querySelectorAll('[data-action-row]')) {
        if (mark($('[data-permission-action]',row),[...row.querySelectorAll('[data-permission-state]')])) count++;
      }
      mark($('[data-permission-all]',group),[...group.querySelectorAll('[data-permission-state]:not([data-pref-grants] *)')]);
      setText($('[data-permission-count]',group),count?`${count} action${count===1?'':'s'}`:'None');
    }
    function changeBasicGrant(entry,grant,enabled){
      if(lockGrantActions.includes(grant.action)){
        const draft=entry.lockGrants[grant.action];
        if(grant.scope==='project')draft.all=true;
        else for(const lock of grant.locks)draft.names.add(lock);
        return;
      }
      const key=grant.agents?.join(',')||'';
      let found=false;
      for(const group of entry.groups){
        if(group.scope!==grant.scope)continue;
        if(group.scope==='selected'){
          const targets=[...new Set(permissionTargetParts(group.targets).map(Number))].sort((a,b)=>a-b);
          if(targets.join(',')!==key)continue;
        }
        found=true;
        if(!enabled)delete group.actions[grant.action];
        else {
          group.actions[grant.action]=[...new Set([...(group.actions[grant.action]||[]),...grant.states])];
          break;
        }
      }
      if(enabled&&!found)entry.groups.push({...newPermissionGroup(grant.scope,key),actions:{[grant.action]:[...grant.states]}});
    }
    function renderGrantOptions(root,entry){
      const {render,controls}=root.permissionBindings;
      const advanced=entry.advanced;
      let changedBasic=false;
      grantOptions.render($('[data-advanced]',root),advanced,{
        plain:()=>basicPermissionValue(entry),project:entry.project,readOnly:entry.readOnly,bulk:root.id==='bulk-grants',
        onPlainChange(grant,enabled){changeBasicGrant(entry,grant,enabled);changedBasic=true;},
        onChange(){
          if(advanced!==entry.advanced)return;
          entry.error=null;
          if(changedBasic){changedBasic=false;render();}else controls();
        }
      });
    }
    function renderPermissionGroups(root,entry,agents,more) {
      setHTML(root,'<fieldset class="grant-tools" data-presets></fieldset><div data-agent-grants></div><details class="permission-group" data-lock-grants><summary>Project locks <span class="meta"></span></summary><div class="permission-body"></div></details><fieldset class="grant-tools" data-advanced></fieldset>');
      setHTML($('[data-agent-grants]',root),permissionMarkup(entry));
      const panel=$('[data-lock-grants]',root);
      panel.open=entry.lockGrants.open;
      renderLockGrants(panel,entry);
      renderGrantOptions(root,entry);
      const tools=$('[data-presets]',root);
      if(tools.draft!==entry.advanced){
        const draft=tools.draft=entry.advanced;
        const current=()=>root.isConnected&&entry.advanced===draft&&entry.loaded!==false&&!entry.readOnly&&!entry.saving&&root.closest('dialog')?.open;
        grantReview.presets(tools,{
          current,value:()=>permissionValue(entry),
          validate:(preset,active)=>record(projectPath('/permission-rules/validate',entry.project),undefined,active,{
            method:'POST',body:JSON.stringify({preset,...(entry.id?{recipient:entry.id}:{})})
          }),
          load(grants){
            if(root.id==='bulk-grants'&&grants.some(g=>g.action==='delegate')){
              toast('Delegation powers can only be assigned to an individual agent.',true);return;
            }
            Object.assign(entry,permissionSelection(grants));entry.generation++;entry.error=null;
            root.permissionBindings.render();
          }
        });
      }
      for (const group of root.querySelectorAll('[data-permission-group]')) {
        syncPermissionChecks(group);
        if (group.dataset.scope==='selected') {
          targetPreview(group);
          renderPermissionCandidates(group,agents,more);
        }
      }
    }
    function renderLockGrants(panel,entry) {
      const draft=entry.lockGrants,count=lockGrantCount(entry);
      setText($('summary .meta',panel),count?`${count} of 2 actions`:'None');
      if(!panel.open)return;
      const names=new Set(draft.items.filter(item=>item.name!=null).map(item=>item.name));
      for(const action of lockGrantActions)for(const name of draft[action].names)names.add(name);
      const row=(name,all)=>{
        const label=all?'All current and future project locks':name;
        const cells=lockGrantActions.map(action=>{
          const grant=draft[action],inherited=!all&&grant.all;
          return `<label class="inline-check"><input type="checkbox" data-lock-action="${action}" ${all?'data-all-locks':`data-lock-key="${encodeURIComponent(name)}"`} aria-label="${action==='lock-enable'?'Enable':'Disable'} · ${esc(label)}"${grant.all||grant.names.has(name)?' checked':''}${inherited?' disabled data-inherited':''}></label>`;
        }).join('');
        return `<div class="lock-grant-row" data-generation="${entry.generation}"><span>${esc(label)}</span>${cells}</div>`;
      };
      const clipped=draft.items.filter(item=>item.name==null).map(item=>
        `<button type="button" class="small" data-grant-read-lock="${Number(item.id)}">Load lock #${Number(item.id)}</button>`).join(' ');
      const pending=draft.loading?' disabled data-loading':'';
      const more=draft.page?.has_more||draft.error?`<button type="button" class="small" data-grant-more-locks${pending}>${draft.error?'Retry loading locks':'Load more locks'}</button>`:'';
      const status=draft.error||(draft.loading?'Loading project locks…':draft.page&&!draft.items.length?'No project locks yet.':'');
      setHTML($('.permission-body',panel),`<p class="meta">Disabling blocks new claims and renewals. The current holder keeps its lease.</p><div class="lock-grant-row meta" aria-hidden="true"><span>Lock</span><span>Disable</span><span>Enable</span></div>${row('',true)}${[...names].map(name=>row(name,false)).join('')}${clipped}${more}<span role="status" class="meta">${esc(status)}</span>`);
    }
    function renderPermissionEditor() {
      const entry=permissionEntry();if (!entry) return;
      const agents=state.agents.filter(agent=>agent.id!==entry.id);
      renderPermissionGroups($('#permission-rules'),entry,agents,state.pages.agents?.has_more);
      permissionControls();
    }
    async function loadPermissions(id, request) {
      const project=state.selectedProject, entry=permissionEntry(id,project);
      const current=()=>project===state.selectedProject&&id===selectedAgent&&request===agentRequest&&$('#agent-dialog').open&&agentPanelOpen('permissions');
      if (!current()||entry.loading?.request===request||entry.saving) return;
      const flight={request};entry.loading=flight;permissionControls();
      try {
        const value=await record(projectPath(`/agents/${id}/permissions`,project),undefined,current);
        if (!current() || entry.loading!==flight) return;
        if (!Array.isArray(value.grants)||typeof value.version!=='string') throw new Error('Invalid permission response.');
        const sourceKey=JSON.stringify([value.sources,value.delegation]);
        if(sourceKey!==entry.sourceKey){
          entry.sources=value.sources||[];
          entry.records={delegation:value.delegation};
          entry.sourceKey=sourceKey;
        }
        if (entry.loaded&&permissionDirty(entry)) {
          if (value.version!==entry.version) entry.conflict=true;
        } else if (!entry.loaded||value.version!==entry.version) {
          savedPermissions(entry,value.grants);entry.version=value.version;entry.loaded=true;entry.generation++;
          renderPermissionEditor();
        }
        entry.error=null;permissionControls();
      } catch(error) {if(current()&&entry.loading===flight) {entry.error=`Permissions unavailable: ${error.message}`;permissionControls();}}
      finally {if(entry.loading===flight)entry.loading=null;if(current())permissionControls();}
    }
    $('#agent-permissions').addEventListener('toggle',()=>{if($('#agent-permissions').open&&selectedAgent!=null) {renderPermissionEditor();loadPermissions(selectedAgent,agentRequest);}});
    function bindPermissionGroups(root,getEntry,render,controls) {
      root.permissionBindings={render,controls};
      const current=node=>{
        const entry=getEntry();
        return entry && node && Number(node.dataset.generation)===entry.generation ? entry : null;
      };
      async function loadLocks(entry,id,more=false) {
        const draft=entry.lockGrants,project=entry.project;
        if(!project||draft.loading)return;
        const active=()=>entry.lockGrants===draft;
        const paint=()=>{
          const panel=$('[data-lock-grants]',root);
          if(active()&&getEntry()===entry&&panel){renderLockGrants(panel,entry);controls();}
        };
        draft.loading=true;draft.error='';paint();
        try {
          if(id) {
            const item=await record(projectPath('/locks/'+id,project),undefined,active);
            if(active())draft.items=draft.items.map(old=>old.id===id?{id,name:item.name}:old);
          } else {
            const fetchPage=cursor=>api(query('/locks',{limit:40,max_bytes:pageBytes,...cursor}),{project});
            let page,append=more&&draft.page?.has_more;
            if(append){
              try {page=await fetchPage({before:draft.page.next_before,through:draft.page.through,revision:draft.page.revision});}
              catch(error){if(error.status!==409)throw error;append=false;}
            }
            if(!append&&active())page=await fetchPage();
            if(active()){
              const items=page.items.map(item=>({id:item.id,name:item.truncated?null:item.name}));
              draft.items=append?[...draft.items,...items]:items;
              draft.page={has_more:page.has_more,next_before:page.next_before,through:page.through,revision:page.revision};
            }
          }
        } catch(error) {
          if(active())draft.error=error.message;
        } finally {draft.loading=false;paint();}
      }
      root.addEventListener('toggle',event=>{
        const panel=event.target,entry=getEntry();
        if(!entry||!panel.matches('[data-lock-grants]')||!panel.isConnected)return;
        const draft=entry.lockGrants,wasOpen=draft.open;draft.open=panel.open;
        if(panel.open && (!wasOpen||!draft.page) && !draft.loading)loadLocks(entry);
        else {renderLockGrants(panel,entry);controls();}
      },true);
      root.addEventListener('change',event=>{
        const input=event.target,action=input.dataset.lockAction,entry=current(input.closest('.lock-grant-row'));
        if(!action||!entry||entry.saving||entry.readOnly||entry.loaded===false)return;
        const grant=entry.lockGrants[action];
        if(input.hasAttribute('data-all-locks'))grant.all=input.checked;
        else if(!grant.all){
          const name=decodeURIComponent(input.dataset.lockKey);
          if(input.checked)grant.names.add(name);else grant.names.delete(name);
        }
        entry.error=null;
        const panel=input.closest('[data-lock-grants]'),focus=document.activeElement===input;
        renderLockGrants(panel,entry);renderGrantOptions(root,entry);controls();
        if(focus)[...panel.querySelectorAll('[data-lock-action]')].find(box=>box.dataset.lockAction===action&&box.dataset.lockKey===input.dataset.lockKey)?.focus({preventScroll:true});
      });
      root.addEventListener('click',event=>{
        const button=event.target.closest('[data-grant-more-locks],[data-grant-read-lock]'),entry=getEntry();
        if(button&&entry&&!entry.saving&&!entry.readOnly&&entry.loaded!==false)loadLocks(entry,Number(button.dataset.grantReadLock)||null,button.hasAttribute('data-grant-more-locks'));
      });
      root.addEventListener('toggle',event=>{
        const node=event.target;
        if (node.matches('[data-permission-group]')) {
          const group=current(node)?.groups[Number(node.dataset.permissionGroup)];
          if (group) expandedPermissionGroups.set(group,node.open);
        }
      },true);
      root.addEventListener('input',event=>{
        const input=event.target, node=input.closest('[data-permission-group]'), entry=current(node);
        if (!entry||entry.saving||entry.readOnly||entry.loaded===false) return;
        const group=entry.groups[Number(node.dataset.permissionGroup)];
        if (input.hasAttribute('data-permission-search')) {
          node.querySelectorAll('[data-permission-candidate]').forEach(label=>label.hidden=!label.dataset.search.includes(input.value.toLowerCase()));
          return;
        }
        if (input.hasAttribute('data-permission-targets')) {
          group.targets=input.value;
          const ids=new Set(permissionTargetParts(input.value));
          node.querySelectorAll('[data-permission-target]').forEach(box=>box.checked=ids.has(box.dataset.permissionTarget));
        } else if (input.dataset.permissionTarget) {
          const ids=new Set(permissionTargetParts(group.targets));
          if (input.checked) ids.add(input.dataset.permissionTarget); else ids.delete(input.dataset.permissionTarget);
          group.targets=[...ids].join(', '); $('[data-permission-targets]',node).value=group.targets;
        } else {
          const rows=input.hasAttribute('data-permission-all')?node.querySelectorAll('[data-action-row]:not([data-pref-grants] *)'):[input.closest('[data-action-row]')];
          for (const row of rows) {
            if (!row) return;
            const states=[...row.querySelectorAll('[data-permission-state]')];
            if (!input.dataset.permissionState) states.forEach(box=>box.checked=input.checked);
            const chosen=states.filter(box=>box.checked).map(box=>box.dataset.permissionState);
            if (chosen.length) group.actions[row.dataset.actionRow]=chosen;
            else delete group.actions[row.dataset.actionRow];
          }
          syncPermissionChecks(node);
        }
        if (input.hasAttribute('data-permission-targets')||input.dataset.permissionTarget) targetPreview(node);
        entry.error=null;renderGrantOptions(root,entry);controls();
      });
      root.addEventListener('click',async event=>{
        const button=event.target.closest('button'), node=button?.closest('[data-permission-group]'), entry=current(node);
        if (!entry||entry.saving||entry.readOnly||entry.loaded===false) return;
        if (button.hasAttribute('data-permission-more')) {
          if (button.disabled || entry.project !== state.selectedProject) return;
          const dialog = root.closest('dialog'), session = dialog._session;
          const restoreSearch = button === document.activeElement;
          const active = () => dialog.open && dialog._session === session && current(node) === entry && node.isConnected && state.selectedProject === entry.project;
          button.disabled = true;
          button.dataset.loading = '';
          try {
            await loadCollection('agents', true);
            if (!active() || entry.saving || entry.readOnly) return;
            const agents = state.agents.filter(agent => agent.id !== entry.id);
            for (const group of root.querySelectorAll('[data-scope="selected"]')) {
              renderPermissionCandidates(group, agents, state.pages.agents?.has_more);
            }
            if (restoreSearch && (document.activeElement === button || document.activeElement === document.body)) $('[data-permission-search]',node).focus({preventScroll:true});
          } catch (error) { if (active()) toast(error.message, true); }
          finally {
            delete button.dataset.loading;
            if (node.isConnected && !entry.saving && !entry.readOnly) button.disabled = false;
          }
          return;
        }
        const index=Number(node.dataset.permissionGroup);
        let focus;
        if (button.hasAttribute('data-add-target-set') && entry.groups.length<66) {
          const added=newPermissionGroup('selected');
          expandedPermissionGroups.set(added,true); entry.groups.push(added);
          focus=`[data-permission-group="${entry.groups.length-1}"] [data-permission-targets]`;
        } else if (button.hasAttribute('data-remove-target-set') && entry.groups.length>3) {
          entry.groups.splice(index,1);
          focus=`[data-permission-group="${Math.min(index,entry.groups.length-1)}"] > summary`;
        } else return;
        entry.error=null;entry.generation++;render();$(focus,root)?.focus();
      });
    }
    async function withdrawGrant(entry,row,button){
      if(entry!==permissionEntry()||entry.saving||entry.readOnly||button.disabled)return;
      if(!confirm('Withdraw grant #'+row.id+' from agent #'+row.recipient+'? Other grants will remain in place.'))return;
      const request=agentRequest;
      entry.loading=null;entry.saving=true;permissionControls();
      try{
        await api(projectPath('/controls/delegations/'+row.id+'/withdraw',entry.project),{method:'POST',body:JSON.stringify({agent:0})});
        entry.error=null;
      }catch(error){entry.error=error.message;}
      finally{
        entry.saving=false;
        if(entry===permissionEntry()){
          permissionControls();
          if(!entry.error)await loadPermissions(entry.id,request);
        }
      }
    }
    bindPermissionGroups($('#permission-rules'),permissionEntry,renderPermissionEditor,permissionControls);
    $('#agent-permissions').addEventListener('click',async event=>{
      const button=event.target.closest('button');if(!button)return;
      const entry=permissionEntry(),request=agentRequest;
      if (!entry||entry.saving||((entry.readOnly||!entry.loaded)&&button.id!=='permission-reset')) return;
      if (button.id==='permission-revoke') Object.assign(entry,permissionSelection());
      else if (button.id==='permission-reset') {
        Object.assign(entry,permissionSelection(entry.baseline));entry.conflict=false;entry.error=null;entry.loaded=false;entry.generation++;renderPermissionEditor();await loadPermissions(entry.id,request);return;
      } else if (button.id==='permission-save') {
        if(entry.conflict||!permissionDirty(entry))return;
        let grants;try{grants=permissionValue(entry);}catch(error){entry.error=error.message;permissionControls();return;}
        const path=projectPath('/agents/'+entry.id+'/permissions',entry.project);
        const payload={version:entry.version,grants,...(entry.notify?{notify:true}:{})};
        const reviewing=entry.baseline.some(g=>g.action==='delegate');
        const current=()=>entry.project===state.selectedProject&&entry.id===selectedAgent&&request===agentRequest&&$('#agent-dialog').open;
        let applied=false;
        // The server checks the edit version. Ignore any poll started before this write.
        entry.loading=null;entry.saving=true;permissionControls();
        try {
          if(reviewing){
            const accepted=await grantReview.review($('#permission-review'),openDialog,(keep,active)=>
              record(path+'/preview',undefined,()=>current()&&active(),{method:'POST',body:JSON.stringify({...payload,keep})}));
            if(!accepted||!current())return;
            Object.assign(payload,accepted);
          }
          const result=await api(path,{method:'PUT',body:JSON.stringify(payload)});
          if(typeof result.version!=='string'||(!result.result_truncated&&!Array.isArray(result.grants)))throw new Error('Incomplete save receipt. Reload permissions to check the saved grants.');
          entry.notify=false;savedPermissions(entry,result.result_truncated?grants:result.grants);entry.version=result.version;entry.error=null;entry.conflict=false;entry.generation++;
          applied=true;
        } catch(error) {entry.error=error.status===409?'Permissions changed or this agent is no longer eligible. Discard changes to load the saved permissions.':error.message;if(error.status===409)entry.conflict=true;}
        finally {
          entry.saving=false;
          if(entry===permissionEntry()&&$('#agent-dialog').open){
            renderPermissionEditor();
            if(applied&&(reviewing||grants.some(g=>g.action==='delegate')))await loadPermissions(entry.id,agentRequest);
          }
        }
        return;
      } else return;
      entry.error=null;entry.generation++;renderPermissionEditor();
    });
    const costDialog=$('#cost-dialog'),costFilters=$('#cost-filter'),noteForm=$('#cost-note-form');
    function reportRow(row,by) {
      if(row.truncated)return '<p>Row too large for this page. Narrow the filters.</p>';
      const name=by==='agent'?'Agent #'+row.agent:by==='group'?row.group||'Ungrouped':by==='turn'?`#${row.agent} · turn ${row.turn} · ${when(row.started)}`:by==='model'?[row.provider,row.model,row.effort].join(' / '):'Project total';
      const count=(n,samples)=>n==null?'—':fmt(n)+(samples<row.turns?` (${samples}/${row.turns})`:'');
      const detail=by==='turn'?[row.model,row.effort,row.group,row.cause,row.quality,row.weight_revision?'weight #'+row.weight_revision:null].filter(Boolean).join(' · '):row.launcher?'Launched by #'+row.launcher:'';
      const fields=[['Fresh input',row.fresh_in,row.fresh_samples],['Cache writes',row.cache_write,row.write_samples],['Cache reads',row.cache_read,row.read_samples],['Output',row.output,row.output_samples],['Final turns',row.final_turns],['Corrections',row.corrections],['Helper turns',row.helper_turns]];
      return `<details class="cost-row"><summary><strong>${esc(name)}</strong><span data-label="Tokens">${row.total_tokens==null?'—':fmt(row.total_tokens)}</span><span data-label="Coverage">${row.measured}/${row.turns}</span><span data-label="Wakes">${row.wakes}</span><span data-label="Estimate">${row.weighted_millions==null?'—':row.weighted_millions.toLocaleString(undefined,{maximumFractionDigits:7})}</span></summary>
        <p class="meta">${detail?esc(detail)+" · ":""}Weighted coverage ${row.weighted_turns}/${row.turns}</p><dl class="details">${fields.map(([label,n,s])=>`<dt>${label}</dt><dd>${count(n,s)}</dd>`).join('')}</dl></details>`;
    }
    async function loadCosts(notes=false,direction='refresh'){
      const editor=costDialog.editor;
      if(!editor||editor.project!==state.selectedProject)return;
      const view=notes?editor.notes:editor.report, request=++view.request;
      const current=()=>costDialog.open&&editor===costDialog.editor&&view.request===request&&editor.project===state.selectedProject;
      const status=notes?$('#note-status'):$('#cost-status'),next=notes?$('#note-next'):$('#cost-next'),prev=notes?$('#note-prev'):$('#cost-prev'),list=notes?$('#cost-revisions'):$('#cost-results');
      if(direction==='next'&&!view.page?.has_more||direction==='prev'&&view.index===0)return;
      const index=direction==='next'?view.index+1:direction==='prev'?view.index-1:0;
      const filters=notes?{}:Object.fromEntries([...new FormData(costFilters)].filter(([,v])=>v!==''));
      for(const key of ['from','to'])if(filters[key])filters[key]=new Date(filters[key]).getTime()/1000;
      const cursor=direction==='next'?{before:view.page.next_before,through:view.page.through,revision:view.page.revision}
        :direction==='prev'?{...view.cursors[index],through:view.page.through,revision:view.page.revision}:{};
      next.disabled=prev.disabled=true;status.textContent='Loading…';
      try{
        const result=await api(projectPath(query(notes?'/model-notes':'/cost',{...filters,limit:20,max_bytes:65536,...cursor}),editor.project));
        if(!current())return;
        if(!Array.isArray(result.items))throw new Error('Incomplete report page.');
        if(direction==='refresh')view.cursors=[{}];
        else if(direction==='next'){view.cursors[index]=cursor;view.cursors.length=index+1;}
        view.page=result;view.index=index;view.invalidated=false;
        next.hidden=!result.has_more;prev.hidden=index===0;
        if(!notes)$('#cost-filters summary').textContent=['Filters and grouping',filters.agent?'Agent #'+filters.agent:'',filters.model,filters.group,filters.from||filters.to?'Date range':''].filter(Boolean).join(' · ');
        if(notes){
          list.innerHTML=result.items.map(n=>`<div class="bulk-item"><b>#${n.id} · ${esc(n.provider)} / ${esc(n.model)}</b><p class="meta">Weight ${n.weight??'unset'} · ${n.effective?when(n.effective):'From the beginning'} · saved ${when(n.at)}</p><p class="meta">${esc(n.note)}</p></div>`).join('');
        }else{
          list.innerHTML=result.items.length?'<div class="cost-head"><span>Breakdown</span><span>Tokens</span><span>Coverage</span><span>Wakes</span><span>Estimate</span></div>'+result.items.map(row=>reportRow(row,filters.by)).join(''):'';
        }
        status.textContent=result.items.length?`Page ${index+1} · showing ${result.items.length} of ${result.total}.`:notes?'No saved model notes.':'No matching turns.';
      }catch(error){
        if(!current())return;
        if(error.status===409&&direction!=='refresh'){
          await loadCosts(notes);
          if(editor===costDialog.editor&&costDialog.open&&view.index===0&&view.page)status.textContent='Report changed. Showing the refreshed first page.';
          return;
        }
        status.textContent=error.message+(view.page?' Previous page remains shown.':'');
      }finally{if(current()){next.disabled=prev.disabled=false;if(!view.invalidated){next.hidden=!view.page?.has_more;prev.hidden=!view.page||view.index===0;}}}
    }
    function openCosts(agent){
      if(!state.selectedProject)return;
      const view=()=>({request:0,page:null,index:0,cursors:[{}],invalidated:false});
      costDialog.editor={project:state.selectedProject,report:view(),notes:view()};
      noteForm.reset();costFilters.reset();$('#cost-filters').open=false;$('#cost-notes').open=false;
      $('#cost-results').replaceChildren();$('#cost-revisions').replaceChildren();
      for(const id of ['cost-prev','cost-next','note-prev','note-next'])$('#'+id).hidden=true;
      $('#cost-filters summary').textContent=agent?'Filters and grouping · Agent #'+agent:'Filters and grouping';
      if(agent){costFilters.elements.agent.value=agent;costFilters.elements.by.value='turn';}
      openDialog(costDialog);loadCosts();
    }
    $('#cost-open').onclick=()=>openCosts();$('#agent-cost-open').onclick=()=>openCosts(selectedAgent);
    costFilters.onsubmit=event=>{event.preventDefault();loadCosts();};
    costFilters.oninput=()=>{const view=costDialog.editor?.report;if(!view)return;view.request++;view.invalidated=true;$('#cost-next').hidden=$('#cost-prev').hidden=true;$('#cost-status').textContent='Filters changed. Refresh to apply.';};
    $('#cost-prev').onclick=()=>loadCosts(false,'prev');
    $('#cost-next').onclick=()=>loadCosts(false,'next');
    $('#cost-notes').ontoggle=()=>{if($('#cost-notes').open)loadCosts(true);};
    $('#note-prev').onclick=()=>loadCosts(true,'prev');
    $('#note-next').onclick=()=>loadCosts(true,'next');
    noteForm.onsubmit=async event=>{
      event.preventDefault();
      const editor=costDialog.editor,button=$('button',noteForm);
      const entry=Object.fromEntries(new FormData(noteForm));
      entry.weight=entry.weight===''?null:Number(entry.weight);
      entry.effective=entry.effective?new Date(entry.effective).getTime()/1000:0;
      if(button.disabled||editor.project!==state.selectedProject)return;
      button.disabled=true;
      try{
        await api(projectPath('/model-notes',editor.project),{method:'POST',body:JSON.stringify({entry})});
        if(editor===costDialog.editor&&costDialog.open){loadCosts(true);loadCosts();}
      }catch(error){if(editor===costDialog.editor)$('#note-status').textContent=error.message;}
      finally{button.disabled=false;}
    };
    function describeGrants(grants) {
      return grants.map(g=>{
        if(grantOptions.isAdvanced(g))return grantOptions.describe(g);
        const scope=g.scope==='selected'?(g.locks||g.agents.map(id=>'#'+id)).join(', '):g.scope==='launched'?'direct helpers':'project';
        return [prefLabels[g.action]||g.action,scope,g.states?.join(', ')].filter(Boolean).join(' · ');
      }).join('\n')||'None';
    }
    const bulkDialog=$('#permission-bulk-dialog'),bulkForm=$('#bulk-form'),bulk=bulkForm.elements;
    let bulkDraft=null;
    function bulkCurrent(draft){return draft===bulkDraft&&bulkDialog.open&&state.selectedProject===draft.project;}
    function bulkSaveReady(ready){
      $('#bulk-save').disabled=!ready;
      $('#bulk-save').classList.toggle('primary',ready);
      $('#bulk-preview').classList.toggle('primary',!ready);
    }
    function bulkBusy(busy){
      for(const control of [$('#bulk-fields'),bulk.notify,$('#bulk-preview'),$('#bulk-more'),$('#bulk-reset')])control.disabled=busy;
    }
    function invalidateBulk(){
      if(!bulkDraft||bulkDraft.saving)return;
      bulkDraft.preview=null;bulkDraft.request++;
      bulkSaveReady(false);$('#bulk-more').hidden=true;
      clearContent($('#bulk-preview-rows'));
      clearContent($('#bulk-status'));
      setText($('#bulk-status'),'Preview who will be affected before saving.');
    }
    function bulkMode(){
      const type=bulk.audience.value;
      $('#bulk-target').hidden=type!=='selected';$('#bulk-group').hidden=type!=='group';
      $('#bulk-future').hidden=type==='selected';
      if(type==='selected')bulk.future.checked=false;
      bulk.operation.closest('label').hidden=bulk.future.checked;
      $('#bulk-live-change').hidden=!bulk.future.checked;
      setText($('#bulk-warning'),bulk.future.checked?
        (type==='group'?'Agents can join groups themselves or launch helpers into them. Anyone joining this group receives these rights until they leave. ':'New agents receive these rights automatically. ')+'A live rule adds access independently of direct grants. Exclusions follow replacements for this rule only.':
        'Apply once to current agents. Replacements keep their direct grants. Other new agents receive none from this change.');
    }
    function renderBulkGrants(){
      renderPermissionGroups($('#bulk-grants'),bulkDraft,state.agents,!!state.pages.agents?.has_more);
      invalidateBulk();
    }
    bindPermissionGroups($('#bulk-grants'),()=>bulkDraft,renderBulkGrants,invalidateBulk);
    function bulkChange(){
      if(bulkDraft.remove)return {operation:'remove',id:bulkDraft.remove};
      const ids=s=>s.trim()?s.split(',').map(id=>entityId(id.trim())):[];
      const recipients={type:bulk.audience.value};
      if(recipients.type==='selected')recipients.ids=ids(bulk.recipients.value);
      if(recipients.type==='group')recipients.name=bulk.group.value.trim();
      const grants=permissionValue(bulkDraft);
      if(!grants.length)throw new Error('Select at least one permission to preview.');
      return {operation:bulk.future.checked?'live':bulk.operation.value,rule:{recipients,exclude:ids(bulk.exclude.value),grants}};
    }
    function describeRule(rule){
      const r=rule.recipients;
      return (r.type==='group'?'Group '+r.name:'All agents')+(rule.exclude?.length?' except '+rule.exclude.map(id=>'#'+id).join(', '):'');
    }
    function ruleSummary(rule){
      return `<strong>${esc(describeRule(rule))}</strong><p class="meta">${esc(describeGrants(rule.grants))}</p>`;
    }
    async function openBulk(){
      if(!state.selectedProject)return;
      if(!bulkDialog.open)openDialog(bulkDialog);
      bulkForm.reset();
      const draft=bulkDraft={...permissionSelection(),project:state.selectedProject,generation:(bulkDraft?.generation||0)+1,request:0};
      bulkBusy(false);$('#bulk-fields').hidden=false;$('#bulk-reset').hidden=true;$('#live-rules').open=false;
      bulkMode();renderBulkGrants();
      $('#bulk-body').scrollTop=0;
      const items=$('#live-items');clearContent(items);items.textContent='Loading rules…';
      try{
        const result=await record(projectPath('/permission-rules',draft.project),undefined,()=>bulkCurrent(draft));
        if(!bulkCurrent(draft))return;
        draft.rules=result.items;
        items.innerHTML=result.items.map(({id,rule})=>`<div class="bulk-item">#${id} · ${ruleSummary(rule)}<button type="button" class="small" data-remove-rule="${id}">Preview removal</button></div>`).join('')||'<p class="meta">No live permission rules.</p>';
      }catch(error){if(bulkCurrent(draft))items.textContent=error.message;}
    }
    function bulkPreviewStatus(change,{recipients,changed}){
      const impact=recipients?`${changed} of ${recipients} current ${recipients===1?'agent':'agents'} affected.`:'No current agents match.';
      if(change.operation==='remove')return `Remove live rule #${change.id}. ${impact}`;
      if(change.operation==='live'){
        if(recipients)return `Add one live rule. ${impact}`;
        const audience=change.rule.recipients.type==='group'?'future group members':'future agents';
        return `No current recipients. Saving creates one live rule for ${audience}.`;
      }
      if(changed)return impact;
      if(recipients)return `${recipients} ${recipients===1?'agent':'agents'} matched. Direct permissions are unchanged. Nothing to save.`;
      if(change.operation==='add'&&change.rule.recipients.type!=='selected'){
        const empty=change.rule.recipients.type==='all'&&!change.rule.exclude.length;
        return (empty?'No agents in this project yet. ':impact+' ')+'To save a rule, select “Include future matching agents”.';
      }
      return impact+' Check the recipients and exclusions.';
    }
    async function previewBulk(more=false){
      const draft=bulkDraft;
      if(!bulkCurrent(draft)||draft.saving)return;
      if(!more)invalidateBulk();
      const request=++draft.request,current=()=>bulkCurrent(draft)&&request===draft.request;
      const status=$('#bulk-status'),list=$('#bulk-preview-rows');
      status.textContent='Checking recipients and grants…';bulkSaveReady(false);$('#bulk-more').hidden=true;
      try{
        const body={change:bulkChange(),notify:bulk.notify.checked};
        const payload={...body,...(more?{after:draft.preview.next_after}:{})};
        const result=await record(projectPath('/permission-rules/preview',draft.project),undefined,current,{method:'POST',body:JSON.stringify(payload)});
        if(!current())return;
        if(more&&result.version!==draft.preview.version)throw new Error('Recipients or permissions changed. Preview again.');
        draft.preview={...result,body};
        const live=['remove','live'].includes(body.change.operation);
        status.textContent=bulkPreviewStatus(body.change,result);
        if(!more&&(live||result.items.length)){
          list.innerHTML=live
            ?`<h3>${draft.remove?'Remove live rule #'+draft.remove:'New live rule'}</h3><div class="bulk-item">${ruleSummary(result.rule)}</div>`
            :'<h3>Review permissions</h3>';
        }
        for(const row of result.items){
          const item=document.createElement('details');item.className='bulk-item';
          const keep=row.remaining_rules.map(n=>'#'+n).join(', ');
          item.innerHTML=`<summary>#${row.id} ${esc(row.name)} · ${row.changed?'Change':'Unchanged'}</summary><strong>Direct grants before</strong><p class="meta">${esc(describeGrants(row.direct))}</p><strong>Direct grants after</strong><p class="meta">${esc(describeGrants(row.after))}</p>${live?`<strong>Live grants ${draft.remove?'removed':'added'}</strong><p class="meta">${esc(describeGrants(row.applicable))}</p>`:''}${keep?`<p>Also retained from live rules ${esc(keep)}</p>`:''}`;
          list.append(item);
        }
        $('#bulk-more').hidden=!result.next_after;
        bulkSaveReady(live||result.changed>0);
        if(!more){
          if(list.childElementCount)list.scrollIntoView({block:'start'});
          else if(body.change.operation==='add'&&!$('#bulk-future').hidden)$('#bulk-future').scrollIntoView({block:'center'});
          else $('#bulk-fields').scrollIntoView({block:'start'});
        }
      }catch(error){if(current())status.textContent=error.message;}
    }
    document.addEventListener('click',event=>{if(event.target.id==='permission-bulk-open')openBulk();});
    $('#bulk-reset').onclick=openBulk;$('#bulk-more').onclick=()=>previewBulk(true);
    $('#live-items').onclick=event=>{
      if(!event.target.dataset.removeRule||bulkDraft.saving)return;
      bulkDraft.remove=Number(event.target.dataset.removeRule);$('#bulk-fields').hidden=true;$('#bulk-reset').hidden=false;
      $('#live-rules').open=false;previewBulk();
    };
    bulkForm.oninput=()=>{bulkMode();invalidateBulk();};
    // Enter in a field can request a preview. Only the explicit save control applies it.
    bulkForm.onsubmit=event=>{event.preventDefault();previewBulk();};
    $('#bulk-save').onclick=async()=>{
      const draft=bulkDraft,preview=draft.preview;
      if(!preview||draft.saving||!bulkCurrent(draft)||$('#bulk-save').disabled)return;
      draft.saving=true;bulkBusy(true);$('#bulk-save').disabled=true;
      setText($('#bulk-status'),'Saving permissions…');
      try{
        const result=await api(projectPath('/permission-rules',draft.project),{method:'POST',body:JSON.stringify({...preview.body,version:preview.version})});
        if(bulkCurrent(draft)){
          bulkDialog.close();
          const operation=preview.body.change.operation;
          if(operation==='live')toast(`Live rule #${result.source} saved for current and future matching agents.`);
          else if(operation==='remove')toast(`Live rule #${result.source} removed.`);
          else toast(`Permissions saved for ${result.changed} ${result.changed===1?'agent':'agents'}.`);
        }
      }catch(error){
        if(!bulkCurrent(draft))return;
        draft.saving=false;bulkBusy(false);
        bulkMode();invalidateBulk();setText($('#bulk-status'),error.message);
      }
    };
    const launchPermissions={id:null,project:null,...permissionSelection(),generation:0};
    function launchPermissionControls() {
      const count=launchPermissions.advanced.rows.filter(r=>r.enabled).length+lockGrantCount(launchPermissions)+launchPermissions.groups.reduce((n,group)=>n+Object.keys(group.actions).length,0);
      setText($('#launch-permission-count'),count?`· ${count} grant${count===1?'':'s'}`:'· none');
      let invalid='';try {permissionValue(launchPermissions);} catch(error) {invalid=error.message;}
      setText($('#launch-permission-status'),invalid);
    }
    function renderLaunchPermissions() {
      const local=launchPermissions.project===state.selectedProject;
      renderPermissionGroups($('#launch-permission-rules'),launchPermissions,local?state.agents:[],local&&state.pages.agents?.has_more);
      launchPermissionControls();
    }
    bindPermissionGroups($('#launch-permission-rules'),()=>launchPermissions,renderLaunchPermissions,launchPermissionControls);
