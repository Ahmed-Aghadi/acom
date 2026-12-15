const {
  test, assert, fs, path, projectId, settings, fixture, reloadPage, visibleControl, openLaunch,
  saveSettings, grantScope, openGrantScope, grantState, incoming, conversation, selectText,
  holdRequest, manualPolling, openAgentPanel, designAgents, addLaunchGrant
} = require('./helpers.cjs');

test('delegated controls are opt-in, validate eligible states and save or revoke only on explicit submission',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Coordinator',state:'idle'},...['working','paused'].map((state,index)=>({id:index+2,project:projectId(1),name:`Worker ${index+2}`,state}))];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-id="1"][data-action=details]').click();
  assert.equal(data.getRequests.filter(url=>url.includes('/permissions')).length,0);
  await (await visibleControl(page,'#agent-permissions > summary')).click();await page.waitForFunction(()=>permissionEntry().loaded&&!permissionEntry().loading);
  assert.equal(await page.locator('#permission-rules [data-permission-state]:checked').count(),0);
  assert.equal(await page.locator('#permission-save').isDisabled(),true);
  const group=await openGrantScope(page,'selected');
  assert.deepEqual(await group.locator('[data-action-row=pause] [data-permission-state]').evaluateAll(nodes=>nodes.map(node=>node.dataset.permissionState)),['working','idle','done']);
  await grantState(group,'pause','idle').check();
  for(const targets of ['', '0', '-1','1','2, invalid']) {await group.locator('[data-permission-targets]').fill(targets);assert.equal(await page.locator('#permission-save').isDisabled(),true,targets);}
  await group.locator('[data-permission-targets]').fill('2, 3');assert.equal(await page.locator('#permission-save').isEnabled(),true);
  await group.locator('[data-permission-targets]').press('Enter');assert.equal(await page.locator('#agent-dialog').isVisible(),true,'Enter in an editor input cannot submit the dialog’s Close form');
  await group.locator('.permission-picker > summary').click();await page.locator('[data-permission-search]').fill('Worker 3');
  assert.equal(await page.locator('[data-permission-candidate]:visible').count(),1);
  assert.equal(await page.locator('[data-permission-target="1"]').count(),0,'self cannot be selected');
  await group.locator('[data-permission-targets]').fill('2, 003');
  await group.locator('[data-permission-target="3"]').uncheck();
  assert.equal(await group.locator('[data-permission-targets]').inputValue(),'2');
  await group.locator('[data-permission-target="3"]').check();
  assert.equal(data.requests.length,0,'editing permissions never autosaves');
  await (await visibleControl(page,'#permission-save')).click();await page.waitForFunction(()=>!permissionEntry().saving&&!permissionDirty(permissionEntry()));
  assert.deepEqual(data.permissionGrants[`${projectId(1)}:1`],[{action:'pause',scope:'selected',states:['idle'],agents:[2,3]}]);
  assert.equal(data.requests[0].method,'PUT');assert.equal(typeof data.requests[0].body.version,'string');
  await (await visibleControl(page,'#permission-revoke')).click();assert.equal(data.requests.length,1);assert.equal(data.permissionGrants[`${projectId(1)}:1`].length,1);
  await (await visibleControl(page,'#permission-save')).click();await page.waitForFunction(()=>!permissionEntry().saving&&!permissionDirty(permissionEntry()));
  assert.deepEqual(data.permissionGrants[`${projectId(1)}:1`],[]);
}));

test('a slow permission refresh leaves save available and cannot overwrite its result', async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Coordinator',state:'idle'}];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-id="1"][data-action=details]').click();
  await (await visibleControl(page,'#agent-permissions > summary')).click();
  await page.waitForFunction(()=>permissionEntry().loaded&&!permissionEntry().loading);
  await grantState(await openGrantScope(page,'project'),'pause','working').check();
  let release,ready;
  const gate=new Promise(r=>release=r),started=new Promise(r=>ready=r);
  const url='**/agents/1/permissions*';
  await page.route(url,async route=>{
    if(route.request().method()!=='GET')return route.continue();
    const response=await route.fetch();ready();await gate;
    await route.fulfill({response});
  });
  const pending=page.evaluate(()=>refresh());
  try {
    await started;
    const save=page.locator('#permission-save');
    assert.equal(await save.isEnabled(),true);
    await save.click();
    await page.waitForFunction(()=>!permissionEntry().saving&&!permissionDirty(permissionEntry()));
  } finally {release();await pending;await page.unroute(url);}
  assert.equal(await grantState(grantScope(page,'project'),'pause','working').isChecked(),true);
  assert.equal(await page.evaluate(()=>!!permissionEntry().conflict),false);
}));

