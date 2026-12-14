const {
  test, assert, fs, path, clipboardPermissions, projectId, settings, agentQueryFixture, fixture,
  reloadPage, visibleControl, openLaunch, openSidebar, openProjectBulk, openGlobalActions,
  openGrantScope, incoming, conversation, submitMessageSearch, selectText, holdRequest, manualPolling,
  openVisualFilters, addVisualCondition, addVisualGroup, applyVisualFilters, pickAgentFilter,
  selectExactState, designAgents
} = require('./helpers.cjs');

test('case-insensitive search highlighting preserves original Unicode text before and inside each match',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([incoming(1,'İstanbul foo and FOO after dotted İ'),incoming(2,'ΟΣ')])];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('#open-message-search').click();
  await submitMessageSearch(page,{query:'foo'});await page.locator('[data-message-result="1"]').waitFor();
  assert.deepEqual(await page.locator('[data-message-result="1"] mark').allTextContents(),['foo','FOO']);
  assert.equal(await page.locator('[data-message-result="1"] .message-search-snippet').textContent(),'İstanbul foo and FOO after dotted İ');
  await submitMessageSearch(page,{query:'ΟΣ'});await page.locator('[data-message-result="2"]').waitFor();
  assert.deepEqual(await page.locator('[data-message-result="2"] mark').allTextContents(),['ΟΣ'],'context-sensitive lowercase keeps the original Greek final sigma match');
  assert.equal(data.requests.length,0);
}));

test('an oversized exact search target hydrates losslessly before copying without acknowledging the historical window',async()=>fixture(async(page,data)=>{
  const text='Long Unicode history 🙂 é\n'.repeat(4500);
  data.threads=[conversation([incoming(1),incoming(2,text),incoming(3)])];
  await manualPolling(page);await reloadPage(page);await page.context().grantPermissions(clipboardPermissions);
  await page.locator('[data-page=threads]').click();await page.locator('#open-message-search').click();await submitMessageSearch(page,{query:'2',mode:'id'});
  await page.locator('[data-message-result="2"]').click();await page.locator('#messages [data-message="2"].message-target').waitFor();
  assert.equal(await page.locator('[data-message="2"] .message-text').textContent(),text);
  await page.locator('[data-copy-message="2"]').click();await page.waitForFunction(text=>navigator.clipboard.readText().then(value=>value===text),text);
  assert.ok(data.getRequests.some(url=>url.startsWith('/messages/2?')&&new URL(url,'http://test').searchParams.has('offset')));
  assert.equal(data.requests.filter(request=>request.url.endsWith('/read')).length,0);
}));

test('workspace agent search combines with accessible state filters and preserves the query through polling', async () => fixture(async (page,data) => {
  data.agents=[
    {id:1,project:projectId(1),name:'Alpha review',state:'working',harness:'codex',model:'gpt-6.1-sol',effort:'high'},
    {id:2,project:projectId(1),name:'Beta review',state:'paused',harness:'codex',model:'gpt-6.1-sol',effort:'high',pause_reason:'user'},
    {id:3,project:projectId(1),name:'Review complete',state:'done',harness:'claude',model:'claude-sonnet-5-5',effort:'medium'},
    {id:4,project:projectId(1),name:'Available worker',state:'idle',harness:'codex',model:'gpt-6.1-sol',effort:'medium'},
    {id:5,project:projectId(1),name:'Broken worker',state:'crashed',harness:'claude',model:'claude-sonnet-5-5',effort:'medium'},
    {id:6,project:projectId(1),name:'Waiting replacement',state:'done',harness:'codex',model:'gpt-6.1-sol',effort:'medium',replacement_start:{predecessor:3,blocked:'Capacity is full',attempted:0}},
    {id:7,project:projectId(1),name:'Stopping worker',state:'working',harness:'codex',model:'gpt-6.1-sol',effort:'medium',stopping:true},
    {id:8,project:projectId(1),name:'Closed worker',state:'closed',harness:'codex',model:'gpt-6.1-sol',effort:'medium'},
    {id:9,project:projectId(1),name:'Replaced worker',state:'replaced',harness:'codex',model:'gpt-6.1-sol',effort:'medium',replacement:6},
  ];
  await manualPolling(page); await reloadPage(page);
  const ids=()=>page.locator('#agents [data-agent]').evaluateAll(nodes=>nodes.map(node=>Number(node.dataset.agent)).sort((a,b)=>a-b));
  const expectIds=async expected=>{
    await page.waitForFunction(()=>!agentSearchTimer&&state.pages.agentBrowser?.scope===collectionPath('agentBrowser')&&!!state.pages.agentBrowser.revision&&!state.pages.agentBrowser.pending);
    assert.deepEqual(await ids(),expected);
  };
  await expectIds([1,2,3,4,5,6,7,8,9]);
  for(const [filter,expected] of [['active',[1,4,7]],['attention',[2,5,6,7]],['finished',[3,6,8,9]],['all',[1,2,3,4,5,6,7,8,9]]]) {
    await page.locator(`[data-agent-filter=${filter}]`).click();
    await expectIds(expected);
    assert.equal(await page.locator('[data-agent-filter][aria-pressed=true]').count(),1);
    assert.equal(await page.locator(`[data-agent-filter=${filter}]`).getAttribute('aria-pressed'),'true');
  }
  const search=page.locator('#agent-search');
  assert.ok(await search.getAttribute('aria-label') || await search.evaluate(el=>el.labels?.length));
  await search.fill('"Alpha review 1"');
  await expectIds([]);
  await search.fill('"Alpha review"');
  await expectIds([1]);
  await search.fill('REVIEW');
  await expectIds([1,2,3]);
  await page.locator('[data-agent-filter=active]').click();
  await expectIds([1]);
  await search.fill('Beta');
  await expectIds([]);
  assert.match(await page.locator('#agents').textContent(),/no .*match/i);
  await page.evaluate(()=>refresh());
  assert.equal(await search.inputValue(),'Beta');
  assert.equal(await page.locator('[data-agent-filter=active]').getAttribute('aria-pressed'),'true');
  await page.locator('[data-agent-filter=attention]').click();
  await expectIds([2]);
  await search.fill('');
  await page.locator('[data-agent-filter=all]').click();
  await expectIds([1,2,3,4,5,6,7,8,9]);
  assert.equal(data.requests.length,0,'search and filters never change agent state');
}));

test('server facets and search include off-page agents and full tasks while pickers keep their unfiltered scope', async () => fixture(async (page,data) => {
  data.pageLimit=1;
  data.agents=Array.from({length:30},(_,i)=>({id:i+1,project:projectId(1),name:`Worker ${i+1}`,state:'closed'}));
  for(const [id,state] of [[1,'working'],[2,'idle'],[3,'paused'],[4,'crashed'],[5,'done'],[6,'replaced'],[8,'working'],[9,'idle'],[10,'done']])data.agents[id-1].state=state;
  data.agents[0].task='Earlier task content. '.repeat(30)+'Deep NeedLe%_ result';
  data.agents[7].stopping=true; data.agents[8].wake_queued_at=1;
  data.agents[9].replacement_start={predecessor:5,attempted:0};
  await manualPolling(page); await reloadPage(page);
  assert.equal(await page.locator('#agents [data-agent]').count(),1);
  assert.equal(await page.locator('#agent-count').textContent(),'Showing 1 of 30 matches · 30 total');
  for(const [key,count] of [['all',30],['active',4],['attention',5],['finished',24]])assert.equal(await page.locator(`[data-agent-count=${key}]`).textContent(),String(count));
  assert.equal(await page.locator('.stat.attention .stat-value').textContent(),'5/30');
  await page.locator('[data-agent-filter=attention]').click();
  await page.waitForFunction(()=>state.pages.agentBrowser?.counts?.attention===5&&!state.pages.agentBrowser.pending&&state.agentBrowser[0]?.id===10);
  assert.equal(await page.locator('#agents [data-agent]').count(),1,'a category change loads only its first bounded page');
  await page.locator('#agent-search').fill('needle%_');
  await page.waitForFunction(()=>!agentSearchTimer&&state.pages.agentBrowser?.counts?.all===1&&!state.pages.agentBrowser.pending);
  assert.equal(await page.locator('#agent-count').textContent(),'Showing 0 of 0 matches · 30 total');
  assert.equal(await page.locator('[data-agent-count=active]').textContent(),'1');
  assert.equal(await page.locator('[data-agent-count=attention]').textContent(),'0');
  await page.locator('[data-agent-filter=active]').click(); await page.locator('#agents [data-agent="1"]').waitFor();
  assert.doesNotMatch(await page.locator('#agents').textContent(),/needle%_/i,'the server searched beyond the displayed task preview');
  assert.deepEqual(await page.evaluate(()=>state.agents.map(agent=>agent.id)),[30]);
  assert.equal(await page.locator('.stat.attention .stat-value').textContent(),'5/30','project summary is not narrowed by browser search');
  await page.locator('[data-page=threads]').click(); await page.locator('[data-open=thread-dialog]').click();
  assert.deepEqual(await page.locator('#thread-member-picker [name=member]').evaluateAll(nodes=>nodes.map(node=>Number(node.value))),[30]);
  assert.equal(data.requests.length,0);
}));

