const {
  test, assert, path, projectId, settings, fixture, reloadPage, visibleControl, openLaunch,
  selectText, holdRequest, manualPolling
} = require('./helpers.cjs');

test('launch and forced launch close and reset after async responses', async () => fixture(async (page, data) => {
  for (const force of [false, true]) {
    data.hardLimit = force;
    if (force) page.once('dialog', dialog => dialog.accept());
    await openLaunch(page);
    await (await visibleControl(page,'#launch-form [name=task]')).fill('Run tests');
    await page.locator('#launch-form button.primary').click();
    await page.waitForFunction(() => !document.querySelector('#launch-dialog').open);
    assert.equal(await page.locator('#launch-form [name=task]').inputValue(), '');
    assert.equal(data.requests.at(-1).body.task, 'Run tests');
    assert.equal(data.requests.at(-1).body.force || false, force);
    assert.equal(await page.locator('#launch-form button.primary').isEnabled(), true);
  }
}));

test('launch loads the target project defaults and ignores stale target responses', async () => fixture(async (page, data) => {
  const custom = settings(); custom.harnesses.claude.enabled = false;
  custom.harnesses.codex.model = 'gpt-6-luna'; custom.harnesses.codex.effort = 'low';
  data.projects[1].config = null; data.projects[1].custom = custom;
  await openLaunch(page);
  await page.locator('#launch-project-select').selectOption(projectId(2));
  await page.waitForFunction(() => document.querySelector('#launch-model').value === 'gpt-6-luna');
  assert.equal(await page.locator('#launch-harness').inputValue(), 'codex');
  assert.equal(await page.locator('#launch-harness option[value=claude]').count(), 0);
  assert.equal(await page.locator('#launch-effort').inputValue(), 'low');
  data.delays = { [projectId(1)]: 350 };
  await page.locator('#launch-project-select').selectOption(projectId(1));
  await page.locator('#launch-project-select').selectOption(projectId(2));
  await page.waitForTimeout(450);
  assert.equal(await page.locator('#launch-model').inputValue(), 'gpt-6-luna');
  await (await visibleControl(page,'#launch-form [name=task]')).fill('Scoped defaults');
  await page.locator('#launch-form button.primary').click();
  await page.waitForFunction(() => !document.querySelector('#launch-dialog').open);
  assert.equal(data.requests.at(-1).body.model, 'gpt-6-luna');
  assert.equal(data.requests.at(-1).body.effort, 'low');
  assert.equal(data.requests.at(-1).body.project, projectId(2));
}));