test('permission drafts preserve focus across polling and selection, then reject stale writes without restoring revoked rights',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Coordinator',state:'idle'},{id:2,project:projectId(1),name:'Worker',state:'idle'}];
  const key=`${projectId(1)}:1`;
  data.permissionGrants={[key]:[{action:'pause',scope:'project',states:['idle']}]};
  await manualPolling(page);await reloadPage(page);await page.locator('[data-id="1"][data-action=details]').click();await (await visibleControl(page,'#agent-permissions > summary')).click();
  await page.waitForFunction(()=>permissionEntry().loaded&&!permissionEntry().loading);
  const group=await openGrantScope(page,'project'), working=grantState(group,'pause','working');
  await working.check();await working.focus();
  const input=await working.elementHandle();await page.evaluate(()=>refresh());
  assert.equal(await working.evaluate((node,old)=>node===old&&document.activeElement===node,input),true);
  await page.locator('#agent-dialog .dialog-close').click();await page.locator('[data-id="2"][data-action=details]').click();await page.locator('#agent-dialog .dialog-close').click();
  await page.locator('[data-id="1"][data-action=details]').click();await (await visibleControl(page,'#agent-permissions > summary')).click();
  assert.equal(await grantState(grantScope(page,'project'),'pause','working').isChecked(),true);
  await page.waitForFunction(()=>!permissionEntry().loading);
  const staleWrite=await holdRequest(page, url=>url.pathname==='/agents/1/permissions','PUT');
  await (await visibleControl(page,'#permission-save')).click();
  await staleWrite.started;
  data.permissionGrants[key]=[];
  staleWrite.release();await staleWrite.remove();
  await page.waitForFunction(()=>permissionEntry().conflict&&!permissionEntry().saving);
  assert.equal(await grantState(grantScope(page,'project'),'pause','working').isChecked(),true,'a rejected save retains its draft');
  assert.deepEqual(data.permissionGrants[key],[],'a stale version cannot restore permissions');
  assert.equal(await page.locator('#permission-save').isDisabled(),true);await page.evaluate(()=>refresh());
  assert.equal(data.requests.length,1,'polling does not retry a rejected write');
  await (await visibleControl(page,'#permission-reset')).click();await page.waitForFunction(()=>permissionEntry().loaded&&!permissionEntry().loading);
  assert.equal(await page.locator('#permission-rules [data-permission-state]:checked').count(),0);
  assert.equal(await page.locator('#permission-save').isDisabled(),true);
}));

test('permission saves retain the original project and agent while another project edits the same local ID',async()=>fixture(async(page,data)=>{
  data.agents=[1,2].map(project=>({id:1,project:projectId(project),name:`Coordinator ${project}`,state:'idle'}));
  await manualPolling(page);await reloadPage(page);await page.locator('[data-action=details]').click();await (await visibleControl(page,'#agent-permissions > summary')).click();await page.waitForFunction(()=>permissionEntry().loaded&&!permissionEntry().loading);
  await grantState(await openGrantScope(page,'launched'),'resume','paused').check();
  const held=await holdRequest(page,url=>url.pathname==='/agents/1/permissions'&&url.searchParams.get('project')===projectId(1),'PUT');
  try {
    await (await visibleControl(page,'#permission-save')).click();await held.started;
    await page.locator('#permission-save').dispatchEvent('click');
    await page.locator('#agent-dialog .dialog-close').click();await page.locator('#project-select').selectOption(projectId(2));await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
    await page.locator('[data-action=details]').click();await (await visibleControl(page,'#agent-permissions > summary')).click();await page.waitForFunction(()=>permissionEntry().loaded&&!permissionEntry().loading);
    await grantState(await openGrantScope(page,'project'),'close','idle').check();
    held.release();await held.remove();await page.waitForFunction(()=>!permissionDrafts.get(localKey(1,projectId(1))).saving);
    assert.equal(await grantState(grantScope(page,'project'),'close','idle').isChecked(),true);
    assert.equal(await page.locator('#permission-save').isEnabled(),true);
    assert.deepEqual(data.permissionGrants[`${projectId(1)}:1`],[{action:'resume',scope:'launched',states:['paused']}]);
    assert.equal(data.permissionGrants[`${projectId(2)}:1`],undefined);
    assert.equal(data.requests.filter(request=>request.method==='PUT').length,1);
  } finally {held.release();await held.remove();}
}));