test('debounced searches discard old pages after query and project switches without fetching every agent', async () => fixture(async (page,data) => {
  data.pageLimit=1; data.agents=[{id:1,project:projectId(1),name:'Old target',state:'idle'},{id:2,project:projectId(1),name:'New target',state:'idle'},{id:3,project:projectId(2),name:'New elsewhere',state:'idle'}];
  await manualPolling(page); await reloadPage(page);
  const pending=await holdRequest(page,url=>url.pathname==='/agents'&&url.searchParams.get('search')==='old','GET');
  await page.locator('#agent-search').fill('o'); await page.locator('#agent-search').fill('ol'); await page.locator('#agent-search').fill('old'); await pending.started;
  await page.locator('#agent-search').fill('new');
  await page.waitForFunction(()=>!agentSearchTimer&&state.agentBrowser[0]?.id===2&&!state.pages.agentBrowser.pending);
  await page.locator('#project-select').selectOption(projectId(2)); await page.locator('#agents [data-agent="3"]').waitFor();
  pending.release(); await pending.remove(); await page.waitForTimeout(100);
  assert.deepEqual(await page.locator('#agents [data-agent]').evaluateAll(nodes=>nodes.map(node=>Number(node.dataset.agent))),[3]);
  assert.equal(await page.locator('#agent-search').inputValue(),'new');
  const searches=data.getRequests.filter(url=>url.startsWith('/agents?')).map(url=>new URL(url,'http://test').searchParams.get('search'));
  assert.equal(searches.filter(value=>value==='old').length,1);
  assert.equal(searches.filter(value=>value==='o'||value==='ol').length,0);
  assert.equal(data.getRequests.filter(url=>url.startsWith('/agents?')&&url.includes('before=')).length,0);
  assert.equal(data.requests.length,0);
}));

test('server-classified oversized agents stay in filtered results and expose waiting without eager detail hydration', async () => fixture(async (page,data) => {
  const now=Math.floor(Date.now()/1000);
  data.agents=[{id:1,project:projectId(1),name:'Large queued '.repeat(1800),state:'idle',wake_queued_at:1},{id:2,project:projectId(1),name:'Large waiting '.repeat(1800),state:'working',waiting:{started_at:now,expires_at:now+30,remaining_secs:30,agents:'all',states:['idle'],status_text:true}}];
  await manualPolling(page); await reloadPage(page);
  assert.match(await page.locator('#agents [data-agent="2"]').textContent(),/Waiting for notifications.*See Details/);
  assert.equal(data.detailRequests.length,0);
  await page.locator('[data-agent-filter=attention]').click(); await page.locator('#agents [data-agent="1"]').waitFor();
  assert.equal(await page.locator('#agents [data-agent]').count(),1);
  assert.equal(await page.locator('[data-agent-count=attention]').textContent(),'1');
  assert.equal(data.detailRequests.length,0,'the server classification does not require searchable preview fields');
  await page.locator('[data-agent-filter=active]').click(); await page.locator('#agents [data-agent="2"]').waitFor();
  await page.locator('#agents [data-agent="2"] [data-action=details]').click();
  await page.waitForFunction(()=>document.querySelector('#agent-details dd [data-wait-agent="2"]'));
  assert.match(await page.locator('#agent-details').textContent(),/Waiting for notifications.*\d+s left.*all project agents.*states: idle.*status changes/);
}));

test('current-project bulk counts ignore search and paging, reset on project switches, and disable unknown or zero totals', async () => fixture(async (page,data) => {
  data.pageLimit=1;
  data.agents=[{id:1,project:projectId(1),state:'working'},{id:2,project:projectId(1),state:'done'},{id:3,project:projectId(1),state:'paused',pause_reason:'restart'},{id:4,project:projectId(1),state:'paused',pause_reason:'user'},{id:5,project:projectId(2),state:'idle'},{id:6,project:projectId(2),state:'paused',pause_reason:'limit'}];
  await manualPolling(page); await reloadPage(page);
  assert.equal(await page.locator('#system-menu').evaluate(menu=>menu.open),false,'global controls start collapsed');
  assert.equal(await page.locator('#pause-all').isVisible(),false);
  assert.equal(await page.locator('#pause-project').isVisible(),false);
  await openProjectBulk(page);
  assert.equal(await page.locator('#pause-project').isVisible(),true);
  const counts=async()=>Promise.all(['pause-project-count','resume-project-count','restart-project-count'].map(id=>page.locator(`#${id}`).textContent()));
  assert.deepEqual(await counts(),['(2)','(2)','(1)']);
  await page.locator('#agent-search').fill('no matching agents');
  await page.waitForFunction(()=>!agentSearchTimer&&!state.pages.agentBrowser?.pending);
  assert.deepEqual(await counts(),['(2)','(2)','(1)'],'bulk eligibility is not the loaded or searched agent count');
  const pending=await holdRequest(page,`**/overview?project=${projectId(2)}*`,'GET');
  await page.locator('#project-select').selectOption(projectId(2)); await pending.started;
  for(const id of ['pause-project','resume-project','resume-project-restart'])assert.equal(await page.locator(`#${id}`).isDisabled(),true);
  assert.deepEqual(await counts(),['(checking)','(checking)','(checking)']);
  await page.locator('#pause-project').dispatchEvent('click');
  pending.release(); await pending.remove();
  await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
  assert.deepEqual(await counts(),['(1)','(1)','(0)']);
  assert.equal(await page.locator('#resume-project-restart').isDisabled(),true);
  assert.equal(await page.locator('#pause-project').getAttribute('title'),`Project “other” (#${projectId(2)}) only`);
  data.unknownProjectCounts=true; await page.evaluate(()=>refresh());
  assert.deepEqual(await counts(),['(checking)','(checking)','(checking)']);
  for(const id of ['pause-project','resume-project','resume-project-restart']) {assert.equal(await page.locator(`#${id}`).isDisabled(),true);await page.locator(`#${id}`).dispatchEvent('click');}
  data.unknownProjectCounts=false; data.agents.filter(a=>a.project===projectId(2)).forEach(a=>a.state='closed'); await page.evaluate(()=>refresh());
  assert.deepEqual(await counts(),['(0)','(0)','(0)']);
  assert.equal(await page.locator('#pause-project').isDisabled(),true);
  assert.equal(await page.locator('#resume-project').isDisabled(),true);
  await page.setViewportSize({width:390,height:844});
  await page.waitForFunction(()=>document.querySelector('#sidebar-toggle').getAttribute('aria-expanded')==='false');
  assert.equal(await page.locator('#system-menu').evaluate(menu=>menu.open),false);
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
  await openGlobalActions(page); await page.locator('#system-menu > summary').focus(); await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#system-menu').evaluate(menu=>menu.open),true,'polling preserves menu state');
  assert.equal(await page.locator('#system-menu > summary').evaluate(summary=>document.activeElement===summary),true,'polling preserves menu focus');
  data.projects=[]; data.agents=[]; await page.evaluate(()=>refresh());
  assert.deepEqual(await counts(),['(0)','(0)','(0)']);
  for(const id of ['pause-project','resume-project','resume-project-restart'])assert.equal(await page.locator(`#${id}`).isDisabled(),true);
  assert.equal(await page.locator('#pause-project').getAttribute('title'),'Select a project');
  assert.equal(data.requests.length,0);
}));

test('all six bulk lifecycle controls confirm captured unfiltered scope once and can be canceled', async () => fixture(async (page,data) => {
  await manualPolling(page); await reloadPage(page); await openProjectBulk(page);
  for (const button of ['pause-project','resume-project','resume-project-restart','pause-all','resume-all','resume-restart']) {
    const pause=button.startsWith('pause'),scoped=button.includes('project');
    data.agents=[{id:1,project:projectId(1),name:'Visible',state:pause?'working':'paused',pause_reason:'restart'},{id:2,project:projectId(1),name:'Hidden by search',state:pause?'idle':'paused',pause_reason:'restart'},{id:3,project:projectId(2),state:pause?'done':'paused',pause_reason:'restart'}];
    await page.evaluate(()=>refresh()); await page.locator('#agent-search').fill('Visible');
    await page.waitForFunction(()=>!agentSearchTimer&&!state.pages.agentBrowser.pending);
    await openGlobalActions(page);
    const prompts=[],before=data.requests.length;
    page.once('dialog',dialog=>{prompts.push(dialog.message());dialog.dismiss();});
    await page.locator(`#${button}`).click(); assert.equal(data.requests.length,before);
    assert.match(prompts[0],new RegExp(`${scoped?2:3} .*agents ${scoped?`in project “example” \\(#${projectId(1)}\\)`:'across all projects'}`));
    assert.match(prompts[0],pause?/stops their processes and releases their locks/:/consume provider quota/);
    page.once('dialog',dialog=>{prompts.push(dialog.message());dialog.accept();});
    await page.locator(`#${button}`).click(); await page.waitForFunction(()=>!bulkAction&&refreshPending===0);
    assert.equal(data.requests.length,before+1); assert.deepEqual(prompts,[prompts[0],prompts[0]]);
    assert.deepEqual(data.requests.at(-1).body,scoped?{project:projectId(1)}:{});
  }
}));

test('visual groups combine Match all, Match any and Exclude with missing values correctly', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Idle reviewer',group:'Security review',state:'idle',model:'good'},
    {id:2,project:projectId(1),name:'Limit reviewer',group:'Security review',state:'paused',pause_reason:'limit',model:'good'},
    {id:3,project:projectId(1),name:'Manual reviewer',group:'Security review',state:'paused',pause_reason:'user',model:'good'},
    {id:4,project:projectId(1),name:'Closed reviewer',group:'Security review',state:'closed',model:'good'},
    {id:5,project:projectId(1),name:'Bad model',group:'Security review',state:'idle',model:'bad'},
    {id:6,project:projectId(1),name:'Outside',group:'Other',state:'idle',model:'good'}];
  await manualPolling(page);await reloadPage(page);await openVisualFilters(page);
  const root=page.locator('[data-filter-root]');
  await addVisualCondition(page,root,'group',['Security review']);
  const exclusions=await addVisualGroup(page,root,'or',true);
  await addVisualCondition(page,exclusions,'state',['closed']);
  await addVisualCondition(page,exclusions,'pause_reason',['manual']);
  const model=await addVisualCondition(page,root,'model',['bad']);await (await visibleControl(page,model.locator('[data-filter-exclude]'))).check();
  await applyVisualFilters(page);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[2,1]);
  assert.match(await page.locator('#agent-search').inputValue(),/NOT \(.* OR .*\)/);
  assert.match(await page.locator('#agent-search').inputValue(),/NOT model:/);
  assert.equal(await page.locator('[data-filter-exclude]:checked').count(),2);
  await page.evaluate(()=>refresh());assert.equal(await page.locator('[data-filter-exclude]:checked').count(),2);
  if(process.env.ACOM_UI_SCREENSHOT_DIR) {
    await page.setViewportSize({width:1440,height:1100});await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'visual-filters-desktop.png'),fullPage:true});
    await page.setViewportSize({width:390,height:844});
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
    await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'visual-filters-mobile.png'),fullPage:true});
  }
}));

