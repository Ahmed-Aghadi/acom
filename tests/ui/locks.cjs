const {
  test, assert, fs, path, projectId, configId, settings, fixture, reloadPage, visibleControl,
  openLaunch, saveSettings, conversation, selectText, holdRequest, manualPolling
} = require('./helpers.cjs');

test('project-lock and thread-message counts use singular only for one item', async () => fixture(async (page, data) => {
  await manualPolling(page); await reloadPage(page);
  for (const count of [0,1,2]) {
    data.locks = Array.from({length:count}, (_, index) => ({project:projectId(1),name:`lock-${index}`,holder:null}));
    data.threads = [conversation(Array.from({length:count}, (_, index) => ({id:index+1,sender:0,at:1700000000,text:'Sample'})))];
    await page.evaluate(() => refresh());
    assert.equal(await page.locator('#workspace-stats .stat').last().locator('.stat-note').textContent(), `${count} project lock${count === 1 ? '' : 's'}. Includes disabled locks.`);
    assert.equal(await page.locator('[data-thread="1"] [data-part=summary] .thread-fact').nth(1).textContent(),`${count} message${count === 1 ? '' : 's'}`);
  }
  assert.equal(data.requests.length, 0);
}));

test('maximum lock TTL is required, positive and persists', async () => fixture(async (page, data) => {
  await reloadPage(page);
  await page.locator('[data-page=settings]').click();
  const ttl = page.locator('[name=max_lock_ttl_secs]');
  assert.equal(await ttl.inputValue(), '900');
  for (const value of ['', '0', '-1', '1.5', '4294967296']) {
    await (await visibleControl(page,ttl)).fill(value);
    assert.equal(await ttl.evaluate(el => el.checkValidity()), false);
    const writes = data.requests.length;
    await page.locator('[form=settings-form]').click();
    assert.equal(data.requests.length, writes);
  }
  await (await visibleControl(page,ttl)).fill('120');
  await page.evaluate(() => refresh());
  assert.equal(await ttl.inputValue(), '120');
  await saveSettings(page);
  assert.equal(data.settings.max_lock_ttl_secs, 120);
  await reloadPage(page); await page.locator('[data-page=settings]').click();
  assert.equal(await ttl.inputValue(), '120');
}));

test('selected agent, lock and activity regions defer only their changes and flush the latest value on deselection', async () => fixture(async (page, data) => {
  data.agents = [{id:1,project:projectId(1),name:'Worker',state:'working',status:'Initial status'}];
  data.locks = [{name:'src/main',about:'Initial purpose',holder:1,acquired_at:1}];
  data.activity = [{at:1,actor:'user',what:'Initial activity'}];
  await reloadPage(page);
  const cases = [
    {selector:'#agents .agent .meta[title]',root:'#agents',change:()=>{data.agents[0].status='Changed status';},latest:()=>{data.agents[0].status='Latest status';},expected:'Latest status'},
    {selector:'#locks tbody tr td:nth-child(2)',root:'#locks',change:()=>{data.locks[0].about='Changed purpose';},latest:()=>{data.locks[0].about='Latest purpose';},expected:'Latest purpose'},
    {selector:'#activity .event > div',root:'#activity',change:()=>{data.activity.push({at:40,actor:'acom',what:'Changed activity'});},latest:()=>{data.activity.push({at:41,actor:'acom',what:'Latest activity'});},expected:'Latest activity'},
  ];
  for (const [index, c] of cases.entries()) {
    const selected = await selectText(page, c.selector);
    c.change(); await page.evaluate(() => refresh());
    c.latest(); data.agents[0].context = index + 1;
    if (c.root !== '#activity') data.activity.push({at:index+2,actor:'acom',what:`Live event ${index}`});
    await page.evaluate(() => refresh());
    assert.equal(await page.evaluate(() => getSelection().toString()), selected);
    assert.equal(await page.evaluate(() => window.selectedNode.isConnected), true);
    assert.equal((await page.locator(c.root).textContent()).includes(c.expected), false);
    if (c.root !== '#activity') assert.match(await page.locator('#activity').textContent(), new RegExp(`Live event ${index}`));
    else assert.match(await page.locator('#agents').textContent(), /context 3/);
    await page.evaluate(() => getSelection().removeAllRanges());
    await page.waitForFunction(({root,expected})=>document.querySelector(root).textContent.includes(expected), {root:c.root,expected:c.expected});
  }
}));

