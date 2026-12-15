const {
  test, assert, fs, path, clipboardPermissions, projectId, configId, settings, fixture, tokenFieldReport,
  reloadPage, visibleControl, openProjectManagement, openProjectBulk, openGlobalActions,
  openThreadDetails, saveSettings, incoming, conversation, selectText, holdRequest, manualPolling,
  messageIds, detailPanels, seedDetailPanels, openAgentPanel, designAgents
} = require('./helpers.cjs');

test('identical local agent IDs never share in-flight lifecycle controls or retarget delayed requests across projects',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'First project worker',state:'working'},{id:1,project:projectId(2),name:'Second project worker',state:'idle'}];
  await manualPolling(page);await reloadPage(page);
  const held=await holdRequest(page,url=>url.pathname==='/agents/1/pause'&&url.searchParams.get('project')===projectId(1));
  await page.locator('[data-action=pause]').click();await held.started;
  await page.locator('#project-select').selectOption(projectId(2));
  await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
  assert.equal(await page.locator('[data-action=pause]').isEnabled(),true,'another project’s same ID is not locked by the first action');
  await page.locator('[data-action=pause]').click();await page.waitForFunction(()=>state.agentBrowser[0]?.state==='paused');
  assert.equal(data.agents[0].state,'working');assert.equal(data.agents[1].state,'paused');
  held.release();await held.remove();await page.waitForFunction(()=>agentTransitions.size===0);
  assert.deepEqual(data.agents.map(agent=>agent.state),['paused','paused']);
  const paths=data.wireRequests.filter(request=>request.url.endsWith('/agents/1/pause')).map(request=>request.url).sort();
  assert.deepEqual(paths,[`/p/${projectId(1)}/agents/1/pause`,`/p/${projectId(2)}/agents/1/pause`]);
}));

test('project archive controls stay manual, preserve per-project drafts and use explicit global paths',async()=>fixture(async(page,data)=>{
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=storage]').click();
  const panel=page.locator('#project-data-host');await panel.getByText('Project archives and captured files',{exact:true}).click();
  assert.equal(data.requests.length,0,'opening Settings and archive controls performs no archive work');
  await panel.getByLabel('Archive destination',{exact:true}).fill('/archives/example.tar');
  await page.evaluate(()=>{const node=document.querySelector('#project-data-host details > p'),range=document.createRange();range.selectNodeContents(node);getSelection().removeAllRanges();getSelection().addRange(range);});
  const selected=await page.evaluate(()=>getSelection().toString());await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected,'polling keeps selected project identity text');
  assert.equal(await panel.getByLabel('Archive destination',{exact:true}).inputValue(),'/archives/example.tar');
  await page.evaluate(()=>getSelection().removeAllRanges());await page.locator('#project-select').selectOption(projectId(2));await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
  assert.equal(await panel.getByLabel('Archive destination',{exact:true}).inputValue(),'');
  await panel.getByLabel('Archive destination',{exact:true}).fill('/archives/other.tar');
  await page.locator('#project-select').selectOption(projectId(1));await page.waitForFunction(()=>state.selectedProject===projectId(1)&&refreshPending===0);
  assert.equal(await panel.getByLabel('Archive destination',{exact:true}).inputValue(),'/archives/example.tar');
  await panel.getByRole('button',{name:'Export snapshot',exact:true}).click();await panel.getByRole('status').filter({hasText:'Snapshot exported'}).waitFor();
  assert.deepEqual(data.requests,[{url:`/projects/${projectId(1)}/export`,method:'POST',body:{destination:'/archives/example.tar',logs:false,native:false}}]);
  assert.equal(data.wireRequests.some(request=>request.url.includes(`/p/${projectId(1)}/projects/`)),false);
  assert.equal(data.getRequests.some(url=>url.startsWith('/storage') && url!=='/storage/compactions'),false,'archive controls never trigger a disk scan');
}));

test('an unconfirmed binding response reconciles committed state without a duplicate retry',async()=>fixture(async(page,data)=>{
  let bindings=0;
  await page.route(`**/projects/${projectId(1)}/config`,async route=>{
    bindings++;
    await route.fetch();
    await route.fulfill({status:503,json:{error:'Synthetic response lost after commit'}});
  });
  await page.locator('[data-page=settings]').click();
  await page.locator('#save-config-as').click();
  await (await visibleControl(page,'#config-form [name=name]')).fill('Synthetic committed config');
  await (await visibleControl(page,'#config-form button.primary')).click();
  await page.locator('#toast').filter({hasText:'could not be confirmed'}).waitFor();
  assert.equal(data.projects[0].config,configId(3));
  await page.evaluate(()=>refresh());
  await page.waitForFunction(()=>state.project?.config===state.editor?.config&&!state.editor?.pending);
  assert.equal(await page.locator('[form=settings-form]').isDisabled(),true);
  assert.equal(bindings,1);
  assert.equal(data.configs.length,3);
}));

test('ownership errors retain input without retrying and transfers remain single-flight during polling', async () => fixture(async (page, data) => {
  data.agents=[{id:2,project:projectId(1),name:'Target',state:'idle'}]; data.threads=[conversation([])]; data.ownerFailure=true;
  await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await openThreadDetails(page); await page.locator('#change-thread-owner').click(); await (await visibleControl(page,'#thread-owner-form [name=owner]')).fill('2');
  await page.locator('#thread-owner-form button.primary').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Ownership change unavailable');
  assert.equal(await page.locator('#thread-owner-dialog').isVisible(),true);
  assert.equal(await page.locator('#thread-owner-form [name=owner]').inputValue(),'2');
  assert.equal(data.requests.filter(r=>r.url.endsWith('/owner')).length,1);
  data.ownerFailure=false;
  const pending=await holdRequest(page,'**/threads/1/owner');
  await page.locator('#thread-owner-form button.primary').click(); await pending.started;
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#thread-owner-form button.primary').isDisabled(),true);
  pending.release(); await pending.remove();
  await page.waitForFunction(()=>!document.querySelector('#thread-owner-dialog').open);
  assert.equal(data.requests.filter(r=>r.url.endsWith('/owner')).length,2);
  assert.equal(data.threads[0].owner,2);
}));

test('a delayed successful send preserves newer text even when the pane is closed and reopened', async () => fixture(async (page, data) => {
  data.threads = [conversation([])]; data.messageDelay = 600;
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('Submitted snapshot');
  const response = page.waitForResponse(r => new URL(r.url()).pathname.endsWith('/messages'));
  await page.locator('#message-form button[type=submit]').click();
  await page.locator('#message-form textarea').fill('Newer draft');
  await page.locator('#close-thread').click();
  await response;
  await page.locator('[data-thread="1"]').click();
  assert.equal(await page.locator('#message-form textarea').inputValue(), 'Newer draft');
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  assert.equal(await page.locator('#message-form textarea').inputValue(), 'Newer draft');
  assert.deepEqual(data.threads[0].messages.map(m => m.text), ['Submitted snapshot']);
  const secondResponse = page.waitForResponse(r => new URL(r.url()).pathname.endsWith('/messages'));
  await page.locator('#message-form button[type=submit]').click();
  await page.locator('#message-form textarea').fill('');
  await page.locator('#message-form textarea').fill('Newer draft');
  await secondResponse;
  await page.waitForFunction(() => !document.querySelector('#message-form button[type=submit]').disabled);
  assert.equal(await page.locator('#message-form textarea').inputValue(), 'Newer draft', 'new input is retained even if it matches the submitted text');
}));

