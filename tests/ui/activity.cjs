const {
  test, assert, fs, path, projectId, settings, fixture, reloadPage, visibleControl, openLaunch,
  openGlobalActions, openThreadDetails, openGrantScope, incoming, conversation, submitMessageSearch,
  selectText, holdRequest, manualPolling, messageIds, loadEarlierPage, loadAllActivity, seedDetailPanels,
  openAgentPanel, holdMessageReceipt
} = require('./helpers.cjs');

test('subscription cancellations use the original project without locking the same local subscription elsewhere',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'First worker',state:'idle'},{id:1,project:projectId(2),name:'Second worker',state:'idle'}];
  data.subscriptions=[1,2].map(project=>({id:1,project:projectId(project),agent:1,mode:'persistent',state:'active',created_at:100,watch:{agents:'all',states:['crashed']}}));
  await manualPolling(page);await reloadPage(page);
  await page.locator('[data-action=details]').click();await (await visibleControl(page,'#agent-subscriptions summary')).click();await page.locator('[data-cancel-subscription="1"]').waitFor();
  const held=await holdRequest(page,url=>url.pathname==='/subscriptions/1/cancel'&&url.searchParams.get('project')===projectId(1));
  try {
    await page.locator('[data-cancel-subscription="1"]').click();await held.started;
    await page.locator('#agent-dialog .dialog-close').click();await page.locator('#project-select').selectOption(projectId(2));
    await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
    await page.locator('[data-action=details]').click();await (await visibleControl(page,'#agent-subscriptions summary')).click();await page.locator('[data-cancel-subscription="1"]').waitFor();
    assert.equal(await page.locator('[data-cancel-subscription="1"]').isEnabled(),true);
    await page.locator('[data-cancel-subscription="1"]').click();await page.waitForFunction(()=>document.querySelector('[data-subscription="1"]').textContent.includes('canceled'));
    assert.deepEqual(data.subscriptions.map(item=>item.state),['active','canceled']);
    held.release();await held.remove();await page.waitForFunction(()=>cancelingSubscriptions.size===0);
    assert.equal(await page.locator('#agent-title').textContent(),'Second worker · #1');
    assert.deepEqual(data.subscriptions.map(item=>item.state),['canceled','canceled']);
    assert.deepEqual(data.wireRequests.filter(request=>request.url.endsWith('/subscriptions/1/cancel')).map(request=>request.url).sort(),[`/p/${projectId(1)}/subscriptions/1/cancel`,`/p/${projectId(2)}/subscriptions/1/cancel`]);
  } finally {held.release();await held.remove();}
}));

test('history panels load only on demand and keep project, agent and account request scopes distinct',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'History worker',state:'idle'}];
  await manualPolling(page);await reloadPage(page);
  assert.equal(data.wireRequests.filter(request=>/^\/(?:p\/[^/]+\/)?metrics(?:\?|\/)/.test(request.url)).length,0);
  const overview=page.locator('#overview-history-host');
  await page.locator('[data-page=usage]').click();await overview.getByRole('status').filter({hasText:/history records? loaded/}).waitFor();
  const projectRequest=data.wireRequests.find(request=>request.url.startsWith('/metrics/projects?'));
  assert.equal(new URL(projectRequest.url,'http://test').searchParams.get('projects'),projectId(1));
  assert.equal(new URL(projectRequest.url,'http://test').searchParams.get('scope'),'recorded_here');
  const accountLoaded=page.waitForResponse(response=>{const url=new URL(response.url());return url.pathname==='/metrics'&&url.searchParams.get('entity')==='account:claude:five_hour';});
  await overview.getByLabel('Source',{exact:true}).selectOption('account');await accountLoaded;await overview.getByRole('status').filter({hasText:/history records? loaded/}).waitFor();
  assert.ok(data.wireRequests.some(request=>request.url.startsWith('/metrics/series?')));
  assert.ok(data.wireRequests.some(request=>request.url.startsWith('/metrics?')&&new URL(request.url,'http://test').searchParams.get('entity')==='account:claude:five_hour'));
  await page.locator('[data-page=overview]').click();await page.locator('[data-action=details]').click();const agent=page.locator('#agent-history-host');
  await page.locator('#agent-tabs-usage').click();await agent.getByRole('status').filter({hasText:/history records? loaded/}).waitFor();
  assert.ok(data.wireRequests.some(request=>request.url.startsWith(`/p/${projectId(1)}/metrics?`)&&new URL(request.url,'http://test').searchParams.get('entity')==='agent:1'));
  assert.equal(data.wireRequests.some(request=>request.url.startsWith(`/p/${projectId(1)}/metrics/projects`)),false,'global project aggregation is not implicitly retargeted');
  assert.equal(data.requests.length,0,'reading charts does not modify saved data');
}));