test('stale permission checkboxes cannot edit newly loaded grants after an external change',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Coordinator',state:'idle'}];const key=`${projectId(1)}:1`;
  data.permissionGrants={[key]:[{action:'pause',scope:'project',states:['idle']},{action:'lock-disable',scope:'project'}]};
  await manualPolling(page);await reloadPage(page);await page.locator('[data-action=details]').click();await (await visibleControl(page,'#agent-permissions > summary')).click();await page.waitForFunction(()=>permissionEntry().loaded&&!permissionEntry().loading);
  const old=grantState(grantScope(page,'project'),'pause','idle');
  await selectText(page,'#permission-rules [data-scope=project] summary');
  data.permissionGrants[key]=[{action:'resume',scope:'launched',states:['paused']}];await page.evaluate(()=>refresh());
  await old.dispatchEvent('input');
  assert.equal(await page.evaluate(()=>permissionValue(permissionEntry())[0]?.action),'resume');
  assert.equal(await page.evaluate(()=>permissionDirty(permissionEntry())),false);assert.equal(data.requests.length,0);
  await page.evaluate(()=>{getSelection().removeAllRanges();document.dispatchEvent(new Event('selectionchange'));});
  assert.equal(await grantState(grantScope(page,'launched'),'resume','paused').isChecked(),true);

  const locks=page.locator('#permission-rules [data-lock-grants]');
  await locks.locator('summary').click();
  const checkbox=locks.getByLabel('Enable · All current and future project locks');
  await selectText(page,'#permission-rules [data-lock-grants] .permission-body p');
  data.permissionGrants[key]=[];await page.evaluate(()=>refresh());
  await checkbox.evaluate(box=>{box.checked=true;box.dispatchEvent(new Event('change',{bubbles:true}));});
  assert.deepEqual(await page.evaluate(()=>permissionValue(permissionEntry())),[]);
  await page.evaluate(()=>{getSelection().removeAllRanges();document.dispatchEvent(new Event('selectionchange'));});
  assert.equal(await checkbox.isChecked(),false);
}));

test('replaced agents have read-only delegated controls and failed permission writes are never retried',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Coordinator',state:'idle'}];
  data.permissionGrants={[`${projectId(1)}:1`]:[{action:'pause',scope:'project',states:['idle']}]};
  await manualPolling(page);await reloadPage(page);await page.locator('[data-action=details]').click();await (await visibleControl(page,'#agent-permissions > summary')).click();await page.waitForFunction(()=>permissionEntry().loaded&&!permissionEntry().loading);
  await grantState(await openGrantScope(page,'project'),'pause','working').check();data.permissionsWriteError='Permission storage unavailable';
  await (await visibleControl(page,'#permission-save')).click();await page.waitForFunction(()=>!!permissionEntry().error&&!permissionEntry().saving);
  await page.evaluate(()=>refresh());assert.equal(data.requests.length,1);assert.equal(await grantState(grantScope(page,'project'),'pause','working').isChecked(),true);
  data.agents[0].state='replaced';await page.evaluate(()=>refresh());
  for(const selector of ['#permission-revoke','#permission-save','#permission-rules [data-scope=project] [data-permission-action=pause]'])assert.equal(await page.locator(selector).isDisabled(),true,selector);
  assert.match(await page.locator('#permission-status').textContent(),/Replaced agents/);
}));

test('agent self-change permissions are independent opt-ins and retry rules are explicit', async () => fixture(async (page, data) => {
  await page.locator('[data-page=settings]').click();
  const form = page.locator('#settings-form');
  assert.equal(await form.locator('[name=allow_agent_model_change]').isChecked(), false);
  assert.match(await form.locator('label:has([name=allow_agent_model_change])').textContent(),/including cross-provider replacement/);
  assert.equal(await form.locator('[name=allow_agent_effort_change]').isChecked(), false);
  assert.equal(await form.locator('[data-retry-rule]').count(), 0);
  await (await visibleControl(page,form.locator('[name=allow_agent_effort_change]'))).check();
  await saveSettings(page);
  assert.equal(data.settings.allow_agent_model_change, false);
  assert.equal(data.settings.allow_agent_effort_change, true);
  assert.deepEqual(data.settings.crash_retries, {});
  await (await visibleControl(page,form.locator('[name=allow_agent_model_change]'))).check();
  await (await visibleControl(page,form.locator('[name=allow_agent_effort_change]'))).uncheck();
  await (await visibleControl(page,form.locator('#add-retry-rule'))).click();
  const rule = form.locator('[data-retry-rule]').first();
  await (await visibleControl(page,rule.locator('[name=retry_source]'))).selectOption('claude-opus-5-5');
  await (await visibleControl(page,rule.locator('[name=retry_harness]'))).selectOption('codex');
  await (await visibleControl(page,rule.locator('[name=retry_model]'))).selectOption('gpt-6-luna');
  assert.equal(await rule.locator('[name=same_model_retries]').inputValue(), '0');
  await (await visibleControl(page,rule.locator('[name=same_model_retries]'))).fill('2');
  assert.equal(await rule.locator('[name=retry_effort]').count(), 0);
  await page.evaluate(() => refresh());
  assert.equal(await rule.locator('[name=retry_model]').inputValue(), 'gpt-6-luna');
  await saveSettings(page);
  assert.equal(data.settings.allow_agent_model_change, true);
  assert.equal(data.settings.allow_agent_effort_change, false);
  assert.deepEqual(data.settings.crash_retries, {'claude-opus-5-5':{harness:'codex',model:'gpt-6-luna',same_model_retries:2}});
  await reloadPage(page); await page.locator('[data-page=settings]').click();
  assert.equal(await rule.locator('[name=retry_model]').inputValue(), 'gpt-6-luna');
  assert.equal(await rule.locator('[name=retry_effort]').count(), 0);
  assert.equal(await rule.locator('[name=same_model_retries]').inputValue(), '2');
  assert.equal(await page.locator('[form=settings-form]').isDisabled(), true);
  assert.deepEqual(data.settings.crash_retries, {'claude-opus-5-5':{harness:'codex',model:'gpt-6-luna',same_model_retries:2}});
  await (await visibleControl(page,rule.locator('[data-remove-retry]'))).click(); await saveSettings(page);
  assert.deepEqual(data.settings.crash_retries, {});
}));