test('last known zero totals survive compact previews without implying paused agents are loading', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Large synthetic worker '.repeat(1500),state:'working',task:'Synthetic task',token_usage_state:'partial',total_tokens:null,fresh_in:50,cache_write:null,cache_read:null,output:null,token_usage_fields:{total_tokens:tokenFieldReport(0,true)}}];
  await manualPolling(page); await reloadPage(page);
  assert.equal(await page.locator('[data-agent="1"] .token-value.refreshing').textContent(),'0','the bounded preview retains an explicitly observed zero snapshot');
  assert.equal(data.detailRequests.length,0,'showing the snapshot does not hydrate the full record');
  await page.locator('[data-agent="1"] [data-action=details]').click();
  await (await visibleControl(page,'#agent-field-total_tokens')).waitFor();
  assert.equal(await page.locator('#agent-field-total_tokens .token-value.refreshing').textContent(),'0');
  assert.equal(await page.locator('#agent-field-token_usage').textContent(),'Partial (incomplete)','last known is not a claim of complete accounting');
  for(const key of ['cache_write','cache_read','output'])assert.equal(await page.locator(`#agent-field-${key}`).textContent(),'—',`${key} is not fabricated from the snapshot`);
  Object.assign(data.agents[0],{total_tokens:10,token_usage_fields:{total_tokens:tokenFieldReport(30,false,1720000010)}});
  for(const state of ['paused','crashed','idle']) {
    data.agents[0].state=state; await page.evaluate(()=>refresh());
    assert.equal(await page.locator('[data-agent="1"] .token-value.last-known').textContent(),'30','a folded partial count does not erase a more recent observed total');
    assert.equal(await page.locator('[data-agent="1"] .token-value.refreshing').count(),0,`${state} is not shown as actively awaiting a report`);
    assert.equal(await page.locator('#agent-field-total_tokens').textContent(),'30');
    assert.equal(await page.locator('#agent-field-total_tokens .refreshing').count(),0);
  }
  Object.assign(data.agents[0],{state:'working',total_tokens:0,token_usage_fields:{total_tokens:tokenFieldReport(0,true,1720000020)}}); await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#agent-field-total_tokens').textContent(),'0','an actual zero takes precedence over a fallback snapshot');
  assert.doesNotMatch(await page.locator('[data-agent="1"]').textContent(),/Last known|Awaiting update/);
}));

test('crash recovery retry counts are bounded integers and effort behavior is explained', async () => fixture(async (page, data) => {
  await page.locator('[data-page=settings]').click();
  await (await visibleControl(page,'#crash-recovery-help > summary')).click();
  const help = await page.locator('#crash-recovery-help').innerText();
  assert.match(help, /count excludes the original turn\. Zero goes straight to the replacement/);
  assert.match(help, /Completed replies, including refusals, do not trigger recovery/);
  assert.match(help, /ultra or persistent maps to max when supported/);
  assert.match(help, /Haiku 4\.5.*records medium and omits the effort flag.*allowed efforts/);
  await (await visibleControl(page,'#add-retry-rule')).click();
  const retries = page.locator('[name=same_model_retries]');
  for (const value of ['-1','1.5','4294967296','']) {
    await retries.fill(value);
    assert.equal(await retries.evaluate(el => el.checkValidity()), false);
    const writes = data.requests.length;
    await page.locator('[form=settings-form]').click();
    assert.equal(data.requests.length, writes);
  }
  await retries.fill('4294967295');
  assert.equal(await retries.evaluate(el => el.checkValidity()), true);
  await page.evaluate(() => refresh());
  assert.equal(await retries.inputValue(), '4294967295');
  await saveSettings(page);
  assert.equal(Object.values(data.settings.crash_retries)[0].same_model_retries, 4294967295);
}));

test('custom retry IDs cannot equal the source, including when editing the source', async () => fixture(async (page, data) => {
  await page.locator('[data-page=settings]').click();
  await (await visibleControl(page,'#add-retry-rule')).click();
  const rule = page.locator('[data-retry-rule]').first();
  await (await visibleControl(page,rule.locator('[name=retry_source]'))).selectOption('__custom__');
  await (await visibleControl(page,rule.locator('[name=retry_custom_source]'))).fill('claude-opus-5-5');
  assert.equal(await rule.locator('[name=retry_model] option[value="claude-opus-5-5"]').count(), 0);
  await (await visibleControl(page,rule.locator('[name=retry_custom_source]'))).fill('future-source');
  await (await visibleControl(page,rule.locator('[name=retry_model]'))).selectOption('__custom__');
  const target = rule.locator('[name=retry_custom_model]');
  await (await visibleControl(page,target)).fill(' future-source ');
  assert.equal(await target.evaluate(el => el.validationMessage), 'Choose a different replacement model.');
  const writes = data.requests.length;
  await page.locator('[form=settings-form]').click();
  assert.equal(data.requests.length, writes);
  await (await visibleControl(page,target)).fill('future-target');
  assert.equal(await target.evaluate(el => el.validationMessage), '');
  await (await visibleControl(page,rule.locator('[name=retry_custom_source]'))).fill('future-target');
  assert.equal(await target.evaluate(el => el.validationMessage), 'Choose a different replacement model.');
  await (await visibleControl(page,rule.locator('[name=retry_source]'))).selectOption('claude-sonnet-5-5');
  assert.equal(await target.evaluate(el => el.validationMessage), '');
}));

test('copy controls preserve exact project paths and agent detail values across polling', async () => fixture(async (page, data) => {
  const task = 'Review "quoted" paths & <tags>\nKeep this second line.';
  data.projects[0].path = '/projects/example with "quotes" & spaces';
  data.agents = [{id:1,project:projectId(1),name:'Reviewer',state:'paused',pause_reason:'limit',task,status:'Waiting for usage',history_path:'/sessions/a "review".jsonl'}];
  await reloadPage(page); await page.context().grantPermissions(clipboardPermissions);
  await openProjectManagement(page);
  assert.equal(await page.locator('[data-copy-target="project-path"]').count(),1);
  await page.locator('[data-copy-target="project-path"]').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Project path copied');
  assert.equal(await page.evaluate(()=>navigator.clipboard.readText()),data.projects[0].path);
  await page.locator('[data-agent="1"] [data-action="details"]').click();
  await page.locator('#agent-details dt[data-key="task"]').waitFor();
  await page.locator('[data-copy-target="agent-field-task"]').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Task copied');
  assert.equal(await page.evaluate(()=>navigator.clipboard.readText()),task);
  assert.equal(await page.locator('#agent-details dt[data-key="task"] + dd').textContent(),task);
  const selected = await selectText(page,'#agent-field-task');
  await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  assert.equal(await page.evaluate(()=>document.querySelector('#agent-field-task')===window.selectedNode),true);
  await page.evaluate(()=>getSelection().removeAllRanges());
  data.agents[0].status='Ready after recovery';
  await page.evaluate(()=>refresh());
  await page.locator('[data-copy-target="agent-field-status"]').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Status copied');
  assert.equal(await page.evaluate(()=>navigator.clipboard.readText()),'Ready after recovery');
  await page.evaluate(()=>{navigator.clipboard.writeText=async()=>{throw new Error('Permission denied');};});
  await page.locator('[data-copy-target="agent-field-task"]').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent.includes('Select the text and copy it manually'));
  assert.equal(await page.locator('#agent-field-task').textContent(),task);
  assert.equal(data.requests.length,0,'copying never mutates server state');
}));