test('agent details expose pending, blocked and replacement retry status safely', async () => fixture(async (page, data) => {
  data.agents = [{id:1,project:projectId(1),name:'Worker',state:'crashed',harness:'claude',model:'claude-opus-5-5',effort:'medium',retry:{source:'claude-opus-5-5',handled:0,replacement:null,blocked:null,same_model_attempts:1,effort:'medium',eligible_at:Date.now()/1000+120}}];
  await reloadPage(page); await page.locator('[data-action=details]').click();
  const details = page.locator('#agent-details');
  await details.locator('dt[data-key=retry]').waitFor();
  assert.match(await details.textContent(), /crash recovery.*Same-model retries: 1.*effort medium.*Pending; requires a configured rule/);
  assert.match(await details.textContent(), /Earliest retry:/);
  data.agents[0].effort = 'high';
  data.agents[0].retry.blocked = 'Usage limit <waiting>';
  await page.evaluate(() => refresh());
  assert.match(await details.textContent(), /Waiting: Usage limit <waiting>/);
  assert.match(await details.textContent(), /failed effort medium; requested effort high/);
  assert.equal(await details.locator('waiting').count(), 0);
  data.agents[0].retry.handled = 1;
  await page.evaluate(() => refresh());
  assert.match(await details.textContent(), /Stopped: Usage limit/);
  assert.doesNotMatch(await details.textContent(), /Earliest retry:/);
  data.agents[0].retry.blocked = null; data.agents[0].retry.replacement = 2;
  await page.evaluate(() => refresh());
  assert.match(await details.textContent(), /Replacement agent #2/);
  data.agents[0].retry.blocked = 'cannot start replacement';
  await page.evaluate(() => refresh());
  assert.match(await details.textContent(), /Replacement agent #2/);
  assert.match(await details.textContent(), /Stopped: cannot start replacement/);
}));

test('agent previews label descriptive status separately from launch tasks and lifecycle state', async () => fixture(async (page,data) => {
  data.agents=[
    {id:1,project:projectId(1),name:'Status reporter',state:'paused',pause_reason:'limit',task:'Original review assignment',status:'Phase 4 complete. Idle until review.'},
    {id:2,project:projectId(1),name:'Task fallback',state:'paused',pause_reason:'limit',task:'Original second assignment',status:null},
  ];
  await reloadPage(page);
  assert.equal(await page.locator('[data-agent="1"] .agent-task').textContent(),'Status: Phase 4 complete. Idle until review.');
  assert.equal(await page.locator('[data-agent="1"] .agent-task').getAttribute('title'),'Status: Phase 4 complete. Idle until review.');
  assert.equal(await page.locator('[data-agent="2"] .agent-task').textContent(),'Task: Original second assignment');
  for(const id of [1,2]) assert.match(await page.locator(`[data-agent="${id}"] .pill.paused`).textContent(),/paused.*limit/);
}));

test('Launch waits for the first project response before offering a project',async()=>fixture(async(page)=>{
  await manualPolling(page);
  const held=await holdRequest(page,url=>url.pathname==='/overview','GET');
  try {
    await page.reload();
    await held.started;
    assert.ok(await page.locator('[data-open="launch-dialog"]').isDisabled());
  } finally {held.release();await held.remove();}
  await openLaunch(page);
  await page.locator('#launch-dialog').waitFor();
  assert.equal(await page.locator('#launch-project-select').inputValue(),projectId(1));
}));

test('late launch completions preserve newer drafts in the same or reopened dialog', async () => fixture(async (page, data) => {
  for (const reopen of [false,true]) {
    const pending = await holdRequest(page, '**/agents');
    await openLaunch(page);
    await (await visibleControl(page,'#launch-form [name=task]')).fill('Submitted task');
    await page.locator('#launch-form button.primary').click(); await pending.started;
    if (reopen) { await page.locator('[data-close=launch-dialog]:not(.dialog-close)').click(); await openLaunch(page); }
    await (await visibleControl(page,'#launch-form [name=task]')).fill('New unsent task');
    pending.release(); await pending.remove();
    await page.waitForFunction(() => document.querySelector('#toast').textContent === 'Agent launched');
    assert.equal(await page.locator('#launch-dialog').isVisible(), true);
    assert.equal(await page.locator('#launch-form [name=task]').inputValue(), 'New unsent task');
    await page.locator('[data-close=launch-dialog]:not(.dialog-close)').click();
  }
  assert.deepEqual(data.requests.filter(r=>r.url === '/agents').map(r=>r.body.task), ['Submitted task','Submitted task']);
}));

test('Overview exposes a pending replacement, preserves selected text and permanently links the committed successor', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Original worker',state:'working',harness:'codex',model:'gpt-6.1-sol',effort:'high',replacement_request:{harness:'claude',model:'claude-sonnet-5-5',blocked:null}}];
  await manualPolling(page); await reloadPage(page);
  const source=page.locator('[data-agent="1"]');
  assert.match(await source.textContent(),/Replacement pending.*claude \/ claude-sonnet-5-5.*current turn exits/s);
  assert.equal(await source.locator('[data-action=pause]').textContent(),'Pause');
  assert.equal(await source.locator('[data-action=details][data-id="2"]').count(),0);
  const selected=await selectText(page,'[data-agent="1"] .meta');
  data.agents[0].replacement_request.blocked='Target limit <waiting> & retry later';
  await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  assert.equal(await page.evaluate(()=>document.querySelector('[data-agent="1"] .meta')===window.selectedNode),true);
  await page.evaluate(()=>getSelection().removeAllRanges());
  await page.waitForFunction(()=>document.querySelector('[data-agent="1"]').textContent.includes('Target limit <waiting> & retry later'));
  assert.equal(await source.locator('waiting').count(),0);
  Object.assign(data.agents[0],{state:'replaced',replacement_request:null,replacement:2});
  data.agents.push({id:2,project:projectId(1),name:'New owner',state:'done',harness:'claude',model:'claude-sonnet-5-5',effort:'high',replacement_start:{predecessor:1,blocked:'Hard target limit',attempted:0},wake_queued_at:1,wake_reason:'Ordinary wake reason'});
  await page.evaluate(()=>refresh());
  assert.doesNotMatch(await source.textContent(),/Replacement pending/);
  assert.equal(await source.locator('[data-action=details][data-id="2"]').textContent(),'Replacement agent #2');
  assert.equal(await source.locator('[data-action=pause],[data-action=resume],[data-action=reopen],[data-action=close]').count(),0);
  const target=page.locator('[data-agent="2"]');
  assert.match(await target.textContent(),/queued.*Replacement waiting.*Hard target limit/s);
  assert.doesNotMatch(await target.textContent(),/wake queued since|Ordinary wake reason/);
  await (await visibleControl(page,source.locator('[data-action=details][data-id="2"]'))).focus();
  data.agents[1].replacement_start.blocked='Target capacity still full'; await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>document.activeElement.closest('[data-agent]')?.dataset.agent),'1','focus stays on the source successor link, not the successor card Details button');
  await (await visibleControl(page,source.locator('[data-action=details][data-id="2"]'))).click();
  await page.locator('#agent-details dt[data-key=replacement_start]').waitFor();
  assert.match(await page.locator('#agent-title').textContent(),/New owner/);
  assert.match(await page.locator('#agent-details').textContent(),/replacement waiting.*Predecessor agent #1.*Target capacity still full/s);
  assert.equal(data.requests.length,0);
}));

