const {
  test, assert, path, browserName, clipboardPermissions, projectId, catalog, fixture, reloadPage,
  visibleControl, openLaunch, openThreadDetails, incoming, conversation, selectText, holdRequest,
  manualPolling, designAgents
} = require('./helpers.cjs');

test('late details and log responses cannot overwrite another project’s same local agent ID',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'First worker',state:'idle'},{id:1,project:projectId(2),name:'Second worker',state:'idle'}];
  data.projectLogs={[`${projectId(1)}:1`]:['First project output'],[`${projectId(2)}:1`]:['Second project output']};
  await manualPolling(page);await reloadPage(page);
  const held=await holdRequest(page,url=>url.pathname==='/agents/1'&&url.searchParams.get('project')===projectId(1),'GET');
  try {
    await page.locator('[data-action=details]').click();await page.locator('#agent-tabs-activity').click();await held.started;
    await page.locator('#agent-dialog .dialog-close').click();
    await page.locator('#project-select').selectOption(projectId(2));await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
    await page.locator('[data-action=details]').click();await page.locator('#agent-tabs-activity').click();await page.waitForFunction(()=>document.querySelector('#agent-title').textContent==='Second worker · #1');
    held.release();await held.remove();await page.waitForTimeout(100);
    assert.equal(await page.locator('#agent-title').textContent(),'Second worker · #1');
    assert.equal(await page.locator('#log-rows .log-title').textContent(),'Second project output');
    assert.ok((await page.locator('#agent-details').textContent()).includes(projectId(2)));
  } finally {held.release();await held.remove();}
}));

test('empty dialogs cancel without validation or writes; Task is still required', async () => fixture(async (page, data) => {
  assert.equal(await page.locator('#project-path').textContent(), '/projects/example');
  assert.equal(await page.title(), 'example · acom');
  await openLaunch(page);
  assert.match(await page.locator('#launch-project').textContent(), /\/projects\/example/);
  await page.locator('#launch-form button.primary').click();
  assert.equal(await page.locator('#launch-dialog').isVisible(), true);
  await page.locator('[data-close="launch-dialog"]:not(.dialog-close)').click();
  assert.equal(await page.locator('#launch-dialog').isVisible(), false);
  await page.locator('[data-page="threads"]').click();
  await page.locator('[data-open="thread-dialog"]').click();
  await page.locator('[data-close="thread-dialog"]:not(.dialog-close)').click();
  assert.equal(await page.locator('#thread-dialog').isVisible(), false);
  assert.deepEqual(data.requests, []);
}));

test('owner selection loads suggestions without clearing explicit IDs and rejects user or foreign-agent targets', async () => fixture(async (page, data) => {
  data.pageLimit=1; data.agents=[1,2,3].map(id=>({id,project:projectId(1),name:`Worker ${id}`,state:['closed','paused','crashed'][id-1]}));
  data.agents.push({id:4,project:projectId(2),name:'Other project agent',state:'idle'});
  data.agents.push({id:5,project:projectId(1),name:'Replaced agent',state:'replaced'});
  data.threads=[conversation([],{created_by:1})];
  await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  assert.match(await page.locator('#thread-metadata').textContent(),/Owner: #1/);
  await openThreadDetails(page); await page.locator('#change-thread-owner').click();
  await (await visibleControl(page,'#thread-owner-form [name=owner]')).fill('2');
  for (const count of [1,2,3]) {
    await page.locator('#thread-owner-dialog [data-more=agents]').click();
    await page.waitForFunction(count=>document.querySelectorAll('#thread-owner-options option').length===count,count);
  }
  assert.deepEqual(await page.locator('#thread-owner-options option').evaluateAll(nodes=>nodes.map(node=>Number(node.value))),[1,2,3]);
  assert.equal(await page.locator('#thread-owner-form [name=owner]').inputValue(),'2');
  await (await visibleControl(page,'#thread-owner-form [name=owner]')).fill('0'); await page.locator('#thread-owner-form button.primary').click();
  assert.equal(data.requests.filter(r=>r.url.endsWith('/owner')).length,0);
  await (await visibleControl(page,'#thread-owner-form [name=owner]')).fill('4'); await page.locator('#thread-owner-form button.primary').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent.includes('Choose an agent from this project'));
  assert.equal(await page.locator('#thread-owner-dialog').isVisible(),true);
  assert.equal(await page.locator('#thread-owner-form [name=owner]').inputValue(),'4');
  assert.equal(data.requests.filter(r=>r.url.endsWith('/owner')).length,1);
  assert.equal(data.threads[0].owner,undefined);
}));