test('ownership history and names are escaped and selected ownership details survive polling', async () => fixture(async (page, data) => {
  data.agents=[{id:1,project:projectId(1),name:'<img src=x onerror="window.ownerUnsafe=true">',state:'idle'}];
  data.threads=[conversation([],{owner:1,events:[{id:1,at:1,kind:'thread.owner-changed',agent:1,actor:'<script>bad()</script>',summary:'Owner changed: user → agent 1 · <script>bad()</script> · <b>new owner</b>',details:{from:0,to:1,reason:'<b>new owner</b>'}}]})];
  await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  assert.match(await page.locator('#thread-metadata').textContent(),/Owner: #1 <img/);
  assert.equal(await page.locator('.thread-header img').count(),0);
  await openThreadDetails(page); await page.locator('#thread-history summary').click();
  assert.match(await page.locator('#thread-events').textContent(),/Owner changed: user → agent 1.*<script>bad\(\)<\/script>.*<b>new owner<\/b>/);
  assert.equal(await page.locator('#thread-events script, #thread-events b').count(),0);
  const selected=await selectText(page,'#thread-metadata');
  data.threads[0].owner=2; await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  await page.evaluate(()=>getSelection().removeAllRanges());
  await page.waitForFunction(()=>document.querySelector('#thread-metadata').textContent.includes('Owner: #2'));
  assert.equal(await page.evaluate(()=>window.ownerUnsafe),undefined);
}));

test('opening a search result loads exact surrounding history without gaps, duplicates or false read-through',async()=>fixture(async(page,data)=>{
  data.pageLimit=5;data.threads=[conversation(Array.from({length:25},(_,index)=>incoming(index+1)))];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('#open-message-search').click();
  await submitMessageSearch(page,{query:'13',mode:'id'});await page.locator('[data-message-result="13"]').click();
  await page.locator('#messages [data-message="13"].message-target').waitFor();
  const ids=()=>page.locator('#messages [data-message]').evaluateAll(nodes=>nodes.map(node=>Number(node.dataset.message)));
  assert.deepEqual(await ids(),[11,12,13,14,15]);assert.equal(data.reads[1],undefined);
  await page.evaluate(()=>refreshThread());
  assert.equal(await page.evaluate(()=>state.thread.total),25,'refreshing a historical window preserves its message count');
  await loadEarlierPage(page);await page.locator('#messages [data-message="6"]').waitFor();
  assert.deepEqual(await ids(),Array.from({length:10},(_,index)=>index+6));
  await page.locator('#thread-newer').click();await page.locator('#messages [data-message="20"]').waitFor();
  assert.deepEqual(await ids(),Array.from({length:15},(_,index)=>index+6));
  await page.locator('#thread-newer').click();await page.locator('#messages [data-message="25"]').waitFor();
  assert.deepEqual(await ids(),Array.from({length:20},(_,index)=>index+6));
  assert.equal(data.reads[1],undefined,'reaching latest still does not acknowledge omitted unread history');
  data.threads[0].messages.push(incoming(26,'New live arrival'));await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#messages [data-message="26"]').count(),0,'polling does not graft a live gap onto a historical window');
  assert.equal(data.requests.filter(request=>request.url.endsWith('/read')).length,0);
  await page.locator('#thread-live').click();await page.locator('#messages [data-message="26"]').waitFor();
  await page.waitForFunction(()=>state.thread?.last_read===26);
  assert.deepEqual(await ids(),Array.from({length:26},(_,index)=>index+1));
  assert.equal(data.reads[1],26);
}));

test('polling preserves project-path selection and unchanged overview nodes while unrelated activity stays live', async () => fixture(async (page, data) => {
  data.projects[0].path = '/projects/example with "quotes" & spaces';
  data.agents = [{id:1,project:projectId(1),name:'Worker',state:'working',task:'Review "quotes" & escapes',status:'Starting'}];
  data.locks = [{name:'src/<file>',about:'Edit "quotes"',holder:1,holder_name:'Worker',acquired_at:1}];
  data.activity = [{at:1,actor:'user',what:'Initial activity'}];
  await reloadPage(page);
  const selected = await selectText(page, '#project-path');
  await page.evaluate(() => {
    window.overviewNodes = ['#project-path','#agents .agent','#locks tbody tr','#activity .event','#usage .meter'].map(selector=>document.querySelector(selector));
  });
  await page.waitForTimeout(2200); // A normal poll must not disturb text being copied.
  assert.equal(await page.evaluate(() => getSelection().toString()), selected);
  assert.equal(await page.evaluate(() => window.overviewNodes.every(node=>node.isConnected)), true);
  data.projects[0].path = '/projects/new path';
  data.agents[0].status = 'Still live';
  data.activity.push({at:2,actor:'agent 1',what:'Independent activity'});
  await page.evaluate(() => refresh());
  assert.equal(await page.evaluate(() => getSelection().toString()), selected);
  assert.equal(await page.evaluate(() => document.querySelector('#project-path') === window.selectedNode), true);
  assert.match(await page.locator('#agents').textContent(), /Still live/);
  assert.match(await page.locator('#activity').textContent(), /Independent activity/);
  await page.evaluate(() => getSelection().removeAllRanges());
  await page.waitForFunction(() => document.querySelector('#project-path').textContent === '/projects/new path');
  await selectText(page, '#project-path');
  data.projects[0].path = '/projects/transient'; await page.evaluate(() => refresh());
  data.projects[0].path = '/projects/new path'; await page.evaluate(() => refresh());
  await page.evaluate(() => getSelection().removeAllRanges());
  await page.waitForTimeout(50);
  assert.equal(await page.locator('#project-path').textContent(), '/projects/new path', 'reverted updates must cancel stale deferred values');
  await selectText(page, '#project-path');
  data.projects[0].path = '/projects/queued old project'; await page.evaluate(() => refresh());
  await page.locator('#project-select').selectOption(projectId(2));
  await page.waitForFunction(() => document.querySelector('#project-path').textContent === '/projects/other');
  assert.equal(await page.locator('#project-select').inputValue(), projectId(2), 'explicit navigation does not retain stale selected-project content');
}));

test('agent details expose native history and the activity command; closed behavior is explained', async () => fixture(async (page, data) => {
  data.agents = [{id:1,project:projectId(1),name:'Worker',state:'closed',harness:'claude',conversation_history:'/home/example/.claude/projects/-work/session.jsonl',activity_command:'acom log 1'}];
  await reloadPage(page); await page.locator('[data-action=details]').click();
  await page.waitForFunction(() => document.querySelector('#agent-details').textContent.includes('conversation history'));
  assert.match(await page.locator('#agent-details').textContent(), /\/home\/example\/\.claude\/projects\/-work\/session.jsonl/);
  await page.locator('#agent-tabs-configuration').click();
  const command=`acom log 1 --server '${new URL(page.url()).origin}' --project '${projectId(1)}'`;
  assert.equal(await selectText(page,'#agent-field-activity_command'),command);
  await page.evaluate(()=>{navigator.clipboard.writeText=async value=>{window.copiedCommand=value;};});
  await page.getByRole('button',{name:'Copy activity command'}).click();
  assert.equal(await page.evaluate(()=>window.copiedCommand),command);
  await page.locator('#agent-dialog [data-close=agent-dialog]').click();
  await page.locator('[data-page=settings]').click();
  assert.match(await page.locator('[name=done_closes]').locator('..').locator('..').textContent(), /require explicit Reopen/);
}));

test('a large disconnected activity burst fetches only the retained latest window and keeps older history reachable', async () => fixture(async (page,data) => {
  data.pageLimit=2; data.activity=[{id:1,at:1,actor:'acom',what:'Initial event'}];
  await manualPolling(page); await reloadPage(page);
  data.activity.push(...Array.from({length:1000},(_,i)=>({id:i+2,at:i+2,actor:'acom',what:`Event ${i+2}`})));
  const start=data.getRequests.length; await page.evaluate(()=>refresh());
  const requests=data.getRequests.slice(start).filter(url=>url.startsWith('/activity?'));
  assert.ok(requests.length<=26,`bounded latest-window requests, got ${requests.length}`);
  assert.deepEqual(await page.evaluate(()=>state.activity.map(e=>e.id)),Array.from({length:50},(_,i)=>1001-i));
  assert.equal(await page.locator('[data-more=activity]').isVisible(),true);
  await page.locator('[data-more=activity]').click(); await page.waitForFunction(()=>!state.pages.activity.pending);
  assert.deepEqual(await page.evaluate(()=>state.activity.slice(-2).map(e=>e.id)),[951,950]);
}));

test('following live activity bounds the rendered window and pages back to discarded rows', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Worker',state:'working'}];
  data.agentLogs[1]=['First entry'];
  await manualPolling(page);await reloadPage(page);
  await page.locator('[data-action=details]').click();await page.locator('#agent-tabs-activity').click();
  const titles=page.locator('#log-rows .log-title');
  await titles.first().waitFor();
  data.agentLogs[1].push(...Array.from({length:400},(_,i)=>`Activity ${i+2}`));
  for(let i=0;i<4;i++)await page.evaluate(()=>refresh());
  assert.equal(await titles.last().textContent(),'Activity 401');
  assert.ok(await titles.count()<=300);
  await loadAllActivity(page);
  assert.deepEqual(await titles.allTextContents(),data.agentLogs[1]);
}));