test('mobile locks can scroll every control into view and dialogs and feedback have accessible names', async () => fixture(async (page, data) => {
  data.locks = [{name:'write-lock',project:projectId(1),about:'Editing important shared content',holder:1,holder_name:'Worker',acquired_at:1,expires_at:Date.now()/1000+600,queue:[2,3]}];
  await page.setViewportSize({width:390,height:844}); await reloadPage(page); await page.locator('[data-action=free-lock]').waitFor();
  assert.equal(await page.locator('#locks').evaluate(el => getComputedStyle(el).overflowX), 'auto');
  await page.locator('#locks').evaluate(el => { el.scrollLeft = el.scrollWidth; });
  assert.equal(await page.locator('[data-action=free-lock]').evaluate(el => el.getBoundingClientRect().right <= innerWidth), true);
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  const names = {launch:'Launch agent',project:'Add project',thread:'New thread',folder:'Choose a project folder',members:'Add thread members','remove-members':'Remove thread members','thread-owner':'Change thread owner',usage:'Subscription usage',config:'Save as new config',agent:'Agent'};
  for (const [id,name] of Object.entries(names)) {
    await page.evaluate(id => openDialog(document.getElementById(id+'-dialog')), id);
    assert.equal(await page.getByRole('dialog', {name,exact:true}).count(), 1);
    await page.evaluate(id => document.getElementById(id+'-dialog').close(), id);
  }
  await openLaunch(page); await page.locator('#launch-model').selectOption('__custom__');
  await page.locator('#launch-custom-model').fill('invalid model'); await (await visibleControl(page,'#launch-form [name=task]')).fill('Task');
  await page.locator('#launch-form button.primary').click();
  assert.match(await page.getByRole('dialog',{name:'Launch agent'}).ariaSnapshot(), /status: Enter a full model ID without spaces/);
  await page.locator('[data-close=launch-dialog]:not(.dialog-close)').click();
  await page.locator('#toast').waitFor({state:'visible'});
  assert.equal(await page.locator('#toast').isVisible(), true);
  assert.match(await page.locator('#toast').textContent(), /Enter a full model ID without spaces/);
  assert.equal(data.requests.length, 0);
}));

test('Pause retains leases only while verified process cleanup is still stopping and blocks overlapping actions', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Worker',state:'working',locks:['held lease']}];
  data.locks=[{id:1,project:projectId(1),name:'held lease',holder:1,about:'Still being written',expires_at:Date.now()/1000+60}];
  data.pauseStopping=true;
  await manualPolling(page); await reloadPage(page);
  await page.locator('[data-action=pause]').click();
  await page.waitForFunction(()=>state.agents[0]?.stopping && !agentTransitions.size);
  assert.deepEqual(data.requests,[{url:'/agents/1/pause',method:'POST',body:{}}]);
  assert.equal(data.locks[0].holder,1,'leases are not freed while owned processes remain alive');
  assert.match(await page.locator('[data-agent="1"]').textContent(),/Stopping.*Stopping processes before releasing locks/s);
  assert.equal(await page.locator('[data-action=resume]').isDisabled(),true);
  assert.equal(await page.locator('[data-action=close]').isDisabled(),true);
  assert.equal(await page.locator('[data-action=free-lock]').isDisabled(),true);
  assert.match(await page.locator('#locks').textContent(),/Releasing after stop/);
  await page.evaluate(()=>{document.querySelector('[data-action=resume]').click();document.querySelector('[data-action=close]').click();document.querySelector('[data-action=free-lock]').click();return refresh();});
  assert.equal(data.requests.length,1);
  await page.locator('[data-action=details]').click();
  await page.locator('#agent-details dt[data-key=stopping]').waitFor();
  assert.match(await page.locator('#agent-details dt[data-key=stopping] + dd').textContent(),/Locks are released only after cleanup finishes/);
  Object.assign(data.agents[0],{stopping:false,locks:[]});
  Object.assign(data.locks[0],{holder:null,expires_at:null});
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#agent-details dt[data-key=stopping]').count(),0);
  assert.equal(await page.locator('#agent-dialog [data-action=resume]').isEnabled(),true);
  await page.locator('#agent-dialog [data-close=agent-dialog]').click();
  assert.equal(await page.locator('#agents [data-action=resume]').isEnabled(),true);
  assert.equal(await page.locator('[data-action=close]').isEnabled(),true);
  assert.doesNotMatch(await page.locator('[data-agent="1"]').textContent(),/Stopping/);
}));

