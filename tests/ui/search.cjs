const {
  test, assert, fs, path, projectId, fixture, reloadPage, visibleControl, openSidebar, incoming,
  conversation, submitMessageSearch, holdRequest, manualPolling
} = require('./helpers.cjs');

test('message search covers complete project history, distinguishes literal numbers from IDs and never acknowledges previews',async()=>fixture(async(page,data)=>{
  data.pageLimit=2;
  data.threads=[
    conversation([incoming(1,'First matching needle'),incoming(2,'Text containing 83'),incoming(3,'Unrelated latest text')],{id:1,title:'Older conversation'}),
    conversation([incoming(83,'Exact ID target without numeric text'),incoming(84,'Second matching needle')],{id:2,title:'Private conversation',private:true,joinable:false,members:[2]}),
    conversation([incoming(85,'Other project matching needle')],{project:projectId(2)}),
  ];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('#open-message-search').click();
  await submitMessageSearch(page,{query:'needle'});
  await page.locator('[data-message-result="84"]').waitFor();await page.locator('[data-message-result="1"]').waitFor();
  assert.equal(await page.locator('#message-search-results [data-message-result]').count(),2);
  assert.match(await page.locator('#message-search-results').textContent(),/Private conversation.*Older conversation/s);
  assert.equal(await page.locator('#message-search-results [data-message-result="85"]').count(),0,'the other project is excluded');
  assert.deepEqual(data.reads,{});assert.equal(data.requests.length,0,'previews do not join threads, read messages or change marks');
  await submitMessageSearch(page,{query:'83'});await page.locator('[data-message-result="2"]').waitFor();
  assert.equal(await page.locator('[data-message-result="83"]').count(),0,'numeric text is not implicit ID lookup');
  await submitMessageSearch(page,{query:'83',mode:'id'});await page.locator('[data-message-result="83"]').waitFor();
  assert.equal(await page.locator('#message-search-results [data-message-result]').count(),1);
  assert.deepEqual(data.reads,{});assert.equal(data.requests.length,0);
}));

test('message search within a thread preserves the open conversation and its unsent draft until a result is opened',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([]),conversation([incoming(2,'Find matching text')],{id:2,title:'Other thread'})];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('Retain my unsent draft');await page.locator('#thread-message-search').click();
  assert.equal(await page.locator('#message-search-form [name=scope]').inputValue(),'thread');
  await submitMessageSearch(page,{query:'matching'});
  await page.waitForFunction(()=>/no .*match|0 .*result/i.test(document.querySelector('#message-search-status').textContent+' '+document.querySelector('#message-search-results').textContent));
  assert.equal(await page.evaluate(()=>state.selectedThread),1);
  await submitMessageSearch(page,{query:'matching',scope:'all'});await page.locator('[data-message-result="2"]').waitFor();
  assert.equal(await page.evaluate(()=>state.selectedThread),1,'showing other-thread previews does not switch conversations');
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Retain my unsent draft');
  await page.locator('[data-close-search]').first().click();
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Retain my unsent draft');
  assert.equal(data.requests.length,0);
}));

test('reopening message search with a different scope clears results and cursors rather than relabeling old matches',async()=>fixture(async(page,data)=>{
  data.pageLimit=2;data.threads=[conversation([]),conversation([incoming(1,'Needle'),incoming(2,'Needle'),incoming(3,'Needle')],{id:2})];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  await page.locator('#open-message-search').click();await submitMessageSearch(page,{query:'Needle'});await page.locator('[data-message-result="3"]').waitFor();
  assert.equal(await page.locator('#message-search-more').isVisible(),true);
  await page.locator('[data-close-search]').click();await page.locator('#thread-message-search').click();
  assert.equal(await page.locator('#message-search-form [name=scope]').inputValue(),'thread');
  assert.equal(await page.locator('#message-search-results [data-message-result]').count(),0,'global matches are not presented as within-thread matches');
  assert.equal(await page.locator('#message-search-more').isVisible(),false);assert.equal(await page.locator('#message-search-previous').isVisible(),false);
  assert.equal(data.requests.length,0);
}));