test('visual Text is one literal phrase while exact alternatives, Ungrouped and operators stay literal', async () => fixture(async (page,data) => {
  const group='Team, "Alpha" \\ review',phrase='OR (draft), group:x';
  data.agents=[{id:1,project:projectId(1),name:phrase,state:'idle',group},{id:2,project:projectId(1),name:'Second',state:'idle',group:'AND',task:phrase},
    {id:3,project:projectId(1),name:'Ungrouped',state:'idle',group:null,task:phrase},{id:4,project:projectId(1),name:'OR (draft),',state:'idle',group:'group:x'},
    {id:5,project:projectId(1),name:phrase,state:'idle',group:'Different'}];
  await manualPolling(page);await reloadPage(page);await openVisualFilters(page);
  const root=page.locator('[data-filter-root]');
  const text=await addVisualCondition(page,root,'',[phrase]);
  assert.equal(await text.locator('[data-add-filter-alternative]').isDisabled(),true,'Text uses one phrase, not exact-field alternatives');
  await addVisualCondition(page,root,'group',[group,'AND','']);await applyVisualFilters(page);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[3,2,1],'one phrase cannot span separate name/group fields');
  assert.equal(await page.locator('#agent-filter-builder img').count(),0);
  const parsed=agentQueryFixture(await page.locator('#agent-search').inputValue());
  assert.equal(parsed.expression.children.find(node=>node.clause.field===null).clause.values[0],phrase);
  assert.deepEqual(parsed.expression.children.find(node=>node.clause.field==='group').clause.values,['','AND',group].sort());
  assert.equal(await page.locator('[data-filter-ungrouped][aria-pressed=true]').count(),1,'Ungrouped is an explicit alternative, not a manufactured text value');
}));

test('Text clause chips focus their own condition rather than the first Text condition', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),state:'idle',task:'first second'},{id:2,project:projectId(1),state:'idle',task:'first changed'}];
  await manualPolling(page);await reloadPage(page);await page.locator('#agent-search').fill('first second');
  await page.waitForFunction(()=>!agentSearchTimer&&currentAgentQuery()?.value&&!state.pages.agentBrowser.pending&&state.agentBrowser[0]?.id===1);
  await page.locator('[data-edit-agent-clause="1"]').click();
  const id=await page.evaluate(()=>document.activeElement.closest('[data-filter-node]').dataset.filterNode);
  const node=page.locator(`[data-filter-node="${id}"]`);
  assert.equal(await node.locator('[data-filter-field]').inputValue(),'');assert.equal(await node.locator('[data-filter-value]').inputValue(),'second');
  await node.locator('[data-filter-value]').fill('changed');await applyVisualFilters(page);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[2]);
  assert.deepEqual(agentQueryFixture(await page.locator('#agent-search').inputValue()).clauses.map(clause=>clause.values[0]),['first','changed']);
}));

test('visual serialization quotes Rust whitespace in exact values and Text phrases', async () => fixture(async (page,data) => {
  const group='A\u0085B',text='Task\u0085phrase';
  data.agents=[{id:1,project:projectId(1),state:'idle',group,task:text},{id:2,project:projectId(1),state:'idle',group:'A',task:'B Task phrase'}];
  await manualPolling(page);await reloadPage(page);await page.locator('#agent-search').fill(`group:${JSON.stringify(group)} ${JSON.stringify(text)}`);
  await page.waitForFunction(()=>!agentSearchTimer&&currentAgentQuery()?.value&&!state.pages.agentBrowser.pending&&state.agentBrowser[0]?.id===1);
  await openVisualFilters(page);
  const input=page.locator('.filter-condition').filter({has:page.locator('[data-filter-field] option:checked[value=group]')}).locator('[data-filter-value]');
  await (await visibleControl(page,input)).fill(group+'x');await (await visibleControl(page,input)).fill(group);await applyVisualFilters(page);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[1]);
  assert.ok((await page.locator('#agent-search').inputValue()).includes(`group:${JSON.stringify(group)}`));
  assert.ok((await page.locator('#agent-search').inputValue()).includes(JSON.stringify(text)));
}));

test('a current filter chip safely opens a builder whose selected older DOM is deferred', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),state:'idle',group:'Old'},{id:2,project:projectId(1),state:'idle',group:'New'}];
  await manualPolling(page);await reloadPage(page);await page.locator('#agent-search').fill('group:Old');
  await page.waitForFunction(()=>!agentSearchTimer&&currentAgentQuery()?.value&&!state.pages.agentBrowser.pending&&state.agentBrowser[0]?.id===1);
  await openVisualFilters(page);await selectText(page,'.filter-condition .filter-node-head label');
  await page.evaluate(()=>setAgentSearch('group:New'));
  assert.equal(await page.locator('[data-filter-value]').inputValue(),'Old','selected old builder text defers replacement during the search refresh');
  assert.match(await page.locator('[data-edit-agent-filter=group]').textContent(),/New/);
  await page.locator('[data-edit-agent-filter=group]').dispatchEvent('click');
  await page.evaluate(()=>{getSelection().removeAllRanges();document.dispatchEvent(new Event('selectionchange'));});
  assert.equal(await page.locator('[data-filter-value]').inputValue(),'New');
  assert.equal(await page.locator('#agent-search').inputValue(),'group:New');
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[2]);
}));

test('typed and visual positive pause filters both preserve the independent category', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),state:'idle'},{id:2,project:projectId(1),state:'paused',pause_reason:'limit'}];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-agent-filter=active]').click();
  await page.locator('#agent-search').fill('pause_reason:limit');
  await page.waitForFunction(()=>!agentSearchTimer&&currentAgentQuery()?.value&&!state.pages.agentBrowser.pending&&state.pages.agentBrowser.total===0);
  assert.equal(await page.locator('[data-agent-filter=active]').getAttribute('aria-pressed'),'true');
  assert.equal(await page.locator('[data-agent-count=all]').textContent(),'1');
  await page.locator('#agent-search').fill('');await page.waitForFunction(()=>!agentSearchTimer&&currentAgentQuery()?.value&&!state.pages.agentBrowser.pending&&state.agentBrowser[0]?.id===1);
  await pickAgentFilter(page,'pause_reason',['limit']);
  assert.equal(await page.locator('[data-agent-filter=active]').getAttribute('aria-pressed'),'true');
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[]);
  assert.equal(await page.locator('[data-agent-count=all]').textContent(),'1');
  await page.locator('[data-agent-filter=all]').click();await page.waitForFunction(()=>!state.pages.agentBrowser.pending&&state.agentBrowser[0]?.id===2);
}));

test('incomplete or rejected visual drafts never change the applied results', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),state:'idle'},{id:2,project:projectId(1),state:'paused',pause_reason:'limit'}];
  await manualPolling(page);await reloadPage(page);await pickAgentFilter(page,'state',['idle']);
  const applied=await page.locator('#agent-search').inputValue(),root=page.locator('[data-filter-root]');
  const leaf=await addVisualCondition(page,root,'model',['']);
  assert.equal(await page.locator('#apply-agent-filter').isDisabled(),true);
  assert.equal(await page.locator('#agent-filter-draft-error').isVisible(),true);
  await page.evaluate(()=>refresh());assert.equal(await page.locator('#agent-search').inputValue(),applied);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[1]);
  await leaf.locator('[data-filter-value]').fill('rejected');
  await page.route('**/agent-query?*',route=>new URL(route.request().url()).searchParams.get('search').includes('rejected')?route.fulfill({status:400,contentType:'application/json',body:JSON.stringify({error:'Rejected test query'})}):route.continue());
  await page.locator('#apply-agent-filter').click();await page.waitForFunction(()=>document.querySelector('#agent-filter-draft-error').textContent.includes('Rejected test query'));
  assert.equal(await page.locator('#agent-search').inputValue(),applied);assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[1]);
  assert.equal(await page.locator('#connection-banner').isVisible(),false);
  await page.locator('#cancel-agent-filter').click();
  const group=await addVisualGroup(page,page.locator('[data-filter-root]'),'or');
  assert.equal(await page.locator('#apply-agent-filter').isDisabled(),true,'an unfinished empty group is not silently dropped');
  await group.locator('[data-remove-filter-node]').first().click();
  assert.equal(await page.locator('#agent-search').inputValue(),applied);
}));

test('dirty visual drafts survive polling, selection, disclosure and page changes but need reset after direct search', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),state:'idle',group:'Applied'},{id:2,project:projectId(1),state:'paused',group:'Draft value'}];
  await manualPolling(page);await reloadPage(page);await pickAgentFilter(page,'group',['Applied']);
  let input=page.locator('[data-filter-value]');await (await visibleControl(page,input)).fill('Draft value');await input.evaluate(el=>el.setSelectionRange(2,7));
  const handle=await input.elementHandle();await page.evaluate(()=>refresh());
  assert.equal(await input.evaluate((el,original)=>el===original,handle),true,'polling retains the actual draft input node');
  assert.equal(await input.inputValue(),'Draft value');assert.deepEqual(await input.evaluate(el=>[el.selectionStart,el.selectionEnd]),[2,7]);
  await page.locator('#agent-filters > summary').click();await page.evaluate(()=>refresh());await page.locator('#agent-filters > summary').click();
  await page.locator('[data-page=settings]').click();await page.locator('[data-page=overview]').click();
  assert.equal(await input.inputValue(),'Draft value');
  await page.locator('#agent-search').fill('state:paused');await page.waitForFunction(()=>!agentSearchTimer&&currentAgentQuery()?.value&&!state.pages.agentBrowser.pending&&state.agentBrowser[0]?.id===2);
  assert.equal(await input.inputValue(),'Draft value','direct search does not discard unsaved visual input');
  assert.equal(await page.locator('#apply-agent-filter').isDisabled(),true);assert.match(await page.locator('#agent-filter-draft-status').textContent(),/reset|changed|conflict/i);
  await page.locator('#cancel-agent-filter').click();input=page.locator('[data-filter-value]');
  assert.equal(await page.locator('[data-filter-field]').inputValue(),'state');assert.equal(await input.inputValue(),'paused');
  assert.equal(await page.locator('#agent-search').inputValue(),'state:paused');
}));