test('launch permissions are optional, validated, sent atomically and cleared after success',async()=>fixture(async(page,data)=>{
  await openLaunch(page);
  assert.equal(await page.locator('#launch-permissions').evaluate(node=>node.open),false);
  await page.locator('#launch-form [name=task]').fill('Coordinate review');
  await page.locator('#launch-permissions > summary').click();
  const selected=await openGrantScope(page,'selected',true);
  await grantState(selected,'close','idle').check();
  await page.locator('#launch-form button.primary').click();
  assert.equal(data.requests.filter(row=>row.url==='/agents').length,0);
  assert.match(await page.locator('#launch-permission-status').textContent(),/positive agent IDs/);
  await grantState(selected,'close','idle').uncheck();
  await addLaunchGrant(page);
  await page.locator('#launch-form button.primary').click();
  await page.waitForFunction(()=>!document.querySelector('#launch-dialog').open);
  const launch=data.requests.filter(row=>row.url==='/agents');
  assert.equal(launch.length,1);
  assert.deepEqual(launch[0].body.grants,[{action:'close',scope:'launched',states:['idle']}]);
  assert.equal(data.requests.some(row=>row.url.endsWith('/permissions')),false);
  await openLaunch(page);
  assert.equal(await page.locator('#launch-permission-rules [data-permission-state]:checked').count(),0);
  assert.equal(await page.locator('#launch-permissions').evaluate(node=>node.open),false);
}));

test('launch permission selections never cross project boundaries',async()=>fixture(async(page,data)=>{
  await openLaunch(page);await addLaunchGrant(page,'selected');
  await grantScope(page,'selected',true).locator('[data-permission-targets]').fill('1');
  await page.evaluate(project=>{
    const selection=getSelection(),range=document.createRange();range.selectNodeContents(document.querySelector('#launch-permission-rules summary'));
    selection.removeAllRanges();selection.addRange(range);
    const select=document.querySelector('#launch-project-select');select.value=project;select.dispatchEvent(new Event('change',{bubbles:true}));
  },projectId(2));
  assert.equal(await page.locator('#launch-permission-rules [data-permission-state]:checked').count(),0);
  await page.locator('#launch-form [name=task]').fill('Another project');
  await page.locator('#launch-form button.primary').click();
  await page.waitForFunction(()=>!document.querySelector('#launch-dialog').open);
  assert.equal(data.requests.filter(row=>row.url==='/agents').at(-1).body.grants,undefined);
}));

test('late launch completion preserves newly edited permission rules',async()=>fixture(async(page,data)=>{
  const held=await holdRequest(page,'**/agents');
  try {
    await openLaunch(page);await addLaunchGrant(page);
    await page.locator('#launch-form [name=task]').fill('Coordinate review');
    await page.locator('#launch-form button.primary').click();await held.started;
    await grantState(grantScope(page,'launched',true),'close','done').check();
    held.release();await held.remove();
    await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Agent launched');
    assert.equal(await page.locator('#launch-dialog').isVisible(),true);
    assert.equal(await grantState(grantScope(page,'launched',true),'close','done').isChecked(),true);
    assert.deepEqual(data.requests.filter(row=>row.url==='/agents')[0].body.grants,[{action:'close',scope:'launched',states:['idle']}]);
  } finally {held.release();await held.remove();}
}));

async function checkPreferenceHelp(group){
  const section=group.locator('[data-pref-grants]');
  if(!await section.evaluate(el=>el.open))await section.locator('summary').click();
  const hint=section.locator('p.meta');
  const text=await hint.innerText();
  assert.match(text,/Owner instructions take priority/);
  assert.ok(await hint.evaluate(el=>el.clientWidth>0&&el.scrollWidth<=el.clientWidth+1&&el.scrollHeight<=el.clientHeight+1),
    'the full guidance and wake explanation must fit without an ellipsis');
  assert.ok(await section.evaluate(el=>el.scrollWidth<=el.clientWidth+1),'preference controls must fit');
  assert.equal(text.includes('Initial permissions'),await section.locator('[data-action-row=initial-guidance]').isVisible());
}