test('truncated mutation results expose lossless receipts and receipt failures remain completed actions', async () => fixture(async (page,data) => {
  const warnings=Array.from({length:100},(_,i)=>`Warning ${i}: ${'Detailed reason '.repeat(30)}`);
  data.launchResult={id:1,result_truncated:true,counts:{warnings:100},warnings:warnings.slice(0,1),receipt_path:`/p/${projectId(1)}/receipts/7`};
  data.receipts={7:{id:7,details:{response:{id:1,warnings}}}};
  await manualPolling(page); await reloadPage(page); await openLaunch(page); await (await visibleControl(page,'#launch-form [name=task]')).fill('Launch once');
  await page.locator('#launch-form button.primary').click(); await page.waitForFunction(()=>!document.querySelector('#launch-dialog').open);
  assert.match(await page.locator('#result-notice').textContent(),/Action completed.*warnings: 100/);
  await page.locator('#result-notice [data-record-path]').click();
  await page.waitForFunction(()=>document.querySelector('#record-content').textContent.includes('Warning 99:'));
  const receipt=JSON.parse(await page.locator('#record-content').textContent());
  assert.deepEqual(receipt.details.response.warnings,warnings);
  await page.locator('#record-dialog .dialog-actions button').click();
  data.launchResult={id:2,result_truncated:true,counts:{warnings:100},receipt_error:'Action completed, receipt storage unavailable'};
  await openLaunch(page); await (await visibleControl(page,'#launch-form [name=task]')).fill('Another explicit launch');
  await page.locator('#launch-form button.primary').click(); await page.waitForFunction(()=>!document.querySelector('#launch-dialog').open);
  assert.match(await page.locator('#result-notice').textContent(),/Action completed.*Inspect current state before retrying/);
  assert.equal(data.requests.filter(r=>r.url==='/agents').length,2,'no automatic mutation retry');
  assert.ok(data.wireRequests.some(request=>request.url.startsWith(`/p/${projectId(1)}/receipts/7`)),'scoped receipts follow their exact supplied path');
}));

test('completed-action receipts retain their exact original scope and reject nonlocal or malformed paths',async()=>fixture(async(page,data)=>{
  await manualPolling(page);await reloadPage(page);
  const path=`/p/${projectId(1)}/receipts/7`;
  data.receipts={7:{details:{response:{note:'Original project result'}}}};
  data.launchResult={id:1,result_truncated:true,counts:{warnings:1},receipt_path:path};
  const held=await holdRequest(page,url=>url.pathname==='/agents'&&url.searchParams.get('project')===projectId(1));
  try {
    await page.evaluate(()=>{window.pendingReceipt=api('/agents',{method:'POST',body:JSON.stringify({task:'Synthetic action'})});});
    await held.started;
    await page.locator('#project-select').selectOption(projectId(2));await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
    held.release();await held.remove();await page.evaluate(()=>window.pendingReceipt);
    assert.equal(await page.locator('#result-notice [data-record-path]').getAttribute('data-record-path'),path);
    await page.locator('#result-notice [data-record-path]').click();await page.locator('#record-content').filter({hasText:'Original project result'}).waitFor();
    await page.locator('#record-dialog .dialog-close').click();
    assert.ok(data.wireRequests.some(request=>request.url.startsWith(path)));
    assert.equal(data.wireRequests.some(request=>request.url.startsWith(`/p/${projectId(2)}/receipts/7`)),false);
  } finally {held.release();await held.remove();}
  for(const receipt_path of ['https://example.invalid/receipts/7','//example.invalid/receipts/7','/receipts/7','/receipts/7?redirect=1','/p/invalid/not-receipts/7',null]) {
    const handler=route=>route.fulfill({status:200,contentType:'application/json',body:JSON.stringify({result_truncated:true,counts:{warnings:1},receipt_event:7,receipt_path})});
    await page.route('**/usage/check',handler);
    await page.evaluate(()=>api('/usage/check',{method:'POST',body:'{}'}));
    assert.equal(await page.locator('#result-notice [data-record-path]').count(),0);
    assert.match(await page.locator('#result-notice').textContent(),/Action completed.*Inspect current state before retrying/);
    await page.unroute('**/usage/check',handler);
  }
}));

test('a malformed mutation receipt does not claim success or automatically repeat a potentially completed action', async () => fixture(async (page,data) => {
  await manualPolling(page); await reloadPage(page); await openLaunch(page); await (await visibleControl(page,'#launch-form [name=task]')).fill('Explicit launch');
  await page.route('**/agents',async route=>{
    if(route.request().method()!=='POST')return route.continue();
    await route.fetch();
    await route.fulfill({status:200,contentType:'application/json',body:'{'});
  });
  await page.locator('#launch-form button.primary').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent.includes('Inspect current state before retrying'));
  assert.equal(await page.locator('#launch-dialog').evaluate(dialog=>dialog.open),true);
  assert.equal(await page.locator('#launch-form [name=task]').inputValue(),'Explicit launch');
  assert.match(await page.locator('#toast').textContent(),/Invalid server response.*may have completed/);
  assert.equal(await page.locator('#result-notice').isHidden(),true);
  assert.equal(data.requests.filter(r=>r.url==='/agents').length,1);
}));

test('every bulk action reports project-qualified nested issues and top-level project failures truthfully',async()=>fixture(async(page,data)=>{
  await manualPolling(page);await reloadPage(page);
  for(const [button,resultKey,initial]of [['pause-all','pauseAllResult','idle'],['resume-all','resumeAllResult','paused'],['resume-restart','resumeRestartResult','paused']]) {
    data.agents=[{id:1,project:projectId(1),name:'Worker',state:initial,pause_reason:'restart'}];
    data[resultKey]={results:[{project:projectId(1),ids:[1],warnings:['Waiting for a slot'],errors:['One agent could not start']}],errors:[{project:projectId(2),status:503,error:'Project unavailable'}],counts:{ids:1,warnings:1,errors:2}};
    await page.evaluate(()=>refresh());await openGlobalActions(page);const before=data.requests.length;
    await page.locator(`#${button}`).click();await page.waitForFunction(()=>!bulkAction&&refreshPending===0);
    const text=await page.locator('#toast').textContent();
    assert.match(text,/1 .*agents across all projects\. 2 errors\./);
    assert.ok(text.includes(`Project “example” (#${projectId(1)}): Waiting for a slot`));
    assert.ok(text.includes(`Project “example” (#${projectId(1)}): One agent could not start`));
    assert.ok(text.includes(`Project “other” (#${projectId(2)}): Project unavailable`));
    assert.doesNotMatch(text,/\[object Object\]/);assert.equal(await page.locator('#toast').evaluate(node=>node.classList.contains('error')),true);
    await page.evaluate(()=>refresh());assert.equal(data.requests.length,before+1,'partial outcomes are not retried');
  }
}));

test('activity expands the displayed revision and refreshes changed details when reopened',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Worker',state:'working'}];
  const entry={id:7,revision:7,kind:'tool',phase:'progress',at:1720000000,updated_at:1720000010,title:'Started',detail:'Original detail',has_detail:true};
  data.agentLogs[1]=[entry];await manualPolling(page);await reloadPage(page);
  await page.locator('[data-action=details]').click();await page.locator('#agent-tabs-activity').click();
  const row=page.locator('[data-activity-id="7"]');
  await row.getByText('Started',{exact:true}).waitFor();
  Object.assign(entry,{revision:8,title:'Processing',detail:'Updated detail'});
  const response=page.waitForResponse(r=>new URL(r.url()).pathname.endsWith('/agents/1/log/7'));
  await row.getByRole('button',{name:'Show details'}).click();
  assert.equal((await response).status(),409,'the initial fetch is pinned to the row that was displayed');
  await row.getByText('Processing',{exact:true}).waitFor();
  assert.equal(await row.locator('.log-text').textContent(),'');
  await row.getByRole('button',{name:'Update details'}).click();
  await row.locator('.log-text').filter({hasText:'Updated detail'}).waitFor();
  await row.getByRole('button',{name:'Hide details'}).click();
  Object.assign(entry,{revision:9,title:'Completed',phase:'completed',detail:'Final detail'});
  await page.evaluate(()=>refresh());await row.getByText('Completed',{exact:true}).waitFor();
  await row.getByRole('button',{name:'Show details'}).click();
  await row.locator('.log-text').filter({hasText:'Final detail'}).waitFor();
  assert.equal(await row.getByRole('button',{name:'Update details'}).count(),0);
}));