test('closing pending details and opening another agent ignores old responses', async () => fixture(async (page, data) => {
  data.agents = [1, 2].map(id => ({ id, project:projectId(1), name: `Worker ${id}`, state: 'working' }));
  data.agentLogs = { 1: ['Old log'], 2: ['New log'] };
  await reloadPage(page); data.detailDelay = 1000;
  await page.locator('[data-action=details][data-id="1"]').click();await page.locator('#agent-tabs-activity').click();
  await page.locator('#agent-dialog [data-close=agent-dialog]').click();
  data.detailDelay = 0;
  await page.locator('[data-action=details][data-id="2"]').click();await page.locator('#agent-tabs-activity').click();
  await page.waitForFunction(() => document.querySelector('#agent-title').textContent === 'Worker 2 · #2');
  await page.waitForTimeout(1200);
  assert.equal(await page.locator('#agent-title').textContent(), 'Worker 2 · #2');
  assert.equal(await page.locator('#log-rows .log-title').textContent(), 'New log');
  assert.equal(await page.locator('#agent-dialog').isVisible(), true);
  await page.locator('#agent-dialog [data-close=agent-dialog]').click();
  data.detailDelay = 800;
  await page.locator('[data-action=details][data-id="1"]').click();await page.locator('#agent-tabs-activity').click();
  await page.locator('#agent-dialog [data-close=agent-dialog]').click();
  await page.waitForTimeout(1000);
  assert.equal(await page.locator('#agent-dialog').isVisible(), false);
}));

test('continuation is an explicit working-agent opt-in and its pending instruction and blocked reason are visible safely', async () => fixture(async (page, data) => {
  data.agents = [{id:1,project:projectId(1),name:'Worker',state:'working',harness:'codex',model:'gpt-6.1-sol',effort:'medium'}];
  await reloadPage(page); await page.locator('[data-action=details]').click();
  const config = page.locator('#agent-config');
  await (await visibleControl(page,config.locator('#save-agent-config'))).waitFor();
  assert.equal(await config.locator('[name=agent_continue]').isChecked(), false);
  assert.match(await config.textContent(), /alone does not start a turn/);
  await (await visibleControl(page,config.locator('[name=agent_continue]'))).check();
  await (await visibleControl(page,config.locator('[name=agent_continuation]'))).fill('   ');
  assert.equal(await config.locator('#save-agent-config').isDisabled(),true);
  assert.match(await config.locator('#agent-config-status').textContent(),/Enter a continuation instruction/);
  assert.equal(data.requests.length, 0);
  await (await visibleControl(page,config.locator('[name=agent_continuation]'))).fill(' Continue <review> & finish ');
  await page.evaluate(() => refresh());
  assert.equal(await config.locator('[name=agent_continue]').isChecked(), true);
  assert.equal(await config.locator('[name=agent_continuation]').inputValue(), ' Continue <review> & finish ');
  await (await visibleControl(page,config.locator('#save-agent-config'))).click();
  await (await visibleControl(page,'dt[data-key=continuation]')).waitFor();
  assert.deepEqual(data.requests.at(-1).body, {id:1,if_config:{model:'gpt-6.1-sol',effort:'medium'},model:'gpt-6.1-sol',effort:'medium',continuation:'Continue <review> & finish'});
  assert.equal(await config.locator('[name=agent_continue]').isChecked(), false);
  const pending = page.locator('dt[data-key=continuation] + dd');
  assert.match(await pending.textContent(), /Continue <review> & finish.*One turn after/);
  assert.equal(await pending.locator('review').count(), 0);
  data.agents[0].continuation.blocked = 'Usage <waiting>';
  await page.evaluate(() => refresh());
  assert.match(await pending.textContent(), /Waiting: Usage <waiting>/);
  await (await visibleControl(page,config.locator('[name=agent_effort]'))).selectOption('high');
  await (await visibleControl(page,config.locator('#save-agent-config'))).click();
  await page.waitForFunction(() => document.querySelector('#toast').textContent === 'Model and effort saved');
  assert.equal(Object.hasOwn(data.requests.at(-1).body, 'continuation'), false);
  assert.equal(data.agents[0].continuation.text, 'Continue <review> & finish', 'ordinary configuration does not cancel a pending request');
  await (await visibleControl(page,config.locator('[name=agent_continue]'))).check();
  await (await visibleControl(page,config.locator('[name=agent_continuation]'))).fill('Use the latest instruction');
  await (await visibleControl(page,config.locator('#save-agent-config'))).click();
  await page.waitForFunction(() => document.querySelector('dt[data-key=continuation] + dd').textContent.includes('Use the latest instruction'));
  assert.deepEqual(data.agents[0].continuation, {text:'Use the latest instruction',blocked:null}, 'explicit continuation replaces the instruction and clears its old blocking reason');
  data.agents[0].state = 'idle'; data.agents[0].continuation = null;
  await page.evaluate(() => refresh());
  assert.equal(await config.locator('[name=agent_continue]').isDisabled(), true);
  assert.equal(await page.locator('dt[data-key=continuation]').count(), 0);
}));