test('delayed visual Apply cannot overwrite newer edits, search or project selection', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),state:'idle',group:'First'},{id:2,project:projectId(1),state:'paused',group:'Second'},{id:3,project:projectId(2),state:'idle',group:'First'}];
  await manualPolling(page);await reloadPage(page);await openVisualFilters(page);
  await addVisualCondition(page,page.locator('[data-filter-root]'),'group',['First']);
  const pending=await holdRequest(page,url=>url.pathname==='/agent-query'&&url.searchParams.get('search').includes('First'),'GET');
  await page.locator('#apply-agent-filter').click();await pending.started;
  await page.locator('[data-filter-value]').fill('Second');pending.release();await pending.remove();
  await page.waitForFunction(()=>!state.agentFilterDraft.pending);
  assert.equal(await page.locator('#agent-search').inputValue(),'');assert.equal(await page.locator('[data-filter-value]').inputValue(),'Second');
  await applyVisualFilters(page);assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[2]);
  await page.locator('[data-filter-value]').fill('First');
  const searchRace=await holdRequest(page,url=>url.pathname==='/agent-query'&&url.searchParams.get('search').includes('First'),'GET');
  await page.locator('#apply-agent-filter').click();await searchRace.started;
  await page.locator('#agent-search').fill('state:idle');await page.waitForFunction(()=>!agentSearchTimer&&currentAgentQuery()?.value&&state.agentBrowser[0]?.id===1&&!state.pages.agentBrowser.pending);
  searchRace.release();await searchRace.remove();await page.waitForFunction(()=>!state.agentFilterDraft.pending);
  assert.equal(await page.locator('#agent-search').inputValue(),'state:idle');assert.equal(await page.locator('#apply-agent-filter').isDisabled(),true);
  await page.locator('#cancel-agent-filter').click();await page.locator('[data-filter-value]').fill('paused');
  const projectRace=await holdRequest(page,url=>url.pathname==='/agent-query'&&url.searchParams.get('search').includes('paused'),'GET');
  await page.locator('#apply-agent-filter').click();await projectRace.started;
  await page.locator('#project-select').selectOption(projectId(2));await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0&&state.agentBrowser[0]?.id===3);
  projectRace.release();await projectRace.remove();await page.waitForFunction(()=>!state.agentFilterDraft.pending);
  assert.equal(await page.locator('#agent-search').inputValue(),'state:idle');assert.equal(await page.locator('[data-filter-value]').inputValue(),'paused');
  assert.equal(await page.locator('#apply-agent-filter').isDisabled(),true,'a draft from another project must be explicitly reset');
}));

test('exact query filters search all pages, preserve polling and expose editable removable chips', async () => fixture(async (page,data) => {
  data.pageLimit=1;
  data.agents=[{id:1,project:projectId(1),name:'Usage older',state:'paused',pause_reason:'limit',group:'Security review',harness:'codex',model:'model-one',effort:'high',task:'reentrancy'},{id:2,project:projectId(1),name:'Manual',state:'paused',pause_reason:'user'},{id:3,project:projectId(1),name:'Bulk manual',state:'paused',pause_reason:'all'},{id:4,project:projectId(1),name:'Restart',state:'paused',pause_reason:'restart'},{id:5,project:projectId(1),name:'Usage newer',state:'paused',pause_reason:'limit',group:'Security review',harness:'claude',model:'model-two',effort:'medium',task:'reentrancy'},...['working','idle','crashed','done','closed','replaced'].map((state,i)=>({id:6+i,project:projectId(1),name:state,state,task:'Security review reentrancy'})),{id:12,project:projectId(2),state:'paused',pause_reason:'limit'}];
  await manualPolling(page); await reloadPage(page); await page.locator('#agent-filters > summary').click();
  await page.locator('[data-agent-filter=active]').click(); await pickAgentFilter(page,'pause_reason',['limit']);
  assert.equal(await page.locator('[data-agent-filter=active]').getAttribute('aria-pressed'),'true');
  assert.equal(await page.locator('#agent-count').textContent(),'Showing 0 of 0 matches · 11 total');
  await page.locator('[data-agent-filter=all]').click();
  await page.waitForFunction(()=>state.pages.agentBrowser.total===2&&!state.pages.agentBrowser.pending);
  assert.equal(await page.locator('[data-agent-filter=all]').getAttribute('aria-pressed'),'true');
  assert.equal(await page.locator('#agent-count').textContent(),'Showing 1 of 2 matches · 11 total');
  assert.equal(await page.locator('[data-agent-count=attention]').textContent(),'2');
  assert.equal(await page.locator('#resume-project-count').textContent(),'(5)','bulk scope stays independent of filters');
  await page.locator('#page-overview [data-more=agentBrowser]').click(); await page.waitForFunction(()=>!state.pages.agentBrowser.pending);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(a=>a.id)),[5,1]);
  const query=await page.locator('#agent-search').inputValue();await page.evaluate(()=>refresh());assert.equal(await page.locator('#agent-search').inputValue(),query); assert.equal(await page.locator('#agent-filters').evaluate(el=>el.open),true);
  await page.locator('#agent-search').fill(`${query} older`); await page.waitForFunction(()=>!agentSearchTimer&&state.pages.agentBrowser.total===1&&!state.pages.agentBrowser.pending);
  assert.equal(await page.locator('#agents [data-agent]').getAttribute('data-agent'),'1');
  await page.locator('[data-remove-agent-clause="1"]').focus(); await page.locator('[data-remove-agent-clause="1"]').press('Enter'); await page.waitForFunction(()=>state.pages.agentBrowser.total===2&&!state.pages.agentBrowser.pending);
  assert.equal(await page.evaluate(()=>!!document.activeElement.closest('#agent-filter-chips')),true,'removing a focused chip keeps keyboard focus in the remaining filters');
  await pickAgentFilter(page,'pause_reason',['manual']); await page.waitForFunction(()=>state.agentBrowser[0]?.id===3&&!state.pages.agentBrowser.pending);
  await page.locator('#page-overview [data-more=agentBrowser]').click(); await page.waitForFunction(()=>!state.pages.agentBrowser.pending); assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(a=>a.id)),[3,2]);
  await pickAgentFilter(page,'pause_reason',['restart']); await page.waitForFunction(()=>state.agentBrowser[0]?.id===4&&!state.pages.agentBrowser.pending);
  await page.locator('#clear-agent-filters').focus(); await page.locator('#clear-agent-filters').press('Enter'); await page.waitForFunction(()=>state.pages.agentBrowser.total===11&&!state.pages.agentBrowser.pending);
  assert.equal(await page.locator('#agent-filters > summary').evaluate(el=>document.activeElement===el),true,'clearing every filter returns focus to the disclosure');
  assert.equal(await page.locator('#agent-filter-chips button').count(),0); assert.equal(data.requests.length,0);
  await page.locator('#agent-search').fill('group:"Security review" state:paused,crashed reentrancy'); await page.waitForFunction(()=>!agentSearchTimer&&state.pages.agentBrowser.total===2&&!state.pages.agentBrowser.pending);
  await pickAgentFilter(page,'provider',['codex']);assert.equal(await page.locator('#agent-count').textContent(),'Showing 1 of 1 matches · 11 total');
  await pickAgentFilter(page,'model',['model-one']);await pickAgentFilter(page,'effort',['high']);assert.equal(await page.locator('#agents [data-agent]').getAttribute('data-agent'),'1');
  await page.locator('[data-edit-agent-filter=state]').click();
  let stateNode=page.locator('.filter-condition').filter({has:page.locator('[data-filter-field] option:checked[value=state]')});
  assert.deepEqual(await stateNode.locator('[data-filter-value]').evaluateAll(inputs=>inputs.map(input=>input.value)),['crashed','paused']);
  await stateNode.locator('[data-filter-value]').first().fill('working');await page.locator('#cancel-agent-filter').click();
  stateNode=page.locator('.filter-condition').filter({has:page.locator('[data-filter-field] option:checked[value=state]')});
  assert.deepEqual(await stateNode.locator('[data-filter-value]').evaluateAll(inputs=>inputs.map(input=>input.value)),['crashed','paused'],'Reset restores the applied alternatives rather than applying partial edits');
  if(process.env.ACOM_UI_SCREENSHOT_DIR) {
    await page.evaluate(()=>{document.activeElement?.blur();window.scrollTo(0,0);});
    await page.setViewportSize({width:1440,height:1000}); await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'agent-filters-desktop.png'),fullPage:true});
    await page.setViewportSize({width:390,height:844}); assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true); await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'agent-filters-mobile.png'),fullPage:true});
    await openSidebar(page);await page.locator('[data-page=settings]').click(); await page.evaluate(()=>{document.activeElement?.blur();window.scrollTo(0,0);}); await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'preferences-mobile.png')});
  }
}));