test('structured activity renders local time and preserves selection, revisioned details and full multiline content', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Logged',state:'idle'}];
  const full='☃ tool result <img onerror=unsafe()>\n'.repeat(20);
  data.agentLogs[1]=[{id:1,revision:1,kind:'tool',phase:'progress',at:1720000000,updated_at:1720000010,title:'Reading output',has_detail:true,detail:full}];
  data.detailBytes=180;
  await manualPolling(page); await reloadPage(page); await page.locator('[data-action=details]').click();await page.locator('#agent-tabs-activity').click();
  const row=page.locator('[data-activity-id="1"]');
  await row.waitFor();
  assert.equal(await row.locator('time').textContent(),await page.evaluate(()=>new Date(1720000010000).toLocaleString()));
  assert.equal(data.getRequests.some(url=>url.includes('/log/1?')),false);
  await row.getByRole('button',{name:'Show details'}).click();
  while(true){
    await page.waitForFunction(()=>!agentLog.details.get(1)?.loading);
    const more=row.getByRole('button',{name:'Load more details'});
    if(!await more.count())break;
    await more.click();
  }
  assert.equal(await row.locator('.log-text').textContent(),full);
  assert.equal(await row.locator('img').count(),0);
  const selected=await selectText(page,'#log-rows .log-title');
  data.agentLogs[1][0]={...data.agentLogs[1][0],title:'Completed',phase:'completed',revision:2,updated_at:1720000020};
  await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  assert.equal(await row.locator('.log-title').textContent(),'Reading output');
  await page.evaluate(()=>getSelection().removeAllRanges());
  await row.locator('.log-title').filter({hasText:'Completed'}).waitFor();
  assert.equal(await page.locator('[data-activity-id]').count(),1);
  assert.equal(await row.locator('.log-text').textContent(),full);
  await row.getByRole('button',{name:'Update details'}).click();
  await row.getByRole('button',{name:'Load more details'}).waitFor();
}));

test('Details subscriptions replace changed records and isolate identical local IDs across projects after reopening',async()=>fixture(async(page,data)=>{
  seedDetailPanels(data);data.agents.push({id:1,project:projectId(2),name:'Other coordinator',state:'idle'});
  data.subscriptions=data.subscriptions.map(item=>({...item,project:projectId(1)}));
  data.subscriptions.push({id:1,project:projectId(2),agent:1,mode:'persistent',state:'active',created_at:101,watch:{agents:[9],states:['done']}});
  await manualPolling(page);await reloadPage(page);await openAgentPanel(page,'subscriptions');
  await page.locator('#agent-dialog .dialog-close').click();
  data.subscriptions[0].watch={agents:[7],states:['done']};await openAgentPanel(page,'subscriptions');
  assert.match(await page.locator('[data-subscription="1"]').textContent(),/agents #7 · states: done/);
  await page.locator('#agent-dialog .dialog-close').click();
  await page.locator('#project-select').selectOption(projectId(2));await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
  await openAgentPanel(page,'subscriptions');assert.equal(await page.locator('[data-subscription]').count(),1);
  assert.match(await page.locator('[data-subscription="1"]').textContent(),/agents #9 · states: done/);
  await page.locator('#agent-dialog .dialog-close').click();await openAgentPanel(page,'subscriptions');
  assert.equal(await page.locator('[data-subscription]').count(),1);assert.match(await page.locator('[data-subscription="1"]').textContent(),/agents #9/);
  assert.equal(data.requests.length,0);
}));

test('Details reopening ignores subscription responses from the previous opening',async()=>fixture(async(page,data)=>{
  seedDetailPanels(data);data.pageLimit=2;
  await manualPolling(page);await reloadPage(page);await openAgentPanel(page,'subscriptions');
  let release,entered;
  const gate=new Promise(resolve=>release=resolve),started=new Promise(resolve=>entered=resolve);
  const matcher=url=>url.pathname.endsWith('/subscriptions');
  const handler=async route=>{const response=await route.fetch();entered();await gate;await route.fulfill({response}).catch(()=>{});};
  await page.route(matcher,handler,{times:1});
  try {
    assert.ok(await page.locator('#subscriptions-more').isVisible());
    await page.evaluate(()=>{window.staleSubscriptions=loadAgentSubscriptions(selectedAgent,agentRequest,true);});await started;
    await page.locator('#agent-dialog .dialog-close').click();
    data.subscriptions=[{id:4,agent:1,mode:'persistent',state:'active',created_at:104,watch:{agents:[8],states:['done']}}];
    await openAgentPanel(page,'subscriptions');
    release();await page.evaluate(()=>window.staleSubscriptions);
    assert.deepEqual(await page.locator('[data-subscription]').evaluateAll(nodes=>nodes.map(node=>Number(node.dataset.subscription))),[4]);
    assert.match(await page.locator('[data-subscription="4"]').textContent(),/agents #8 · states: done/);
    assert.equal(data.requests.length,0);
  } finally {release();await page.unroute(matcher,handler);}
}));

test('keyboard record switching clears selected content from the previous receipt',async()=>fixture(async(page,data)=>{
  data.receipts={1:{id:1,details:{response:{note:'First receipt'}}},2:{id:2,details:{response:{note:'Second receipt'}}}};
  await manualPolling(page);await reloadPage(page);
  await page.evaluate(project=>{
    const notice=document.querySelector('#result-notice');notice.hidden=false;
    for(const id of [1,2]) {const button=document.createElement('button');button.id=`receipt-${id}`;button.dataset.recordPath=`/p/${project}/receipts/${id}`;button.textContent=`Receipt ${id}`;notice.append(button);}
  },projectId(1));
  await page.locator('#receipt-1').click();await page.locator('#record-content').filter({hasText:'First receipt'}).waitFor();
  await selectText(page,'#record-content');await page.keyboard.press('Escape');
  await page.locator('#receipt-2').focus();await page.keyboard.press('Enter');
  await page.waitForFunction(()=>{const root=document.querySelector('#record-content');return (deferredContent.get(root)?.value||root.textContent).includes('Second receipt');});
  assert.equal(JSON.parse(await page.locator('#record-content').textContent()).id,2);
  await page.evaluate(()=>getSelection().removeAllRanges());await page.evaluate(()=>new Promise(requestAnimationFrame));
  assert.equal(JSON.parse(await page.locator('#record-content').textContent()).details.response.note,'Second receipt');
  assert.equal(data.requests.length,0);
}));

test('lifecycle history is on-demand, bounded, deduplicated and keeps state timestamps and selected text', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Lifecycle',state:'idle'}];
  const change=id=>({id,agent:1,at:100+id,kind:'agent.state',details:{from:'working',to:'paused'}});
  data.history=Array.from({length:35},(_,i)=>change(i+1));
  await manualPolling(page); await reloadPage(page); await page.locator('[data-action=details]').click();await page.locator('#agent-tabs-activity').click(); await page.locator('#agent-log').waitFor();
  assert.equal(data.getRequests.filter(url=>url.startsWith('/history?')).length,0);
  await (await visibleControl(page,'#agent-lifecycle summary')).click();
  await page.waitForFunction(()=>agentLifecycle?.events.length===30&&!lifecycleLoading);
  assert.match(await page.locator('#agent-lifecycle-items').textContent(),/#35 · working → paused/);
  assert.equal(await page.locator('#agent-lifecycle-items time').first().textContent(),await page.evaluate(()=>new Date(135000).toLocaleString()));
  await (await visibleControl(page,'#lifecycle-older')).click(); await page.waitForFunction(()=>agentLifecycle?.events.length===35&&!lifecycleLoading);
  assert.equal(await page.locator('#lifecycle-older').isHidden(),true);
  const selected=await selectText(page,'#agent-lifecycle-items .event > div');
  data.history.push(change(36)); await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  await page.evaluate(()=>getSelection().removeAllRanges());
  await page.waitForFunction(()=>document.querySelector('#agent-lifecycle-items').textContent.includes('#36 ·'));
  assert.equal(await page.locator('#agent-lifecycle-items .event').count(),35);
  assert.equal(new Set(await page.evaluate(()=>agentLifecycle.events.map(event=>event.id))).size,35);
  await (await visibleControl(page,'#lifecycle-older')).click(); await page.waitForFunction(()=>agentLifecycle?.events.length===36&&!lifecycleLoading);
  assert.deepEqual(await page.evaluate(()=>agentLifecycle.events.map(event=>event.id)),Array.from({length:36},(_,i)=>36-i));
  assert.ok(data.getRequests.filter(url=>url.startsWith('/history?')).every(url=>{const q=new URL(url,'http://test').searchParams;return q.get('agent')==='1'&&q.get('kind')==='agent.state'&&q.get('limit')==='30'&&q.get('max_bytes')==='16000';}));
}));

test('lifecycle history restarts a large burst without gaps, recovers from failure and ignores a closed agent pane', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Lifecycle',state:'idle'}];
  const change=id=>({id,agent:1,at:id,kind:'agent.state',details:{from:'idle',to:'working'}});
  data.history=[];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-action=details]').click();await page.locator('#agent-tabs-activity').click(); await page.locator('#agent-log').waitFor();
  await (await visibleControl(page,'#agent-lifecycle summary')).click(); await page.waitForFunction(()=>agentLifecycle&&!lifecycleLoading);
  data.history=Array.from({length:40},(_,i)=>change(i+1)); await page.evaluate(()=>refresh());
  assert.deepEqual(await page.evaluate(()=>agentLifecycle.events.map(event=>event.id)),Array.from({length:30},(_,i)=>40-i));
  data.history.push(...Array.from({length:40},(_,i)=>change(i+41))); await page.evaluate(()=>refresh());
  assert.deepEqual(await page.evaluate(()=>agentLifecycle.events.map(event=>event.id)),Array.from({length:30},(_,i)=>80-i));
  data.historyFailure=true; await page.evaluate(()=>refresh());
  assert.match(await page.locator('#agent-lifecycle-error').textContent(),/History offline/);
  assert.equal(await page.locator('#agent-lifecycle-items .event').count(),30);
  data.historyFailure=false; await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#agent-lifecycle-error').isHidden(),true);
  const pending=await holdRequest(page,url=>url.pathname==='/history'&&url.searchParams.has('before'),'GET');
  await (await visibleControl(page,'#lifecycle-older')).click(); await pending.started;
  await page.locator('#agent-dialog .dialog-close').click(); pending.release(); await pending.remove(); await page.waitForTimeout(100);
  assert.equal(await page.locator('#agent-dialog').isVisible(),false);
  assert.equal(await page.locator('#agent-lifecycle-items .event').count(),30,'a late page cannot update a closed pane');
}));