test('details polling preserves selected task text and defers selected log updates', async () => fixture(async (page, data) => {
  const task = `Don't replace this "task" <text> while counters change.`;
  data.agents = [{id:1,project:projectId(1),name:'Worker',state:'working',harness:'codex',model:'gpt-6.1-sol',effort:'high',task,fresh_in:1}];
  data.agentLogs[1] = Array.from({length:80}, (_,i) => `Line ${i}`);
  await reloadPage(page); await page.locator('[data-action=details]').click();
  await (await visibleControl(page,'#agent-config [name=agent_model]')).selectOption('gpt-6-luna');
  await (await visibleControl(page,'#agent-config [name=agent_effort]')).selectOption('max');
  await page.locator('#agent-tabs-overview').click();
  await page.evaluate(() => {
    const el = document.querySelector('dt[data-key=task]').nextElementSibling;
    window.selectedTaskNode = el;
    const range = document.createRange(); range.selectNodeContents(el);
    const selection = getSelection(); selection.removeAllRanges(); selection.addRange(range);
  });
  data.agents[0].fresh_in = 2; data.agents[0].status = 'Working'; data.agentLogs[1].push('New activity');
  await page.evaluate(() => refresh());
  await page.waitForFunction(() => document.querySelector('dt[data-key=fresh_in]').nextElementSibling.textContent === '2');
  assert.equal(await page.evaluate(() => document.querySelector('dt[data-key=task]').nextElementSibling === window.selectedTaskNode), true);
  assert.equal(await page.evaluate(() => getSelection().getRangeAt(0).toString()), task);
  assert.equal(await page.locator('#agent-config [name=agent_model]').inputValue(), 'gpt-6-luna');
  assert.equal(await page.locator('#agent-config [name=agent_effort]').inputValue(), 'max');
  await page.evaluate(()=>getSelection().removeAllRanges());await page.locator('#agent-tabs-activity').click();await page.waitForFunction(()=>agentLog&&!agentLoading);
  await page.locator('#agent-log').evaluate(el=>el.scrollTop=35);
  await page.evaluate(() => {
    const range = document.createRange(); range.selectNodeContents(document.querySelector('#agent-log'));
    const selection = getSelection(); selection.removeAllRanges(); selection.addRange(range);
  });
  const selectedLog = await page.evaluate(() => getSelection().toString());
  data.agentLogs[1].push('Deferred while selected'); data.agents[0].fresh_in = 3;
  await page.evaluate(() => refresh());
  assert.equal(await page.evaluate(() => getSelection().toString()), selectedLog);
  assert.equal((await page.locator('#agent-log').textContent()).includes('Deferred while selected'), false);
  await page.evaluate(() => { getSelection().removeAllRanges(); return refresh(); });
  await page.waitForFunction(() => document.querySelector('#agent-log').textContent.includes('Deferred while selected'));
  assert.equal(await page.locator('#agent-log').evaluate(el => el.scrollTop), 35);
}));