for(const width of [1440,390,320])test(`launch permissions remain readable at ${width}px`,async()=>fixture(async(page)=>{
  await page.setViewportSize({width,height:1000});
  await page.evaluate(()=>applyTheme('dark'));await openLaunch(page);
  if(process.env.ACOM_UI_SCREENSHOT_DIR){fs.mkdirSync(process.env.ACOM_UI_SCREENSHOT_DIR,{recursive:true});await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`launch-empty-${width}.png`)});}
  await addLaunchGrant(page,'selected');await grantScope(page,'selected',true).locator('[data-permission-targets]').fill('1, 2');
  await checkPreferenceHelp(grantScope(page,'launched',true));
  await checkPreferenceHelp(grantScope(page,'selected',true));
  await page.locator('#launch-permissions').scrollIntoViewIfNeeded();
  assert.equal(await page.locator('#launch-dialog').evaluate(node=>node.scrollWidth<=node.clientWidth),true);
  if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`launch-grants-${width}.png`)});
}));

test('message receipts distinguish overlapping recipients and update previously displayed messages', async()=>fixture(async(page,data)=>{
  data.pageLimit=2;
  data.threads=[conversation([{...incoming(1),sender:0,receipts:{total:3,notified:2,fetched:2,both:1}}],{receipts_revision:'1'})];
  data.recipientRows={1:[{id:1,name:'Ada',notified_at:1,fetched_at:null,mark:'in-progress'},{id:2,name:'Bea',notified_at:null,fetched_at:2,mark:'handled'},{id:3,name:'Cy',notified_at:3,fetched_at:4,mark:'new'}]};
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  const summary=page.locator('[data-message-receipts="1"]');
  assert.match(await summary.textContent(),/2\/3 notified.*2\/3 fetched/);
  await summary.click();await page.locator('#receipt-items [data-recipient="3"]').waitFor();
  assert.match(await page.locator('#receipt-heading').textContent(),/2\/3 notified.*2\/3 fetched/);
  await page.locator('#receipt-more').click();await page.locator('#receipt-items [data-recipient="1"]').waitFor();
  assert.match(await page.locator('#receipt-items').textContent(),/in-progress/);
  await page.locator('#message-receipts-dialog .dialog-close').click();
  const old=await selectText(page,'[data-message="1"] .message-text');
  Object.assign(data.threads[0].messages[0].receipts,{notified:3,fetched:3,both:3});data.threads[0].receipts_revision='2';
  await page.evaluate(()=>refresh());
  await page.waitForFunction(()=>document.querySelector('[data-message-receipts="1"]').textContent==='All 3 fetched');
  assert.equal(await page.evaluate(()=>getSelection().toString()),old);
  if(process.env.ACOM_UI_SCREENSHOT_DIR) {
    fs.mkdirSync(process.env.ACOM_UI_SCREENSHOT_DIR,{recursive:true});
    for(const width of [1440,390]){
      await page.setViewportSize({width,height:850});
      await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`thread-receipt-bubble-${width}.png`)});
      await (width===390?page.locator('[data-message-details="1"]'):summary).click();
      await page.locator('#receipt-items [data-recipient]').first().waitFor();
      assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
      await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`receipts-${width}.png`)});
      await page.locator('#message-receipts-dialog .dialog-close').click();
    }
  }
}));

test('historical message receipts update without jumping to latest or revealing another message’s recipients',async()=>fixture(async(page,data)=>{
  const first={...incoming(1),receipts:{total:2,notified:1,fetched:0,both:0}};
  data.threads=[conversation([first,incoming(2)],{receipts_revision:'1'})];data.reads[1]=2;
  data.recipientRows={1:[{id:2,name:'First recipient',mark:'new'}],2:[]};
  await manualPolling(page);await reloadPage(page);await page.evaluate(()=>openThreadReference(1,{message:1}));
  const original=page.locator('[data-message-receipts="1"]');
  await original.waitFor();
  const held=await holdRequest(page,url=>url.pathname==='/messages/1/receipts','GET');
  try {
    await original.click();await held.started;await page.locator('#message-receipts-dialog .dialog-close').click();
    await page.locator('[data-message-receipts="2"]').click();await page.waitForFunction(()=>document.querySelector('#receipt-status').textContent.includes('No agent recipients'));
    held.release();await held.remove();
    assert.equal(await page.locator('#receipt-items').textContent(),'');
  }finally{held.release();}
  await page.locator('#message-receipts-dialog .dialog-close').click();
  Object.assign(first.receipts,{fetched:1,both:1});data.threads[0].receipts_revision='2';
  await page.evaluate(()=>refresh());await page.waitForFunction(()=>document.querySelector('[data-message-receipts="1"]').textContent==='1/2 fetched');
  assert.equal(await page.locator('#thread-live').isVisible(),true);
}));