test('changing query filters or project discards delayed list responses and clears obsolete cursors', async () => fixture(async (page,data) => {
  data.pageLimit=1; data.agents=[{id:1,project:projectId(1),state:'paused',pause_reason:'limit'},{id:2,project:projectId(1),state:'paused',pause_reason:'limit'},{id:3,project:projectId(1),state:'paused',pause_reason:'restart'},{id:4,project:projectId(2),state:'paused',pause_reason:'restart'}];
  await manualPolling(page); await reloadPage(page); await page.locator('#agent-filters > summary').click();
  const pending=await holdRequest(page,'**/agents?*search=pause_reason%3Alimit*','GET');
  await page.locator('#agent-search').fill('pause_reason:limit'); await pending.started;
  await page.locator('#agent-search').fill('pause_reason:restart'); await page.waitForFunction(()=>state.agentBrowser[0]?.id===3&&!state.pages.agentBrowser.pending);
  await page.locator('#project-select').selectOption(projectId(2)); await page.waitForFunction(()=>state.agentBrowser[0]?.id===4&&refreshPending===0);
  pending.release(); await pending.remove(); await page.waitForFunction(()=>!state.pages.agentBrowser.pending);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(a=>a.id)),[4]); assert.equal(await page.locator('#agent-search').inputValue(),'pause_reason:restart');
  assert.equal(await page.locator('#agent-count').textContent(),'Showing 1 of 1 matches · 1 total');
  assert.equal(await page.locator('#page-overview [data-more=agentBrowser]').isVisible(),false);
}));

test('Boolean query precedence, grouped alternatives and NOT include missing pause reasons correctly', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Idle reviewer',group:'Security review',state:'idle'},
    {id:2,project:projectId(1),name:'Limit reviewer',group:'Security review',state:'paused',pause_reason:'limit'},
    {id:3,project:projectId(1),name:'Manual reviewer',group:'Security review',state:'paused',pause_reason:'user'},
    {id:4,project:projectId(1),name:'Outside idle',group:'Other',state:'idle'},
    {id:5,project:projectId(1),name:'Outside limit',group:'Other',state:'paused',pause_reason:'limit'},
    {id:6,project:projectId(1),name:'Closed reviewer',group:'Security review',state:'closed'},
    {id:7,project:projectId(1),name:'Running reviewer',group:'Security review',state:'working',pause_reason:null}];
  await manualPolling(page);await reloadPage(page);
  const cases=[
    ['state:idle OR pause_reason:limit',[5,4,2,1]],
    ['group:"Security review" (state:idle OR pause_reason:limit)',[2,1]],
    ['state:idle OR pause_reason:limit group:"Security review"',[4,2,1]],
    ['state:paused NOT pause_reason:limit',[3]],
    ['NOT pause_reason:limit',[7,6,4,3,1]],
    ['NOT (state:closed OR state:working)',[5,4,3,2,1]],
    ['NOT NOT state:idle',[4,1]],
    ['state:idle pause_reason:limit',[]],
    ['group:a group:b',[]],
  ];
  for(const [query,ids] of cases) {
    await page.locator('#agent-search').fill(query);
    await page.waitForFunction(raw=>!agentSearchTimer&&currentAgentQuery()?.raw===raw&&!!currentAgentQuery()?.value&&state.pages.agentBrowser.scope===collectionPath('agentBrowser')&&!state.pages.agentBrowser.pending,query);
    assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),ids,query);
    assert.equal(await page.locator('#agent-query-error').isVisible(),false);
    assert.equal(await page.locator('[data-agent-count=all]').textContent(),String(ids.length));
    assert.equal(new Set(await page.locator('#agents [data-agent]').evaluateAll(rows=>rows.map(row=>row.dataset.agent))).size,ids.length);
  }
}));

test('advanced query chip opens the grouped visual tree without flattening it or changing category', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Idle reviewer',state:'idle',group:'Security review'},
    {id:2,project:projectId(1),name:'Quota reviewer',state:'paused',pause_reason:'limit',group:'Security review'},
    {id:3,project:projectId(1),name:'Outside idle',state:'idle',group:'Other'},
    {id:4,project:projectId(1),name:'Manual reviewer',state:'paused',pause_reason:'user',group:'Security review'}];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-agent-filter=active]').click();
  const raw='state:idle OR pause_reason:limit';await page.locator('#agent-search').fill(raw);
  await page.waitForFunction(()=>!agentSearchTimer&&!!currentAgentQuery()?.value&&state.pages.agentBrowser.scope===collectionPath('agentBrowser')&&state.pages.agentBrowser.total===2&&!state.pages.agentBrowser.pending);
  assert.equal(await page.locator('[data-agent-filter=active]').getAttribute('aria-pressed'),'true','a pause-reason OR branch must not reset the active category');
  assert.equal(await page.locator('[data-edit-agent-filter]').count(),0);
  assert.equal(await page.locator('[data-edit-agent-query]').count(),1);
  assert.match(await page.locator('[data-edit-agent-query]').textContent(),/state:.*idle.* OR pause_reason:.*limit/);
  await page.locator('[data-edit-agent-query]').click();
  assert.equal(await page.locator('#agent-filters').evaluate(el=>el.open),true);
  assert.equal(await page.locator('[data-filter-root] [data-filter-op]').first().inputValue(),'or');
  assert.equal(await page.locator('[data-filter-field]').count(),2);
  assert.equal(await page.locator('#agent-filter-builder').evaluate(el=>el.contains(document.activeElement)),true);
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#agent-search').inputValue(),raw);
  await page.locator('#agent-search').fill(`(${raw}) AND group:"Security review"`);
  await page.waitForFunction(()=>!agentSearchTimer&&!!currentAgentQuery()?.value&&!state.pages.agentBrowser.pending&&state.pages.agentBrowser.total===1);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[1]);
  assert.equal(await page.locator('[data-filter-root] [data-filter-op]').first().inputValue(),'and');
  assert.equal(await page.locator('[data-filter-op]').nth(1).inputValue(),'or');
  await pickAgentFilter(page,'group',['Other']);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[3]);
  assert.match(await page.locator('#agent-search').inputValue(),/\(.* OR .*\).* AND group:/);
  await pickAgentFilter(page,'group',['Security review']);
  assert.equal(await page.locator('[data-edit-agent-query]').count(),1);
  await page.locator('[data-agent-filter=all]').click();
  await page.waitForFunction(()=>state.pages.agentBrowser.scope===collectionPath('agentBrowser')&&state.pages.agentBrowser.total===2&&!state.pages.agentBrowser.pending);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[2,1]);
  await addVisualCondition(page,page.locator('[data-filter-root]'),'state',['working']);await applyVisualFilters(page);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[],'same-field additions AND the expression rather than overwriting its OR leaves');
  await page.locator('[data-agent-filter=active]').click();
  await page.locator('[data-clear-agent-filter=query]').click();
  await page.waitForFunction(()=>!state.pages.agentBrowser.pending&&state.pages.agentBrowser.total===2);
  assert.equal(await page.locator('#agent-search').inputValue(),'');
  assert.equal(await page.locator('[data-agent-filter=active]').getAttribute('aria-pressed'),'true','clearing the expression preserves the independent category');
  assert.equal(await page.locator('.filter-condition').count(),0);
  assert.equal(data.requests.length,0);
}));

test('Boolean query pagination and polling show every matching agent exactly once', async () => fixture(async (page,data) => {
  data.pageLimit=2;data.agents=Array.from({length:8},(_,index)=>({id:index+1,project:projectId(1),name:`Agent ${index+1}`,state:index%2?'paused':'idle',pause_reason:index%2?'limit':null}));
  await manualPolling(page);await reloadPage(page);await page.locator('#agent-search').fill('state:idle OR pause_reason:limit');
  await page.waitForFunction(()=>!agentSearchTimer&&!!currentAgentQuery()?.value&&state.pages.agentBrowser.scope===collectionPath('agentBrowser')&&state.pages.agentBrowser.total===8&&!state.pages.agentBrowser.pending);
  while(await page.locator('#page-overview [data-more=agentBrowser]').isVisible()) {
    await page.locator('#page-overview [data-more=agentBrowser]').click();await page.waitForFunction(()=>!state.pages.agentBrowser.pending);
  }
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[8,7,6,5,4,3,2,1]);
  await page.evaluate(()=>refresh());
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[8,7,6,5,4,3,2,1]);
  assert.equal(await page.locator('#agents [data-agent]').count(),8);
}));

test('quoted Boolean words and parentheses remain literal and long expression chips fit mobile', async () => fixture(async (page,data) => {
  const group='OR (draft) <img src=x onerror=alert(1)> '+ 'very-long-value-'.repeat(40);
  data.agents=[{id:1,project:projectId(1),name:'Literal OR (draft)',state:'idle',group},
    {id:2,project:projectId(1),name:'Another',state:'idle',group:'Other'},
    {id:3,project:projectId(1),name:'Literal AND NOT',state:'closed',group:'AND'}];
  await manualPolling(page);await reloadPage(page);await pickAgentFilter(page,'group',[group]);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[1]);
  const query=await page.locator('#agent-search').inputValue();
  await page.locator('#agent-search').fill(`(${query}) OR ("AND" "NOT")`);
  await page.waitForFunction(()=>!agentSearchTimer&&!!currentAgentQuery()?.value&&state.pages.agentBrowser.scope===collectionPath('agentBrowser')&&state.pages.agentBrowser.total===2&&!state.pages.agentBrowser.pending);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[3,1]);
  assert.equal(await page.locator('#agent-filter-chips img').count(),0,'query text cannot inject HTML');
  assert.match(await page.locator('[data-edit-agent-query]').textContent(),/<img src=x onerror=alert\(1\)>/);
  await page.setViewportSize({width:390,height:844});
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
  await page.locator('[data-edit-agent-query]').click();
  assert.equal(await page.locator('#agent-filter-builder').evaluate(el=>el.contains(document.activeElement)),true);
  await page.locator('#clear-agent-filters').click();await page.waitForFunction(()=>!state.pages.agentBrowser.pending);
  await pickAgentFilter(page,'group',['AND']);
  assert.equal(await page.locator('#agent-search').inputValue(),'group:"AND"');
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[3]);
}));