test('agent details prioritize task and attention with direct investigation destinations', async () => fixture(async (page, data) => {
  data.agents = [{id:1,project:projectId(1),name:'Review worker',state:'crashed',task:'Inspect the synthetic failure',status:'Awaiting review',problem:'Synthetic crash',failure_kind:'process_exit',launched_at:1720000000,conversation_history:'/sessions/review.jsonl'}];
  await reloadPage(page); await page.locator('[data-action=details]').click();
  await page.locator('#agent-field-problem').waitFor();
  assert.equal(await page.locator('#agent-overview-task #agent-field-task').textContent(),'Inspect the synthetic failure');
  assert.equal(await page.locator('#agent-overview-attention #agent-field-problem').textContent(),'Synthetic crash');
  assert.equal(await page.locator('#agent-overview-time #agent-field-launched_at').count(),1);
  await page.locator('#agent-jump-activity').press('Enter');
  assert.equal(await page.locator('#agent-tabs-activity').getAttribute('aria-selected'),'true');
  assert.equal(await page.locator('#agent-tabs-activity').evaluate(node=>node===document.activeElement),true);
  await page.locator('#agent-tabs-overview').click();
  await page.locator('#agent-jump-backups').press('Enter');
  assert.equal(await page.locator('#agent-tabs-configuration').getAttribute('aria-selected'),'true');
  assert.equal(await page.locator('#agent-backups').evaluate(node=>node.open),true);
  await page.locator('#agent-tabs-overview').click();
  await page.locator('#agent-jump-issues').press('Enter');
  assert.equal(await page.locator('#agent-dialog').isVisible(),false);
  assert.equal(await page.locator('#page-issues').evaluate(node=>node.classList.contains('active')),true);
  assert.equal(await page.locator('#page-issues').evaluate(node=>node===document.activeElement),true);
  assert.equal(await page.locator('#page-issues select').inputValue(),projectId(1));
  assert.equal(await page.locator('#page-issues input[aria-label="Agent ID"]').inputValue(),'1');
}));

for(const theme of ['light','dark'])for(const width of [1440,390,320])test(`agent detail overview stays usable at ${width}px in ${theme} theme`,async()=>fixture(async(page,data)=>{
  await manualPolling(page);await page.setViewportSize({width,height:900});await page.emulateMedia({colorScheme:theme});
  data.agents=[{id:1,project:projectId(1),name:'Review worker',state:'crashed',task:'Inspect the synthetic failure and summarize what changed.',status:'Awaiting review',problem:'Synthetic crash',failure_kind:'process_exit',launched_at:1720000000}];
  await reloadPage(page);await page.locator('[data-action=details]').click();await page.locator('#agent-field-problem').waitFor();
  for(const scenario of ['populated','closed','restart','empty']){
    if(scenario==='closed'||scenario==='restart'){
      Object.assign(data.agents[0],{state:scenario==='closed'?'closed':'paused',pause_reason:scenario==='restart'?'restart':null,problem:null,failure_kind:null});
      await page.evaluate(()=>refresh());
      const start=page.locator('#agent-start button');
      assert.equal(await start.isEnabled(),true);
      assert.equal(await start.evaluate(button=>{
        const bounds=button.getBoundingClientRect(),pane=button.closest('.agent-sections').getBoundingClientRect();
        return bounds.left>=pane.left && bounds.right<=pane.right && bounds.top>=pane.top && bounds.bottom<=pane.bottom;
      }),true,'the start action is visible without scrolling');
    }
    if(scenario==='empty'){
      await page.locator('#agent-dialog .dialog-close').click();
      data.agents=[{id:1,project:projectId(1),name:'New worker',state:'idle'}];
      await page.evaluate(()=>refresh());await page.locator('[data-action=details]').click();await page.locator('#agent-field-state').waitFor();
      assert.equal(await page.locator('#agent-start').isVisible(),false);
    }
    const geometry=await page.locator('#agent-dialog').evaluate(dialog=>({dialog:dialog.getBoundingClientRect().toJSON(),scroll:dialog.querySelector('.agent-sections').scrollWidth,client:dialog.querySelector('.agent-sections').clientWidth,actions:[...dialog.querySelectorAll('.agent-investigate button')].map(button=>button.getBoundingClientRect().toJSON())}));
    assert.ok(geometry.dialog.left>=0&&geometry.dialog.right<=width,`dialog fits the ${width}px viewport`);
    assert.ok(geometry.scroll<=geometry.client+1,'details do not scroll horizontally');
    assert.ok(geometry.actions.every(rect=>rect.width>=90),'investigation destinations remain usable');
    if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.locator('#agent-dialog').screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`details-${scenario}-${theme}-${width}.png`)});
  }
}));

