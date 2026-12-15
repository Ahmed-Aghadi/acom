    function syncSettings(force = false) {
      if (state.editor?.pending && !state.editor.dirty && state.editor.project === state.project?.id && state.editor.config === state.project?.config) state.editor.pending=false;
      if (!state.settings || state.saving || state.configLoading || ((state.editor?.dirty || state.editor?.pending) && !force)) return;
      const project = state.project?.id ?? null;
      const config = state.project ? state.project.config : (state.editor?.project == null ? state.editor?.config ?? 'default' : 'default');
      const s = config == null ? state.settings : state.configs.find(c => c.id === config)?.settings || state.settings;
      const signature = JSON.stringify([project, config, s, state.configs.map(c => [c.id, c.name, c.projects]), state.projects.map(p => [p.id, p.name])]);
      if (!force && signature === state.editor?.signature) return;
      state.editor = { project, config, settings: structuredClone(s), signature, dirty: false, pending: false };
      renderSettings();
    }
    function serverSettingsDraft() {
      return Object.fromEntries(['usage_poll_secs','metrics_sample_secs'].map(key=>[key,Number($(`[name=${key}]`,$('#server-settings-form')).value)]));
    }
    function renderServerSettings() {
      const form=$('#server-settings-form'), current=serverSettings;
      for (const key of ['usage_poll_secs','metrics_sample_secs']) {
        const input=$(`[name=${key}]`,form);
        const saved=current.value ? String(current.value[key]) : '';
        if (!current.dirty && input.value!==saved) input.value=saved;
        input.disabled=!current.value||current.saving;
      }
      $('[form="server-settings-form"]').disabled=!current.value||!current.dirty||current.saving||!!current.loading||current.conflict;
      const atDefaults=[...form.querySelectorAll('input')].every(input=>input.value===input.defaultValue);
      $('#server-settings-defaults').disabled=!current.value||current.saving||current.conflict||atDefaults;
      $('#server-settings-reset').disabled=current.saving||(!current.dirty&&!current.error&&!current.conflict);
      setText($('#server-settings-reset'),current.error&&!current.dirty&&!current.conflict?'Retry loading':'Discard changes');
      setText($('#server-settings-status'),current.saving ? 'Saving server settings…' : current.error ? `Server settings unavailable: ${current.error}.${current.dirty?' Your draft is retained.':''}` : current.conflict ? 'Server settings changed elsewhere. Discard your changes to load the saved values.' : current.loading && !current.value ? 'Loading server settings…' : current.dirty ? 'Unsaved server settings.' : current.value ? 'Server settings saved.' : 'Server settings not loaded.');
    }
    async function loadServerSettings(force = false) {
      if (serverSettings.loading) return serverSettings.loading;
      const revision=state.revisions?.global_settings;
      if (serverSettings.saving || (!force&&serverSettings.value&&serverSettings.revision===revision)) return;
      serverSettings.loading=(async()=>{
        try {
          const value=await record('/global-settings');
          if (serverSettings.dirty&&serverSettings.value&&settingsFingerprint(value)!==settingsFingerprint(serverSettings.value)) serverSettings.conflict=true;
          Object.assign(serverSettings,{value,revision,error:null});
        } catch (error) {serverSettings.error=error.message;}
      })();
      renderServerSettings();
      try {await serverSettings.loading;}
      finally {serverSettings.loading=null;renderServerSettings();}
    }
    const promptOccasions={launch:"Launch",wake:"Wake",resume:"Resume",compact:"After compaction"};
    function appliedConfigText() {
      if (!state.project) return 'No project selected.';
      const name = state.project.config == null ? 'Custom' : state.configs.find(c => c.id === state.project.config)?.name || `#${state.project.config}`;
      return `Applied configuration: ${name}`;
    }
    function renderSettings() {
      const s = state.editor?.settings;
      if (!s) return;
      const config = state.configs.find(c => c.id === state.editor.config);
      const usedBy = (config?.projects || []).map(id => {
        const p = state.projects.find(p => p.id === id);
        return p?.name || id;
      });
      const configControls = `<p class="launch-project" id="config-applied">${esc(appliedConfigText())}</p><div class="form-grid"><label>Select configuration <select id="config-select">${state.configs.map(c => `<option value="${c.id}" ${c.id === state.editor.config ? 'selected' : ''}>${esc(c.name || `Config #${c.id}`)}</option>`).join('')}${state.editor.project == null ? '' : `<option value="custom" ${state.editor.config == null ? 'selected' : ''}>Custom</option>`}</select></label>
        ${config && config.id !== 'default' ? `<label>Config name <input name="config_name" value="${esc(config.name)}" required></label>` : '<span></span>'}</div>
        <div class="actions"><button type="button" class="small" data-more="configs" hidden>More configurations</button><button type="button" id="save-config-as">Save as new config</button>${config && config.id !== 'default' ? `<button type="button" class="danger" id="remove-config" ${usedBy.length ? 'disabled' : ''} title="Only unused configs can be removed">Remove config</button>` : ''}</div>
        <div class="launch-project" id="config-scope">${config ? (config.id === 'default' ? 'Default is read-only. Copy it with Save as new config, or choose Custom for this project.' : `Saving edits this shared config${state.editor.project == null ? '' : ' and applies it to this project'}.`) : 'Custom settings apply only to this project. Save applies your changes.'}${state.editor.pending ? ' Selection is not applied yet; Save applies it to this project.' : ''}${usedBy.length ? `<details><summary>Projects using this configuration (${usedBy.length})</summary>${esc(usedBy.join(', '))}</details>` : ''}</div>`;
      const harnesses = Object.entries(s.harnesses || {}).map(([name, h]) => `<div class="harness-settings" data-harness="${esc(name)}"><h4>${esc(name)}</h4><div class="form-grid">
        <label><span><input type="checkbox" name="enabled" ${h.enabled ? 'checked' : ''} style="width:auto"> Enabled</span></label><span></span>
        <label>Default model <select name="model">${modelOptions(name, h.models, h.model)}</select></label><label>Default effort <select name="effort">${options(h.efforts, h.effort)}</select></label>
        <label class="wide" data-custom-default hidden>Custom default model ID <input name="custom_model" placeholder="Full model ID"><span>Saving adds it to the allowed models.</span></label>
        <details class="model-picker wide"><summary>Allowed models (${h.models.length} selected)</summary><div class="model-options">${[...new Set([...(state.catalog[name] || []).map(x => x.id), ...h.models])].map(id => modelCheckbox(name, id, h.models.includes(id))).join('')}</div>
          <div class="custom-model-row"><label>Custom model ID <input name="add_model" placeholder="Full model ID"></label><button type="button" data-add-model>Add</button></div>
        </details>
        <div class="wide"><label>Allowed efforts</label><div class="effort-options">${[...new Set([...(state.catalog[name] || []).flatMap(model => model.efforts), ...h.efforts])].map(x => `<label><input type="checkbox" name="allowed_effort" value="${esc(x)}" ${h.efforts.includes(x) ? 'checked' : ''}>${esc(x)}</label>`).join('')}</div></div>
        <label class="wide">Extra launch flags <input name="flags" value="${esc(flagsText(h.flags || []))}"><span>Separate arguments with spaces. Double-quote values containing spaces.${name==='claude'?' Add --input-format stream-json to deliver pending message summaries after a reply while a reported background task is running.':''}</span></label>
      </div></div>`).join('');
      const limit = (label, path, value) => `<div class="limit-row" data-limit="${esc(path)}"><strong>${esc(label)}</strong><label><span class="limit-caption">Soft</span><input type="number" name="soft" aria-label="${esc(label)} soft limit" value="${value?.soft ?? ''}" min="0" ${path.startsWith('usage.') ? 'max="100" step="any"' : ''} placeholder="no limit"></label><label><span class="limit-caption">Hard</span><input type="number" name="hard" aria-label="${esc(label)} hard limit" value="${value?.hard ?? ''}" min="0" ${path.startsWith('usage.') ? 'max="100" step="any"' : ''} placeholder="no limit"></label></div>`;
      const capital = name => name.charAt(0).toUpperCase() + name.slice(1);
      const per = Object.entries(s.limits?.active_per_harness || {}).map(([n, v]) => limit(`${capital(n)} active agents`, `active_per_harness.${n}`, v)).join('');
      const usage = [['claude','five_hour','Claude 5-hour'],['claude','seven_day','Claude weekly'],['claude','seven_day_fable','Claude Fable weekly'],['codex',null,'Codex']].map(([p,w,label]) => limit(`${label} subscription %`, `usage.${w ? `claude_${w}` : p}`, usageLimit(s.limits?.usage || {},p,w))).join('');
      const safeguardNumber = (label,name,value,min=0) => `<label>${esc(label)}<input type="number" name="${esc(name)}" value="${esc(value ?? '')}" min="${min}" max="4294967295" step="1" placeholder="No limit"></label>`;
      const providers = new Set([...Object.keys(state.catalog || {}), ...Object.keys(s.harnesses || {}), ...Object.keys(s.limits.provider_crashes || {})]);
      const providerThresholds = [...providers].sort().map(provider => {
        const rule=s.limits.provider_crashes?.[provider] || {};
        return `<fieldset data-crash-provider="${esc(provider)}"><legend>${esc(capital(provider))}</legend><div class="form-grid">
          ${safeguardNumber('Unresolved workers','unresolved',rule.unresolved,1)}
          ${safeguardNumber('Failures in window','failures',rule.failures,1)}
          ${safeguardNumber('Window length (seconds)','window_secs',rule.window_secs,1)}</div></fieldset>`;
      }).join('');
      const safeguardsActive=s.limits.max_agents_created!=null || s.limits.delegated_crash_retries!=null || Object.keys(s.limits.provider_crashes || {}).length>0;
      const settingsNavigation=$('#settings-jump'); settingsNavigation.remove();
      $('#settings-form').innerHTML = `${configControls}<h3>Harnesses</h3>${harnesses}<p class="meta launch-project">Permission flags apply to new turns. The default bypasses approvals and sandbox restrictions; only launch agents in projects you trust.</p><h3>Limits <span class="meta">· per project, no combined cap</span></h3><p class="meta launch-project">Subscription usage is account-wide; these thresholds only act on this project's agents. Empty fields mean no limit.</p><div class="limit-heading" aria-hidden="true"><span>Limit</span><span>Soft</span><span>Hard</span></div>${limit('Active agents', 'active', s.limits?.active)}${per}${usage}${limit('Context tokens', 'context', s.limits?.context)}
        <details class="safeguards"${safeguardsActive?' open':''}><summary>Launch and retry safeguards</summary>
          <div class="form-grid">${safeguardNumber('Maximum agents created','max_agents_created',s.limits.max_agents_created)}${safeguardNumber('Delegated retries per worker incident','delegated_crash_retries',s.limits.delegated_crash_retries)}</div>
          <p class="meta launch-project">Creation counts every agent in this project, including closed workers and replacements. Delegates share one retry allowance until the worker or its replacement completes a turn.</p>
          ${providerThresholds}
          <p class="meta launch-project">Reaching either provider threshold holds new launches and retries. Usage stops are excluded. A successful turn clears the worker’s unresolved failures. Failures still count in their time window. You can retry a crashed worker explicitly.</p>
          ${state.editor.project ? '<details data-safeguard-status><summary>Current safeguard counts</summary><pre class="record-text" role="status"></pre></details>' : ''}
        </details>
        <h3>Locks</h3><label style="max-width:300px">Maximum lock TTL (seconds) <input type="number" name="max_lock_ttl_secs" min="1" max="4294967295" step="1" required value="${s.max_lock_ttl_secs}"></label><p class="meta launch-project">Every acquisition and renewal has a timed expiry; omitted TTL uses this maximum. Larger TTLs are rejected. Lowering the maximum shortens manual leases. Supervised commands adopt it at renewal. Every pause stops the agent's processes, then releases its locks.</p>
        <h3>Recovery</h3><label class="inline-check"><input type="checkbox" aria-describedby="usage-recovery-help" name="auto_resume" ${s.auto_resume ? 'checked' : ''}> Auto-resume agents paused by usage limits</label><p id="usage-recovery-help" class="meta launch-project">Includes quota stops reported by the provider. Manual and restart pauses require explicit resume.</p><details><summary>When can work resume?</summary><p>A fresh account reading must confirm available usage. There must also be room under the project’s limits and permission to start. An estimated reset time alone keeps the agent waiting.</p></details>
        <h3>Behavior</h3><div class="actions"><button type="button" id="permission-bulk-open">Project permissions</button><span class="meta launch-project">Apply grants once or manage live rules.</span></div><label><span><input type="checkbox" name="done_closes" ${s.done_closes ? 'checked' : ''} style="width:auto"> Close agents when they mark done</span><span>Closed agents require explicit Reopen; messages wait in their inbox. Turn this off to let finished agents wake for new messages.</span></label>
        <label class="inline-check"><input type="checkbox" name="allow_agent_model_change" ${s.allow_agent_model_change ? 'checked' : ''}> Allow agents to change their model, including cross-provider replacement</label>
        <label class="inline-check"><input type="checkbox" name="allow_agent_effort_change" ${s.allow_agent_effort_change ? 'checked' : ''}> Allow agents to change their effort level</label>
        <p class="meta launch-project">Both permissions are off by default. Changes use allowed models and efforts, and apply to the next turn. Provider-native sessions cannot move between providers; a new agent can read the previous agent's history instead. <a href="/models" target="_blank" rel="noopener">Model and provider reference</a></p>
        <h3>Crash recovery</h3><p class="meta launch-project">Rules apply to failed turns. Without a matching rule, the agent stays crashed. Usage stops follow the auto-resume setting above.</p><details id="crash-recovery-help"><summary>How retries and replacements work</summary><p>The retry count excludes the original turn. Zero goes straight to the replacement. Completed replies, including refusals, do not trigger recovery. Enable the target provider and model under Models &amp; providers. The replacement keeps the original effort if supported. Unsupported ultra or persistent maps to max when supported. For fixed-effort Haiku 4.5, acom records medium and omits the effort flag. The project’s allowed efforts still apply. A cross-provider replacement receives the original history path.</p></details>
        <div id="retry-rules">${Object.entries(s.crash_retries || {}).map(([source,rule]) => retryRule(source,rule)).join('')}</div><button type="button" id="add-retry-rule">Add retry rule</button>
        <details data-prompt-editor><summary>Prompt guidance</summary><p class="meta launch-project">These optional additions follow acom’s built-in instructions. Leave them empty to use the built-in prompt. Shared configurations apply the same additions wherever they are used.</p>
          <div class="actions"><a href="/guide" target="_blank" rel="noopener">Read agent guide</a><button type="button" class="small" id="prompt-preview-open">Preview applied guidance</button><button type="button" class="small" id="prompt-rules-open">Group and selected-agent guidance</button><button type="button" class="small" id="wake-rules-open">Peer message wakes</button></div>
          <fieldset class="guidance-policy"><legend>Per-agent guidance limits</legend>
            <p class="meta">Leave a field empty to remove that project cap. When guidance includes compaction, both caps apply. Changes affect new edits and launches. Existing instructions stay in place.</p>
            <div class="form-grid">
              <label>All occasions · UTF-8 bytes<input type="number" name="guidance_bytes" min="1" max="10485760" step="1" placeholder="No project cap" value="${s.preference_limits?s.preference_limits.guidance_bytes??'':2000}"></label>
              <label>After compaction · UTF-8 bytes<input type="number" name="compact_bytes" min="1" max="10485760" step="1" placeholder="No project cap" value="${s.preference_limits?s.preference_limits.compact_bytes??'':1000}"></label>
            </div>
            <p class="meta">The encoded text must still fit within 10,420,224 JSON bytes. Long instructions use more context and can exceed provider limits.</p>
          </fieldset>
          ${Object.entries(promptOccasions).map(([name,label])=>`<label>${label} · additional guidance<textarea rows="2" name="prompt_${name}" placeholder="Optional instructions for this occasion">${esc(s.prompts?.[name] ?? '')}</textarea>${name==='compact'?'<span>Up to 4,000 UTF-8 bytes for the configuration.</span>':''}</label>`).join('')}</details>`;
      $('#settings-form').prepend(settingsNavigation);
      organizeSettings();
      const statusDetails=$('[data-safeguard-status]',$('#settings-form'));
      if (statusDetails) {
        const project=state.editor.project;
        let sequence=0;
        statusDetails.addEventListener('toggle',async()=>{
          const id=++sequence;
          if (!statusDetails.open) return;
          const current=()=>id===sequence && statusDetails.open && statusDetails.isConnected;
          const output=$('pre',statusDetails);
          output.textContent='Loading current safeguards…';
          try {
            const value=await record(projectPath('/limits',project),undefined,current);
            if (!current()) return;
            if (!Array.isArray(value?.safeguards)) throw new Error('Safeguard counts are unavailable.');
            output.textContent=value.safeguards.length ? value.safeguards.join('\n') : 'No launch or retry safeguards are configured.';
          } catch(error) { if (current()) output.textContent=error.message; }
        });
      }
      $('#settings-form').querySelectorAll('[data-harness]').forEach(syncHarnessChoices);
      $('#retry-rules').querySelectorAll('[data-retry-rule]').forEach(root => syncRetryChoices(root));
      try { state.editor.baseline = settingsFingerprint(collectSettings()); } catch (_) { state.editor.baseline = null; }
      state.editor.formBaseline = settingsFormFingerprint();
      state.editor.name = config?.name || '';
      setSettingsControls();
      updatePaging();
    }

    const ruleDialog=$('#prompt-rules-dialog'), ruleForm=$('#prompt-rule-form'), previewDialog=$('#prompt-preview-dialog');
    const promptOptions=Object.entries(promptOccasions).map(([key,title])=>`<option value="${key}">${title}</option>`).join('');
    $('#prompt-preview-form').elements.occasion.innerHTML=promptOptions;
    function occasionPicker(root){
      root.innerHTML='<label class="inline-check"><input type="checkbox" data-always> Always</label>'+Object.entries(promptOccasions).map(([value,title])=>`<label class="inline-check"><input type="checkbox" name="occasions" value="${value}"> ${title}</label>`).join('');
      const all=$('[data-always]',root), boxes=[...root.querySelectorAll('[name=occasions]')];
      function sync(){all.checked=boxes.every(box=>box.checked);all.indeterminate=!all.checked&&boxes.some(box=>box.checked);}
      root.onchange=event=>{if(event.target===all)boxes.forEach(box=>box.checked=all.checked);sync();};
      return values=>{boxes.forEach(box=>box.checked=values.includes(box.value));sync();};
    }
    const setRuleOccasions=occasionPicker($('#rule-occasions'));
    const prefDialog=$('#preferences-dialog'), prefForm=$('#preferences-form'), pref=prefForm.elements;
    const pickPreferenceOccasions=occasionPicker($('#preference-occasions'));
    const prefSave=$('button[type=submit]',prefForm), prefStatus=$('#agent-preferences-status');
    let prefEdit=null;
    function showGuidanceBytes(){
      const limits=prefEdit.limits;
      const compact=prefForm.querySelector('[name=occasions][value=compact]')?.checked;
      const caps=[limits.guidance_bytes,compact?limits.compact_bytes:null].filter(v=>v!=null);
      const cap=caps.length?Math.min(...caps):null,used=new TextEncoder().encode(pref.guidance.value).length;
      const count=$('#preference-byte-count');
      count.textContent=used.toLocaleString()+(cap===null?' UTF-8 bytes · No project cap':' of '+cap.toLocaleString()+' UTF-8 bytes');
      count.classList.toggle('inline-error',cap!==null&&used>cap);
    }
    function prefData(){
      const data=new FormData(prefForm);
      const wake=pref.mode.value==='inherit'?null:{};
      if(pref.mode.value==='filter'){
        for(const key of ['senders','threads','tags']){
          const value=pref[key].value.trim();
          if(value)wake[key]=value.split(',').map(s=>key==='tags'?s.trim():entityId(s.trim()));
        }
        if(pref.untagged.value)wake.untagged=pref.untagged.value==='yes';
        if(!Object.keys(wake).length)throw new Error('Choose a filter or select All peer messages.');
      }
      const guidance=pref.guidance.value.trim()?{text:pref.guidance.value,occasions:data.getAll('occasions')}:null;
      if(guidance&&!guidance.occasions.length)throw new Error('Choose when to deliver the instructions.');
      return {wake,guidance};
    }
    function prefChanges(){
      return Object.fromEntries(Object.entries(prefData()).filter(([k,v])=>JSON.stringify(v)!==JSON.stringify(prefEdit.before[k])));
    }
    function updatePreferences(){
      $('#wake-fields').hidden=pref.mode.value!=='filter';
      prefSave.disabled=true;
      if(!prefEdit?.before||prefEdit.busy)return;
      if(prefEdit.id)showGuidanceBytes();
      if(pref.group.value.trim()!==prefEdit.group){prefStatus.textContent='Load the rule for this group before editing.';return;}
      try{prefSave.disabled=!Object.keys(prefChanges()).length;prefStatus.textContent='';}
      catch(error){prefStatus.textContent=error.message;}
    }
    async function loadPreferences(id){
      const project=state.selectedProject, group=pref.group.value.trim();
      const editor=prefEdit={project,id,group,path:projectPath(id?`/agents/${id}/preferences`:'/wake-rule',project)};
      const current=()=>prefEdit===editor&&prefDialog.open&&project===state.selectedProject;
      $('#preferences-body').disabled=prefSave.disabled=true;
      prefStatus.textContent='Loading…';
      $('#preferences-source').textContent='';
      try{
        const v=await record(group?query(editor.path,{group}):editor.path,undefined,current);
        if(!current())return;
        const rule=id?v.wake?.value:v.value;
        pref.mode.value=rule==null?'inherit':Object.keys(rule).length?'filter':'all';
        for(const key of ['senders','threads','tags'])pref[key].value=(rule?.[key]||[]).join(', ');
        pref.untagged.value=rule?.untagged==null?'':rule.untagged?'yes':'no';
        pref.guidance.value=v.guidance?.value.text||'';
        pickPreferenceOccasions(v.guidance?.value.occasions||['launch']);
        pref.notify.checked=false;
        $('#preference-author').textContent=v.guidance?'Current author · '+who(v.guidance.author):'Optional. Project rules still apply.';
        $('#preferences-source').textContent=id?`Effective rule · ${v.effective_wake?.source||'All peer messages'}`:(group?'Group · '+group:'Whole project');
        editor.version=v.version;
        $('#preferences-body').disabled=false;
        editor.limits=v.preference_limits||state.settings?.preference_limits||{guidance_bytes:2000,compact_bytes:1000};
        editor.before=prefData();updatePreferences();
      }catch(error){if(current())prefStatus.textContent=error.message;}
    }
    document.addEventListener('click',event=>{
      if(!event.target.matches('#agent-preferences-open,#wake-rules-open'))return;
      const id=event.target.id==='wake-rules-open'?null:selectedAgent;
      prefForm.reset();
      $('#wake-audience').hidden=!!id;
      $('#preference-guidance').hidden=!id;
      $('#peer-preferences-title').textContent=id?'Agent #'+id+' preferences':'Peer message wakes';
      openDialog(prefDialog);loadPreferences(id);
    });
    $('#preferences-close').onclick=()=>prefDialog.close();
    $('#wake-load').onclick=()=>loadPreferences(null);
    prefForm.oninput=updatePreferences;
    prefForm.onchange=updatePreferences;
    prefForm.onsubmit=async event=>{
      event.preventDefault();
      const editor=prefEdit;if(!editor||prefSave.disabled||editor.project!==state.selectedProject)return;
      const changes=prefChanges(), body=editor.id?{preferences:changes,notify:pref.notify.checked}:{rule:changes.wake,...(editor.group?{group:editor.group}:{})};
      editor.busy=true;$('#preferences-body').disabled=prefSave.disabled=true;
      try{
        await api(editor.path,{method:'POST',body:JSON.stringify({...body,version:editor.version})});
        if(editor===prefEdit&&prefDialog.open){prefDialog.close();toast('Preferences saved.');}
      }catch(error){
        if(editor===prefEdit){editor.busy=false;$('#preferences-body').disabled=false;updatePreferences();prefStatus.textContent=error.message;}
      }
    };
    let ruleEditor=null, previewRequest=0;
    function currentGuidance(dialog,project,session){
      return dialog.open && dialog._session===session && state.selectedProject===project;
    }
    async function previewPrompt(){
      const project=state.selectedProject,session=previewDialog._session,request=++previewRequest;
      const current=()=>currentGuidance(previewDialog,project,session)&&request===previewRequest;
      const form=$('#prompt-preview-form'),output=$('#prompt-preview-text');
      output.textContent='Loading preview…';$('#prompt-preview-additions').replaceChildren();
      try {
        const value=await record(projectPath(query('/prompt-preview',{occasion:form.elements.occasion.value,id:form.elements.id.value||null}),project),undefined,current);
        if(current()){
          output.textContent=value.builtin;
          const extras=$('#prompt-preview-additions');
          if(!value.additions.length)extras.textContent='No additional guidance.';
          for(const addition of value.additions){
            const heading=document.createElement('h4'),body=document.createElement('pre');
            heading.textContent=addition.source;body.textContent=addition.text;body.className='prompt-preview-text';
            extras.append(heading,body);
          }
        }
      }catch(error){if(current())output.textContent=error.message;}
    }
    $('#prompt-preview-form').addEventListener('submit',event=>{event.preventDefault();previewPrompt();});
    function audienceLabel(rule, successors, states={}){
      if(rule.audience.type==='group')return 'Group '+rule.audience.name;
      return rule.audience.ids.map(id=>{
        const chain=[id,...(successors[id]||[])];
        return chain.map((value,index)=>'#'+value+(states[value]?' ('+states[value]+')':index===chain.length-1&&chain.length>1?' (current)':'')).join(' → ');
      }).join(', ');
    }
    function showPromptRules(){
      const {rules,successors,agent_states={}}=ruleEditor.value;
      const count=ruleEditor.value.rule_count??rules.length,limit=ruleEditor.value.rule_limit??128;
      $('#prompt-rule-list').innerHTML=`<p class="meta" id="prompt-rule-count">${fmt(count)} of ${fmt(limit)} rules saved. Finished and closed agents keep their rules.</p>`+(rules.map((rule,i)=>{
        const selected=rule.audience.type==='agents';
        const retention=selected?'Applies to the listed agents, including permanent replacements, until you change or remove the rule.'+(rule.occasions.length===1&&rule.occasions[0]==='launch'?' Each permanent replacement gets launch guidance.':''):'Membership is checked on each matching occasion, even if the group is empty today.';
        return `<div class="prompt-rule-entry"><div class="actions"><div><strong>Rule ${i+1} · ${esc(rule.occasions.map(key=>promptOccasions[key]).join(' · '))}</strong><div>${esc(audienceLabel(rule,successors,agent_states))}</div></div><button type="button" class="small" data-edit-rule="${i}">Edit</button><button type="button" class="small" data-delete-rule="${i}">Remove this rule</button></div><details><summary>Saved instruction and scope</summary><p class="meta">${esc(retention)}</p><pre class="prompt-preview-text">${esc(rule.text)}</pre></details></div>`;
      }).join('') || '<p class="meta">No group or selected-agent guidance.</p>');
      ruleForm.hidden=true;
      $('#prompt-rule-new').disabled=count>=limit;
    }
    async function readPromptRules(editor){
      const current=()=>editor===ruleEditor&&currentGuidance(ruleDialog,editor.project,editor.session);
      const value=await record(projectPath('/prompt-rules',editor.project),undefined,current);
      if(!current())return;
      editor.value=value;showPromptRules();
    }
    function showAudience(){
      const selected=ruleForm.elements.scope.value==='agents';
      $('[data-rule-group]',ruleForm).hidden=selected;
      $('[data-rule-ids]',ruleForm).hidden=!selected;
      $('[data-rule-picker]',ruleForm).hidden=!selected;
      ruleForm.elements.ids.required=selected;
      ruleForm.elements.group.required=!selected;
    }
    ruleForm.elements.scope.addEventListener('change',showAudience);
    let ruleSearchTimer,ruleSearchGeneration=0;
    ruleForm.elements.find.addEventListener('input',()=>{
      const term=ruleForm.elements.find.value.trim(),editor=ruleEditor,generation=++ruleSearchGeneration;
      clearTimeout(ruleSearchTimer);
      ruleForm.elements.choose.innerHTML='<option value="">Searching…</option>';
      ruleSearchTimer=setTimeout(async()=>{
        const current=()=>generation===ruleSearchGeneration && currentGuidance(ruleDialog,editor.project,editor.session) && !ruleForm.hidden;
        const search=/^#?[1-9]\d*$/.test(term)?'id:'+term.replace('#',''):(term?'name:'+JSON.stringify(term):'');
        try{
          const page=await api(projectPath(query('/agents',{search,limit:20}),editor.project));
          if(current())ruleForm.elements.choose.innerHTML='<option value="">'+(page.items.length?'Choose an agent':'No matching agents')+'</option>'+page.items.map(a=>`<option value="${Number(a.id)}">#${Number(a.id)} ${esc(a.name||a.name_preview||'')}</option>`).join('');
        }catch(error){if(current())$('#prompt-rule-status').textContent=error.message;}
      },200);
    });
    ruleForm.elements.choose.addEventListener('change',()=>{
      if(!ruleForm.elements.choose.value)return;
      const ids=ruleForm.elements.ids.value.split(',').map(s=>s.trim()).filter(Boolean);
      ruleForm.elements.ids.value=[...new Set([...ids,ruleForm.elements.choose.value])].join(', ');
      ruleForm.elements.choose.value='';
    });
    function editPromptRule(index){
      const rule=ruleEditor.value.rules[index];
      ruleEditor.index=index;++ruleSearchGeneration;clearTimeout(ruleSearchTimer);
      ruleForm.reset();$('[data-rule-picker]',ruleForm).open=false;
      setRuleOccasions(rule?.occasions||['launch']);
      ruleForm.elements.scope.value=rule?.audience.type||'group';
      ruleForm.elements.group.value=rule?.audience.name||'';
      ruleForm.elements.ids.value=rule?.audience.ids?.join(', ')||'';
      ruleForm.elements.text.value=rule?.text||'';
      const agents=state.agents.filter(a=>a.project===state.selectedProject);
      ruleForm.elements.choose.innerHTML='<option value="">Choose a loaded agent, or enter IDs above</option>'+agents.map(a=>`<option value="${Number(a.id)}">#${Number(a.id)} ${esc(a.name||'')}</option>`).join('');
      $('#guidance-groups').innerHTML=[...new Set(agents.map(a=>a.group).filter(Boolean))].map(group=>`<option value="${esc(group)}"></option>`).join('');
      ruleForm.hidden=false;showAudience();$('#rule-occasions input').focus();
    }
    async function savePromptRules(rules){
      const editor=ruleEditor,current=()=>editor===ruleEditor&&currentGuidance(ruleDialog,editor.project,editor.session);
      if(editor.busy||!current())return;
      editor.busy=true;
      const controls=[...ruleDialog.querySelectorAll('button:not(.dialog-close),input,select,textarea')];
      controls.forEach(el=>el.disabled=true);
      const status=$('#prompt-rule-status');
      status.textContent='Saving…';
      try{
        await api(projectPath('/prompt-rules',editor.project),{method:'PUT',body:JSON.stringify({version:editor.value.version,rules})});
        if(!current())return;
        status.textContent='Saved.';await readPromptRules(editor);
      }catch(error){
        if(current() && error.status===409){
          const edited=!ruleForm.hidden,oldIndex=editor.index,oldRule=editor.value.rules[oldIndex];
          try{
            await readPromptRules(editor);
            if(!current())return;
            if(edited){
              const matches=editor.value.rules.flatMap((rule,i)=>JSON.stringify(rule)===JSON.stringify(oldRule)?[i]:[]);
              editor.index=matches.length===1?matches[0]:editor.value.rules.length;
              ruleForm.hidden=false;
              const target=editor.index===editor.value.rules.length?'Save rule will add this draft as a new rule.':'Review and save to update the selected rule.';
              status.textContent='Rules changed elsewhere. Your draft is preserved. '+target;
            }else status.textContent='Rules changed elsewhere. Review the updated list before removing a rule.';
          }catch(readError){if(current())status.textContent=readError.message;}
        }else if(current())status.textContent=error.message;
      }
      finally{
        editor.busy=false;
        if(current()){
          controls.forEach(el=>el.disabled=false);
          $('#prompt-rule-new').disabled=editor.value.rules.length>=(editor.value.rule_limit??128);
        }
      }
    }
    ruleForm.addEventListener('submit',event=>{
      event.preventDefault();
      const scope=ruleForm.elements.scope.value;
      const ids=ruleForm.elements.ids.value.split(',').map(s=>s.trim());
      if(scope==='agents'&&ids.some(id=>!/^\d+$/.test(id)||!Number.isSafeInteger(Number(id))||Number(id)<1)){
        $('#prompt-rule-status').textContent='Enter positive agent IDs separated by commas.';return;
      }
      const audience=scope==='group'?{type:'group',name:ruleForm.elements.group.value}:{type:'agents',ids:ids.map(Number)};
      const rules=ruleEditor.value.rules.slice();
      const occasions=new FormData(ruleForm).getAll('occasions');
      if(!occasions.length){$('#prompt-rule-status').textContent='Choose at least one occasion.';return;}
      rules[ruleEditor.index]={occasions,audience,text:ruleForm.elements.text.value};
      savePromptRules(rules);
    });
    $('#prompt-rule-new').addEventListener('click',()=>editPromptRule(ruleEditor.value.rules.length));
    $('#prompt-rule-cancel').addEventListener('click',()=>{ruleForm.hidden=true;});
    $('#prompt-rule-list').addEventListener('click',event=>{
      const edit=event.target.closest('[data-edit-rule]'),remove=event.target.closest('[data-delete-rule]');
      if(edit)editPromptRule(Number(edit.dataset.editRule));
      if(remove){
        const index=Number(remove.dataset.deleteRule),rule=ruleEditor.value.rules[index];
        if(!rule)return;
        const scope=rule.audience.type==='agents'?'the selected agents and their permanent replacements':'agents in this group';
        if(confirm(`Remove rule ${index+1} from this project? Its guidance will stop applying to ${scope} on future matching occasions. This leaves agents and their saved preferences in place.`))savePromptRules(ruleEditor.value.rules.filter((_,i)=>i!==index));
      }
    });
    $('#settings-form').addEventListener('click',async event=>{
      if(event.target.id==='prompt-preview-open'){
        $('#prompt-preview-form').reset();openDialog(previewDialog);previewPrompt();
      }
      if(event.target.id!=='prompt-rules-open')return;
      openDialog(ruleDialog);
      for(const control of ruleDialog.querySelectorAll('button,input,textarea,select'))control.disabled=false;
      ruleForm.hidden=true;$('#prompt-rule-new').disabled=true;
      $('#prompt-rule-list').textContent='Loading rules…';$('#prompt-rule-status').textContent='';
      const editor=ruleEditor={project:state.selectedProject,session:ruleDialog._session};
      try{await readPromptRules(editor);}catch(error){if(currentGuidance(ruleDialog,editor.project,editor.session))$('#prompt-rule-list').textContent=error.message;}
    });

    let settingsTabs;
    function organizeSettings() {
      const selected=settingsTabs?.selected;
      const form=$('#settings-form'),nodes=[...form.childNodes].filter(node=>node.id!=='settings-jump');
      const selection=document.createElement('section');selection.className='config-selection';form.append(selection);
      const sections=document.createElement('div');sections.className='settings-content';form.append(sections);
      const groups={Harnesses:['models','Models & providers'],Limits:['limits','Limits'],Locks:['behavior','Locks & behavior'],Behavior:['behavior','Locks & behavior'],Recovery:['recovery','Recovery'],'Crash recovery':['recovery','Recovery'],'Prompt guidance':['prompts','Prompt guidance']};
      let section=selection;const items=[];
      for(const node of nodes) {
        if(node.nodeName==='H3'||node.matches?.('[data-prompt-editor]')) {
          const title=node.nodeName==='H3'?node.childNodes[0].textContent.trim():'Prompt guidance';
          const [id,label]=groups[title];
          section=items.find(item=>item.id===id)?.panel;
          if(!section){section=document.createElement('section');section.className='settings-section';section.id='settings-'+id;sections.append(section);items.push({id,label,panel:section});}
          if(title==='Harnesses')node.textContent=label;
        }
        if(node.matches?.('[data-prompt-editor]')) {
          const heading=document.createElement('h3');heading.textContent='Prompt guidance';section.append(heading,...[...node.children].filter(child=>child.tagName!=='SUMMARY'));node.remove();
        } else section.append(node);
      }
      selection.after($('#settings-jump'));
      settingsTabs=window.acomNavigation.tabs($('#settings-jump'),items,{selected});
    }
    $('#settings-jump').addEventListener('click',event=>{
      if (!matchMedia('(max-width:600px)').matches || !event.target.closest('button[role=tab]')) return;
      const tabs = event.currentTarget;
      requestAnimationFrame(() => tabs.scrollIntoView({block:'start'}));
    });
    window.acomNavigation.revealInvalid($('#settings-form'),control=>{
      const panel=control.closest('.settings-section');
      if(panel)settingsTabs?.select(panel.id.replace('settings-',''));
    });
    function splitList(value) { return value.split(',').map(x => x.trim()).filter(Boolean); }
    function flagsText(flags) {
      return flags.map(x => !x || /[\s"\\]/.test(x) ? JSON.stringify(x) : x).join(' ');
    }
    function parseFlags(value) {
      const args = [], token = /"(?:\\.|[^"\\])*"|[^\s"]+/gy;
      let cursor = 0;
      while (cursor < value.length) {
        if (/\s/.test(value[cursor])) { cursor++; continue; }
        token.lastIndex = cursor;
        const match = token.exec(value);
        if (!match) throw new Error('Unclosed quote in launch flags.');
        args.push(match[0].startsWith('"') ? JSON.parse(match[0]) : match[0]);
        cursor = token.lastIndex;
        if (value[cursor] && !/\s/.test(value[cursor])) throw new Error('Separate launch arguments with spaces.');
      }
      return args;
    }
    function options(values, selected) {
      return (values || []).map(x => `<option value="${esc(x)}" ${x === selected ? 'selected' : ''}>${esc(x)}</option>`).join('');
    }
    function modelLabel(name, id) {
      const label = state.catalog[name]?.find(x => x.id === id)?.name;
      return label ? `${label} · ${id}` : id;
    }
    function modelOptions(name, ids, selected) {
      return (ids || []).map(id => `<option value="${esc(id)}" ${id === selected ? 'selected' : ''}>${esc(modelLabel(name, id))}</option>`).join('') + '<option value="__custom__">Custom model…</option>';
    }
    function modelCheckbox(name, id, checked) {
      return `<label><input type="checkbox" name="allowed_model" value="${esc(id)}" ${checked ? 'checked' : ''}><span>${esc(state.catalog[name]?.find(x => x.id === id)?.name || 'Custom')}</span><code>${esc(id)}</code></label>`;
    }
    function checked(root, name) {
      return [...root.querySelectorAll(`input[name="${name}"]:checked`)].map(x => x.value);
    }
    function customModel(value) {
      const id = value.trim();
      if (!id || /\s/.test(id)) throw new Error('Enter a full model ID without spaces.');
      return id;
    }
    function showCustom(select, row) {
      const custom = select.value === '__custom__';
      row.hidden = !custom;
      $('input', row).required = custom;
    }
    function modelEfforts(name, id) {
      return state.catalog[name]?.find(x => x.id === id)?.efforts;
    }
    function providerModels(name, current = '') {
      return [...new Set([...(state.catalog[name] || []).map(x => x.id), ...(state.editor?.settings || state.settings)?.harnesses?.[name]?.models || [], ...(current ? [current] : [])])];
    }
    function providerEfforts(name, model) {
      return modelEfforts(name, model) || (name === 'claude' ? ['low', 'medium', 'high', 'xhigh', 'max'] : ['low', 'medium', 'high', 'xhigh', 'max', 'ultra']);
    }
    function retryAllowed(name, kind) {
      const root = [...$('#settings-form').querySelectorAll('[data-harness]')].find(root => root.dataset.harness === name);
      return root ? checked(root, kind === 'models' ? 'allowed_model' : 'allowed_effort') : state.editor?.settings?.harnesses?.[name]?.[kind] || [];
    }
    function retryRule(source = '', rule = {}) {
      const harness = rule.harness || Object.keys(state.catalog)[0] || 'claude';
      const sources = [...new Set([...Object.keys(state.catalog).flatMap(name => providerModels(name)), ...(source ? [source] : [])])];
      return `<div class="harness-settings" data-retry-rule><div class="form-grid">
        <label>Crashed source model <select name="retry_source">${options(sources, source)}</select></label><label data-retry-custom-source hidden>Custom source model ID <input name="retry_custom_source"></label>
        <label>Same-model retries before replacement <input type="number" name="same_model_retries" min="0" max="4294967295" step="1" required value="${rule.same_model_retries ?? 0}"></label>
        <label>Replacement provider <select name="retry_harness">${options(Object.keys(state.catalog), harness)}</select></label>
        <label>Replacement model <select name="retry_model">${modelOptions(harness, [...new Set([...(state.editor?.settings?.harnesses?.[harness]?.models || []), ...(rule.model ? [rule.model] : [])])], rule.model)}</select></label><label data-retry-custom-model hidden>Custom replacement model ID <input name="retry_custom_model"></label>
      </div><button type="button" data-remove-retry>Remove rule</button></div>`;
    }
    function syncRetryChoices(root, providerChanged = false) {
      const harness = $('[name=retry_harness]', root).value;
      const source = $('[name=retry_source]', root);
      if (![...source.options].some(o => o.value === '__custom__')) source.insertAdjacentHTML('beforeend', '<option value="__custom__">Custom model…</option>');
      showCustom(source, $('[data-retry-custom-source]', root));
      const sourceId = source.value === '__custom__' ? $('[name=retry_custom_source]', root).value.trim() : source.value;
      const model = $('[name=retry_model]', root);
      const selected = providerChanged ? '' : model.value;
      const models = [...new Set([...retryAllowed(harness, 'models'), ...(selected && selected !== '__custom__' ? [selected] : [])])].filter(id => id !== sourceId);
      model.innerHTML = modelOptions(harness, models, selected);
      if (selected === '__custom__') model.value = selected;
      showCustom(model, $('[data-retry-custom-model]', root));
      const custom = $('[name=retry_custom_model]', root);
      custom.setCustomValidity(model.value === '__custom__' && sourceId && custom.value.trim() === sourceId ? 'Choose a different replacement model.' : '');
    }
    function renderAgentConfig(a) {
      const root = $('#agent-config');
      root._configurationSession = (root._configurationSession || 0) + 1;
      root._replacementDisabled = null; root.dataset.configurationBlocked = 'false'; root.dataset.saving = 'false';
      root.dataset.harness = a.harness;
      root._savedConfig = {model:a.model,effort:a.effort};
      root._configConflict = false;
      root.innerHTML = `<h3 id="agent-config-title">Next-turn configuration</h3><p class="meta launch-project" id="agent-config-explainer"></p><div class="form-grid">
        <label>Model <select name="agent_model">${modelOptions(a.harness, providerModels(a.harness, a.model), a.model)}</select></label>
        <label data-agent-custom-model hidden>Custom model ID <input name="agent_custom_model"></label>
        <label>Effort <select name="agent_effort">${options(agentEfforts(root,a.model), a.effort || 'medium')}</select></label>
      </div><label id="agent-continuation-toggle" class="inline-check" style="margin-top:12px"><input type="checkbox" name="agent_continue"> Continue once after this turn succeeds</label>
      <label data-agent-continuation hidden>Continuation instruction <textarea name="agent_continuation" rows="3" disabled></textarea></label>
      <p id="agent-continuation-copy" class="meta launch-project">An explicit continuation is available only while working and not finishing with done. It replaces any earlier pending instruction, uses another model turn and waits for allowed-model, effort and usage checks. Manual pause, done, close, crash or interruption of this turn cancels it; a between-turn usage pause keeps it queued. Choose model and effort for the task; cheaper or lower effort does not guarantee less total usage.</p>
      <p class="meta launch-project" id="agent-config-status" role="status"></p>
      <div class="actions"><button type="button" id="save-agent-config" disabled>Apply to next turn</button><button type="button" id="discard-agent-config" hidden>Discard changes</button></div>`;
    }
    function agentConfigDraft(root) {
      const model=$('[name=agent_model]',root).value;
      return {model:model==='__custom__'? $('[name=agent_custom_model]',root).value.trim():model, effort:$('[name=agent_effort]',root).value};
    }
    function agentEfforts(root, model) {
      const choices=providerEfforts(root.dataset.harness,model), saved=root._savedConfig;
      return model===saved.model && saved.effort && !choices.includes(saved.effort) ? [...choices,saved.effort] : choices;
    }
    function setAgentConfigFields(root, model, effort) {
      const select=$('[name=agent_model]',root);
      if (agentConfigDraft(root).model!==model || select.value==='__custom__' && model===root._savedConfig.model) {
        if (![...select.options].some(option=>option.value===model)) select.innerHTML=modelOptions(root.dataset.harness,providerModels(root.dataset.harness,model),model);
        select.value=model;
        showCustom(select,$('[data-agent-custom-model]',root));
      }
      const efforts=$('[name=agent_effort]',root);
      setHTML(efforts,options(agentEfforts(root,model),effort));
      efforts.value=effort;
    }
    function receiveAgentConfig(root, model, effort) {
      const old=root._savedConfig;
      if (old.model===model && old.effort===effort) return;
      const draft=agentConfigDraft(root);
      root._savedConfig={model,effort};
      const modelEdited=draft.model!==old.model, effortEdited=draft.effort!==old.effort;
      const nextModel=modelEdited?draft.model:model, nextEffort=effortEdited?draft.effort:effort;
      if (modelEdited && old.model!==model && draft.model!==model ||
          effortEdited && old.effort!==effort && draft.effort!==effort ||
          !agentEfforts(root,nextModel).includes(nextEffort)) root._configConflict=true;
      if (!root._configConflict) setAgentConfigFields(root,nextModel,nextEffort);
    }
    function updateAgentConfigActions(root) {
      const apply=$('#save-agent-config',root);
      if (!apply) return;
      const draft=agentConfigDraft(root), saved=root._savedConfig;
      const changed=draft.model!==saved.model || draft.effort!==saved.effort;
      const continuing=$('[name=agent_continue]',root).checked;
      const unavailable=root.dataset.configurationBlocked==='true'||root.dataset.saving==='true';
      const invalid=continuing && (root.dataset.continuationAllowed!=='true' ? 'Continuation requires an unfinished working turn.' : !$('[name=agent_continuation]',root).value.trim() ? 'Enter a continuation instruction.' : '');
      apply.disabled=unavailable || root._configConflict || !!invalid || (!changed && !continuing);
      const discard=$('#discard-agent-config',root);
      discard.hidden=!changed && !continuing && !root._configConflict;
      discard.disabled=unavailable;
      setText($('#agent-config-status',root),root._configConflict ? `Configuration changed elsewhere. Saved: ${saved.model}, ${saved.effort}. Discard changes to use the saved values.` : invalid || (changed || continuing ? 'Unapplied changes.' : ''));
    }
    function syncAgentContinuation() {
      const root = $('#agent-config'), checkbox = $('[name=agent_continue]', root);
      if (!checkbox) return;
      checkbox.disabled = root.dataset.continuationAllowed !== 'true' && !checkbox.checked;
      const text = $('[name=agent_continuation]', root);
      $('[data-agent-continuation]', root).hidden = !checkbox.checked;
      text.disabled = !checkbox.checked; text.required = checkbox.checked;
    }
    function syncDefaultEfforts(root) {
      const supported = modelEfforts(root.dataset.harness, $('[name=model]', root).value);
      const allowed = checked(root, 'allowed_effort').filter(x => !supported || supported.includes(x));
      const effort = $('[name=effort]', root);
      effort.innerHTML = options(allowed, effort.value);
    }
    function syncHarnessChoices(root) {
      const ids = checked(root, 'allowed_model');
      const model = $('[name=model]', root);
      const selected = model.value;
      model.innerHTML = modelOptions(root.dataset.harness, ids, selected);
      if (selected === '__custom__') model.value = selected;
      showCustom(model, $('[data-custom-default]', root));
      $('.model-picker summary', root).textContent = `Allowed models (${ids.length} selected)`;
      syncDefaultEfforts(root);
    }