test('repeating an identical message search after clearing or reopening renders its matches instead of an empty cached panel',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([incoming(1,'Matching needle')])];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('#open-message-search').click();
  await submitMessageSearch(page,{query:'needle'});await page.locator('[data-message-result="1"]').waitFor();
  await submitMessageSearch(page,{query:'needle'});await page.waitForFunction(()=>document.querySelector('#message-search-results').getAttribute('aria-busy')==='false');
  assert.equal(await page.locator('[data-message-result="1"]').count(),1,'clearing an input does not leave an obsolete cached HTML equality');
  await page.locator('[data-close-search]').click();await page.locator('#open-message-search').click();
  await submitMessageSearch(page,{query:'needle'});await page.waitForFunction(()=>document.querySelector('#message-search-results').getAttribute('aria-busy')==='false');
  assert.equal(await page.locator('[data-message-result="1"]').count(),1,'reopening the dialog can render the exact same successful result again');
  assert.equal(data.requests.length,0);
}));

test('message search filters sender, dates and selected threads and renders untrusted snippets as text',async()=>fixture(async(page,data)=>{
  const at=Math.floor(new Date('2026-01-02T12:00:00').getTime()/1000);
  data.threads=[
    conversation([{...incoming(1,'Needle <img src=x onerror=alert(1)>'),at,sender:2},{...incoming(2,'Needle wrong sender'),at,sender:1},{...incoming(3,'Needle outside date'),at:at-86400,sender:2}],{id:1,title:'<img src=x onerror=alert(1)> title'}),
    conversation([{...incoming(4,'Needle outside thread'),at,sender:2}],{id:2}),
  ];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('#open-message-search').click();
  await submitMessageSearch(page,{query:'needle',sender:'2',from:'2026-01-02T00:00',to:'2026-01-02T23:59',threads:'1'});
  await page.locator('[data-message-result="1"]').waitFor();
  assert.equal(await page.locator('#message-search-results [data-message-result]').count(),1);
  assert.equal(await page.locator('#message-search-results img').count(),0);
  assert.match(await page.locator('#message-search-results').textContent(),/<img src=x onerror=alert\(1\)>/);
  const query=new URL(data.getRequests.filter(url=>url.startsWith('/messages/search?')).at(-1),'http://test').searchParams;
  assert.equal(query.get('sender'),'2');assert.equal(query.get('threads'),'1');
  assert.equal(Number(query.get('from')),Math.floor(new Date('2026-01-02T00:00').getTime()/1000));
  assert.equal(Number(query.get('to')),Math.floor(new Date('2026-01-02T23:59').getTime()/1000));
  assert.match(await page.locator('#message-search-form details > summary').textContent(),/4 set/);
  await page.locator('#message-search-clear-filters').click();
  assert.ok(await page.locator('#message-search-form').evaluate(form=>form.checkValidity()),'cleared optional dates permit resubmission');
  for(const name of ['sender','from','to','threads'])assert.equal(await page.locator(`#message-search-form [name=${name}]`).inputValue(),'');
  assert.equal(await page.locator('#message-search-form [name=query]').inputValue(),'needle');
  assert.equal(await page.locator('#message-search-results [data-message-result]').count(),0,'clearing filters invalidates previous results rather than relabeling them');
  await submitMessageSearch(page,{query:'needle'});await page.waitForFunction(()=>document.querySelectorAll('#message-search-results [data-message-result]').length===4);
  assert.doesNotMatch(await page.locator('#message-search-form details > summary').textContent(),/set/);
  assert.equal(data.requests.length,0);
}));

test('message search pages without duplicate results or admitting messages beyond its captured boundary',async()=>fixture(async(page,data)=>{
  data.pageLimit=2;data.threads=[conversation(Array.from({length:7},(_,index)=>incoming(index+1,'Matching needle')))];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('#open-message-search').click();
  await submitMessageSearch(page,{query:'needle'});await page.locator('[data-message-result="7"]').waitFor();
  assert.deepEqual(await page.locator('#message-search-results [data-message-result]').evaluateAll(nodes=>nodes.map(node=>Number(node.dataset.messageResult))),[7,6]);
  data.threads[0].messages.push(incoming(8,'New matching needle'));
  await page.locator('#message-search-more').click();await page.locator('[data-message-result="5"]').waitFor();
  assert.deepEqual(await page.locator('#message-search-results [data-message-result]').evaluateAll(nodes=>nodes.map(node=>Number(node.dataset.messageResult))),[5,4]);
  assert.equal(await page.locator('[data-message-result="8"]').count(),0);
  await page.locator('#message-search-previous').click();await page.locator('[data-message-result="7"]').waitFor();
  assert.deepEqual(await page.locator('#message-search-results [data-message-result]').evaluateAll(nodes=>nodes.map(node=>Number(node.dataset.messageResult))),[7,6]);
  assert.equal(data.requests.length,0);
}));