test('agent details block reopen during cleanup, startup holds and failed reads, then follow live state', async () => fixture(async (page,data) => {
  await manualPolling(page);
  const agent={id:1,project:projectId(1),name:'Reviewer',state:'closed',stopping:true};
  data.agents=[agent,{id:2,project:projectId(1),name:'Replacement',state:'idle'}];
  await reloadPage(page);
  await page.locator('[data-agent="1"] [data-action=details]').click();
  const dialog=page.locator('#agent-dialog'),reopen=dialog.getByRole('button',{name:'Reopen agent',exact:true});
  await dialog.locator('#agent-field-state').waitFor();
  assert.equal(await reopen.isVisible(),true);
  assert.equal(await reopen.isDisabled(),true);
  agent.stopping=false;data.holdExceptions=[];
  await page.evaluate(()=>refresh());
  assert.equal(await reopen.isDisabled(),true);
  assert.match(await dialog.innerText(),/Allow starts/);
  await reopen.dispatchEvent('click');
  delete data.holdExceptions;
  await page.evaluate(()=>refresh());
  assert.equal(await reopen.isEnabled(),true);
  await reopen.focus();
  data.detailFailure=true;
  await page.evaluate(()=>refresh());
  assert.equal(await dialog.locator('[data-action=reopen]:visible:enabled').count(),0);
  const overview=dialog.getByRole('heading',{name:'Overview',exact:true});
  assert.equal(await overview.evaluate(node=>node===document.activeElement),true);
  assert.match(await dialog.ariaSnapshot(),/status "Agent updates": "?Updates unavailable/);
  data.detailFailure=false;
  await page.evaluate(()=>refresh());
  data.agentTransitionError='Reopen unavailable';
  await page.evaluate(()=>{state.confirmAgentActions=false;});
  await reopen.focus();
  await page.keyboard.press('Enter');
  await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Reopen unavailable' && !agentTransitions.size);
  assert.equal(await reopen.isEnabled(),true);
  assert.equal(await reopen.evaluate(node=>node===document.activeElement),true);
  assert.equal(data.requests.filter(r=>r.url==='/agents/1/reopen').length,1);
  agent.state='replaced';agent.replacement=2;
  await page.evaluate(()=>refresh());
  assert.equal(await reopen.isVisible(),false);
  await dialog.locator('[data-action=details][data-id="2"]').click();
  await page.waitForFunction(()=>document.querySelector('#agent-field-state')?.textContent==='idle');
  assert.equal(await reopen.isVisible(),false);
}));

test('polling restores focus to updated controls and removes actions that no longer apply', async () => fixture(async (page, data) => {
  data.agents = [{id:1,project:projectId(1),name:'Worker',state:'working',status:'Starting',locks:[]}];
  await reloadPage(page); await page.locator('[data-action=details]').focus();
  data.agents[0].state = 'idle'; data.agents[0].status = 'Finished this turn';
  await page.waitForFunction(() => document.querySelector('#agents').textContent.includes('Finished this turn'));
  assert.equal(await page.locator('[data-action=details]').evaluate(el => document.activeElement === el), true);
  await page.locator('[data-action=pause]').focus();
  data.agents[0].state = 'paused';
  await page.evaluate(() => refresh());
  assert.equal(await page.locator('[data-action=pause]').count(), 0);
  assert.equal(await page.locator('[data-action=resume]').count(), 1);
  assert.equal(await page.locator('#agents').textContent().then(text => /paused/.test(text)), true);
}));

test('late project creation preserves reopened paths and the current project', async () => fixture(async (page, data) => {
  const pending = await holdRequest(page, '**/projects');
  await page.locator('[data-open=project-dialog]:visible').click();
  await (await visibleControl(page,'#project-form [name=path]')).fill('/projects/created');
  await page.locator('#project-form button.primary').click(); await pending.started;
  await page.locator('[data-close=project-dialog]:not(.dialog-close)').click();
  await page.locator('[data-open=project-dialog]:visible').click();
  await (await visibleControl(page,'#project-form [name=path]')).fill('/projects/newer-draft');
  pending.release(); await pending.remove();
  await page.waitForFunction(() => !document.querySelector('#project-form button.primary').disabled);
  assert.equal(data.projects.length, 3);
  assert.equal(await page.locator('#project-dialog').isVisible(), true);
  assert.equal(await page.locator('#project-form [name=path]').inputValue(), '/projects/newer-draft');
  assert.equal(await page.locator('#project-path').textContent(), '/projects/example');
}));

test('incremental paging deduplicates overlapping boundaries and resumes after a failed middle page', async () => fixture(async (page,data) => {
  data.pageLimit=2; data.threads=[conversation([])];
  await page.setViewportSize({width:1280,height:1300}); // All replies fit after the retry.
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>state.thread && !state.thread.loadingNew);
  let failed=false;
  await page.route(/\/threads\/1\/messages\?after=/,async route=>{
    const after=Number(new URL(route.request().url()).searchParams.get('after'));
    if(after===2&&!failed) {failed=true;return route.fulfill({status:503,contentType:'application/json',body:JSON.stringify({error:'Temporary page failure'})});}
    const response=await route.fetch(),body=await response.json();
    if(after>0&&body.items.length)body.items.unshift(data.threads[0].messages.find(m=>m.id===after));
    await route.fulfill({response,json:body});
  });
  data.threads[0].messages.push(...Array.from({length:7},(_,i)=>incoming(i+1)));
  await page.evaluate(()=>refresh());
  assert.deepEqual(await messageIds(page),[1,2]);
  assert.equal(await page.evaluate(()=>state.thread.resume.after),2);
  assert.equal(data.requests.filter(r=>r.url.endsWith('/read')).length,0);
  await page.evaluate(()=>refresh());
  await page.waitForFunction(()=>state.thread.last_read===7);
  assert.deepEqual(await messageIds(page),[1,2,3,4,5,6,7]);
  await page.evaluate(()=>refresh());
  assert.deepEqual(await messageIds(page),[1,2,3,4,5,6,7]);
  assert.equal(await page.locator('#thread-catchup').textContent(),'');
}));

test('a mutable collection changing during Load more restarts a consistent window without stale or duplicate rows', async () => fixture(async (page,data) => {
  data.pageLimit=2; data.agents=Array.from({length:6},(_,i)=>({id:i+1,project:projectId(1),name:`Agent ${i+1}`,state:'working'}));
  await manualPolling(page); await reloadPage(page);
  const pending=await holdRequest(page,url=>url.pathname==='/agents'&&url.searchParams.get('before')==='5','GET');
  await page.locator('#page-overview [data-more=agentBrowser]').click(); await pending.started;
  data.agents=data.agents.filter(a=>a.id!==5); data.agents.find(a=>a.id===2).name='Updated agent 2';
  pending.release(); await pending.remove();
  await page.waitForFunction(()=>document.querySelectorAll('[data-agent]').length===5);
  assert.deepEqual(await page.locator('[data-agent]').evaluateAll(nodes=>nodes.map(n=>Number(n.dataset.agent))),[6,4,3,2,1]);
  assert.match(await page.locator('[data-agent="2"]').textContent(),/Updated agent 2/);
  assert.equal(await page.locator('#agent-count').textContent(),'5');
}));

test('folder paging reaches every entry and restarts when the listing changes during continuation', async () => fixture(async (page,data) => {
  data.pageLimit=2; data.folders['/home/example'].entries=Array.from({length:6},(_,i)=>({name:`folder${i+1}`,path:`/home/example/folder${i+1}`,directory:true}));
  await manualPolling(page); await reloadPage(page); await page.locator('[data-open=project-dialog]:visible').click(); await page.locator('#browse-project').click();
  await page.locator('#folder-list [data-folder]').first().waitFor();
  assert.equal(await page.locator('#folder-list [data-folder]').count(),2);
  const pending=await holdRequest(page,url=>url.pathname==='/folders'&&url.searchParams.has('after'),'GET');
  await page.locator('#folder-more').click(); await pending.started;
  data.folders['/home/example'].entries.push({name:'folder7',path:'/home/example/folder7',directory:true});
  pending.release(); await pending.remove();
  await page.waitForFunction(()=>document.querySelector('#folder-error').textContent.includes('Reloaded its first page'));
  while(await page.locator('#folder-more').isVisible()) {await page.locator('#folder-more').click();await page.waitForFunction(()=>!document.querySelector('#folder-more').disabled);}
  assert.deepEqual(await page.locator('#folder-list [data-folder]').evaluateAll(nodes=>nodes.map(n=>n.dataset.folder)),Array.from({length:7},(_,i)=>`/home/example/folder${i+1}`));
}));