test('slow chunked waiting details stay version-stable and calibrate their timeout from HTTP Date rather than the browser clock', async () => fixture(async (page,data) => {
  const now=Math.floor(Date.now()/1000);
  data.agents=[{id:1,project:projectId(1),name:'Oversized waiting agent '.repeat(2000),state:'working',harness:'codex',model:'gpt-6.1-sol',effort:'medium',waiting:{started_at:now,expires_at:now+30,remaining_secs:30,agents:'all',states:['idle'],status_text:true}}];
  await manualPolling(page); await page.addInitScript(()=>{const original=Date.now;Date.now=()=>original()+864000000;}); await reloadPage(page);
  assert.equal(await page.evaluate(()=>waitingClocks.has(localKey(1))),false,'the bounded list preview carries only is_waiting');
  const pending=await holdRequest(page,url=>url.pathname==='/agents/1'&&url.searchParams.get('offset')==='0','GET');
  await page.locator('[data-action=details]').click(); await pending.started;
  data.agents[0].waiting.remaining_secs=28; await page.waitForTimeout(1100);
  pending.release(); await pending.remove();
  await page.waitForFunction(()=>document.querySelector('#agent-details dd [data-wait-agent="1"]'));
  const text=await page.locator('#agent-details dd [data-wait-agent="1"]').textContent(), remaining=Number.parseInt(text,10);
  assert.ok(remaining>10&&remaining<=30,`server-calibrated timeout, got ${text}`);
  assert.equal(await page.evaluate(()=>waitingClocks.get(localKey(1)).waiting.remaining_secs),undefined,'chunkable details contain only stable absolute fields');
  assert.equal(data.detailRequests.filter(url=>new URL(url,'http://test').pathname==='/agents/1'&&!new URL(url,'http://test').searchParams.has('offset')).length,1,'there was no version-change restart');
  assert.ok(data.detailRequests.some(url=>url.startsWith('/agents/1?offset=')));
  assert.equal(data.requests.length,0);
}));