test('explicit Free uses a plain lease and never sends obsolete paused-lock flags', async () => fixture(async (page,data) => {
  data.locks=[{id:1,project:projectId(1),name:'shared',holder:2,holder_name:'Active worker',acquired_at:1,expires_at:Date.now()/1000+60}];
  await manualPolling(page); await reloadPage(page);
  assert.doesNotMatch(await page.locator('#locks').textContent(),/frozen|no TTL/i);
  page.once('dialog',dialog=>dialog.accept());
  await page.locator('[data-action=free-lock]').click();
  await page.waitForFunction(()=>state.locks[0]?.holder===null);
  assert.deepEqual(data.requests,[{url:'/locks/free',method:'POST',body:{project:projectId(1),name:'shared'}}]);
  await page.evaluate(()=>refresh());
  assert.equal(data.requests.length,1);
}));

test('stopping lock holders outside the agent page block Free even through selected stale rows and oversized previews', async () => fixture(async (page,data) => {
  data.pageLimit=1;
  data.agents=[{id:1,project:projectId(1),name:'Older holder',state:'paused',stopping:true},{id:2,project:projectId(1),name:'Newer worker',state:'working'}];
  data.locks=[{id:1,project:projectId(1),name:'protected',holder:1,expires_at:1}];
  await manualPolling(page); await reloadPage(page);
  let confirmations=0;
  page.on('dialog',dialog=>{confirmations++;return dialog.accept();});
  assert.deepEqual(await page.evaluate(()=>state.agents.map(agent=>agent.id)),[2]);
  assert.equal(await page.locator('[data-action=free-lock]').isDisabled(),true);
  assert.match(await page.locator('#locks').textContent(),/Releasing after stop/);
  data.agents[0].stopping=false; await page.evaluate(()=>refresh());
  assert.equal(await page.locator('[data-action=free-lock]').isEnabled(),true);
  await page.evaluate(()=>{
    const range=document.createRange(); range.selectNodeContents(document.querySelector('#locks code'));
    getSelection().removeAllRanges(); getSelection().addRange(range);
  });
  data.agents[0].stopping=true; await page.evaluate(()=>refresh());
  assert.equal(await page.locator('[data-action=free-lock]').isEnabled(),true,'selected old rows remain intact');
  await page.evaluate(()=>document.querySelector('[data-action=free-lock]').click());
  assert.equal(confirmations,0,'stopping guards prevent even prompting from stale controls');
  assert.equal(data.requests.length,0,'the latest lock scalar blocks a stale enabled control');
  await page.evaluate(()=>{getSelection().removeAllRanges();document.dispatchEvent(new Event('selectionchange'));});
  assert.equal(await page.locator('[data-action=free-lock]').isDisabled(),true);
  data.locks[0].about='Large lock purpose '.repeat(1500); await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>state.locks[0].truncated),true);
  assert.match(await page.locator('#locks').textContent(),/Lock #1 · Releasing after stop/);
  await page.locator('[data-record=locks]').click();
  await page.locator('[data-action=free-lock]').waitFor();
  assert.equal(await page.locator('[data-action=free-lock]').isDisabled(),true);
  assert.equal(data.requests.length,0);
}));

test('polling keeps focus on the same project or shared lock action', async () => fixture(async (page,data) => {
  const project=projectId(1);
  data.locks=[{id:1,project,name:'Local A',about:'First',disabled:false},{id:2,project,name:'Local B',about:'Second',disabled:false}];
  data['global-locks']=[{id:1,name:'Shared A',about:'First',disabled:false,project_count:null,max_ttl:900},{id:2,name:'Shared B',about:'Second',disabled:false,project_count:null,max_ttl:900}];
  await manualPolling(page); await reloadPage(page);
  for (const [selector,key] of [['#locks','locks'],['#global-lock-list','global-locks']]) {
    const buttons=page.locator(`${selector} [data-action="disable-lock"]`);
    await buttons.nth(1).focus();
    const focused=await page.evaluate(()=>document.activeElement.dataset.lockId);
    data[key][0].about='Changed first lock';
    await page.evaluate(()=>refresh());
    assert.equal(await page.evaluate(()=>document.activeElement.dataset.lockId),focused,`${key} focus must stay on the same lock`);
  }
}));