test('stale message search responses cannot overwrite a newer query or another project',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([incoming(1,'First needle'),incoming(2,'Second needle')]),conversation([incoming(1,'Other project needle')],{project:projectId(2)})];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('#open-message-search').click();
  const held=await holdRequest(page,url=>url.pathname==='/messages/search'&&url.searchParams.get('text')==='First','GET');
  await (await visibleControl(page,'#message-search-form [name=query]')).fill('First');await page.locator('#message-search-form').evaluate(form=>form.requestSubmit());await held.started;
  await (await visibleControl(page,'#message-search-form [name=query]')).fill('Second');
  const busyAfterEdit=await page.locator('#message-search-results').getAttribute('aria-busy');
  await page.locator('#message-search-form').evaluate(form=>form.requestSubmit());
  await page.locator('[data-message-result="2"]').waitFor();held.release();await held.remove();
  assert.equal(busyAfterEdit,'false','editing a pending search clears the previous busy state');
  assert.equal(await page.locator('[data-message-result="1"]').count(),0);assert.equal(await page.locator('#message-search-form [name=query]').inputValue(),'Second');
  const another=await holdRequest(page,url=>url.pathname==='/messages/search'&&url.searchParams.get('text')==='needle','GET');
  await (await visibleControl(page,'#message-search-form [name=query]')).fill('needle');await page.locator('#message-search-form').evaluate(form=>form.requestSubmit());await another.started;
  await page.evaluate(project=>{document.querySelector('#project-select').value=project;document.querySelector('#project-select').dispatchEvent(new Event('change',{bubbles:true}));},projectId(2));
  await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);another.release();await another.remove();
  assert.equal(await page.locator('[data-message-result="2"]').count(),0,'the old project results cannot survive switching scope');
  assert.equal(data.requests.length,0);
}));

test('thread title, exact ID and all-or-any member filters apply to the entire collection before paging',async()=>fixture(async(page,data)=>{
  data.pageLimit=2;data.agents=[1,2,3].map(id=>({id,project:projectId(1),name:`Reviewer ${id}`,state:'idle'}));
  data.threads=[conversation([],{id:1,title:'Old needle',members:[0,1,2]}),conversation([],{id:2,title:'Recent 17 title',members:[0,1]}),conversation([],{id:3,title:'Another recent',members:[0,2]}),conversation([],{id:17,title:'Exact thread',members:[0,3]})];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();
  await page.locator('#thread-search').fill('needle');await page.locator('#thread-list [data-thread="1"]').waitFor();
  assert.equal(await page.locator('#thread-list [data-thread]').count(),1);assert.equal(await page.locator('#thread-count').textContent(),'1');
  await page.locator('#thread-search').fill('17');await page.locator('#thread-list [data-thread="2"]').waitFor();
  assert.equal(await page.locator('#thread-list [data-thread="17"]').count(),0,'title text remains a literal title search');
  await page.locator('#thread-search-filters > summary').click();await page.locator('#thread-search-id').fill('17');
  await page.locator('#thread-list [data-thread="17"]').waitFor();assert.equal(await page.locator('#thread-search').inputValue(),'');
  assert.match(await page.locator('#thread-search-filters > summary').textContent(),/1 active/);
  await page.locator('#thread-search-id').fill('');await page.locator('#thread-member-filter').fill('1,2');
  await page.locator('#thread-list [data-thread="1"]').waitFor();assert.equal(await page.locator('#thread-count').textContent(),'1');
  await page.locator('#thread-member-match').selectOption('any');await page.waitForFunction(()=>document.querySelector('#thread-count').textContent==='3');
  assert.equal(await page.locator('#thread-list [data-thread="17"]').count(),0);
  const query=new URL(data.getRequests.filter(url=>url.startsWith('/threads?')).at(-1),'http://test').searchParams;
  assert.equal(query.get('members'),'1,2');assert.equal(query.get('member_match'),'any');
  assert.equal(data.requests.length,0);
}));