test('event subscriptions are on-demand, bounded and show deferred-wait IDs, conditions and completion reasons', async () => fixture(async (page,data) => {
  data.pageLimit=2; data.agents=[{id:1,project:projectId(1),name:'Coordinator',state:'idle'}];
  data.subscriptionPending={1:2};
  data.subscriptions=[
    {id:1,agent:1,mode:'persistent',state:'active',created_at:100,watch:{agents:[2,3],states:['crashed','done'],status_text:true}},
    {id:2,agent:1,mode:'once',state:'active',created_at:101,deadline:200,watch:{}},
    {id:3,agent:1,mode:'once',state:'resolved',created_at:102,deadline:201,completed_at:120,completion:{kind:'message',summary:'a private notification'},watch:{}},
    {id:4,agent:1,mode:'persistent',state:'active',created_at:103,watch:{usage:{provider:'claude',window:'five_hour <test>',condition:'above',percent:80}}},
  ];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-action=details]').click();
  await page.waitForFunction(()=>document.querySelector('#agent-subscription-count').textContent.includes('3 active'));
  assert.match(await page.locator('#agent-subscription-count').textContent(),/3 active · 2 pending events/);
  assert.equal(data.getRequests.filter(url=>url.startsWith('/subscriptions')).length,0);
  await (await visibleControl(page,'#agent-subscriptions summary')).click(); await page.waitForFunction(()=>agentSubscriptions?.items.length===2&&!subscriptionsLoading);
  assert.match(await page.locator('#agent-subscription-items').textContent(),/Subscription #4.*claude \/ five_hour <test>: above 80%.*Deferred wait #3.*Resolved early by a private notification; timeout canceled/s);
  assert.equal(await page.locator('#agent-subscription-items test').count(),0);
  await (await visibleControl(page,'#subscriptions-more')).click(); await page.waitForFunction(()=>agentSubscriptions?.items.length===4&&!subscriptionsLoading);
  assert.match(await page.locator('[data-subscription="1"]').textContent(),/agents #2, #3 · states: crashed, done · status text/);
  assert.match(await page.locator('[data-subscription="2"]').textContent(),/Deferred wait #2.*Own notifications.*Deadline:/s);
  assert.equal(await page.locator('[data-subscription="2"] time').textContent(),await page.evaluate(()=>new Date(101000).toLocaleString()));
  assert.equal(await page.locator('[data-subscription="3"] [data-cancel-subscription]').count(),0);
  assert.equal(await page.locator('#subscriptions-more').isHidden(),true);
  data.subscriptions[3].watch.usage={provider:'claude',window:'five_hour',condition:'reset-due'}; await page.evaluate(()=>refresh());
  assert.match(await page.locator('[data-subscription="4"]').textContent(),/estimated reset due \(unconfirmed\)/);
  data.subscriptions[3].watch.usage={provider:'claude',window:'five_hour',condition:'below',percent:80}; await page.evaluate(()=>refresh());
  assert.match(await page.locator('[data-subscription="4"]').textContent(),/below 80%/);
  assert.ok(data.getRequests.filter(url=>url.startsWith('/subscriptions?')).every(url=>{const q=new URL(url,'http://test').searchParams;return q.get('agent')==='1'&&q.get('limit')==='30'&&q.get('max_bytes')==='16000';}));
  assert.equal(data.requests.length,0);
}));

test('canceling subscriptions prevents duplicate requests, updates counts and preserves lifecycle and failed actions', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Coordinator',state:'idle'}];
  data.subscriptions=[{id:1,agent:1,mode:'once',state:'active',created_at:100,deadline:200,watch:{}}];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-action=details]').click();
  await (await visibleControl(page,'#agent-subscriptions summary')).click(); await page.locator('[data-cancel-subscription="1"]').waitFor();
  await page.locator('[data-cancel-subscription="1"]').focus();
  data.subscriptions[0].watch={agents:[2],states:['crashed']}; await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>document.activeElement.dataset.cancelSubscription),'1','polling preserves keyboard focus on a subscription action');
  data.cancelSubscriptionDelay=300;
  await page.locator('[data-cancel-subscription="1"]').click();
  await page.locator('[data-cancel-subscription="1"]').dispatchEvent('click');
  await page.waitForFunction(()=>document.querySelector('[data-subscription="1"]').textContent.includes('canceled'));
  await page.waitForFunction(()=>document.querySelector('#agent-subscription-count').textContent.includes('0 active')&&!agentLoading);
  assert.equal(data.requests.length,1); assert.deepEqual(data.requests[0],{url:'/subscriptions/1/cancel',method:'POST',body:{agent:0}});
  assert.match(await page.locator('#agent-subscription-count').textContent(),/0 active/);
  assert.equal(data.agents[0].state,'idle');
  assert.equal(await page.locator('[data-cancel-subscription="1"]').count(),0);
  data.subscriptions.push({id:2,agent:1,mode:'persistent',state:'active',created_at:101,watch:{agents:'all',states:['crashed']}});
  await page.evaluate(()=>refresh());
  data.cancelSubscriptionError='Cancel <failed>';
  await page.locator('[data-cancel-subscription="2"]').click();
  await page.waitForFunction(()=>!document.querySelector('[data-cancel-subscription="2"]').disabled);
  assert.equal(await page.locator('#toast').textContent(),'Cancel <failed>');
  assert.equal(data.subscriptions[1].state,'active'); assert.equal(data.agents[0].state,'idle');
  assert.equal(data.requests.filter(request=>!request.url.startsWith('/subscriptions/')).length,0);
}));