test('Resume is a single agent action without reading or freeing other agents paged locks', async () => fixture(async (page,data) => {
  data.pageLimit=2; data.agents=[{id:1,project:projectId(1),name:'Resume worker',state:'paused'}];
  const longName='Older active lock ☃ '.repeat(1300);
  data.locks=Array.from({length:6},(_,i)=>({id:i+1,project:projectId(1),name:i===0?longName:`lock${i+1}`,holder:2,about:'Another worker owns this lease',expires_at:Date.now()/1000+60}));
  await manualPolling(page); await reloadPage(page);
  assert.deepEqual(await page.evaluate(()=>state.locks.map(lock=>lock.id)),[6,5]);
  assert.equal(data.getRequests.filter(url=>url.startsWith('/locks?')&&url.includes('before=')).length,0);
  await page.locator('[data-action=resume]').click();
  await page.waitForFunction(()=>state.agents[0]?.state==='working');
  assert.deepEqual(data.requests,[{url:'/agents/1/resume',method:'POST',body:{}}]);
  assert.equal(data.getRequests.filter(url=>url.startsWith('/locks?')&&url.includes('before=')).length,0);
  assert.equal(data.getRequests.filter(url=>url.startsWith('/locks/')).length,0,'Resume never hydrates unrelated oversized locks');
  assert.ok(data.locks.every(lock=>lock.holder===2));
  assert.equal(await page.locator('#pause-dialog,#resume-dialog').count(),0);
}));

test('Free reports a holder that started stopping after confirmation without releasing or automatically retrying', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Holder',state:'working'}];
  data.locks=[{id:1,project:projectId(1),name:'racing lease',holder:1,expires_at:Date.now()/1000+60}];
  await manualPolling(page); await reloadPage(page);
  const held=await holdRequest(page,'**/locks/free');
  page.once('dialog',dialog=>dialog.accept());
  await page.locator('[data-action=free-lock]').click(); await held.started;
  Object.assign(data.agents[0],{state:'paused',stopping:true});
  held.release(); await held.remove();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Lock holder is still stopping');
  assert.equal(data.locks[0].holder,1);
  assert.deepEqual(data.requests,[{url:'/locks/free',method:'POST',body:{project:projectId(1),name:'racing lease'}}]);
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('[data-action=free-lock]').isDisabled(),true);
  assert.equal(data.requests.length,1);
}));

test('Pause is a single empty-payload action, preserves the current project after a delayed response and never retries errors', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'First worker',state:'working',locks:['first hold']},{id:2,project:projectId(2),name:'Other worker',state:'working',locks:['other hold']}];
  data.locks=[{id:1,project:projectId(1),name:'first hold',holder:1},{id:2,project:projectId(2),name:'other hold',holder:2}];
  await manualPolling(page); await reloadPage(page);
  const held=await holdRequest(page,'**/agents/1/pause');
  await page.locator('[data-action=pause]').click(); await held.started;
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('[data-action=pause]').isDisabled(),true);
  await page.evaluate(()=>document.querySelector('[data-action=pause]').click());
  await page.locator('#project-select').selectOption(projectId(2));
  held.release(); await held.remove();
  await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0&&agentTransitions.size===0);
  assert.deepEqual(data.requests,[{url:'/agents/1/pause',method:'POST',body:{}}]);
  assert.deepEqual(data.locks.map(lock=>lock.holder),[null,2]);
  assert.equal(data.agents[1].state,'working');
  assert.equal(data.detailRequests.length,0,'Pause no longer fetches holds before a choice');
  data.agents[0].state='working'; data.pauseError='Stop cleanup unavailable';
  await page.locator('#project-select').selectOption(projectId(1)); await page.waitForFunction(()=>state.selectedProject===projectId(1)&&refreshPending===0);
  await page.locator('[data-action=pause]').click(); await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Stop cleanup unavailable');
  await page.evaluate(()=>refresh());
  assert.equal(data.requests.filter(request=>request.url==='/agents/1/pause').length,2,'one explicit retry is not repeated automatically');
  assert.equal(data.agents[0].state,'working');
}));

test('Pause all confirms stop-and-release scope, can be cancelled and stays single-flight through polling', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Working',state:'working'},{id:2,project:projectId(2),name:'Idle elsewhere',state:'idle'},{id:3,project:projectId(1),name:'Already paused',state:'paused',pause_reason:'user'}];
  data.locks=[{id:1,project:projectId(1),name:'first',holder:1},{id:2,project:projectId(2),name:'second',holder:2}];
  await manualPolling(page); await reloadPage(page);
  await openGlobalActions(page);
  const confirmations=[];
  page.on('dialog',dialog=>{confirmations.push(dialog.message());return confirmations.length===1?dialog.dismiss():dialog.accept();});
  await page.locator('#pause-all').click();
  assert.equal(data.requests.length,0);
  const held=await holdRequest(page,'**/pause-all');
  await page.locator('#pause-all').click(); await held.started;
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#pause-all').isDisabled(),true);
  for(const id of ['pause-project','resume-project','resume-project-restart','resume-all','resume-restart']) {
    assert.equal(await page.locator(`#${id}`).isDisabled(),true);
    await page.locator(`#${id}`).dispatchEvent('click');
  }
  await page.evaluate(()=>document.querySelector('#pause-all').click());
  held.release(); await held.remove();
  await page.waitForFunction(()=>!bulkAction);
  assert.equal(await page.locator('#pause-all').isDisabled(),true);
  assert.deepEqual(confirmations,Array(2).fill('Pause 2 eligible agents across all projects? This stops their processes and releases their locks.'));
  assert.deepEqual(data.requests,[{url:'/pause-all',method:'POST',body:{}}]);
  assert.ok(data.locks.every(lock=>lock.holder===null));
  assert.deepEqual(data.agents.map(a=>a.pause_reason),['all','all','user']);
  await page.locator('[data-page=settings]').click();
  assert.match(await page.locator('#settings-form').textContent(),/Every pause stops the agent's processes, then releases its locks/);
  assert.doesNotMatch(await page.locator('body').textContent(),/frozen|freeze|keep locks/i);
}));

test('bounded stopping previews keep cleanup visible and Details available without restart actions', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Huge worker name '.repeat(2500),state:'paused',pause_reason:'user',stopping:true}];
  await manualPolling(page); await reloadPage(page);
  assert.equal(await page.locator('[data-action=resume],[data-action=close]').count(),0);
  assert.match(await page.locator('[data-agent="1"]').textContent(),/Stopping.*before releasing locks/s);
  await page.locator('[data-action=details]').click();
  await page.locator('#agent-details dt[data-key=stopping]').waitFor();
  assert.equal(await page.locator('#agents [data-action=resume]').isDisabled(),true);
  assert.equal(await page.locator('#agent-dialog [data-action=resume]').isDisabled(),true);
  assert.equal(await page.locator('[data-action=close]').isDisabled(),true);
}));