test('large loaded agent windows patch changed fields without replacing every card',async t=>fixture(async(page)=>{
  await manualPolling(page);await reloadPage(page);
  const result=await page.evaluate(()=>{
    state.agentBrowser=Array.from({length:500},(_,i)=>({id:i+1,name:`Synthetic worker ${i+1}`,state:'working',task:'Review a synthetic task',harness:'codex',model:'example-model',effort:'medium',total_tokens:1000,token_usage_state:'provisional'}));
    Object.assign(state.pages.agentBrowser,{project_total:500,total:500,counts:{all:500,active:500,attention:0,finished:0}});
    renderAgents();
    const root=document.querySelector('#agents'),nodes=[...root.querySelectorAll('[data-agent]')],observer=new MutationObserver(()=>{});
    observer.observe(root,{childList:true,subtree:true});
    const start=performance.now();state.agentBrowser[250].total_tokens=2000;renderAgents();
    const elapsed=performance.now()-start,records=observer.takeRecords();observer.disconnect();
    return {elapsed,reused:nodes.every(node=>root.querySelector(`[data-agent="${node.dataset.agent}"]`)===node),removedCards:records.flatMap(record=>[...record.removedNodes]).filter(node=>node.nodeType===1&&node.matches('[data-agent]')).length,total:root.querySelector('[data-agent="251"] .token-summary').textContent};
  });
  assert.equal(result.reused,true);assert.equal(result.removedCards,0);assert.match(result.total,/2,000/);
  t.diagnostic(`500 loaded cards, one changed counter: ${result.elapsed.toFixed(1)} ms; no card replacements (informational, not a timing assertion).`);
}));

test('concurrent collection readers all treat exhausted snapshot retries as contention rather than failures',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Retained worker',state:'idle'}];
  await manualPolling(page);await reloadPage(page);
  await page.route(/\/agents\?/,route=>route.fulfill({status:409,contentType:'application/json',body:JSON.stringify({error:'collection changed; restart paging'})}));
  const results=await page.evaluate(async()=>{
    state.revisions.agents='changed';
    return (await Promise.allSettled([loadCollection('agents'),loadCollection('agents')])).map(result=>result.status);
  });
  assert.deepEqual(results,['fulfilled','fulfilled']);
  assert.equal(await page.evaluate(()=>state.pages.agents.retrying),true);
  assert.equal(await page.locator('#connection-banner').isVisible(),false);
  assert.match(await page.locator('[data-agent="1"]').textContent(),/Retained worker/);
}));

test('keyed agent rendering cannot replay an obsolete selected empty-state or skip a later identical validation error',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Worker',state:'idle',task:'Selected task'}];
  await manualPolling(page);await reloadPage(page);await selectText(page,'[data-agent="1"] .agent-task');
  await page.locator('#agent-search').fill('state:invalid');
  await page.waitForFunction(()=>currentAgentQuery()?.error);
  await page.locator('#agent-search').fill('');
  await page.waitForFunction(()=>currentAgentQuery()?.value&&state.pages.agentBrowser?.total===1);
  await page.evaluate(()=>{getSelection().removeAllRanges();document.dispatchEvent(new Event('selectionchange'));});
  assert.equal(await page.locator('[data-agent="1"]').count(),1,'an obsolete selected-region update cannot replace current cards');
  await page.locator('#agent-search').fill('state:invalid');
  await page.waitForFunction(()=>currentAgentQuery()?.error);
  assert.match(await page.locator('#agents').textContent(),/Invalid search query/,'a repeated empty-state still replaces keyed cards');
}));

test('switching agent sections during a pending detail read loads the newly selected section',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Worker',state:'idle',task:'Review the sample.'}];data.agentLogs[1]=['Output loaded after switching sections'];
  await manualPolling(page);await reloadPage(page);
  const held=await holdRequest(page,url=>url.pathname==='/agents/1','GET');
  try{
    await page.locator('[data-action=details]').click();await held.started;
    await page.locator('#agent-tabs-activity').click();held.release();await held.remove();
    await page.waitForFunction(()=>!agentLoading&&document.querySelector('#agent-log').textContent.includes('Output loaded'));
    assert.equal(await page.locator('#agent-tabs-activity').getAttribute('aria-selected'),'true');
    assert.equal(data.requests.length,0);
  }finally{held.release();await held.remove();}
}));