test('project and cross-project locks can be disabled and enabled independently of the lease', async () => fixture(async (page,data) => {
  const project = projectId(1), name = 'Device & tools';
  data.locks = [{id:1,project,name,about:'Local test device',holder:null,disabled:false}];
  data['global-locks'] = [{id:1,name,about:'Shared test device',holder:2,holder_project:projectId(2),holder_project_label:'other',expires_at:3600,max_ttl:900,project_count:2,disabled:true}];
  await manualPolling(page); await reloadPage(page);
  const local = page.locator('#locks'), shared = page.locator('#global-lock-list');
  await page.getByRole('heading',{name:'Global locks'}).waitFor();
  const enable = region => region.getByRole('button',{name:'Enable',exact:true});
  const disable = region => region.getByRole('button',{name:'Disable',exact:true});
  const free = region => region.getByRole('button',{name:'Free',exact:true});
  assert.equal(await disable(local).count(),1);
  assert.equal(await free(local).count(),0);
  await enable(shared).waitFor();
  assert.equal(await free(shared).count(),1);
  assert.match(await shared.textContent(),/Disabled.*Held by other \/ agent #2/s);
  const prompts = [];
  page.on('dialog',async dialog => {
    prompts.push(dialog.message());
    if (prompts.length === 1) await dialog.dismiss(); else await dialog.accept();
  });
  await disable(local).click();
  assert.equal(data.requests.length,0,'cancel leaves the lock enabled');
  await disable(local).focus(); await page.keyboard.press('Enter'); await enable(local).waitFor();
  await page.waitForFunction(()=>document.activeElement === document.querySelector('#locks [data-action="enable-lock"]'));
  assert.match(await local.textContent(),/Disabled/i);
  await enable(shared).click(); await disable(shared).waitFor();
  assert.equal(await free(shared).count(),1,'the holder survives enabling a held lock');
  await disable(shared).click(); await enable(shared).waitFor();
  assert.match(await shared.textContent(),/Disabled.*Held by other \/ agent #2/s);
  assert.match(prompts.at(-1),/all participating projects/i);
  await enable(local).click(); await disable(local).waitFor();
  assert.deepEqual(data.requests.map(r=>[r.url,r.body.name,!!r.body.global]),[
    ['/locks/disable',name,false],['/locks/enable',name,true],['/locks/disable',name,true],['/locks/enable',name,false],
  ]);
  for (const width of [1440,390]) {
    await page.setViewportSize({width,height:850});
    assert.ok(await enable(shared).evaluate(b=>b.getBoundingClientRect().right<=innerWidth));
    if (process.env.ACOM_UI_SCREENSHOT_DIR) {
      fs.mkdirSync(process.env.ACOM_UI_SCREENSHOT_DIR,{recursive:true});
      await local.locator('..').screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`lock-policy-${width}.png`)});
    }
  }
}));


test('oversized lock previews support availability changes in both scopes', async () => fixture(async (page,data) => {
  const about = 'x'.repeat(19000), project = projectId(1);
  data.locks = [{id:1,project,name:'Local & test',about,disabled:false}];
  data['global-locks'] = [{id:1,name:'Shared test',about,disabled:true}];
  await manualPolling(page); await reloadPage(page);
  await page.getByRole('heading',{name:'Global locks'}).waitFor();
  await page.getByRole('button',{name:'Load full lock'}).waitFor();
  await page.getByRole('button',{name:'Read shared lock #1'}).waitFor();
  const prompts = [];
  page.on('dialog',async dialog => { prompts.push(dialog.message()); await dialog.accept(); });
  for (const [panel,before,after] of [['#locks','Disable','Enable'],['#global-lock-list','Enable','Disable']]) {
    await page.locator(panel).getByRole('button',{name:before,exact:true}).click();
    await page.locator(panel).getByRole('button',{name:after,exact:true}).waitFor();
  }
  assert.match(prompts[0],/Local & test.*Queued acquisitions are canceled/);
  assert.match(prompts[1],/Shared test.*all participating projects/);
  assert.deepEqual(data.requests.map(({url,body})=>[url,body.name,!!body.global]),[
    ['/locks/disable','Local & test',false],['/locks/enable','Shared test',true],
  ]);
}));