test('restart-paused counts refresh across projects without disturbing selected text and disable an empty action', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Selected manual pause',state:'paused',pause_reason:'user'},{id:2,project:projectId(2),name:'Other project restart',state:'paused',pause_reason:'restart'}];
  await manualPolling(page); await reloadPage(page);
  const selected=await selectText(page,'[data-agent="1"] .agent-name span');
  data.agents[1].pause_reason='limit'; await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#resume-restart').textContent(),'Resume restart-paused (0 · all projects)');
  assert.equal(await page.locator('#resume-restart').isDisabled(),true);
  await page.evaluate(()=>document.querySelector('#resume-restart').click());
  assert.equal(data.requests.length,0);
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  assert.equal(await page.evaluate(()=>window.selectedNode===document.querySelector('[data-agent="1"] .agent-name span')),true);
  data.agents[1].pause_reason='restart'; await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#resume-restart').isEnabled(),true);
  assert.equal(await page.locator('#restart-paused-count').textContent(),'(1 · all projects)');
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  await page.evaluate(()=>getSelection().removeAllRanges());
  await page.locator('[data-agent="1"] [data-action=details]').click();
  await page.locator('#agent-details dt[data-key=pause_reason]').waitFor();
  assert.equal(await page.locator('#agent-details dt[data-key=pause_reason] + dd').textContent(),'manual');
  await page.locator('#agent-dialog [data-close=agent-dialog]').click();
  await page.setViewportSize({width:390,height:844});
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),true,'the global count and scope fit the mobile header');
}));

test('restart-paused resume stays disabled during polling and reports request errors without retrying', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Restart pause',state:'paused',pause_reason:'restart'}];
  data.resumeRestartError='Cannot resume restart-paused agents';
  await manualPolling(page); await reloadPage(page);
  await openGlobalActions(page);
  const pending=await holdRequest(page,'**/resume-restart');
  await page.locator('#resume-restart').click(); await pending.started;
  assert.equal(await page.locator('#resume-restart').isDisabled(),true);
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#resume-restart').isDisabled(),true);
  await page.evaluate(()=>document.querySelector('#resume-restart').click());
  pending.release(); await pending.remove();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Cannot resume restart-paused agents');
  assert.equal(await page.locator('#toast').evaluate(el=>el.classList.contains('error')),true);
  assert.equal(await page.locator('#resume-restart').isEnabled(),true);
  await page.evaluate(()=>refresh());
  assert.equal(data.requests.filter(r=>r.url==='/resume-restart').length,1,'failure and subsequent polling never repeat the mutation');
  assert.deepEqual([data.agents[0].state,data.agents[0].pause_reason],['paused','restart']);
}));

test('restart-paused resume exposes partial failures and warnings while retaining unsuccessful agents', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Restart success',state:'paused',pause_reason:'restart'},{id:2,project:projectId(2),name:'Restart blocked',state:'paused',pause_reason:'restart'},{id:3,project:projectId(1),name:'Manual pause',state:'paused',pause_reason:'user'}];
  data.resumeRestartWarnings=['Agent 1 is waiting for an active slot'];
  data.resumeRestartFailures={2:'Agent 2: requested model is disabled'};
  await manualPolling(page); await reloadPage(page);
  await openGlobalActions(page);
  await page.locator('#resume-restart').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent.includes('Agent 2: requested model is disabled'));
  assert.equal(await page.locator('#toast').textContent(),`Resumed 1 restart-paused agents across all projects. 1 error.\nProject “example” (#${projectId(1)}): Agent 1 is waiting for an active slot\nProject “other” (#${projectId(2)}): Agent 2: requested model is disabled`);
  assert.equal(await page.locator('#toast').evaluate(el=>el.classList.contains('error')),true);
  assert.deepEqual(data.agents.map(a=>[a.state,a.pause_reason]),[['working',null],['paused','restart'],['paused','user']]);
  assert.equal(await page.locator('#restart-paused-count').textContent(),'(1 · all projects)');
  assert.equal(await page.locator('#resume-restart').isEnabled(),true);
  assert.equal(data.requests.filter(r=>r.url==='/resume-restart').length,1);
}));

test('truncated restart-paused results report full failure counts even when the error sample is empty', async () => fixture(async (page,data) => {
  data.agents=[1,2,3].map(id=>({id,project:projectId(1),name:`Restart ${id}`,state:'paused',pause_reason:'restart'}));
  const error='Agent 3: disabled model '.repeat(100);
  data.resumeRestartFailures={3:error};
  data.resumeRestartResult={result_truncated:true,counts:{ids:2,errors:1,warnings:0},ids:[1],errors:[],warnings:[],receipt_path:'/global-receipts/11'};
  data.receipts={11:{details:{response:{ids:[1,2],errors:[error],warnings:[]}}}};
  await manualPolling(page); await reloadPage(page);
  await openGlobalActions(page);
  await page.locator('#resume-restart').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent.includes('2 resumed, 1 error'));
  assert.equal(await page.locator('#toast').textContent(),'Restart-paused agents across all projects: 2 resumed, 1 error. See the completed-action result below.');
  assert.equal(await page.locator('#toast').evaluate(el=>el.classList.contains('error')),true);
  assert.match(await page.locator('#result-notice').textContent(),/ids: 2.*errors: 1.*Result details/);
  await page.locator('#result-notice [data-record-path]').click();
  await page.waitForFunction(()=>document.querySelector('#record-content').textContent.includes('Agent 3: disabled model'));
  assert.deepEqual(JSON.parse(await page.locator('#record-content').textContent()).details.response.errors,[error]);
  assert.ok(data.wireRequests.some(request=>request.url.startsWith('/global-receipts/11')),'global receipts are never inferred from the selected project');
  await page.locator('#record-dialog').getByRole('button',{name:'Close',exact:true}).click();
  await page.evaluate(()=>refresh());
  assert.equal(data.requests.filter(r=>r.url==='/resume-restart').length,1,'reading the receipt and polling do not repeat a partially completed action');
  assert.deepEqual(data.agents.map(a=>a.state),['working','working','paused']);
}));

test('current-project Pause, Resume and restart-only Resume confirm their project and never affect other projects', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),state:'working'},{id:2,project:projectId(2),state:'idle'},{id:3,project:projectId(1),state:'done'},{id:4,project:projectId(1),state:'paused',pause_reason:'restart'},{id:5,project:projectId(1),state:'paused',pause_reason:'user'},{id:6,project:projectId(2),state:'paused',pause_reason:'restart'}];
  data.locks=[{id:1,project:projectId(1),name:'mine',holder:1},{id:2,project:projectId(2),name:'elsewhere',holder:2}];
  await manualPolling(page); await reloadPage(page);
  await openProjectBulk(page);
  const confirmations=[];
  page.on('dialog',dialog=>{confirmations.push(dialog.message());return confirmations.length===1?dialog.dismiss():dialog.accept();});
  await page.locator('#pause-project').click();
  assert.equal(data.requests.length,0,'canceling a project confirmation is read-only');
  await page.locator('#pause-project').click();
  await page.waitForFunction(()=>!bulkAction&&state.projectActions.pause_eligible===0);
  assert.deepEqual(data.agents.map(a=>a.state),['paused','idle','paused','paused','paused','paused']);
  assert.deepEqual(data.agents.map(a=>a.pause_reason),['user',undefined,'user','restart','user','restart']);
  assert.deepEqual(data.locks.map(l=>l.holder),[null,2]);
  await page.locator('#resume-project-restart').click();
  await page.waitForFunction(()=>!bulkAction&&state.projectActions.restart_paused===0);
  assert.deepEqual(data.agents.map(a=>a.state),['paused','idle','paused','working','paused','paused']);
  assert.equal(await page.locator('#toast').textContent(),`Resumed 1 restart-paused agents in project “example” (#${projectId(1)}).`);
  await page.locator('#resume-project').click();
  await page.waitForFunction(()=>!bulkAction&&state.projectActions.resume_eligible===0);
  assert.deepEqual(data.agents.map(a=>a.state),['working','idle','working','working','working','paused']);
  assert.deepEqual(data.requests,[{url:'/pause-all',method:'POST',body:{project:projectId(1)}},{url:'/resume-restart',method:'POST',body:{project:projectId(1)}},{url:'/resume-all',method:'POST',body:{project:projectId(1)}}]);
  assert.deepEqual(confirmations,[...Array(2).fill(`Pause 2 eligible agents in project “example” (#${projectId(1)})? This stops their processes and releases their locks.`),`Resume 1 restart-paused agent in project “example” (#${projectId(1)})? This may start work and consume provider quota.`,`Resume 3 paused agents in project “example” (#${projectId(1)})? This may start work and consume provider quota.`]);
}));