test('stale advanced chips cannot clear or focus a newer query and malformed expressions recover', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Idle',state:'idle'},{id:2,project:projectId(1),name:'Quota',state:'paused',pause_reason:'limit'}];
  await manualPolling(page);await reloadPage(page);await page.locator('#agent-search').fill('state:idle OR pause_reason:limit');
  await page.waitForFunction(()=>!agentSearchTimer&&!!currentAgentQuery()?.value&&!state.pages.agentBrowser.pending);
  await page.locator('#agent-search').blur();await selectText(page,'[data-edit-agent-query]');
  await page.evaluate(()=>{state.agentSearch='NOT state:idle';return refreshAgentBrowser();});
  assert.match(await page.locator('[data-edit-agent-query]').textContent(),/ OR /,'selected old expression remains until selection clears');
  await page.locator('[data-clear-agent-filter=query]').dispatchEvent('click');
  await page.locator('[data-edit-agent-query]').dispatchEvent('click');
  assert.equal(await page.evaluate(()=>state.agentSearch),'NOT state:idle');
  assert.equal(await page.locator('#agent-search').evaluate(el=>document.activeElement===el),false);
  await page.evaluate(()=>{getSelection().removeAllRanges();document.dispatchEvent(new Event('selectionchange'));});
  assert.match(await page.locator('[data-edit-agent-query]').textContent(),/^NOT /);
  await page.locator('#agent-search').fill('NOT (state:idle OR)');await page.waitForFunction(()=>!agentSearchTimer&&!!currentAgentQuery()?.error);
  assert.equal(await page.locator('#agents [data-agent]').count(),0);
  assert.equal(await page.locator('#page-overview [data-more=agentBrowser]').isVisible(),false);
  await page.evaluate(()=>refresh());assert.equal(await page.locator('#live-text').textContent(),'live');
  await page.locator('#agent-search').fill('NOT pause_reason:limit');await page.waitForFunction(()=>!agentSearchTimer&&state.agentBrowser[0]?.id===1&&!state.pages.agentBrowser.pending);
  assert.equal(await page.locator('#agent-query-error').isVisible(),false);
}));

test('literal values, alternatives and free words share one server query without rewriting typed input', async () => fixture(async (page,data) => {
  const group='Team, "Alpha" \\ review';
  data.agents=[{id:1,project:projectId(1),name:'Exact member',state:'crashed',group,harness:'codex',model:'custom:model',effort:'ultra',task:'reentrancy checks'},
    {id:2,project:projectId(1),name:'Task false positive',state:'crashed',group:'Different',harness:'codex',model:'custom:model',effort:'ultra',task:`${group} reentrancy checks`},
    {id:3,project:projectId(1),name:'Literal query text',state:'idle',group:null,task:'group:example reentrancy'},
    {id:4,project:projectId(1),name:'Another alternative',state:'paused',group:'Second team',harness:'claude',model:'other',effort:'high',task:'reentrancy'}];
  await manualPolling(page);await reloadPage(page);
  await pickAgentFilter(page,'group',[group,'Second team']);await pickAgentFilter(page,'state',['paused','crashed']);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[4,1]);
  assert.match(await page.locator('[data-edit-agent-filter=group]').textContent(),/Second team OR/);
  await pickAgentFilter(page,'model',['custom:model']);await pickAgentFilter(page,'effort',['ultra']);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[1]);
  let raw=`  group:${JSON.stringify(group)}   state:crashed,paused reentrancy  `;
  await page.locator('#agent-search').fill(raw);await page.waitForFunction(()=>!agentSearchTimer&&state.agentBrowser[0]?.id===1&&!state.pages.agentBrowser.pending);
  assert.equal(await page.locator('#agent-search').inputValue(),raw);assert.equal(await page.locator('#agent-search').evaluate(el=>document.activeElement===el),true);
  const calls=data.getRequests.filter(url=>url.startsWith('/agent-query?')&&new URL(url,'http://test').searchParams.get('search')===raw).length;
  await page.evaluate(()=>refresh());assert.equal(await page.locator('#agent-search').inputValue(),raw);
  assert.equal(data.getRequests.filter(url=>url.startsWith('/agent-query?')&&new URL(url,'http://test').searchParams.get('search')===raw).length,calls,'polling reuses server-validated clauses');
  await page.locator('#agent-search').fill('"group:example"');await page.waitForFunction(()=>!agentSearchTimer&&state.agentBrowser[0]?.id===3&&!state.pages.agentBrowser.pending);
  await page.locator('#agent-search').fill('ultra');await page.waitForFunction(()=>!agentSearchTimer&&state.pages.agentBrowser.total===0&&!state.pages.agentBrowser.pending);
  await page.locator('#clear-agent-filters').click();await page.waitForFunction(()=>!!currentAgentQuery()?.value&&!state.pages.agentBrowser.pending);
  await pickAgentFilter(page,'group',['']);assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[3]);
  assert.match(await page.locator('[data-edit-agent-filter=group]').textContent(),/Ungrouped/);
  await page.setViewportSize({width:390,height:844});
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
  assert.equal(await page.locator('#apply-agent-filter').isVisible(),true);
  assert.equal(data.requests.length,0);
}));

test('delayed query parsing cannot replace newer text, chips or selected-project results', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'First',group:'old',state:'idle'},{id:2,project:projectId(1),name:'Second',group:'new',state:'idle'},{id:3,project:projectId(2),name:'Elsewhere',group:'new',state:'idle'}];
  await manualPolling(page);await reloadPage(page);
  const pending=await holdRequest(page,url=>url.pathname==='/agent-query'&&url.searchParams.get('search')==='group:old','GET');
  await page.locator('#agent-search').fill('group:old');await pending.started;
  await page.locator('#agent-search').fill('group:new');await page.waitForFunction(()=>!agentSearchTimer&&state.agentBrowser[0]?.id===2&&!state.pages.agentBrowser.pending);
  await page.locator('#project-select').selectOption(projectId(2));await page.waitForFunction(()=>state.agentBrowser[0]?.id===3&&refreshPending===0);
  pending.release();await pending.remove();await page.waitForTimeout(50);
  assert.equal(await page.locator('#agent-search').inputValue(),'group:new');assert.match(await page.locator('[data-edit-agent-filter=group]').textContent(),/new/);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[3]);
}));

test('obsolete pause-reason parsing during a newer debounce cannot reset the selected category', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'New worker',state:'idle'},{id:2,project:projectId(1),name:'Paused',state:'paused',pause_reason:'limit'}];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-agent-filter=active]').click();
  const pending=await holdRequest(page,url=>url.pathname==='/agent-query'&&url.searchParams.get('search')==='pause_reason:limit','GET');
  await page.locator('#agent-search').fill('pause_reason:limit');await pending.started;
  await page.locator('#agent-search').fill('New');pending.release();await pending.remove();
  await page.waitForFunction(()=>!agentSearchTimer&&state.agentBrowser[0]?.id===1&&!state.pages.agentBrowser.pending);
  assert.equal(await page.locator('[data-agent-filter=active]').getAttribute('aria-pressed'),'true');assert.equal(await page.locator('#agent-search').inputValue(),'New');
}));

test('returning to a discarded in-flight query starts a fresh parse instead of remaining stuck', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Group worker',group:'Team',state:'idle'}];await manualPolling(page);await reloadPage(page);
  const pending=await holdRequest(page,url=>url.pathname==='/agent-query'&&url.searchParams.get('search')==='group:Team','GET');
  await page.locator('#agent-search').fill('group:Team');await pending.started;
  await page.evaluate(()=>{state.agentSearch='other';document.querySelector('#agent-search').value='other';clearTimeout(agentSearchTimer);agentSearchTimer=null;});
  pending.release();await pending.remove();await page.waitForFunction(()=>state.agentQuery?.raw==='group:Team'&&!state.agentQuery.pending);
  await page.locator('#agent-search').fill('group:Team');await page.waitForFunction(()=>!agentSearchTimer&&currentAgentQuery()?.value&&state.agentBrowser[0]?.id===1&&!state.pages.agentBrowser.pending);
  assert.equal(await page.locator('[data-edit-agent-filter=group]').count(),1);
  assert.equal(data.getRequests.filter(url=>url.startsWith('/agent-query?')&&new URL(url,'http://test').searchParams.get('search')==='group:Team').length,2);
}));

test('selected stale chips cannot edit or remove a different current query clause', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Group worker',group:'Team',state:'idle'},{id:2,project:projectId(1),name:'Other worker',group:'Elsewhere',state:'idle'}];
  await manualPolling(page);await reloadPage(page);await page.locator('#agent-search').fill('group:Team');
  await page.waitForFunction(()=>!agentSearchTimer&&state.agentBrowser[0]?.id===1&&!state.pages.agentBrowser.pending);
  await page.locator('#agent-search').blur();
  await selectText(page,'[data-edit-agent-filter=group]');
  await page.evaluate(()=>{state.agentSearch='provider:codex';return refreshAgentBrowser();});
  assert.equal(await page.locator('[data-edit-agent-filter=group]').count(),1,'selected old chip deliberately remains until selection clears');
  const errors=[];page.on('pageerror',error=>errors.push(error.message));
  await page.locator('[data-remove-agent-clause="0"]').dispatchEvent('click');
  assert.equal(await page.evaluate(()=>state.agentSearch),'provider:codex');
  await page.locator('[data-edit-agent-filter=group]').dispatchEvent('click');
  assert.equal(await page.locator('#agent-filters').evaluate(el=>el.open),false);
  await page.evaluate(()=>{getSelection().removeAllRanges();document.dispatchEvent(new Event('selectionchange'));});
  assert.equal(await page.locator('[data-edit-agent-filter=provider]').count(),1);assert.deepEqual(errors,[]);
}));