test('subscription paging restarts changed snapshots without gaps and polling preserves selected conditions', async () => fixture(async (page,data) => {
  data.pageLimit=2; data.agents=[{id:1,project:projectId(1),name:'Coordinator',state:'idle'}];
  const row=id=>({id,agent:1,mode:'persistent',state:'active',created_at:id,watch:{agents:[id+10],states:['done']}});
  data.subscriptions=Array.from({length:5},(_,i)=>row(i+1));
  await manualPolling(page); await reloadPage(page); await page.locator('[data-action=details]').click();
  await (await visibleControl(page,'#agent-subscriptions summary')).click(); await page.waitForFunction(()=>agentSubscriptions?.items.length===2&&!subscriptionsLoading);
  data.subscriptions.push(row(6),row(7)); data.subscriptions[3].state='resolved';
  await (await visibleControl(page,'#subscriptions-more')).click(); await page.waitForFunction(()=>agentSubscriptions?.items.length===7&&!subscriptionsLoading);
  assert.deepEqual(await page.locator('[data-subscription]').evaluateAll(nodes=>nodes.map(node=>Number(node.dataset.subscription))),[7,6,5,4,3,2,1]);
  assert.equal(new Set(await page.evaluate(()=>agentSubscriptions.items.map(item=>item.id))).size,7);
  const selected=await selectText(page,'[data-subscription="7"] > div');
  data.subscriptions[6].state='canceled'; await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  await page.evaluate(()=>getSelection().removeAllRanges());
  await page.waitForFunction(()=>document.querySelector('[data-subscription="7"]').textContent.includes('canceled'));
  assert.equal(await page.locator('[data-subscription]').count(),7);
  assert.equal(data.requests.length,0);
}));

test('subscription failures retain the last view, oversized watches load explicitly and closed panes ignore late pages', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Coordinator',state:'idle'}];
  data.subscriptions=[{id:1,agent:1,mode:'persistent',state:'active',created_at:100,watch:{usage:{provider:'claude',window:'large '.repeat(5000),condition:'below',percent:80}}}];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-action=details]').click();
  await (await visibleControl(page,'#agent-subscriptions summary')).click(); await page.waitForFunction(()=>agentSubscriptions?.items.length===1&&!subscriptionsLoading);
  assert.equal(await page.locator('[data-subscription="1"] [data-record=subscriptions]').count(),1);
  assert.equal(data.getRequests.filter(url=>url.startsWith('/subscriptions/1')).length,0,'an oversized watch is not eagerly hydrated');
  await page.locator('[data-subscription="1"] [data-record=subscriptions]').click();
  await page.waitForFunction(()=>document.querySelector('#record-content').textContent.includes('large large'));
  assert.equal(await page.locator('#record-title').textContent(),'subscriptions #1');
  await page.locator('#record-dialog .dialog-actions button').click();
  data.subscriptionFailure='Subscriptions offline'; await page.evaluate(()=>refresh());
  assert.match(await page.locator('#agent-subscriptions-error').textContent(),/Subscriptions offline/);
  assert.equal(await page.locator('[data-subscription]').count(),1);
  data.subscriptionFailure=null; await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#agent-subscriptions-error').isHidden(),true);
  const pending=await holdRequest(page,url=>url.pathname==='/subscriptions','GET');
  await page.evaluate(()=>{window.pendingSubscriptions=loadAgentSubscriptions(selectedAgent,agentRequest);}); await pending.started;
  await page.locator('#agent-dialog .dialog-close').click(); data.subscriptions=[];
  pending.release(); await pending.remove(); await page.evaluate(()=>window.pendingSubscriptions);
  assert.equal(await page.locator('#agent-dialog').isVisible(),false);
  assert.equal(await page.locator('[data-subscription]').count(),1,'late responses do not redraw a closed pane');
  assert.equal(data.requests.length,0);
}));

test('coordination warnings remain advisory, escaped and visible in compact cards and on-demand bounded history', async () => fixture(async (page,data) => {
  const warning=id=>({id,agent:1,at:100+id,kind:'coordination.suspected-loop',details:{summary:'Repeated A → B → A <wake> pattern',agents:[1,2],subscriptions:[3,4],events:[5,6]}});
  data.agents=[{id:1,project:projectId(1),name:'Coordinator '.repeat(1500),state:'idle',has_diagnostics:true,diagnostics:{suspected_loop:true,items:[warning(35)]}}];
  data.history=Array.from({length:35},(_,i)=>warning(i+1));
  await manualPolling(page); await reloadPage(page);
  assert.match(await page.locator('[data-agent="1"]').textContent(),/Coordination warning/);
  assert.equal(data.detailRequests.length,0);
  await page.locator('[data-action=details]').click(); await page.locator('#agent-coordination-warning').waitFor();
  assert.match(await page.locator('#agent-coordination-warning').textContent(),/Advisory only; no automatic intervention.*Repeated A → B → A <wake> pattern/s);
  assert.equal(await page.locator('#agent-coordination-warning wake').count(),0);
  assert.equal(await page.locator('#agent-title').textContent(),`${data.agents[0].name} · #1`,'a bounded dialog heading preserves the complete agent name');
  assert.equal(await page.locator('#agent-title').getAttribute('tabindex'),'0');
  assert.equal(await page.locator('#agent-title').evaluate(node=>{
    const dialog=node.closest('dialog').getBoundingClientRect(), header=node.closest('.dialog-header').getBoundingClientRect();
    return header.height<dialog.height/2&&node.scrollHeight>node.clientHeight;
  }),true,'very long dialog headings scroll locally instead of covering the remaining controls');
  await page.locator('#agent-title').focus(); await page.keyboard.press('PageDown');
  await page.waitForFunction(()=>document.querySelector('#agent-title').scrollTop>0);
  assert.equal(await page.locator('#agent-dialog .dialog-close').evaluate(node=>{
    const box=node.getBoundingClientRect();return node.contains(document.elementFromPoint(box.left+box.width/2,box.top+box.height/2));
  }),true,'the close control remains reachable beside a long heading');
  assert.equal(data.getRequests.filter(url=>url.startsWith('/history?')).length,0);
  await (await visibleControl(page,'#agent-diagnostics summary')).click(); await page.waitForFunction(()=>agentDiagnostics?.events.length===30&&!diagnosticsLoading);
  assert.match(await page.locator('#agent-diagnostics-items').textContent(),/#35.*agents: #1, #2.*subscriptions: #3, #4.*events: #5, #6/s);
  const selected=await selectText(page,'#agent-diagnostics-items .event > div');
  data.history.push(warning(36)); await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  await page.evaluate(()=>getSelection().removeAllRanges());
  await page.waitForFunction(()=>document.querySelector('#agent-diagnostics-items').textContent.includes('#36 ·'));
  await (await visibleControl(page,'#diagnostics-older')).click(); await page.waitForFunction(()=>agentDiagnostics?.events.length===36&&!diagnosticsLoading);
  assert.equal(await page.locator('#diagnostics-older').isHidden(),true);
  assert.equal(await page.locator('#agent-diagnostics-items wake').count(),0);
  assert.equal(data.agents[0].state,'idle'); assert.equal(data.requests.length,0);
  assert.ok(data.getRequests.filter(url=>url.startsWith('/history?')).every(url=>{const q=new URL(url,'http://test').searchParams;return q.get('kind')==='coordination.suspected-loop'&&q.get('limit')==='30'&&q.get('max_bytes')==='16000';}));
}));

test('disappearing notice branches and optional detail fields retain selected text until selection clears',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Stopping worker',state:'paused',stopping:true,has_diagnostics:true,total_tokens:1,token_usage_state:'finalised'}];
  await manualPolling(page);await reloadPage(page);
  const selected=await selectText(page,'[data-part=stopping-reason]');
  data.agents[0].stopping=false;data.agents[0].total_tokens=2;await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  assert.match(await page.locator('[data-agent="1"] .token-summary').textContent(),/2/);
  await page.evaluate(()=>{getSelection().removeAllRanges();document.dispatchEvent(new Event('selectionchange'));});
  assert.equal(await page.locator('[data-part=stopping-reason]').count(),0);assert.equal(await page.locator('[data-part=diagnostics]').count(),1);
  data.agents[0].stopping=true;await page.evaluate(()=>refresh());await page.locator('[data-action=details]').click();
  const detail=await selectText(page,'#agent-field-stopping');data.agents[0].stopping=false;await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>getSelection().toString()),detail);assert.equal(await page.locator('dt[data-key=stopping]').count(),1);
  await page.evaluate(()=>{getSelection().removeAllRanges();document.dispatchEvent(new Event('selectionchange'));});
  assert.equal(await page.locator('dt[data-key=stopping]').count(),0);assert.equal(await page.locator('#agent-field-stopping').count(),0);
}));