test('project bulk actions capture their scope across project switches and lock both scopes until completion', async () => fixture(async (page,data) => {
  await manualPolling(page); await reloadPage(page);
  await openProjectBulk(page);
  page.on('dialog',dialog=>dialog.accept());
  for(const [button,endpoint,initial] of [['pause-project','pause-all','idle'],['resume-project','resume-all','paused'],['resume-project-restart','resume-restart','paused']]) {
    data.agents=[{id:1,project:projectId(1),state:initial,pause_reason:'restart'},{id:2,project:projectId(2),state:initial,pause_reason:'restart'}];
    await page.locator('#project-select').selectOption(projectId(1)); await page.waitForFunction(()=>state.selectedProject===projectId(1)&&refreshPending===0); await page.evaluate(()=>refresh());
    const pending=await holdRequest(page,`**/${endpoint}`);
    await page.locator(`#${button}`).click(); await pending.started;
    await page.locator('#project-select').selectOption(projectId(2)); await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
    await openGlobalActions(page);
    for(const id of ['pause-project','resume-project','resume-project-restart','pause-all','resume-all','resume-restart']) {
      assert.equal(await page.locator(`#${id}`).isDisabled(),true);
      await page.locator(`#${id}`).dispatchEvent('click');
    }
    pending.release(); await pending.remove();
    await page.waitForFunction(()=>!bulkAction&&refreshPending===0);
    assert.equal(await page.locator('#project-select').inputValue(),projectId(2));
    assert.equal(data.agents[0].state,initial==='idle'?'paused':'working');
    assert.equal(data.agents[1].state,initial);
    assert.deepEqual(data.requests.at(-1),{url:`/${endpoint}`,method:'POST',body:{project:projectId(1)}});
    assert.ok((await page.locator('#toast').textContent()).includes(`in project “example” (#${projectId(1)})`));
  }
  assert.equal(data.requests.length,3,'cross-scope clicks never issue another mutation');
}));

test('failed project bulk requests unlock both scopes without retrying or changing agents', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),state:'paused',pause_reason:'restart'},{id:2,project:projectId(2),state:'paused',pause_reason:'restart'}];
  data.resumeRestartError='Scoped resume unavailable';
  await manualPolling(page); await reloadPage(page); await openProjectBulk(page); await openGlobalActions(page);
  page.on('dialog',dialog=>dialog.accept());
  await page.locator('#resume-project-restart').click();
  await page.waitForFunction(()=>!bulkAction&&document.querySelector('#toast').textContent==='Scoped resume unavailable');
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#resume-project-restart').isEnabled(),true);
  assert.equal(await page.locator('#resume-restart').isEnabled(),true);
  assert.deepEqual(data.requests,[{url:'/resume-restart',method:'POST',body:{project:projectId(1)}}]);
  assert.ok(data.agents.every(a=>a.state==='paused'));
}));

test('all-project Pause and Resume counts remain exact across pages and project switches and disable zero or unknown totals', async () => fixture(async (page,data) => {
  data.pageLimit=1; data.agents=[{id:1,project:projectId(1),state:'working'},{id:2,project:projectId(2),state:'idle'},{id:3,project:projectId(2),state:'done'},{id:4,project:projectId(1),state:'paused',pause_reason:'limit'},{id:5,project:projectId(2),state:'paused',pause_reason:'restart'},{id:6,project:projectId(2),state:'crashed'},{id:7,project:projectId(1),state:'closed'},{id:8,project:projectId(1),state:'replaced'}];
  await manualPolling(page); await reloadPage(page);
  assert.equal(await page.locator('#pause-all-count').textContent(),'(3 · all projects)');
  assert.equal(await page.locator('#resume-all-count').textContent(),'(2 · all projects)');
  assert.equal(await page.locator('#restart-paused-count').textContent(),'(1 · all projects)');
  await page.locator('#project-select').selectOption(projectId(2)); await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
  assert.equal(await page.locator('#pause-all-count').textContent(),'(3 · all projects)');
  assert.equal(await page.locator('#resume-all-count').textContent(),'(2 · all projects)');
  data.unknownGlobalCounts=true; await page.evaluate(()=>refresh());
  for(const action of ['pause','resume']) {assert.equal(await page.locator(`#${action}-all`).isDisabled(),true);assert.equal(await page.locator(`#${action}-all-count`).textContent(),'(checking · all projects)');}
  assert.equal(await page.locator('#resume-restart').isDisabled(),true);
  assert.equal(await page.locator('#restart-paused-count').textContent(),'(checking · all projects)');
  await page.locator('#pause-all').dispatchEvent('click'); await page.locator('#resume-all').dispatchEvent('click');
  data.unknownGlobalCounts=false; for(const agent of data.agents)agent.state='closed'; await page.evaluate(()=>refresh());
  for(const action of ['pause','resume']) {assert.equal(await page.locator(`#${action}-all`).isDisabled(),true);assert.equal(await page.locator(`#${action}-all-count`).textContent(),'(0 · all projects)');}
  assert.equal(data.requests.length,0);
}));

for(const panel of Object.keys(detailPanels))for(const populated of [true,false])test(`Details ${panel} restores ${populated?'unchanged records':'empty-state feedback'} after repeated reopening`,async()=>fixture(async(page,data)=>{
  seedDetailPanels(data,populated);await manualPolling(page);await reloadPage(page);
  const {root,rows,empty}=detailPanels[panel];
  for(let cycle=0;cycle<3;cycle++) {
    await openAgentPanel(page,panel);
    assert.equal(await page.locator(root).locator(rows).count(),populated?(panel==='subscriptions'?3:1):0,`opening ${cycle+1} restores its records`);
    if(!populated)assert.match(await page.locator(panel==='permissions'?'#permission-status':root).textContent(),empty,`opening ${cycle+1} restores empty feedback`);
    if(panel==='subscriptions')assert.match(await page.locator('#agent-subscription-count').textContent(),populated?/3 active/:/0 active/);
    await page.locator('#agent-dialog .dialog-close').click();
  }
  assert.equal(data.requests.length,0,'reopening read-only panels does not mutate project state');
}));

test('selected coordination warnings cannot leak into another agent after keyboard reopening',async()=>fixture(async(page,data)=>{
  data.agents=[1,2].map(id=>({id,project:projectId(1),name:`Coordinator ${id}`,state:'idle',has_diagnostics:true,diagnostics:{suspected_loop:true,items:[{id,at:100+id,details:{summary:`Warning for coordinator ${id}`}}]}}));
  await manualPolling(page);await reloadPage(page);
  await page.locator('[data-id="1"][data-action=details]').click();await page.waitForFunction(()=>!agentLoading);
  const selected=await selectText(page,'#agent-coordination-warning > div:last-child');
  assert.match(selected,/Warning for coordinator 1/);
  await page.keyboard.press('Escape');
  await page.locator('[data-id="2"][data-action=details]').focus();await page.keyboard.press('Enter');
  await page.waitForFunction(()=>document.querySelector('#agent-title').textContent==='Coordinator 2 · #2'&&!agentLoading);
  assert.match(await page.locator('#agent-coordination-warning').textContent(),/Warning for coordinator 2/);
  assert.doesNotMatch(await page.locator('#agent-coordination-warning').textContent(),/Warning for coordinator 1/);
  await page.evaluate(()=>getSelection().removeAllRanges());await page.evaluate(()=>new Promise(requestAnimationFrame));
  assert.match(await page.locator('#agent-coordination-warning').textContent(),/Warning for coordinator 2/);
  assert.equal(data.requests.length,0);
}));