test('project summary exposes exact ratios and selectable details across live updates',async()=>fixture(async(page,data)=>{
  data.pageLimit=2;
  data.locks=Array.from({length:17},(_,i)=>({id:i+1,project:projectId(1),name:'Lock '+i,holder:null}));
  data.agents=Array.from({length:20},(_,i)=>({id:i+1,project:projectId(1),state:i===0?'idle':i>=12?'paused':'done',name:'Worker'}));
  data.threads=[conversation([incoming(1),incoming(2),{...incoming(3),sender:0},{...incoming(4),outside_membership:true}]),conversation([incoming(5)],{id:2,members:[1]})];
  data.reads[1]=1;
  await manualPolling(page);await reloadPage(page);
  const active=page.locator('#workspace-stats .stat').first(), trigger=active.locator('summary'), note=active.locator('.stat-note');
  const counts=page.locator('#workspace-stats .stat-value');
  assert.deepEqual(await counts.allTextContents(),['1/20','8/20','1','0/17']);
  assert.equal(await page.locator('#locks tbody tr').count(),2);
  data.locks[0].holder=1; await page.evaluate(()=>refresh());
  assert.equal(await counts.last().textContent(),'1/17');
  await trigger.hover();await note.hover();
  assert.equal(await note.isVisible(),true);
  await selectText(page,'#workspace-stats .stat:first-child .stat-note');
  data.agents[1].state='working';await page.evaluate(()=>refresh());
  assert.equal(await active.locator('.stat-value').textContent(),'2/20');
  assert.match(await page.evaluate(()=>getSelection().toString()),/20 agents/);
  if (browserName==='chromium') {
    await page.context().grantPermissions(clipboardPermissions);
    await page.keyboard.press('Control+c');
    assert.equal(await page.evaluate(()=>navigator.clipboard.readText()),await note.textContent());
  }
  await page.evaluate(()=>getSelection().removeAllRanges());await trigger.click();
  await page.locator('#agent-search').hover();
  assert.equal(await note.isVisible(),true);
  await page.keyboard.press('Escape');assert.equal(await note.isHidden(),true);
  await page.setViewportSize({width:390,height:844});
  await trigger.focus();await page.keyboard.press('Enter');
  assert.equal(await note.isVisible(),true);
  await page.locator('#agent-search').click();assert.equal(await note.isHidden(),true);
  for(const width of [320,390,640,810,1280]){
    await page.setViewportSize({width,height:840});
    for(const metric of await page.locator('#workspace-stats .stat').all()){
      await metric.locator('summary').hover();
      const box=await metric.locator('.stat-note').boundingBox();
      assert.ok(box&&box.x>=0&&box.x+box.width<=width,`summary detail fits at ${width}px`);
    }
    if(process.env.ACOM_UI_SCREENSHOT_DIR&&[390,1280].includes(width)){
      await trigger.hover();await note.hover();
      await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`summary-${width}.png`)});
    }
  }
  await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>state.thread?.unread===0);
  await page.locator('[data-page=overview]').click();
  await page.waitForFunction(()=>document.querySelectorAll('#workspace-stats .stat-value')[2].textContent==='0');
  await page.locator('#project-select').selectOption(projectId(2));
  await page.waitForFunction(()=>state.selectedProject===projectId(2)&&!refreshPending);
  assert.deepEqual(await counts.allTextContents(),['0/0','0/0','0','0/0']);
  if(process.env.ACOM_UI_SCREENSHOT_DIR) {
    await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'summary-empty.png')});
  }
}));

test('folded agent groups keep live counts and reset across views without losing row detail choices',async()=>fixture(async(page,data)=>{
  data.agents=designAgents();
  data.agents.push({...data.agents[0],id:5,group:'Ungrouped'}, {...data.agents[1],id:6,group:null});
  await manualPolling(page);await reloadPage(page);
  const group=page.locator('[data-agent-group="Review"]'), row=page.locator('[data-agent="1"]');
  assert.equal(await page.locator('[data-agent-group]').count(),4,'a real Ungrouped group is distinct from a missing group');
  assert.equal(await row.locator('[data-part=launch]').isVisible(),false);
  await page.locator('#row-details').click();
  assert.equal(await row.locator('[data-part=launch]').isVisible(),true);
  await group.focus();await group.press('Enter');
  assert.equal(await group.getAttribute('aria-expanded'),'false');
  assert.equal(await row.count(),0);
  data.agents.push({...data.agents[1],id:7,name:'Added worker'});
  await page.evaluate(()=>refresh());
  assert.equal(await group.locator('.group-count').textContent(),'3');
  assert.equal(await group.evaluate(node=>node===document.activeElement),true);
  assert.equal(await page.locator('[data-agent="7"]').count(),0);
  await page.locator('[data-agent-filter=active]').click();
  await page.locator('[data-agent="7"]').waitFor();
  assert.equal(await group.getAttribute('aria-expanded'),'true');
  assert.equal(await row.locator('[data-part=launch]').isVisible(),true);
  assert.equal(await page.locator('#row-details').getAttribute('aria-pressed'),'true');
  await group.click();
  await page.locator('#agent-search').fill('Added');
  await page.locator('[data-agent="7"]').waitFor();
  assert.equal(await group.locator('.group-count').textContent(),'1');
}));