for (const width of [1280,375]) test(`full-date history entries do not overlap at ${width}px`,async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Worker',state:'idle'}];
  data.history=[{id:1,project:projectId(1),agent:1,kind:'agent.state',at:1797320000,details:{from:'idle',to:'working'}}];
  await manualPolling(page); await page.setViewportSize({width,height:800}); await reloadPage(page); await page.locator('[data-action=details]').click();
  await (await visibleControl(page,'#agent-lifecycle > summary')).click();
  const entry=page.locator('#agent-lifecycle-items .event').first(); await entry.waitFor();
  const boxes=await entry.evaluate(node=>{const range=document.createRange();range.selectNodeContents(node.querySelector('time'));const a=range.getBoundingClientRect(),b=node.lastElementChild.getBoundingClientRect();return {lines:range.getClientRects().length,overlap:a.right>b.left&&a.left<b.right&&a.bottom>b.top&&a.top<b.bottom,entry:node.getBoundingClientRect().right,right:Math.max(a.right,b.right)};});
  if (width >= 1280) assert.equal(boxes.lines, 1, 'keep the timestamp suffix on the same line when there is room');
  assert.equal(boxes.overlap,false,'full timestamps and descriptions occupy separate space');
  assert.ok(boxes.right<=boxes.entry+1,'history remains inside its scroll region');
}));

for (const moveFallback of [false,true]) test(`polling before the POST receipt reconciles by IDs and preserves selection (${moveFallback ? 'move fallback' : 'native move'})`, async () => fixture(async (page,data) => {
  data.threads=[conversation([{id:1,sender:0,text:'Same text',at:1}])];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  if (moveFallback) await page.locator('#messages').evaluate(node=>{node.moveBefore=undefined;});
  const receipt=await holdMessageReceipt(page);
  await page.locator('#message-form textarea').fill('Same text'); await page.locator('#message-form button[type=submit]').click(); await receipt.started;
  data.threads[0].messages.push({id:3,sender:0,text:'Same text',at:2},incoming(4,'Peer still appears immediately'));
  await page.evaluate(()=>refreshThread());
  assert.deepEqual(await page.evaluate(()=>state.thread.messages.map(message=>message.id)),[1,2,3,4]);
  assert.deepEqual(await messageIds(page),[1,4]);
  assert.equal(await page.locator('.message.sending').count(),1);
  assert.equal(await page.locator('.message-text').filter({hasText:'Same text'}).count(),2,'a polled copy does not duplicate the pending bubble');
  const selected = await selectText(page,'.message.sending .message-text');
  receipt.release(); await receipt.remove();
  await page.waitForFunction(()=>!document.querySelector('#message-form button[type=submit]').disabled);
  assert.deepEqual(await messageIds(page),[1,2,3,4]);
  assert.equal(await page.locator('.message-text').filter({hasText:'Same text'}).count(),3,'separate identical messages survive reconciliation');
  assert.equal(await page.locator('[data-pending-message]').count(),0);
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  assert.equal(await page.evaluate(()=>window.selectedNode === document.querySelector('[data-message="2"] .message-text')),true,'confirmation reuses the selected pending text node');
}));