test('workspace Resume all stays single-flight across polling and recovers from failure without retrying', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Paused worker',state:'paused',pause_reason:'user'}];
  await manualPolling(page); await reloadPage(page);
  await openGlobalActions(page);
  const pending=await holdRequest(page,'**/resume-all');
  await page.locator('#resume-all').click(); await pending.started;
  assert.equal(await page.locator('#resume-all').isDisabled(),true);
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#resume-all').isDisabled(),true);
  await page.locator('#resume-all').dispatchEvent('click');
  pending.release(); await pending.remove();
  await page.waitForFunction(()=>!bulkAction);
  assert.equal(await page.locator('#resume-all').isDisabled(),true);
  assert.equal(data.requests.filter(r=>r.url==='/resume-all').length,1);
  assert.equal(data.agents[0].state,'working');
  data.agents[0].state='paused'; await page.evaluate(()=>refresh());
  data.resumeAllError='Resume all unavailable';
  await page.locator('#resume-all').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Resume all unavailable');
  assert.equal(await page.locator('#resume-all').isEnabled(),true);
  await page.evaluate(()=>refresh());
  assert.equal(data.requests.filter(r=>r.url==='/resume-all').length,2,'an error and later polling never repeat the action');
}));

test('workspace Close and Reopen lock all lifecycle actions while pending and release them after completion or failure', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Lifecycle worker',state:'idle',harness:'codex',model:'gpt-6.1-sol',effort:'medium'}];
  await manualPolling(page); await reloadPage(page);
  let confirmations=0;
  page.on('dialog',dialog=>{confirmations++;dialog.accept();});
  for(const action of ['close','reopen']) {
    const pending=await holdRequest(page,`**/agents/1/${action}`);
    await page.locator(`[data-agent="1"] [data-action=${action}]`).click(); await pending.started;
    await page.evaluate(()=>refresh());
    const actions=page.locator('[data-agent="1"] [data-action]:not([data-action=details])');
    assert.equal(await actions.evaluateAll(nodes=>nodes.every(node=>node.disabled)),true);
    assert.equal(await page.locator('[data-agent="1"] [data-action=details]').isEnabled(),true);
    await page.locator(`[data-agent="1"] [data-action=${action}]`).dispatchEvent('click');
    pending.release(); await pending.remove();
    await page.waitForFunction(()=>document.querySelector('[data-agent="1"] [data-action]:not([data-action=details])')?.disabled===false);
    assert.equal(data.requests.filter(r=>r.url===`/agents/1/${action}`).length,1);
    assert.equal(data.agents[0].state,action==='close'?'closed':'idle');
  }
  assert.equal(confirmations,2,'Close and Reopen each ask once');
  data.agentTransitionError='Close unavailable';
  await page.locator('[data-agent="1"] [data-action=close]').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Close unavailable');
  assert.equal(await page.locator('[data-agent="1"] [data-action=close]').isEnabled(),true);
  await page.evaluate(()=>refresh());
  assert.equal(data.requests.filter(r=>r.url==='/agents/1/close').length,2);
  assert.equal(data.agents[0].state,'idle');
}));

test('manual lifecycle actions each confirm once by default and cancellation never mutates', async () => fixture(async (page,data) => {
  await manualPolling(page); await reloadPage(page);
  for (const [initial,action,verb,consequence,problem] of [['working','pause','Pause',/stops its processes and releases its locks/],['paused','resume','Resume',/start work and consume provider quota/],['crashed','resume','Retry',/same model.*consume provider quota/],['paused','resume','Retry',/same model.*consume provider quota/,'Model not available'],['idle','close','Close',/cannot wake until reopened/],['closed','reopen','Reopen',/start work and consume provider quota/]]) {
    data.agents=[{id:1,project:projectId(1),name:'Careful worker',state:initial,pause_reason:'user',problem}]; await page.evaluate(()=>refresh());
    const prompts=[];
    page.once('dialog',dialog=>{prompts.push(dialog.message());dialog.dismiss();});
    const before=data.requests.length;
    await page.locator(`[data-agent="1"] [data-action=${action}]`).click();
    assert.equal(data.requests.length,before); assert.equal(data.agents[0].state,initial);
    assert.match(prompts[0],new RegExp(`^${verb} agent “Careful worker” \\(#1\\)`)); assert.match(prompts[0],consequence);
    page.once('dialog',dialog=>{prompts.push(dialog.message());dialog.accept();});
    await page.locator(`[data-agent="1"] [data-action=${action}]`).click();
    await page.waitForFunction(()=>agentTransitions.size===0&&refreshPending===0);
    assert.equal(data.requests.length,before+1); assert.deepEqual(prompts,[prompts[0],prompts[0]],'one prompt per click');
  }
}));

test('live agent updates preserve unrelated nodes, selected task text, focused controls and reading position', async () => fixture(async (page,data) => {
  data.agents=Array.from({length:20},(_,i)=>({id:i+1,project:projectId(1),name:`Worker ${i+1}`,state:'working',task:`Stable task ${i+1}`,context:100,total_tokens:1000,token_usage_state:'provisional'}));
  await manualPolling(page); await reloadPage(page);
  const task='[data-agent="10"] .agent-task';
  await page.locator(task).scrollIntoViewIfNeeded();
  // WebKit clears an existing document selection on button focus. Establish
  // both conditions before the refresh whose behavior is under test.
  await page.evaluate(()=>{window.retainedCard=document.querySelector('[data-agent="10"]');window.retainedOther=document.querySelector('[data-agent="9"]');window.retainedButton=document.querySelector('[data-agent="10"] [data-action=details]');window.retainedButton.focus({preventScroll:true});});
  const selected=await selectText(page,task);
  assert.match(selected,/Stable task 10/);
  assert.equal(await page.evaluate(()=>document.activeElement===window.retainedButton),true);
  const top=await page.locator(task).evaluate(node=>node.getBoundingClientRect().top);
  Object.assign(data.agents[19],{status:'A status update that changes an earlier card. '.repeat(12),waiting:{started_at:1,expires_at:9999999999,remaining_secs:80}});
  Object.assign(data.agents[9],{total_tokens:2000,context:200});
  await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>document.querySelector('[data-agent="10"]')===window.retainedCard),true,'the same card survives changed accounting');
  assert.equal(await page.evaluate(()=>document.querySelector('[data-agent="9"]')===window.retainedOther),true,'an unrelated card is not recreated');
  assert.equal(await page.evaluate(()=>document.activeElement===window.retainedButton),true,'the original focused control survives polling');
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  assert.match(await page.locator('[data-agent="10"] .token-summary').textContent(),/2,000/,'selection in the task does not freeze other fields');
  assert.ok(Math.abs(await page.locator(task).evaluate(node=>node.getBoundingClientRect().top)-top)<2,'earlier card changes do not shift the reading anchor');
}));

for(const theme of ['light','dark'])test(`agent lifecycle controls stay compact beside tall content in ${theme} theme`,async()=>fixture(async(page,data)=>{
  data.agents=designAgents();
  data.agents[0].task='A detailed task with enough lines to require a taller body. '.repeat(12);
  await manualPolling(page);await page.setViewportSize({width:1600,height:1000});await page.emulateMedia({colorScheme:theme});await reloadPage(page);
  const controls=await page.locator('.agent-buttons button').evaluateAll(nodes=>nodes.map(node=>({label:node.textContent,height:node.getBoundingClientRect().height})));
  assert.ok(controls.length>=12,'the populated fixture includes ordinary and crash-recovery controls');
  assert.deepEqual(controls.filter(control=>control.height<32||control.height>40),[],'lifecycle buttons remain compact rather than stretching to the agent row height');
}));