test('a pending regular launch is visible in the roster and detail without replacement language',async()=>fixture(async(page,data)=>{
  data.agents=[{id:2,project:projectId(1),name:'Initial worker',state:'idle',harness:'codex',model:'gpt-6.1-sol',effort:'medium',initial_start:{attempted:1,blocked:'Waiting for failure record'},initial_start_pending:true}];
  await manualPolling(page);await reloadPage(page);
  const row=page.locator('[data-agent="2"]');
  assert.match(await row.textContent(),/First launch.*Waiting for failure record/s);
  assert.doesNotMatch(await row.textContent(),/replacement/i);
  await row.locator('[data-action=details]').click();
  await page.locator('#agent-field-initial_start').waitFor();
  assert.match(await page.locator('#agent-field-initial_start').textContent(),/Waiting for failure record/);
  Object.assign(data.agents[0],{initial_start:null,initial_start_pending:false,state:'crashed',problem:'Startup failed'});
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#agent-field-initial_start').count(),0);
  assert.doesNotMatch(await row.textContent(),/First launch/);
}));

test('bounded agent stubs retain replacement badges and links and Details hydrates the startup reason', async () => fixture(async (page,data) => {
  const large='Large preview name ☃ '.repeat(1500);
  data.agents=[
    {id:1,project:projectId(1),name:large,state:'working',harness:'codex',model:'gpt-6.1-sol',effort:'high',replacement_request:{harness:'claude',model:'claude-sonnet-5-5',blocked:'Pending target reason'}},
    {id:2,project:projectId(1),name:large,state:'done',harness:'claude',model:'claude-sonnet-5-5',effort:'high',replacement_start:{predecessor:3,blocked:'Exact <first start> reason',attempted:0}},
    {id:3,project:projectId(1),name:large,state:'replaced',harness:'codex',model:'gpt-6.1-sol',effort:'high',replacement:2},
  ];
  await manualPolling(page); await reloadPage(page);
  while(await page.locator('#page-overview [data-more=agentBrowser]').isVisible()) {await page.locator('#page-overview [data-more=agentBrowser]').click();await page.waitForFunction(()=>!state.pages.agentBrowser.pending);}
  assert.match(await page.locator('[data-agent="1"]').textContent(),/Replacement pending.*See Details for the replacement target and reason/s);
  assert.match(await page.locator('[data-agent="2"]').textContent(),/Replacement waiting.*See Details for the startup reason/s);
  assert.doesNotMatch(await page.locator('#agents').textContent(),/undefined/);
  assert.equal(await page.locator('[data-agent="3"] [data-action=details][data-id="2"]').textContent(),'Replacement agent #2');
  assert.equal(data.getRequests.filter(url=>/^\/agents\/[123]/.test(url)).length,0,'stub display does not eagerly hydrate full agent records');
  await page.locator('[data-agent="2"] [data-action=details][data-id="2"]').click();
  await page.locator('#agent-details dt[data-key=replacement_start]').waitFor();
  assert.match(await page.locator('#agent-details').textContent(),/replacement waiting.*Exact <first start> reason/s);
  assert.equal(await page.locator('#agent-details first').count(),0);
  assert.equal(await page.locator('[data-agent="2"] [data-action=pause]').textContent(),'Pause replacement');
  assert.ok(data.getRequests.some(url=>url.startsWith('/agents/2?offset=')));
}));