test('agent details page current thread memberships and View all opens an exact server member filter',async()=>fixture(async(page,data)=>{
  data.pageLimit=2;data.agents=[{id:1,project:projectId(1),name:'Reviewer',state:'idle'}];
  data.threads=[conversation([],{id:1,title:'One'}),conversation([],{id:2,title:'Two'}),conversation([],{id:3,title:'Three'}),conversation([],{id:4,title:'Former membership',members:[0,2]})];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-action=details]').click();
  await (await visibleControl(page,'#agent-threads > summary')).click();await page.locator('#agent-threads-items [data-agent-thread]').first().waitFor();
  assert.equal(await page.locator('#agent-threads-items [data-agent-thread]').count(),2);
  assert.match(await page.locator('#agent-threads > summary').textContent(),/3/);
  await (await visibleControl(page,'#agent-threads-more')).click();await page.waitForFunction(()=>document.querySelectorAll('#agent-threads-items [data-agent-thread]').length===3);
  assert.doesNotMatch(await page.locator('#agent-threads-items').textContent(),/Former membership/);
  await (await visibleControl(page,'#agent-threads-view-all')).click();await page.waitForFunction(()=>document.querySelector('#page-threads').classList.contains('active')&&document.querySelector('#thread-count').textContent==='3');
  assert.equal(await page.locator('#agent-dialog').evaluate(dialog=>dialog.open),false);
  assert.equal(await page.locator('#thread-member-filter').inputValue(),'1');
  assert.equal(await page.locator('[data-thread-filter=all]').getAttribute('aria-pressed'),'true');
  const query=new URL(data.getRequests.filter(url=>url.startsWith('/threads?')).at(-1),'http://test').searchParams;
  assert.equal(query.get('members'),'1');assert.equal(query.get('category'),'all');
  assert.equal(data.requests.length,0);
}));

for(const width of [1600,390,320])test(`thread and message search remain usable at ${width}px with bounded controls and rich results`,async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Reviewer with a long readable name',state:'idle'}];
  data.threads=[conversation([incoming(1,'Search needle with aVeryLongUnbrokenToken'.repeat(10))],{title:'Review with a long readable conversation title'})];data.reads[1]=1;
  await manualPolling(page);await page.setViewportSize({width,height:900});await reloadPage(page);await openSidebar(page);await page.locator('[data-page=threads]').click();
  assert.equal(await page.locator('#thread-search-filters').evaluate(details=>details.open),false,'advanced member controls start collapsed');
  await page.locator('#thread-search-filters > summary').click();
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
  await page.locator('#open-message-search').click();await submitMessageSearch(page,{query:'needle'});await page.locator('[data-message-result="1"]').waitFor();
  const bounds=await page.locator('#message-search-dialog').evaluate(dialog=>({width:dialog.getBoundingClientRect().width,height:dialog.getBoundingClientRect().height,overflow:dialog.scrollWidth>dialog.clientWidth,viewportWidth:innerWidth,viewportHeight:innerHeight}));
  assert.ok(bounds.width<=bounds.viewportWidth&&bounds.height<=bounds.viewportHeight);assert.equal(bounds.overflow,false,'long snippets wrap inside the dialog');
  assert.ok(await page.locator('#message-search-results').getAttribute('aria-label'));
  assert.equal(data.requests.length,0);
  if(process.env.ACOM_UI_SCREENSHOT_DIR) {
    fs.mkdirSync(process.env.ACOM_UI_SCREENSHOT_DIR,{recursive:true});
    await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`message-search-${width}.png`)});
  }
  await page.keyboard.press('Escape');await page.waitForFunction(()=>!document.querySelector('#message-search-dialog').open);
  await page.locator('#thread-search-filters > summary').click();await page.locator('[data-thread="1"]').click();await page.locator('[data-message="1"]').waitFor();
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true,'persisted message reference controls fit the conversation');
  if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`message-reference-${width}.png`)});
  if(width===320) {
    await page.emulateMedia({colorScheme:'dark'});await page.locator('#thread-message-search').click();await submitMessageSearch(page,{query:'needle'});await page.waitForFunction(()=>document.querySelector('#message-search-results').getAttribute('aria-busy')==='false');
    assert.equal(await page.locator('[data-message-result="1"]').count(),1,'reopening search in dark mode still renders unchanged matches');
    assert.equal(await page.locator('#message-search-results mark').count()>0,true);
    assert.equal(await page.locator('#message-search-dialog').evaluate(dialog=>dialog.scrollWidth<=dialog.clientWidth),true);
    if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'message-search-dark-320.png')});
  }
}));