test('workspace connection failures retain the last view and Retry now recovers without overlapping requests', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Visible worker',state:'idle',harness:'codex',model:'gpt-6.1-sol',effort:'medium'}];
  await manualPolling(page); await reloadPage(page);
  const unavailable=route=>route.fulfill({status:503,contentType:'application/json',body:JSON.stringify({error:'Workspace is temporarily unavailable'})});
  await page.route('**/overview*',unavailable);
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#connection-banner').isVisible(),true);
  assert.match(await page.locator('#connection-message').textContent(),/retry|reconnect|connection/i);
  assert.match(await page.locator('[data-agent="1"]').textContent(),/Visible worker/);
  assert.equal(await page.locator('#project-select').inputValue(),projectId(1));
  await page.unroute('**/overview*',unavailable);
  const before=data.getRequests.filter(url=>url.startsWith('/overview')).length;
  const retry=await holdRequest(page,'**/overview*','GET');
  await page.locator('#retry-connection').click(); await retry.started;
  assert.equal(await page.locator('#retry-connection').isDisabled(),true);
  await page.locator('#retry-connection').dispatchEvent('click');
  retry.release(); await retry.remove();
  await page.waitForFunction(()=>document.querySelector('#connection-banner').hidden && !document.querySelector('#retry-connection').disabled);
  assert.equal(await page.locator('#live-text').textContent(),'live');
  assert.equal(await page.locator('#project-select').inputValue(),projectId(1));
  assert.equal(data.getRequests.filter(url=>url.startsWith('/overview')).length-before,1);
  assert.equal(data.requests.length,0);
}));

test('startup hold releases only the confirmed scope and keeps manual pause controls available', async () => fixture(async (page,data) => {
  await manualPolling(page);
  const banner=page.getByRole('region',{name:'Startup hold'});
  const here=page.getByRole('button',{name:'Allow starts in this project'});
  const all=page.getByRole('button',{name:'Allow starts in all projects'});
  assert.equal(await banner.isVisible(),false);
  data.holdExceptions=[];
  data.agents=[{id:1,project:projectId(1),name:'Worker',harness:'codex',model:'gpt-6-sol',effort:'medium',task:'Review the project',state:'paused',pause_reason:'limit',launched_by:0,launched_at:1720000000}];
  await page.evaluate(()=>refresh());
  assert.equal(await banner.isVisible(),true);
  assert.equal(await page.locator('[data-action=keep-paused]').isEnabled(),true);
  assert.equal(await page.locator('[data-action=resume]').isDisabled(),true);
  assert.equal(await page.locator('#resume-project').isDisabled(),true);
  assert.match(await page.locator('[data-agent="1"] .wait-reason').innerText(),/startup hold/i);
  await page.locator('[data-open="launch-dialog"]').click();
  assert.equal(await page.locator('#launch-hold-warning').isVisible(),true);
  assert.equal(await page.locator('#launch-project-select').evaluate(el=>el.checkValidity()),false);
  await page.locator('#launch-project-select').selectOption(projectId(2));
  assert.equal(await page.locator('#launch-hold-warning').isVisible(),false,'switching the launch target clears the previous project warning');
  await page.keyboard.press('Escape');
  const confirmations=[];
  page.on('dialog',dialog=>{confirmations.push(dialog.message());return confirmations.length===1?dialog.dismiss():dialog.accept();});
  await here.click(); assert.deepEqual(data.requests,[]);
  if(process.env.ACOM_UI_SCREENSHOT_DIR) {
    fs.mkdirSync(process.env.ACOM_UI_SCREENSHOT_DIR,{recursive:true});
    for(const width of [1440,390]){
      await page.setViewportSize({width,height:840});
      assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
      await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`startup-hold-project-${width}.png`)});
    }
    await page.setViewportSize({width:1280,height:840});
  }
  const pending=await holdRequest(page,'**/release-hold');
  await here.click(); await pending.started;
  assert.equal(await all.isDisabled(),true);
  await all.dispatchEvent('click');
  await page.locator('#project-select').selectOption(projectId(2));
  await page.waitForFunction(()=>state.project?.id===projectId(2)&&!refreshPending);
  pending.release(); await pending.remove();
  await page.waitForFunction(()=>!document.querySelector('#release-project-hold').disabled);
  assert.deepEqual(data.holdExceptions,[projectId(1)]);
  await page.locator('#project-select').selectOption(projectId(1));
  await page.waitForFunction(()=>state.project?.id===projectId(1)&&!refreshPending);
  assert.equal(await here.isVisible(),false);
  assert.equal(await banner.isVisible(),true);
  assert.equal(await page.locator('[data-action=resume]').isEnabled(),true);
  assert.match(await banner.innerText(),/starts are allowed in this project/i);
  data.holdError='Unable to release hold';await all.click();
  await page.locator('#toast').filter({hasText:data.holdError}).waitFor();
  assert.equal(await all.isEnabled(),true);
  delete data.holdError; await all.click();await banner.waitFor({state:'hidden'});
  assert.match(confirmations[0],/example/);
  assert.match(confirmations.at(-1),/all projects/);
  assert.deepEqual(data.requests.map(r=>[r.url,r.body]),[['/release-hold',{project:projectId(1)}],['/release-hold',{}],['/release-hold',{}]]);
}));

test('manual pause badges and details identify the recorded actor', async () => fixture(async (page,data) => {
  data.agents = ['agent 1','user',null,'user (via agent 4)',null].map((paused_by,i) => ({
    id:i+1,project:projectId(1),name:`Worker ${i+1}`,state:'paused',pause_reason:i===4?'limit':'user',paused_by,
  }));
  await manualPolling(page); await reloadPage(page);
  const badge = page.locator('#agents .agent-name .pill');
  assert.deepEqual(await badge.allTextContents(), ['paused · limit','Paused on your behalf','Paused manually','Paused by you','Paused by agent #1']);
  await page.locator('#agents [data-action=details][data-id="1"]').click();
  await page.waitForFunction(()=>document.querySelector('#agent-field-paused_by')?.textContent==='agent #1');
  assert.equal(await page.locator('#agent-field-pause_reason').textContent(),'manual');
}));

test('Load all restarts a changed agent snapshot without mixing the old and new rosters',async()=>fixture(async(page,data)=>{
  data.pageLimit=3;
  data.agents=Array.from({length:12},(_,i)=>({id:i+1,name:'Worker',state:'idle',project:projectId(1)}));
  await manualPolling(page);await reloadPage(page);
  const held=await holdRequest(page,url=>url.pathname==='/agents'&&url.searchParams.has('before')&&url.searchParams.has('category'),'GET');
  try {
    await page.locator('#load-all-agents').click();await held.started;
    data.agents=data.agents.filter(agent=>agent.id!==12);
    data.agents.push({id:13,name:'New worker',state:'idle',project:projectId(1)});
    data.activity=[{id:1,at:1,actor:'user',what:'Updated while agents are loading'}];
    await page.evaluate(()=>{void refresh();});
    await page.locator('#activity').getByText('Updated while agents are loading',{exact:false}).waitFor();
    held.release();
    await page.waitForFunction(()=>!allAgentPages&&!state.pages.agentBrowser.has_more);
    const ids=await page.locator('#agents [data-agent]').evaluateAll(nodes=>nodes.map(node=>Number(node.dataset.agent)).sort((a,b)=>a-b));
    assert.deepEqual(ids,data.agents.map(agent=>agent.id));
  } finally {held.release();await held.remove();}
}));