test('picker quoting preserves literal whitespace accepted by the shared query parser', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Tabbed group',group:'Line\tBreak',state:'idle'}];
  await manualPolling(page);await reloadPage(page);
  await page.locator('#agent-search').fill('group:"Line\tBreak"');
  await page.waitForFunction(()=>!agentSearchTimer&&state.agentBrowser[0]?.id===1&&!state.pages.agentBrowser.pending);
  await page.locator('[data-edit-agent-filter=group]').click();
  const input=page.locator('[data-filter-value]');assert.equal(await input.inputValue(),'Line\tBreak');
  await (await visibleControl(page,input)).fill('Line\tBreaks');await (await visibleControl(page,input)).fill('Line\tBreak');await applyVisualFilters(page);
  await page.waitForFunction(()=>!!currentAgentQuery()?.value&&!state.pages.agentBrowser.pending);
  assert.equal(await page.locator('#agent-search').inputValue(),'group:"Line\tBreak"');assert.equal(await page.locator('#agent-query-error').isVisible(),false);
  assert.equal(await page.evaluate(()=>quotedQueryValue('Line\nBreak')),'"Line\nBreak"');
  const quoted=await page.evaluate(()=>quotedQueryValue('Line\nBreak'));
  assert.equal(agentQueryFixture(`group:${quoted}`).clauses[0].values[0],'Line\nBreak');
}));

test('field-specific identity and task filters share visual and typed semantics without broad name matches',async()=>fixture(async(page,data)=>{
  data.agents=[
    {id:1,project:projectId(1),name:'Coordinator',state:'idle',task:'Review general work',launched_by:0,status:'Waiting for review'},
    {id:2,project:projectId(1),name:'Worker',state:'idle',task:'Ask Coordinator to review parser',launched_by:1,status:'Ready'},
    {id:3,project:projectId(1),name:'coordinator',state:'working',task:'Review parser',launched_by:1,status:'Waiting for review'},
  ];
  await manualPolling(page);await reloadPage(page);
  await page.locator('#agent-search').fill('name:"Coordinator"');
  await page.waitForFunction(()=>state.pages.agentBrowser?.total===1&&state.agentBrowser[0]?.id===1);
  await openVisualFilters(page);
  assert.equal(await page.locator('[data-filter-field]').inputValue(),'name');
  assert.equal(await page.locator('[data-filter-value]').inputValue(),'Coordinator');
  await page.locator('[data-filter-field]').selectOption('launched_by');
  await page.locator('[data-filter-value]').fill('1');
  await applyVisualFilters(page);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[3,2]);
  await page.locator('#agent-search').fill('task:"REVIEW PARSER" status:"waiting for"');
  await page.waitForFunction(()=>state.pages.agentBrowser?.total===1&&state.agentBrowser[0]?.id===3);
  await page.locator('#agent-search').fill('id:2');
  await page.waitForFunction(()=>state.pages.agentBrowser?.total===1&&state.agentBrowser[0]?.id===2);
  await page.locator('#agent-search').fill('launched_by:user');
  await page.waitForFunction(()=>state.pages.agentBrowser?.total===1&&state.agentBrowser[0]?.id===1);
}));

for (const width of [1600,1024]) for (const scenario of ['empty','populated','large-counts']) test(`agent quick filters align and wrap at ${width}px with ${scenario}`,async()=>fixture(async(page,data)=>{
  data.agents=scenario==='empty'?[]:['working','idle','paused','crashed','done','closed','replaced'].map((state,index)=>({id:index+1,project:projectId(1),name:`Worker ${state}`,state}));
  await manualPolling(page);await page.setViewportSize({width,height:900});await reloadPage(page);
  if(scenario==='large-counts')await page.locator('[data-agent-count]').evaluateAll(nodes=>nodes.forEach(node=>node.textContent='1,000,000'));
  await page.evaluate(()=>document.fonts.ready);
  const toolbar=page.locator('.agent-toolbar'),more=page.locator('.state-shortcuts > details > summary');
  if(process.env.ACOM_UI_SCREENSHOT_DIR){fs.mkdirSync(process.env.ACOM_UI_SCREENSHOT_DIR,{recursive:true});await toolbar.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`agent-quick-filters-${scenario}-${width}.png`)});}
  const check=async()=>toolbar.evaluate(root=>{
    const rect=node=>{const r=node.getBoundingClientRect();return {left:r.left,right:r.right,top:r.top,bottom:r.bottom,height:r.height};};
    const controls=[...root.querySelectorAll('[data-agent-filter],.state-shortcuts > details > summary')].filter(node=>node.getClientRects().length&&getComputedStyle(node).visibility!=='hidden');
    const boxes=controls.map(rect),bounds=rect(root);
    const filters=rect(root.querySelector('#agent-filters summary')),search=rect(root.querySelector('#agent-search'));
    const filterFits=filters.right-filters.left>=70 && filters.right<=bounds.right && filters.left>search.right && filters.bottom<=bounds.bottom;
    const counts=[...root.querySelectorAll('[data-agent-count]')].filter(node=>node.getClientRects().length);
    return {overflow:!filterFits||document.documentElement.scrollWidth>innerWidth||root.scrollWidth>root.clientWidth,
      outside:boxes.some(box=>box.left<bounds.left-1||box.right>bounds.right+1),
      overlaps:boxes.some((a,index)=>boxes.slice(index+1).some(b=>a.left<b.right-1&&a.right>b.left+1&&a.top<b.bottom-1&&a.bottom>b.top+1)),
      countOverflow:counts.some(node=>{const box=rect(node),button=rect(node.parentElement);return box.left<button.left||box.right>button.right||box.bottom>button.bottom;}),
      counts:counts.map(node=>node.textContent),heights:boxes.map(box=>box.height),first:rect(root.querySelector('[data-agent-filter=all]')),more:rect(root.querySelector('.state-shortcuts > details > summary'))};
  });
  const closed=await check();
  assert.equal(closed.overflow,false,'quick filters must not widen the viewport or toolbar');
  assert.equal(closed.outside,false,'quick filters stay within their container');
  assert.equal(closed.overlaps,false,'controls never overlap');
  assert.equal(closed.countOverflow,false,'full counts stay within their buttons');
  assert.ok(closed.heights.every(height=>height>=32),'every quick-filter control has a usable height');
  assert.ok(closed.heights.every(height=>Math.abs(height-32)<1),'buttons and By state share the same compact height');
  if(scenario==='large-counts')assert.ok(closed.counts.every(count=>count==='1,000,000'),'large counts remain exact, not truncated or abbreviated');
  assert.equal(await page.locator('[data-agent-filter]:visible').count(),4);
  if(scenario!=='large-counts')assert.ok(Math.abs(closed.more.top-closed.first.top)<1,'By state aligns with the main views');
  await more.focus();await more.press('Enter');assert.equal(await page.locator('.state-shortcuts > details').evaluate(node=>node.open),true);
  const expanded=await check();assert.equal(expanded.overflow,false);assert.equal(expanded.outside,false);assert.equal(expanded.overlaps,false);assert.equal(expanded.countOverflow,false);
  const terminals=await page.locator('[aria-label="Agent states"]').boundingBox();
  assert.equal(await page.locator('[data-agent-filter]:visible').count(),11);
  assert.ok(expanded.heights.every(height=>height===32));
  if(scenario==='large-counts')assert.ok(expanded.counts.every(count=>count==='1,000,000'));
  assert.ok(terminals.y>=expanded.more.bottom-1,'expanded states appear below the disclosure');
  assert.ok(Math.abs(terminals.x-expanded.first.left)<1,'expanded states start at the row edge, not in a floating right column');
  if(process.env.ACOM_UI_SCREENSHOT_DIR)await toolbar.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`agent-quick-filters-${scenario}-${width}-expanded.png`)});
  await page.locator('[data-agent-filter=closed]').click();await page.waitForFunction(()=>state.agentFilter==='closed'&&!state.pages.agentBrowser.pending);
  assert.equal(await page.locator('[data-agent-filter][aria-pressed=true]').count(),1);
  assert.equal(await more.textContent(),'Closed');
  assert.equal(await more.evaluate(node=>node===document.activeElement),true);
  await more.press('Space');assert.equal(await page.locator('#agent-states').evaluate(node=>node.open),true);
  await more.press('Space');assert.equal(await page.locator('#agent-states').evaluate(node=>node.open),false);
  assert.match(await page.locator('#agent-filter-chips').textContent(),/closed/i,'the selected terminal state remains visible when collapsed');
}));

for (const width of [320,390]) test(`phone agent view preserves category, query and counts on resize at ${width}px`, async () => fixture(async (page,data) => {
  data.agents=designAgents();
  await manualPolling(page);
  await page.setViewportSize({width,height:780});
  await reloadPage(page);
  const picker=page.getByLabel('Agent view',{exact:true});
  assert.equal(await picker.isVisible(),true);
  assert.equal(await picker.locator('option').count(),11);
  assert.equal(await picker.locator('option[value=crashed]').textContent(),'Crashed (1)');
  await picker.selectOption('crashed');
  await page.waitForFunction(()=>state.agentBrowser.length===1 && state.agentBrowser[0].state==='crashed');
  const search=page.getByRole('searchbox',{name:'Search agents'});
  await search.fill('name:"does not match"');
  await page.waitForFunction(()=>document.querySelector('#compact-agent-view option:checked').textContent==='Crashed (0)');
  await page.setViewportSize({width:1280,height:800});
  assert.equal(await picker.isVisible(),false);
  assert.equal(await page.locator('[data-agent-filter=crashed]').getAttribute('aria-pressed'),'true');
  await page.locator('[data-agent-filter=all]').click();
  await page.setViewportSize({width,height:780});
  assert.equal(await picker.inputValue(),'all');
  assert.equal(await search.inputValue(),'name:"does not match"');
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
}));

test('state shortcuts replace summary views rather than stacking incompatible categories and keep whole-project counts',async()=>fixture(async(page,data)=>{
  data.pageLimit=2;
  data.agents=['working','idle','paused','crashed','done','closed','replaced'].map((state,index)=>({id:index+1,project:projectId(1),name:`Worker ${state}`,state,group:'Team'}));
  await manualPolling(page);await reloadPage(page);
  for(const state of ['working','idle','paused','crashed']) {
    assert.equal(await page.locator(`[data-agent-count=${state}]`).textContent(),'1');
    await selectExactState(page,state);
    await page.waitForFunction(expected=>state.pages.agentBrowser?.scope===collectionPath('agentBrowser')&&state.agentBrowser.length===1&&state.agentBrowser[0]?.state===expected,state);
    assert.equal(await page.locator('[data-agent-filter][aria-pressed=true]').count(),1);
    assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.state)),[state]);
    assert.match(await page.locator('#agent-count').textContent(),/1 of 1 matches.*7 total/);
  }
  await page.locator('.state-shortcuts > details > summary').click();
  await page.locator('[data-agent-filter=closed]').click();
  await page.waitForFunction(()=>state.agentBrowser.length===1&&state.agentBrowser[0]?.state==='closed');
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.state)),['closed']);
  await page.locator('[data-agent-filter=active]').click();
  await page.waitForFunction(()=>state.pages.agentBrowser?.scope===collectionPath('agentBrowser')&&state.agentBrowser.length===2);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.state)),['idle','working']);
  assert.equal(await page.locator('[data-agent-filter=closed]').getAttribute('aria-pressed'),'false');
}));