test('Agent details link back to a launcher and filter its direct launches', async()=>fixture(async(page,data)=>{
  data.agents=[
    {id:1,project:projectId(1),name:'Coordinator',state:'idle',task:'Coordinate work',launched_by:0,launch_count:2},
    {id:2,project:projectId(1),name:'Worker',state:'idle',task:'Check output',launched_by:1},
    {id:3,project:projectId(1),name:'Worker',state:'working',task:'Review updates',launched_by:1,predecessor:1},
  ];
  await manualPolling(page);await reloadPage(page);
  for(const width of [1280,375]){
    await page.setViewportSize({width,height:780});
    await page.locator('#agents [data-action=details][data-id="3"]').click();
    const launcher=page.locator('#agent-field-launched_by button');
    assert.match(await launcher.innerText({timeout:3000}),/Agent #1/);
    assert.equal(await page.locator('#agent-details dt[data-key=launched_by]').innerText(),'Replaces');
    await launcher.click();
    const launches=page.locator('#view-agent-launches');
    await launches.waitFor({timeout:3000});
    assert.match(await launches.innerText(),/2/);
    if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'launches-'+width+'.png')});
    await launches.click();
    await page.waitForFunction(()=>state.agentSearch==='launched_by:1' && state.agentBrowser.length===2);
    assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(a=>a.id)),[3,2]);
    await page.locator('#agents [data-action=details][data-id="2"]').click();
    assert.match(await launcher.innerText(),/1/);
    await page.locator('#agent-dialog .dialog-close').click();
  }
}));

test('scheduled launches keep a bounded page on failure and navigate newer or older', async () => fixture(async (page,data) => {
  const launches=Array.from({length:23},(_,index)=>({id:23-index,name:`Example ${23-index}`,state:'queued',launcher:0,model:'gpt-6-luna',provider:'codex',due:1800000000+index}));
  let failOlder=false,staleOlder=false;
  await page.route('**/launches**',route=>{
    if(route.request().method()==='POST')return route.fulfill({json:{canceled:true}});
    const url=new URL(route.request().url()),before=Number(url.searchParams.get('before')||24);
    if(before<24&&failOlder){failOlder=false;return route.fulfill({status:503,json:{error:'Temporary list error'}});}
    if(before<24&&staleOlder){staleOlder=false;launches[0].name='Updated 23';return route.fulfill({status:409,json:{error:'List changed'}});}
    const matches=launches.filter(item=>item.id<before),items=matches.slice(0,10);
    return route.fulfill({json:{items,total:23,has_more:matches.length>10,next_before:items.at(-1)?.id,through:23,revision:'example-1'}});
  });
  await openLaunch(page);
  await page.locator('#scheduled > summary').click();
  await page.waitForFunction(()=>document.querySelectorAll('#scheduled-list .bulk-item').length===10);
  failOlder=true;
  await page.locator('#scheduled-more').click();
  await page.getByText('Temporary list error').waitFor();
  assert.equal(await page.locator('#scheduled-list .bulk-item').count(),10,'failed older request keeps the current page');
  const cancellation=page.waitForResponse(response=>response.request().method()==='POST'&&response.url().includes('/cancel'),{timeout:3000});
  await page.locator('#scheduled-list [data-cancel-launch]').first().click();
  await cancellation;
  await page.locator('#scheduled-status').filter({hasText:'Showing 1–10 of 23'}).waitFor();
  await page.locator('#scheduled-more').click();
  await page.locator('#scheduled-status').filter({hasText:'Showing 11–20 of 23'}).waitFor();
  assert.equal(await page.locator('#scheduled-list .bulk-item').count(),10);
  await page.locator('#scheduled-more').click();
  await page.waitForFunction(()=>document.querySelectorAll('#scheduled-list .bulk-item').length===3);
  assert.match(await page.locator('#scheduled-status').textContent(),/Showing 21–23 of 23/);
  for(const width of [1280,390,320]) {
    await page.setViewportSize({width,height:844});
    assert.ok(await page.locator('#launch-dialog').evaluate(node=>node.scrollWidth<=node.clientWidth+1));
    if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`scheduled-pagination-${width}.png`)});
  }
  await page.locator('#scheduled-newer').focus();
  await page.keyboard.press('Enter');
  await page.locator('#scheduled-status').filter({hasText:'Showing 11–20 of 23'}).waitFor();
  assert.equal(await page.locator('#scheduled-newer').isHidden(),false);
  await page.locator('#scheduled-newer').click();
  await page.locator('#scheduled-status').filter({hasText:'Showing 1–10 of 23'}).waitFor();
  assert.equal(await page.locator('#scheduled-list .bulk-item').first().textContent().then(text=>text.includes('#23')),true);
  assert.equal(await page.locator('#scheduled-newer').isHidden(),true);
  staleOlder=true;
  await page.locator('#scheduled-more').click();
  await page.getByText('Updated 23').waitFor();
  assert.equal(await page.locator('#scheduled-list .bulk-item').count(),10,'a changed cursor reloads the newest page');
}));