for(const launch of [false,true])test(`permission grids save different states for each action, scope and set of IDs in ${launch?'Launch':'Details'}`,async()=>fixture(async(page,data)=>{
  data.agents=[1,2,3].map(id=>({id,name:`Worker ${id}`,state:'idle',project:projectId(1)}));
  await manualPolling(page);await reloadPage(page);
  if(launch){
    await openLaunch(page);await page.locator('#launch-form [name=task]').fill('Coordinate');
    await page.locator('#launch-permissions > summary').click();
  }else{
    await openAgentPanel(page,'permissions');
  }
  const launched=await openGrantScope(page,'launched',launch);
  await launched.getByLabel('All lifecycle actions and states').check();
  await grantState(launched,'pause','done').uncheck();
  await grantState(launched,'resume','paused').uncheck();
  assert.ok(await launched.getByLabel('All pause states').evaluate(box=>box.indeterminate));
  const project=await openGrantScope(page,'project',launch);
  await grantState(project,'resume','paused').check();
  const selected=await openGrantScope(page,'selected',launch);
  await selected.locator('[data-permission-targets]').fill('2, 3');
  await grantState(selected,'close','idle').check();
  await selected.getByRole('button',{name:'Another set of agents'}).click();
  const other=page.locator(`${launch?'#launch-permission-rules':'#permission-rules'} [data-scope=selected]`).last();
  assert.equal(await other.locator('[data-permission-targets]').evaluate(el=>el===document.activeElement),true);
  await other.locator('[data-permission-targets]').fill('3');
  await grantState(other,'close','done').check();
  const locks=page.locator(`${launch?'#launch-permission-rules':'#permission-rules'} [data-lock-grants]`);
  await locks.locator('summary').click();
  await locks.getByLabel('Enable · All current and future project locks').check();
  for(const width of [390,1280]){
    await page.setViewportSize({width,height:850});
    await checkPreferenceHelp(launched);
    await checkPreferenceHelp(project);
    assert.ok(await launched.evaluate(el=>el.scrollWidth<=el.clientWidth+1),'the grid fits the dialog');
    if(process.env.ACOM_UI_SCREENSHOT_DIR){
      fs.mkdirSync(process.env.ACOM_UI_SCREENSHOT_DIR,{recursive:true});
      await launched.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`permission-grid-${launch?'launch':'details'}-${width}.png`)});
    }
  }
  const expected=[
    {action:'pause',scope:'launched',states:['idle','working']},
    {action:'resume',scope:'launched',states:['crashed']},
    {action:'close',scope:'launched',states:['crashed','done','idle','paused','working']},
    {action:'reopen',scope:'launched',states:['closed']},
    {action:'resume',scope:'project',states:['paused']},
    {action:'close',scope:'selected',agents:[2,3],states:['idle']},
    {action:'close',scope:'selected',agents:[3],states:['done']},
    {action:'lock-enable',scope:'project'},
  ];
  assert.equal(data.requests.length,0);
  if(launch){
    await page.locator('#launch-form button.primary').click();await page.waitForFunction(()=>!document.querySelector('#launch-dialog').open);
    assert.deepEqual(data.requests.find(req=>req.url==='/agents').body.grants,expected);
  }else{
    await page.locator('#permission-save').click();await page.waitForFunction(()=>!permissionEntry().saving&&!permissionDirty(permissionEntry()));
    assert.deepEqual(data.permissionGrants[`${projectId(1)}:1`],expected);
    await page.locator('#agent-dialog .dialog-close').click();
    await openAgentPanel(page,'permissions');
    assert.equal(await grantState(other,'close','idle').isChecked(),false);
    assert.equal(await grantState(other,'close','done').isChecked(),true);
    assert.equal(await page.locator('#permission-save').isDisabled(),true);
  }
}));

test('existing overlapping grants round-trip without widening either set of agents',async()=>fixture(async(page,data)=>{
  const key=`${projectId(1)}:1`;
  data.agents=[1,2,3].map(id=>({id,project:projectId(1),name:`Worker ${id}`,state:'idle'}));
  data.permissionGrants={[key]:[
    {action:'pause',scope:'selected',agents:[2,3],states:['idle']},
    {action:'pause',scope:'selected',agents:[2,3],states:['working']},
    {action:'pause',scope:'selected',agents:[3],states:['done']},
  ]};
  await manualPolling(page);await reloadPage(page);await openAgentPanel(page,'permissions');
  assert.equal(await page.locator('#permission-save').isDisabled(),true);
  const sets=page.locator('#permission-rules [data-scope=selected]');
  assert.equal(await sets.count(),2);
  assert.equal(await grantState(sets.first(),'pause','done').isChecked(),false);
  assert.equal(await grantState(sets.last(),'pause','working').isChecked(),false);
  await sets.last().locator(':scope > summary').click();
  await sets.last().getByRole('button',{name:'Remove this set'}).click();
  await page.locator('#permission-save').click();
  await page.waitForFunction(()=>!permissionEntry().saving&&!permissionDirty(permissionEntry()));
  assert.deepEqual(data.permissionGrants[key],[{action:'pause',scope:'selected',agents:[2,3],states:['idle','working']}]);
}));