for(const width of [375,1280])test(`activity shows reported work, pages on upward scroll and keeps the reading position at ${width}px`,async()=>fixture(async(page,data)=>{
  const stamp=1720000000;
  const shot=async name=>{
    if(!process.env.ACOM_UI_SCREENSHOT_DIR)return;
    fs.mkdirSync(process.env.ACOM_UI_SCREENSHOT_DIR,{recursive:true});
    await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`${name}-${width}.png`)});
  };
  data.agents=[{id:1,name:'Coordinator',state:'working',harness:'claude',model:'sample',project:projectId(1)}];
  await manualPolling(page);await page.setViewportSize({width,height:850});await reloadPage(page);
  await page.locator('[data-action=details]').click();await page.locator('#agent-tabs-activity').click();
  await page.locator('#log-state').filter({hasText:'No activity yet.'}).waitFor();await shot('activity-empty');
  data.logPageLimit=12;
  data.agentLogs[1]=Array.from({length:35},(_,i)=>({id:i+1,revision:i+1,at:stamp+i*10,updated_at:stamp+i*10+3,kind:i%3===0?'tool':'message',phase:i%3===0?'completed':'info',title:i%3===0?'Read local file':'Checked the dependency list',has_detail:i%3===0,detail:'Reading completed.'}));
  data.activitySummary={1:{reply_finished:true,background_task_count:1,pending_messages:4}};
  await page.locator('#agent-dialog .dialog-close').click();await page.locator('[data-action=details]').click();await page.locator('#agent-tabs-activity').click();
  await page.locator('#log-summary').filter({hasText:'Reply finished · 1 background task · 4 pending messages'}).waitFor();
  assert.equal(await page.locator('.log-row[data-activity-id]').count(),12);
  assert.equal(await page.locator('#agent-log').evaluate(box=>box.scrollWidth<=box.clientWidth),true);
  assert.equal(await page.locator('#log-summary').evaluate(el=>el.scrollWidth<=el.clientWidth),true);
  await shot('activity-populated');
  const marker=page.locator('[data-activity-id="25"]');
  await page.locator('#agent-log').evaluate(box=>box.scrollTop=60);
  await page.waitForFunction(()=>document.querySelectorAll('[data-activity-id]').length===24);
  assert.equal(await page.locator('[data-activity-id="1"]').count(),0);
  const baseline=await marker.boundingBox();
  data.agentLogs[1].push({id:36,revision:36,at:stamp+500,updated_at:stamp+500,kind:'task',phase:'completed',title:'Background task completed',has_detail:false});
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('[data-activity-id="36"]').count(),1);
  assert.ok(Math.abs((await marker.boundingBox()).y-baseline.y)<2);
  await page.locator('#agent-tabs-configuration').click();await page.locator('#agent-permissions > summary').click();
  const group=await openGrantScope(page,'launched'),heading=group.locator('.permission-head'),row=group.locator('[data-action-row=pause]');
  await row.waitFor();
  assert.equal(await heading.isVisible(),width>600);
  assert.equal(await heading.textContent(),'Allowed actionWhen the target agent is');
  const aligned=await row.evaluate(row=>{
    const states=row.querySelector('.permission-states'),h=row.parentElement.querySelector('.permission-head > :last-child');
    if(row.scrollWidth>row.clientWidth)return false;
    if(innerWidth<=600) {
      const action=row.querySelector('.permission-action-label').getBoundingClientRect();
      return action.bottom<=states.getBoundingClientRect().top && [...states.querySelectorAll('label')].every(label=>label.getBoundingClientRect().height>=40);
    }
    return states.getBoundingClientRect().left===h.getBoundingClientRect().left && parseInt(getComputedStyle(states).borderLeftWidth)>0;
  });assert.equal(aligned,true);
  await row.scrollIntoViewIfNeeded();await shot('delegated-states');
  data.backups=[{id:1,session:'sample-session',provider:'claude',provider_version:'test',files:2,bytes:2540,captured_at:stamp,status:'captured'}];
  await page.locator('#agent-backups > summary').click();
  await page.locator('#backup-items').getByText(/acom storage recover/).waitFor();
  assert.match(await page.locator('#backup-items').textContent(),/sample-session/);
  assert.match(await page.locator('#backup-help').textContent(),/claude --resume SESSION/);
}));

test('native backups refresh from the first page after cleanup and copy a project-scoped recovery command',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,name:'Worker',state:'idle',harness:'codex',project:projectId(1)}];
  data.backups=Array.from({length:13},(_,i)=>({id:i+1,session:'test-'+(i+1),provider:'codex',files:1,bytes:150,retained_history_payload_bytes:35,captured_at:1720000010,status:'captured'}));
  await manualPolling(page);await reloadPage(page);
  await page.locator('[data-action=details]').click();await page.locator('#agent-tabs-configuration').click();
  await page.locator('#agent-backups > summary').click();
  const commands=page.locator('#backup-items [data-copy-target]');
  await commands.first().waitFor();
  assert.match(await page.locator('#backup-items').textContent(), /35 bytes of compressed history/);
  await page.locator('#backups-more').click();
  await page.waitForFunction(()=>document.querySelectorAll('#backup-items [data-copy-target]').length===13);
  data.backups=data.backups.slice(2);
  await page.locator('#backups-refresh').click();await page.locator('#backup-command-3').waitFor();
  assert.equal(await commands.count(),10);assert.equal(await page.locator('#backup-command-13').count(),0);
  await page.locator('#backups-more').click();await page.locator('#backup-command-13').waitFor();
  await page.evaluate(()=>{navigator.clipboard.writeText=async value=>{window.copiedCommand=value;};});
  await commands.last().click();
  const origin=new URL(page.url()).origin;
  assert.equal(await page.evaluate(()=>window.copiedCommand),`acom storage recover --server '${origin}' --project '${projectId(1)}' -- 1 'test-13' "$HOME"/'acom-recovered-test-13'`);
  data.backups=[];
  await page.locator('#backups-refresh').click();
  await page.locator('#backup-status').filter({hasText:'No native session backup available.'}).waitFor();
  assert.equal(await commands.count(),0);assert.equal(await page.locator('#backups-more').isHidden(),true);
  assert.equal(await page.locator('#backup-help').isHidden(),true);
}));

test('installation Issues opens the exact project, agent and retained backup even outside the first session page',async()=>fixture(async(page,data)=>{
  const project=projectId(1);
  data.agents=[{id:1,name:'Worker',state:'idle',harness:'codex',project}];
  data.backups=[{id:1,session:'first-session',provider:'codex',files:1,bytes:100,captured_at:1720000010,status:'captured'}];
  const item={id:7,version:3,project,agent:1,turn:2,session:'other-session',severity:'error',code:'native.rewrite',
    title:'Earlier session content changed',message:'Previous revision retained.',action:'Compare the revisions.',details:{revision:9,previous:8,changes:1,first_difference:12},
    first_at:1720000010,last_at:1720000010,occurrences:1};
  const counts={all:1,open:1,resolved:0,acknowledged:0};
  let calls=[];
  await page.route(url=>url.pathname==='/issues'||url.pathname.startsWith('/issues/'),route=>{
    const path=new URL(route.request().url()).pathname;
    return route.fulfill({json:path==='/issues/summary'?counts:path==='/issues/7'?item:{counts,items:[item],revision:'r1',has_more:false}});
  });
  await page.route('**/backups/*/*',route=>{
    const path=new URL(route.request().url()).pathname;calls.push(path);
    const items=path.endsWith('/changes')?[{id:3,revision:9,before_revision:8,path:'session.jsonl',kind:'rewrite',first_difference:12,old_bytes:100,new_bytes:100}]
      :[8,9].map(revision=>({revision,latest:revision===9,files:1,bytes:100,complete:true,captured_at:1720000010}));
    return route.fulfill({json:{items,latest_revision:9,has_more:false}});
  });
  await manualPolling(page);
  await page.goto(new URL('/',page.url()).href);
  await page.waitForFunction(()=>document.querySelector('#live-text').textContent==='live');
  assert.equal(await page.locator('[data-page=issues]').count(),1);
  await page.locator('#issues-count').filter({hasText:'1'}).waitFor();
  await page.locator('[data-page=issues]').click();
  await page.locator('[data-issue-id="7"]').click();
  assert.equal(await page.locator('#mobile-all-projects-link').getAttribute('aria-current'),null);
  assert.equal(calls.length,0,'comparison data stays private until explicit inspection');
  await page.getByRole('button',{name:'Inspect revision #9'}).click();
  const panel=page.locator('#agent-backups');
  await panel.getByRole('button',{name:/Compare revision 9/}).waitFor();
  assert.equal(new URL(page.url()).searchParams.get('project'),project);
  assert.equal(await page.locator('#agent-dialog').isVisible(),true);
  assert.equal(await page.locator('#agent-tabs-configuration').getAttribute('aria-selected'),'true');
  assert.match(await panel.innerText(),/--revision 9 .*other-session/);
  assert.deepEqual(calls.sort(),['changes','revisions'].map(x=>'/p/'+project+'/agents/1/backups/other-session/'+x));
  await page.keyboard.press('Escape');
  await page.locator('[data-action=details]').first().click();
  await page.locator('#agent-tabs-configuration').click();
  await page.locator('#agent-backups > summary').click();
  await page.locator('#backup-items').getByRole('button',{name:'Review versions'}).click();
  await panel.getByRole('button',{name:/Compare revision 9/}).waitFor();
  assert.doesNotMatch(await panel.innerText(),/other-session/);
  assert.match(await panel.innerText(),/--revision 9 .*first-session/);
}));