test('Overview keeps the directory and resource panels usable across roster sizes, themes and widths',async()=>fixture(async(page,data)=>{
  await manualPolling(page);
  const sampledAgents=[
    {id:1,project:projectId(1),name:'Release review',state:'working',status:'Checking the release notes and final checks',harness:'codex',model:'gpt-6.1-sol',effort:'high',context:32000,turns:7},
    {id:2,project:projectId(1),name:'Documentation',state:'idle',task:'Review onboarding copy for the next release',harness:'claude',model:'claude-sonnet-5-5',effort:'medium',context:12000,turns:4},
    {id:3,project:projectId(1),name:'Build checks',state:'crashed',problem:'The latest build stopped before verification completed',harness:'codex',model:'gpt-6.1-sol',effort:'high',context:19000,turns:3},
    {id:4,project:projectId(1),name:'Access review',state:'paused',pause_reason:'manual',task:'Check who can publish the release',harness:'claude',model:'claude-sonnet-5-5',effort:'medium',context:8000,turns:2},
  ];
  for(const populated of [true,false])for(const theme of ['light','dark'])for(const [label,width] of [['desktop',1440],['phone',390],['compact',320]]){
    data.agents=populated?sampledAgents:[];
    data.locks=populated?[{id:1,project:projectId(1),name:'release-review',about:'Coordinate final checks',holder:1,holder_name:'Release review',acquired_at:Date.now()/1000-120,expires_at:Date.now()/1000+480}]:[];
    data['global-locks']=populated?[{id:1,name:'shared-catalog',about:'Review shared catalog updates',holder:null,max_ttl:900}]:[];
    data.activity=populated?[{id:1,project:projectId(1),at:Date.now()/1000-120,actor:'Agent #1',what:'started final review'}]:[];
    data.usage=populated?[{provider:'codex',win:'five_hour',used_pct:42,resets_at:Date.now()/1000+3600}]:[];
    await page.setViewportSize({width,height:900});await page.emulateMedia({colorScheme:theme});await reloadPage(page);
    assert.equal(await page.locator('#overview-title').isVisible(),true);
    assert.equal(await page.locator('#agent-search').isVisible(),true);
    assert.equal(await page.locator('#page-overview').evaluate(node=>node.scrollWidth<=node.clientWidth+1),true,`${label} Overview fits its content`);
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1),true,`${label} page has no horizontal overflow`);
    const panels=await page.locator('#page-overview').evaluate(node=>['#overview-attention','.roster','.overview-support'].map(selector=>node.querySelector(selector)?.getBoundingClientRect().top));
    assert.ok(panels.every(Number.isFinite)&&panels[0]<panels[1]&&panels[1]<panels[2],`attention, directory and resources follow task order: ${panels}`);
    assert.equal(await page.locator('#overview-attention').getAttribute('data-state'),populated?'review':'clear');
    assert.equal(await page.locator('.overview-support').evaluate(node=>getComputedStyle(node).gridTemplateColumns.split(' ').length),label==='desktop'?2:1);
    if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`overview-${populated?'populated':'empty'}-${theme}-${label}.png`),fullPage:true});
  }
}));