test('crash type filters match only current crashes, retain unknown classification and import into the visual builder',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Transport failure',state:'crashed',failure_kind:'transport'},{id:2,project:projectId(1),name:'Unclassified failure',state:'crashed'},{id:3,project:projectId(1),name:'Recovered worker',state:'idle',failure_kind:'transport'}];
  await manualPolling(page);await reloadPage(page);await page.locator('#agent-search').fill('failure_kind:transport');
  await page.waitForFunction(()=>state.pages.agentBrowser?.total===1&&state.agentBrowser[0]?.id===1);
  await openVisualFilters(page);assert.equal(await page.locator('[data-filter-field]').inputValue(),'failure_kind');
  await page.locator('[data-filter-value]').fill('unknown');await applyVisualFilters(page);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[2]);
}));

test('Overview loads all matching agents in bounded pages and collapses independently of both lock panels',async()=>fixture(async(page,data)=>{
  data.pageLimit=4;
  data.agents=Array.from({length:30},(_,i)=>({id:i+1,project:projectId(1),name:`Worker ${i+1}`,state:i%2?'closed':'idle'}));
  await manualPolling(page);await reloadPage(page);
  await selectExactState(page,'idle');
  const more=page.locator('[data-more=agentBrowser]'),all=page.locator('#load-all-agents');
  await more.click();
  await page.waitForFunction(()=>document.querySelectorAll('#agents [data-agent]').length===8);
  assert.equal(await all.innerText(),'Load all matches');
  await all.click();
  await page.waitForFunction(()=>document.querySelectorAll('#agents [data-agent]').length===15 && !allAgentPages);
  const ids=await page.locator('#agents [data-agent]').evaluateAll(nodes=>nodes.map(node=>Number(node.dataset.agent)).sort((a,b)=>a-b));
  assert.deepEqual(ids,data.agents.filter(a=>a.state==='idle').map(a=>a.id));
  assert.equal(await more.isHidden(),true);assert.equal(await all.isHidden(),true);
  await page.getByRole('button',{name:'Collapse agents'}).click();await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#agent-panel-body').isHidden(),true);
  for(const title of ['Project locks','Global locks'])assert.equal(await page.getByRole('heading',{name:title,exact:true}).isVisible(),true);
  assert.equal(await page.getByRole('button',{name:'Create shared lock'}).isVisible(),true);
  await page.getByRole('button',{name:'Expand agents'}).click();
  assert.equal(await page.locator('#agents [data-agent]').count(),15);
  const requests=data.getRequests.map(url=>new URL(url,'http://fixture')).filter(url=>url.searchParams.get('category')==='idle'&&url.searchParams.has('before'));
  assert.ok(requests.length>=3);
  assert.ok(requests.every(url=>url.searchParams.get('limit')==='50'&&url.searchParams.get('max_bytes')==='16000'));
}));

test('stopping Load all or switching filters discards pending pages and permits a fresh load',async()=>fixture(async(page,data)=>{
  data.pageLimit=3;
  data.agents=Array.from({length:14},(_,i)=>({id:i+1,project:projectId(1),name:'Worker',state:i%2?'paused':'idle'}));
  await manualPolling(page);await reloadPage(page);
  const all=page.locator('#load-all-agents');
  for (const action of ['stop','filter']) {
    const held=await holdRequest(page,url=>url.pathname==='/agents' && url.searchParams.has('before') && url.searchParams.get('category')==='all','GET');
    try {
      await all.click();await held.started;
      if(action==='stop')await page.getByRole('button',{name:'Stop loading'}).click();
      else await selectExactState(page,'paused');
      held.release();
      await page.waitForFunction(()=>!allAgentPages&&!state.pages.agentBrowser.pending);
      assert.equal(await page.locator('#agents [data-agent]').count(),3);
    } finally {held.release();await held.remove();}
  }
  await all.click();await page.waitForFunction(()=>!allAgentPages&&!state.pages.agentBrowser.has_more);
  assert.equal(await page.locator('#agents [data-agent]').count(),7);
}));

test('paging the selected-agent picker keeps its search, focus and scope',async()=>fixture(async(page,data)=>{
  data.pageLimit=2;
  data.agents=Array.from({length:5},(_,i)=>({id:i+1,project:projectId(1),name:`Worker ${i+1}`,state:'idle'}));
  await manualPolling(page);await reloadPage(page);await openLaunch(page);
  await page.locator('#launch-permissions > summary').click();
  const scope=await openGrantScope(page,'selected',true), picker=scope.locator('.permission-picker'), search=picker.getByLabel('Find agents');
  await picker.locator('summary').click();await search.fill('Worker');
  assert.equal(await picker.locator('[data-permission-candidate]:visible').count(),2);
  await picker.getByRole('button',{name:'Load more agents'}).click();
  await page.waitForFunction(()=>document.querySelector('#launch-permission-rules .permission-picker').querySelectorAll('[data-permission-candidate]').length===4);
  assert.equal(await search.inputValue(),'Worker');
  assert.equal(await search.evaluate(node=>document.activeElement===node),true);
  assert.equal(await scope.locator('[data-permission-state]:checked').count(),0);
}));

test('storage breakdown compares each category to its own total and withholds bars for incomplete scans',async()=>fixture(async(page,data)=>{
  const project=projectId(1),bytes={project:8192,project_core:2048,project_logs:4096,project_metrics:0,project_native:0,all_project_logs:4096,database:8192,metrics:0,native:0,trash:0,other:4096,total:16384};
  data.storageReports={[project]:{home:'/workspace/fixtures',project,started_at:1720000000,completed_at:1720000001,complete:true,limited:false,entries:8,skipped:0,bytes}};
  await manualPolling(page);await reloadPage(page);
  await page.locator('[data-page=storage]').click();
  await page.locator('#storage-calculate').click();await page.locator('#storage-report').waitFor();
  const share=id=>page.locator('#storage-'+id).evaluate(el=>el.style.getPropertyValue('--share'));
  assert.equal(await share('project-logs'),'50%');
  assert.equal(await share('all-projects'),'25%');
  assert.equal(await page.locator('#storage-project-other').textContent(),'2 KiB');
  for(const width of [1440,360]){
    await page.setViewportSize({width,height:850});
    assert.ok(await page.locator('#storage-panel').evaluate(el=>el.scrollWidth<=el.clientWidth));
    const report=await page.locator('#storage-report').boundingBox();
    const totals=await page.locator('.storage-sizes').evaluateAll(nodes=>nodes.map(n=>n.getBoundingClientRect().toJSON()));
    assert.equal(totals[0].top===totals[1].top,width===1440);
    assert.ok(Math.abs(totals[1].right-(report.x+report.width))<1);
    if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`storage-report-${width}.png`),fullPage:true});
  }
  data.storageReports[project].complete=false;
  await page.locator('#storage-calculate').click();await page.locator('#storage-status').filter({hasText:'Partial'}).waitFor();
  assert.equal(await share('project-logs'),'');
  assert.equal(await share('all-projects'),'');
  assert.equal(await page.locator('#storage-project-other').textContent(),'At least 2 KiB');
}));

test('Overview leads with full-project attention and opens its filtered task directory',async()=>fixture(async(page,data)=>{
  data.pageLimit=1;
  data.agents=[
    {id:1,project:projectId(1),name:'Paused review',state:'paused',pause_reason:'manual',task:'Review the draft'},
    {id:2,project:projectId(1),name:'Active work',state:'working',status:'Checking results'},
    {id:3,project:projectId(1),name:'Failed work',state:'crashed',problem:'Needs another model'},
  ];
  await manualPolling(page);await reloadPage(page);
  const attention=page.locator('#overview-attention');
  assert.match(await attention.locator('#attention-title').textContent(),/2 agents need review/);
  assert.match(await attention.locator('#attention-description').textContent(),/1 crashed · 1 paused/);
  assert.equal(await attention.getAttribute('data-state'),'review');
  const action=page.locator('#review-attention');
  assert.equal(await action.getAttribute('aria-controls'),'agents');
  await page.locator('#toggle-agents').click();
  assert.equal(await page.locator('#agent-panel-body').isVisible(),false);
  await action.click();
  await page.waitForFunction(()=>state.agentFilter==='attention'&&state.pages.agentBrowser?.total===2);
  assert.equal(await page.locator('#agent-panel-body').isVisible(),true);
  assert.equal(await page.locator('#agent-search').evaluate(node=>document.activeElement===node),true);
  assert.match(await page.locator('#agent-count').textContent(),/2 matches.*3 total/);
  await page.locator('#agent-search').fill('Failed');
  assert.match(await attention.locator('#attention-description').textContent(),/current search still applies/);
  await action.click();
  assert.equal(await page.locator('#agent-search').inputValue(),'Failed');
  await page.waitForFunction(()=>state.agentFilter==='attention'&&state.pages.agentBrowser?.total===1);
  data.agents=[{id:4,project:projectId(1),name:'Quiet worker',state:'idle',task:'Awaiting review'}];
  await page.evaluate(()=>refresh());
  assert.equal(await attention.getAttribute('data-state'),'clear');
  assert.match(await attention.locator('#attention-title').textContent(),/No agents need review/);
  assert.equal(await action.isVisible(),false);
}));