test('scheduling a launch uses the selected project and reset window, with cancellation',async()=>fixture(async(page,data)=>{
  let canceled=false;
  await page.route('**/launches**',route=>{
    if(route.request().method()==='POST')canceled=true;
    return route.fulfill({json:{items:canceled?[]:[{id:2,state:'queued',launcher:0,model:'test',provider:'claude',window:'five_hour',due:1797166870}],total:canceled?0:1}});
  });
  await openLaunch(page);
  await page.locator('#launch-timing').selectOption('reset');
  await page.locator('#launch-window').fill('five_hour');
  await page.locator('#launch-form [name=task]').fill('Run tests');
  await page.locator('#scheduled summary').click();await page.locator('[data-cancel-launch]').waitFor();
  for(const width of [1280,375]){
    await page.setViewportSize({width,height:850});
    await page.locator('#scheduled').scrollIntoViewIfNeeded();
    if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'schedule-'+width+'.png')});
    assert.ok(await page.locator('#launch-dialog').evaluate(e=>e.scrollWidth<=e.clientWidth+1));
  }
  page.once('dialog',d=>d.accept());
  await page.locator('[data-cancel-launch]').click();
  await page.getByText('No scheduled launches.').waitFor();
  await page.locator('#launch-form button.primary').click();
  await page.locator('#launch-dialog').waitFor({state:'hidden'});
  assert.equal(data.requests.at(-1).body.at_reset,'five_hour');
  assert.equal(data.requests.at(-1).body.not_before,undefined);
}));

test('a phone launch exposes the required task near the top and stays usable with a long project path',async()=>fixture(async(page,data)=>{
  data.projects[0].path='/workspace/'+('a-deep-subdirectory/'.repeat(15));
  await manualPolling(page);await page.setViewportSize({width:375,height:700});await reloadPage(page);
  await openLaunch(page);
  assert.ok((await page.locator('#launch-project').textContent()).includes(data.projects[0].path));
  const box=await page.locator('#launch-form textarea[name=task]').boundingBox();
  assert.ok(box.y>=0 && box.y+box.height<600,JSON.stringify(box));
  await page.locator('#launch-form textarea[name=task]').fill('Draft for this project');
  await page.evaluate(()=>refresh());
  assert.ok(await page.locator('#launch-dialog').evaluate(node=>node.scrollWidth<=node.clientWidth));
  assert.equal(await page.locator('#launch-form textarea[name=task]').inputValue(),'Draft for this project');
}));