test('workspace thread search scopes participation filters without discarding an open conversation draft', async () => fixture(async (page,data) => {
  data.threads=[
    conversation([],{id:1,title:'Design review'}),
    conversation([],{id:2,title:'Review between agents',members:[1,2]}),
    conversation([],{id:3,title:'Release plan'}),
  ];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('Keep the design notes');
  const search=page.locator('#thread-search');
  assert.ok(await search.getAttribute('aria-label') || await search.evaluate(el=>el.labels?.length));
  await search.fill('REVIEW');
  await page.waitForFunction(()=>document.querySelectorAll('#thread-list [data-thread]').length===1);
  assert.equal(await page.locator('#thread-list [data-thread]').count(),1);
  await page.locator('[data-thread-filter=all]').click();
  await page.waitForFunction(()=>document.querySelectorAll('#thread-list [data-thread]').length===2);
  assert.equal(await page.locator('#thread-list [data-thread]').count(),2);
  await page.locator('[data-thread-filter=agents]').click();
  await page.locator('#thread-list [data-thread="2"]').waitFor();
  assert.equal(await page.locator('#thread-list [data-thread="2"]').count(),1);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Keep the design notes');
  await search.fill('nothing matches this query');
  await page.waitForFunction(()=>document.querySelectorAll('#thread-list [data-thread]').length===0);
  assert.equal(await page.locator('#thread-list [data-thread]').count(),0);
  assert.match(await page.locator('#thread-list').textContent(),/no .*match/i);
  await page.evaluate(()=>refresh());
  assert.equal(await search.inputValue(),'nothing matches this query');
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Keep the design notes');
  await search.fill('');
  await page.locator('[data-thread-filter=mine]').click();
  await page.waitForFunction(()=>document.querySelectorAll('#thread-list [data-thread]').length===2);
  assert.equal(await page.locator('#thread-list [data-thread]').count(),2);
  assert.equal(data.requests.length,0,'browsing empty conversations does not write to the API');
}));

test('message search combines literal text with an exact tag without carrying tag into ID mode',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([
    {...incoming(1,'Release checklist needle'),tags:['QA']},
    {...incoming(2,'Release checklist needle'),tags:['release']},
    {...incoming(3,'Other note'),tags:['QA']},
  ])];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('#open-message-search').click();
  await page.locator('#message-search-form [name=query]').fill('needle');
  await page.locator('#message-search-form > details > summary').click();
  await page.locator('#message-search-form [name=tag]').fill('QA');
  await page.locator('#message-search-form').evaluate(form=>form.requestSubmit());
  await page.locator('[data-message-result="1"]').waitFor();
  assert.deepEqual(await page.locator('#message-search-results [data-message-result]').evaluateAll(nodes=>nodes.map(node=>Number(node.dataset.messageResult))),[1]);
  assert.ok(data.getRequests.some(url=>url.includes('/messages/search?')&&new URL(url,'http://test').searchParams.get('text')==='needle'&&new URL(url,'http://test').searchParams.get('tag')==='QA'));
  if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'combined-search-desktop.png')});
  await page.setViewportSize({width:390,height:844});
  assert.equal(await page.locator('#message-search-dialog').evaluate(dialog=>dialog.scrollWidth<=dialog.clientWidth),true);
  if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'combined-search-phone.png')});
  await page.locator('#message-search-form [name=mode]').selectOption('id');
  assert.equal(await page.locator('#message-search-form [name=tag]').isDisabled(),true);
  await page.locator('#message-search-form [name=query]').fill('2');
  await page.locator('#message-search-form').evaluate(form=>form.requestSubmit());
  await page.locator('[data-message-result="2"]').waitFor();
  assert.equal(await page.locator('#message-search-results [data-message-result]').count(),1);
  await page.locator('#message-search-form [name=mode]').selectOption('tag');
  assert.equal(await page.locator('#message-search-form [name=tag]').isDisabled(),true);
  await page.locator('#message-search-form [name=query]').fill('QA');
  await page.locator('#message-search-form').evaluate(form=>form.requestSubmit());
  await page.locator('[data-message-result="3"]').waitFor();
  assert.deepEqual(await page.locator('#message-search-results [data-message-result]').evaluateAll(nodes=>nodes.map(node=>Number(node.dataset.messageResult))),[3,1]);
}));