test('shared lock access defaults to all and preserves selected projects outside the first page', async () => fixture(async (page,data) => {
  const a=projectId(1), b=projectId(2), c=projectId(3);
  data.projects.splice(1,0,{id:c,name:'third',path:'/projects/third',config:configId(2)});
  data.projects.push({id:projectId(4),name:'fourth',path:'/projects/fourth',config:configId(2)});
  data.pageLimit=2;
  data['global-locks']=[{id:1,name:'Test device',about:'Shared equipment',max_ttl:900,projects:[c,a,c],project_count:3}];
  await manualPolling(page); await reloadPage(page);
  await page.getByRole('heading',{name:'Global locks'}).waitFor();
  assert.equal(await page.evaluate(id=>state.projects.some(p=>p.id===id),c),false);
  await page.getByRole('button',{name:'Create shared lock',exact:true}).click();
  const dialog=page.locator('#global-lock-dialog'), all=dialog.getByLabel('All current and future projects');
  assert.equal(await all.isChecked(),true);
  if (process.env.ACOM_UI_SCREENSHOT_DIR) {
    for (const width of [1280,390]) {
      await page.setViewportSize({width,height:800});
      await dialog.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`shared-lock-create-${width}.png`)});
    }
  }
  await all.uncheck();
  assert.equal(await dialog.locator(`[value="${a}"]`).isDisabled(),true);
  await page.keyboard.press('Escape');
  await page.getByRole('button',{name:'Edit project access',exact:true}).click();
  const save=dialog.getByRole('button',{name:'Save access',exact:true});
  await dialog.locator(`[value="${a}"]`).waitFor();
  assert.equal(await all.isChecked(),false);
  assert.equal(await save.isDisabled(),true);
  await dialog.locator(`[value="${a}"]`).uncheck();
  await dialog.locator(`[value="${b}"]`).check();
  await dialog.getByRole('button',{name:'Load more projects'}).click();
  assert.equal(await dialog.locator(`[value="${c}"]`).isChecked(),true);
  await all.check(); await all.uncheck();
  assert.equal(await dialog.locator(`[value="${a}"]`).isChecked(),false);
  for (const width of [1280,390]) {
    await page.setViewportSize({width,height:790});
    assert.ok(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth));
    if (process.env.ACOM_UI_SCREENSHOT_DIR) await dialog.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`shared-lock-access-${width}.png`)});
  }
  await save.click();
  await dialog.waitFor({state:'hidden'});
  assert.deepEqual(data.requests.at(-1).body,{name:'Test device',global:true,projects:[b,c],expected_projects:[a,c]});
}));

test('late shared lock access details cannot overwrite a new form', async () => fixture(async (page,data) => {
  data['global-locks']=[{id:1,name:'Test device',about:'Shared equipment',projects:[projectId(1)],project_count:1}];
  await manualPolling(page); await reloadPage(page);
  await page.getByRole('heading',{name:'Global locks'}).waitFor();
  const gate=await holdRequest(page,url=>url.pathname==='/global-locks/1','GET');
  await page.getByRole('button',{name:'Edit project access'}).click();
  await gate.started;
  await page.keyboard.press('Escape');
  await page.getByRole('button',{name:'Create shared lock',exact:true}).click();
  const form=page.locator('#global-lock-form');
  await form.getByLabel('Name',{exact:true}).fill('Second device');
  const loaded=page.waitForResponse(response=>response.url().includes('/global-locks/1'));
  gate.release(); await loaded; await gate.remove();
  assert.equal(await form.getByLabel('Name',{exact:true}).inputValue(),'Second device');
  assert.equal(await form.getByLabel('All current and future projects').isChecked(),true);
  await form.getByRole('heading',{name:'Create a cross-project lock'}).waitFor();
  await page.evaluate(()=>setSelectedProject(state.projects.find(p=>p.id!==state.selectedProject).id));
  await page.locator('#global-lock-dialog').waitFor({state:'hidden'});
  assert.deepEqual(data.requests,[]);
}));