test('the grant limit counts populated action rows across all scopes',async()=>fixture(async(page,data)=>{
  const key=`${projectId(1)}:1`;
  data.agents=[{id:1,project:projectId(1),name:'Coordinator',state:'idle'}];
  data.permissionGrants={[key]:Array.from({length:64},(_,i)=>({action:'pause',scope:'selected',agents:[i+2],states:['idle']}))};
  await manualPolling(page);await reloadPage(page);await openAgentPanel(page,'permissions');
  await grantState(await openGrantScope(page,'launched'),'close','idle').check();
  assert.equal(await page.locator('#permission-save').isDisabled(),true);
  assert.match(await page.locator('#permission-status').textContent(),/64 grants/);
  assert.equal(data.requests.length,0);
  await grantState(await openGrantScope(page,'selected'),'pause','idle').uncheck();
  assert.equal(await page.locator('#permission-save').isEnabled(),true);
}));

test('project permission actions stay in view while editing and reviewing a long recipient list',async()=>fixture(async page=>{
  const saved=[];
  let changes=40;
  await page.route('**/permission-rules**',route=>{
    if(route.request().method()==='GET')return route.fulfill({json:{items:[]}});
    const body=route.request().postDataJSON();
    if(route.request().url().endsWith('/preview')){
      const grants=body.change.rule.grants;
      const after=body.after||0;
      const items=Array.from({length:20},(_,i)=>({id:after+i+1,name:'Worker '+(after+i+1),direct:changes?[]:grants,after:grants,changed:!!changes,remaining_rules:[]}));
      return route.fulfill({json:{version:'checked',recipients:40,changed:changes,items,next_after:after?null:20}});
    }
    saved.push(body);return route.fulfill({json:{changed:changes}});
  });
  await page.locator('[data-page=settings]').click();await page.locator('#settings-jump-behavior').click();
  const dialog=page.locator('#permission-bulk-dialog'),preview=dialog.locator('#bulk-preview'),save=dialog.locator('#bulk-save');
  async function visibleActions(){
    for(const button of [preview,save]){
      assert.ok(await button.evaluate(el=>{
        const b=el.getBoundingClientRect(),d=el.closest('dialog').getBoundingClientRect();
        return b.width>0&&b.left>=d.left&&b.right<=d.right&&b.top>=d.top&&b.bottom<=d.bottom&&
          el.contains(document.elementFromPoint(b.x+b.width/2,b.y+b.height/2));
      }),await button.textContent()+' must be visible without scrolling');
    }
  }
  for(const [width,height] of [[1280,768],[320,555]]){
    await page.setViewportSize({width,height});
    await page.locator('#permission-bulk-open').click();
    await visibleActions();
    await dialog.locator('[name=audience]').selectOption('all');
    for(const name of ['Edit its own guidance','Edit its own wake preferences']){
      const control=dialog.getByRole('checkbox',{name,exact:true});
      assert.equal(await control.isChecked(),false);
      await control.check();
    }
    await visibleActions();assert.ok(await save.isDisabled());
    await preview.click();await dialog.locator('#bulk-preview-rows details').last().waitFor();
    await visibleActions();assert.ok(await save.isEnabled());
    await dialog.locator('#bulk-more').click();
    await dialog.locator('#bulk-preview-rows details').nth(39).waitFor({state:'attached'});
    await visibleActions();assert.ok(await save.isEnabled());
    assert.equal(saved.length,0);
    if(width===1280){
      await dialog.locator('.dialog-close').click();
      assert.equal(saved.length,0,'closing the preview must not apply grants');
    }else{
      await save.click();await dialog.waitFor({state:'hidden'});
      assert.deepEqual(saved,[{change:{operation:'add',rule:{recipients:{type:'all'},exclude:[],grants:[
        {action:'self-guidance',scope:'self',states:['working']},{action:'self-wake',scope:'self',states:['working']}
      ]}},notify:false,version:'checked'}]);
    }
  }
  changes=0;
  await page.locator('#permission-bulk-open').click();
  await dialog.locator('[name=audience]').selectOption('all');
  await dialog.getByRole('checkbox',{name:'Edit its own guidance',exact:true}).check();
  await preview.click();await dialog.locator('#bulk-preview-rows details').first().waitFor();
  await visibleActions();assert.ok(await save.isDisabled());
  assert.match(await dialog.locator('#bulk-status').textContent(),/40 agents matched.*nothing to save/i);
}));

test('bulk permissions preview current and future recipients and invalidate on edits',async()=>fixture(async(page,data)=>{
  let saved;
  await page.route('**/permission-rules**',route=>{
    if(route.request().method()==='GET')return route.fulfill({json:{items:[]}});
    const body=route.request().postDataJSON();
    if(route.request().url().endsWith('/preview'))return route.fulfill({json:{version:'version',recipients:1,changed:1,rule:body.change.rule,items:[{id:1,name:'Worker',direct:[],after:[],changed:true,remaining_rules:[],applicable:body.change.rule.grants}]}});
    saved=body;return route.fulfill({json:{changed:1,source:7}});
  });
  await page.locator('[data-page=settings]').click();await page.locator('#settings-jump-behavior').click();
  await page.locator('#permission-bulk-open').click();
  const form=page.locator('#bulk-form');
  await form.locator('[name=audience]').selectOption('group');
  await form.locator('[name=group]').fill('Review');
  await form.locator('[name=operation]').selectOption('revoke');
  await form.locator('[name=future]').check();
  assert.ok(await form.locator('[name=operation]').isHidden());
  assert.equal(await form.locator('#bulk-live-change input').inputValue(),'Add a live rule');
  await form.locator('[name=future]').uncheck();
  assert.equal(await form.locator('[name=operation]').inputValue(),'revoke');
  await form.locator('[name=future]').check();
  assert.match(await form.locator('#bulk-warning').innerText(),/join groups themselves/);
  await form.locator('[data-scope=launched] [data-permission-all]').check();
  for(const width of [1280,375]){
    await page.setViewportSize({width,height:860});
    await checkPreferenceHelp(form.locator('[data-scope=launched]'));
    if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'bulk-'+width+'.png')});
    assert.ok(await form.evaluate(n=>n.scrollWidth<=n.clientWidth+1));
  }
  await form.locator('#bulk-preview').click();await form.locator('#bulk-save:enabled').waitFor();
  await Promise.all([
    page.waitForResponse(r=>r.url().endsWith('/permission-rules/preview')),
    form.locator('[name=group]').press('Enter')
  ]);
  await form.locator('#bulk-save:enabled').waitFor();
  assert.equal(saved,undefined,'Enter in an input must not commit a preview');
  await form.locator('[name=notify]').check();
  assert.ok(await form.locator('#bulk-save').isDisabled());
  await form.locator('#bulk-preview').click();await form.locator('#bulk-save').click();
  await page.locator('#permission-bulk-dialog').waitFor({state:'hidden'});
  assert.equal(saved.version,'version');assert.equal(saved.notify,true);
  assert.equal(saved.change.operation,'live');assert.equal(saved.change.rule.grants.length,4);
}));

for(const kind of ['self','lock','limit'])test('late launch completion preserves a new '+kind+' permission draft',async()=>fixture(async(page,data)=>{
  const held=await holdRequest(page,'**/agents');
  try{
    await openLaunch(page);await addLaunchGrant(page);
    const panel=page.locator('#launch-permissions');
    const own=panel.getByRole('checkbox',{name:'Edit its own guidance',exact:true});
    if(kind==='limit'){
      await own.check();
      await panel.getByText('Advanced permissions',{exact:true}).click();
      await panel.locator('.po-card > summary').click();
      await panel.getByLabel('Limit this preference permission').check();
      await panel.getByLabel('Cap guidance size').check();
      await panel.getByLabel('Maximum UTF-8 bytes').fill('500');
    }
    await page.locator('#launch-form [name=task]').fill('Review inputs');
    await page.locator('#launch-form button.primary').click();await held.started;
    if(kind==='self')await own.check();
    if(kind==='limit')await panel.getByLabel('Maximum UTF-8 bytes').fill('750');
    if(kind==='lock'){
      await panel.locator('[data-lock-grants] > summary').click();
      await panel.getByLabel('Enable · All current and future project locks').check();
    }
    held.release();await held.remove();
    await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Agent launched');
    assert.equal(await page.locator('#launch-dialog').isVisible(),true);
    assert.equal(await panel.locator('#launch-permission-count').textContent(),'· 2 grants');
    const sent=data.requests.find(row=>row.url==='/agents').body.grants;
    if(kind==='limit'){
      assert.equal(sent.find(g=>g.action==='self-guidance').limits.max_bytes,500);
      assert.equal(await panel.getByLabel('Maximum UTF-8 bytes').inputValue(),'750');
    }else assert.equal(sent.length,1);
  }finally{held.release();await held.remove();}
}));

test('only edited permission drafts survive inspecting different agents',async()=>fixture(async(page,data)=>{
  await manualPolling(page);data.agents=designAgents();await reloadPage(page);
  const open=async index=>{
    await page.locator('[data-action=details]').nth(index).click();
    await page.locator('#agent-tabs-configuration').click();
    if(!await page.locator('#agent-permissions').evaluate(el=>el.open))await page.locator('#agent-permissions > summary').click();
    await page.waitForFunction(()=>permissionEntry().loaded&&!permissionEntry().loading);
  };
  const close=async()=>{
    await page.locator('#agent-dialog .dialog-close').click();
    await page.waitForFunction(()=>selectedAgent==null);
  };
  await open(0);await close();
  assert.equal(await page.evaluate(()=>permissionDrafts.size),0);
  await open(1);
  const own=page.locator('#agent-permissions').getByRole('checkbox',{name:'Edit its own guidance',exact:true});
  await own.check();await close();
  assert.equal(await page.evaluate(()=>permissionDrafts.size),1);
  await open(0);await close();await open(1);
  assert.equal(await own.isChecked(),true);
}));
