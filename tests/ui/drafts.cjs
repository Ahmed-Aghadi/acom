const {
  test, assert, projectId, configId, settings, fixture, reloadPage, visibleControl, incoming,
  conversation, selectText, holdRequest, manualPolling, holdMessageReceipt
} = require('./helpers.cjs');

test('a delayed saved-draft read cannot replace newer typing or an acknowledged newer draft write',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([])];const key=`${projectId(1)}:1`;
  data.serverDrafts={[key]:{thread:1,text:'Original draft',version:'original',updated_at:1}};
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();await page.waitForFunction(()=>draftEntry(state.selectedProject,1).loaded);
  let release,started;const gate=new Promise(resolve=>release=resolve),ready=new Promise(resolve=>started=resolve);
  const matcher=new RegExp(`/p/${projectId(1)}/threads/1/draft(?:\\?|$)`);
  const handler=async route=>{if(route.request().method()!=='GET')return route.continue();const response=await route.fetch();started();await gate;await route.fulfill({response});};
  await page.route(matcher,handler);
  try {
    await page.evaluate(()=>{window.oldDraftRead=loadServerDraft(draftEntry(state.selectedProject,1),true);});await ready;
    await page.locator('#message-form textarea').fill('Newer acknowledged draft');await page.waitForFunction(()=>!draftEntry(state.selectedProject,1).dirty&&!draftEntry(state.selectedProject,1).pending);
    release();await page.evaluate(()=>window.oldDraftRead);
    assert.equal(await page.locator('#message-form textarea').inputValue(),'Newer acknowledged draft');
    assert.equal(data.serverDrafts[key].text,'Newer acknowledged draft');
    assert.equal(await page.evaluate(()=>draftEntry(state.selectedProject,1).version),data.serverDrafts[key].version);
  } finally {release();await page.unroute(matcher,handler);}
}));

test('a delayed failed draft read cannot overwrite the status of a newer acknowledged save',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([])];await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();await page.waitForFunction(()=>draftEntry(state.selectedProject,1).loaded);
  let release,started;const gate=new Promise(resolve=>release=resolve),ready=new Promise(resolve=>started=resolve),matcher=new RegExp(`/p/${projectId(1)}/threads/1/draft(?:\\?|$)`);
  const handler=async route=>{if(route.request().method()!=='GET')return route.continue();started();await gate;await route.fulfill({status:503,contentType:'application/json',body:JSON.stringify({error:'Stale read failed'})});};
  await page.route(matcher,handler);
  try {
    await page.evaluate(()=>{window.oldDraftRead=loadServerDraft(draftEntry(state.selectedProject,1),true);});await ready;
    await page.locator('#message-form textarea').fill('Acknowledged current draft');await page.waitForFunction(()=>!draftEntry(state.selectedProject,1).dirty&&!draftEntry(state.selectedProject,1).pending);
    release();await page.evaluate(()=>window.oldDraftRead);
    assert.equal(await page.evaluate(()=>draftEntry(state.selectedProject,1).error),null,'an old read failure cannot undo a newer successful save status');
    assert.equal(await page.locator('#draft-status').textContent(),'Draft saved to server');
  } finally {release();await page.unroute(matcher,handler);}
}));

test('draft sync failure keeps the browser copy, avoids write retry loops and recovers by explicit retry',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([])];const key=`${projectId(1)}:1`;
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();await page.waitForFunction(()=>draftEntry(state.selectedProject,1).loaded);
  data.draftError='Draft storage unavailable';await page.locator('#message-form textarea').fill('Keep through failed synchronization');
  await page.waitForFunction(()=>draftEntry(state.selectedProject,1).blocked&&!draftEntry(state.selectedProject,1).pending);
  const writes=data.draftRequests.filter(request=>request.method==='PUT').length;await page.waitForTimeout(800);await page.evaluate(()=>refresh());
  assert.equal(data.draftRequests.filter(request=>request.method==='PUT').length,writes);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Keep through failed synchronization');
  assert.equal(await page.evaluate(()=>JSON.parse(localStorage.getItem(draftKey(state.selectedProject,1))).text),'Keep through failed synchronization');
  data.draftError=null;await page.locator('[data-draft-retry]').click();await page.waitForFunction(()=>!draftEntry(state.selectedProject,1).dirty&&!draftEntry(state.selectedProject,1).pending);
  assert.equal(data.serverDrafts[key].text,'Keep through failed synchronization');
}));

test('in-flight draft writes stay project-scoped and successful sends clear only the matching submitted draft',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([]),conversation([],{project:projectId(2)})];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();await page.waitForFunction(()=>draftEntry(state.selectedProject,1).loaded);
  const held=await holdRequest(page,url=>url.pathname==='/threads/1/draft'&&url.searchParams.get('project')===projectId(1),'PUT');
  try {
    await page.locator('#message-form textarea').fill('First project draft');await page.locator('#close-thread').click();await held.started;
    await page.locator('#project-select').selectOption(projectId(2));await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
    await page.locator('[data-thread="1"]').click();await page.waitForFunction(()=>draftEntry(state.selectedProject,1).loaded);
    await page.locator('#message-form textarea').fill('Second project draft');await page.waitForFunction(()=>!draftEntry(state.selectedProject,1).dirty&&!draftEntry(state.selectedProject,1).pending);
    held.release();await held.remove();await page.waitForFunction(()=>!draftEntry(projectId(1),1).dirty&&!draftEntry(projectId(1),1).pending);
    assert.equal(await page.locator('#message-form textarea').inputValue(),'Second project draft');
    assert.equal(data.serverDrafts[`${projectId(1)}:1`].text,'First project draft');assert.equal(data.serverDrafts[`${projectId(2)}:1`].text,'Second project draft');
    await page.locator('#message-form > button.primary').click();await page.waitForFunction(()=>!pendingSends.size&&!draftEntry(state.selectedProject,1).dirty&&!draftEntry(state.selectedProject,1).pending);
    assert.equal(data.serverDrafts[`${projectId(2)}:1`].text,'');assert.notEqual(data.serverDrafts[`${projectId(2)}:1`].version,'empty');
    assert.equal(data.serverDrafts[`${projectId(1)}:1`].text,'First project draft');
  } finally {held.release();await held.remove();}
}));

test('project export waits for accepted local draft saves and refuses unresolved draft conflicts',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([])];await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();await page.waitForFunction(()=>draftEntry(state.selectedProject,1).loaded);
  const held=await holdRequest(page,url=>url.pathname==='/threads/1/draft','PUT');
  try {
    await page.locator('#message-form textarea').fill('Include this accepted draft');await held.started;
    await page.locator('[data-page=storage]').click();const panel=page.locator('#project-data-host');await panel.getByText('Project archives and captured files',{exact:true}).click();await panel.getByLabel('Archive destination',{exact:true}).fill('/archives/with-draft.tar');
    await panel.getByRole('button',{name:'Export snapshot',exact:true}).click();await panel.getByRole('status').filter({hasText:'Exporting snapshot'}).waitFor();
    assert.equal(data.requests.length,0,'the archive request cannot race a pending local save');
    held.release();await held.remove();await panel.getByRole('status').filter({hasText:'Snapshot exported'}).waitFor();
    assert.equal(data.serverDrafts[`${projectId(1)}:1`].text,'Include this accepted draft');assert.equal(data.requests.length,1);
    data.serverDrafts[`${projectId(1)}:1`]={thread:1,text:'Another saved draft',version:'another-version',updated_at:2};
    await page.locator('[data-page=threads]').click();await page.locator('#message-form textarea').fill('Do not overwrite the conflict');await page.waitForFunction(()=>draftEntry(state.selectedProject,1).conflict&&!draftEntry(state.selectedProject,1).pending);
    await page.locator('[data-page=storage]').click();await panel.getByRole('button',{name:'Export snapshot',exact:true}).click();await panel.getByRole('status').filter({hasText:'Resolve its sync status before exporting'}).waitFor();
    assert.equal(data.requests.length,1,'a conflict is never overwritten or exported as if synchronized');
    assert.equal(data.serverDrafts[`${projectId(1)}:1`].text,'Another saved draft');
  } finally {held.release();await held.remove();}
}));

test('thread creation resets the form and opens a working composer', async () => fixture(async (page, data) => {
  await page.locator('[data-page="threads"]').click();
  await page.locator('[data-open="thread-dialog"]').click();
  await (await visibleControl(page,'#thread-form [name=title]')).fill('Review');
  await page.locator('#thread-form details summary').click();
  await (await visibleControl(page,'#thread-form [name=members]')).fill('1, group:review');
  await page.locator('#thread-form button.primary').click();
  await page.locator('#message-form').waitFor();
  assert.equal(await page.locator('#thread-form [name=title]').inputValue(), '');
  assert.deepEqual(data.threads[0].members, [0, '1', 'group:review']);
  await page.keyboard.type('Check the fix');
  await page.locator('#message-form button[type=submit]').click();
  await page.locator('[data-message] .message-text').waitFor();
  assert.equal(await page.locator('.message-text').textContent(), 'Check the fix');
  assert.equal(await page.locator('#message-form textarea').inputValue(), '');
}));

test('a failed configuration load restores the previous unsaved draft and selection', async () => fixture(async (page,data)=>{
  await manualPolling(page);
  const next=settings();next.prompts.launch='x'.repeat(20000);data.configs.push({id:configId(3),name:'Large config',settings:next});
  await reloadPage(page);await page.locator('[data-page=settings]').click();
  await (await visibleControl(page,'[name=max_lock_ttl_secs]')).fill('777');
  const reject=route=>route.fulfill({status:503,contentType:'application/json',body:JSON.stringify({error:'Config unavailable'})});
  await page.route(`**/configs/${configId(3)}*`,reject);
  await (await visibleControl(page,'#config-select')).selectOption(configId(3));
  await page.waitForFunction(()=>document.querySelector('#toast').textContent.includes('Config unavailable'));
  assert.equal(await page.locator('#config-select').inputValue(),configId(2));
  assert.equal(await page.locator('[name=max_lock_ttl_secs]').inputValue(),'777');
  assert.equal(await page.locator('[name=max_lock_ttl_secs]').isEnabled(),true);
  assert.equal(await page.evaluate(()=>state.editor.dirty),true);
  assert.equal(await page.locator('[form=settings-form]').isEnabled(),true);
  assert.deepEqual(data.requests,[]);await page.unroute(`**/configs/${configId(3)}*`,reject);
}));

test('changing member filters rejects stale pages and retains an open thread draft and text selection',async()=>fixture(async(page,data)=>{
  data.agents=[1,2].map(id=>({id,project:projectId(1),name:`Reviewer ${id}`,state:'idle'}));
  data.threads=[conversation([incoming(1,'Retain selected message text')],{id:1,members:[0,1]}),conversation([],{id:2,members:[0,2]})];data.reads[1]=1;
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('Keep my draft');
  await page.locator('#thread-search-filters > summary').click();
  const held=await holdRequest(page,url=>url.pathname==='/threads'&&url.searchParams.get('members')==='1','GET');
  await page.locator('#thread-member-filter').fill('1');await held.started;
  const next=await holdRequest(page,url=>url.pathname==='/threads'&&url.searchParams.get('members')==='2','GET');
  await page.locator('#thread-member-filter').fill('2');await next.started;
  const selection=await selectText(page,'[data-message="1"] .message-text');next.release();await next.remove();
  await page.locator('#thread-list [data-thread="2"]').waitFor();await page.waitForFunction(()=>document.querySelectorAll('#thread-list [data-thread]').length===1);held.release();await held.remove();
  assert.equal(await page.locator('#thread-list [data-thread="1"]').count(),0);
  assert.equal(await page.evaluate(()=>state.selectedThread),1);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Keep my draft');
  assert.equal(await page.evaluate(()=>getSelection().toString()),selection);
  await page.locator('#thread-filter-member-search').fill('Reviewer 1');
  await page.locator('#thread-filter-members-picker [data-thread-member="1"]').waitFor();
  await page.locator('#thread-filter-members-picker [data-thread-member="1"]').check();
  await page.waitForFunction(()=>document.querySelector('#thread-member-filter').value==='1,2');
  assert.equal(data.requests.length,0);
}));

test('workspace composer keeps Enter as a newline and submits validated messages with Ctrl or Command Enter', async () => fixture(async (page,data) => {
  data.threads=[conversation([])];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  const composer=page.locator('#message-form textarea');
  await composer.waitFor();
  await page.keyboard.type('First line');
  assert.equal(await composer.inputValue(),'First line');
  await composer.press('End'); await composer.press('Enter'); await composer.press('A');
  assert.equal(await composer.inputValue(),'First line\nA');
  assert.equal(data.requests.length,0);
  await composer.press('Control+Enter');
  await page.waitForFunction(()=>document.querySelector('#message-form textarea').value==='');
  assert.deepEqual(data.threads[0].messages.map(m=>m.text),['First line\nA']);
  await composer.press('Control+Enter');
  assert.equal(data.requests.filter(r=>r.url==='/messages').length,1,'an empty required composer does not send');
  await composer.fill('Sent using Command'); await composer.press('Meta+Enter');
  await page.waitForFunction(()=>document.querySelector('#message-form textarea').value==='');
  assert.deepEqual(data.threads[0].messages.map(m=>m.text),['First line\nA','Sent using Command']);
  assert.equal(data.requests.filter(r=>r.url==='/messages').length,2);
}));

test('workspace a pending send stays single-flight after close and reopen and retains a newer persistent draft', async () => fixture(async (page,data) => {
  data.threads=[conversation([])];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('Submitted message');
  const pending=await holdRequest(page,'**/messages');
  await page.locator('#message-form button[type=submit]').click(); await pending.started;
  await page.locator('#close-thread').click(); await page.locator('[data-thread="1"]').click();
  assert.equal(await page.locator('#message-form button[type=submit]').isDisabled(),true);
  await page.locator('#message-form textarea').fill('Newer unsent draft');
  await page.evaluate(()=>document.querySelector('#message-form').requestSubmit());
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#message-form button[type=submit]').isDisabled(),true,'polling cannot unlock an in-flight send in the reopened pane');
  pending.release(); await pending.remove();
  await page.waitForFunction(()=>!document.querySelector('#message-form button[type=submit]').disabled);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Newer unsent draft');
  assert.deepEqual(data.threads[0].messages.map(m=>m.text),['Submitted message']);
  assert.equal(data.requests.filter(r=>r.url==='/messages').length,1);
  // The send receipt enables the composer before the follow-up GETs settle.
  // Let them finish so a WebKit reload cannot cancel those reads mid-navigation.
  await page.waitForFunction(() => refreshPending === 0);
  await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Newer unsent draft');
  await page.locator('#message-form button[type=submit]').click();
  await page.waitForFunction(()=>document.querySelector('#message-form textarea').value==='');
  assert.deepEqual(data.threads[0].messages.map(m=>m.text),['Submitted message','Newer unsent draft']);
}));

test('an outgoing receipt cannot replace another project or erase its newer draft', async () => fixture(async (page,data) => {
  data.threads=[conversation([]),conversation([],{id:2,project:projectId(2),title:'Other project'})];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  const receipt=await holdMessageReceipt(page);
  await page.locator('#message-form textarea').fill('Sent in first project'); await page.locator('#message-form button[type=submit]').click(); await receipt.started;
  await page.locator('#project-select').selectOption(projectId(2)); await page.locator('[data-thread="2"]').click();
  await page.locator('#message-form textarea').fill('Other project draft');
  receipt.release(); await receipt.remove(); await page.waitForFunction(()=>pendingSends.size===0);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Other project draft');
  assert.equal(await page.locator('.message').count(),0);
  assert.equal(await page.evaluate(()=>state.thread.id),2);
  await page.locator('#project-select').selectOption(projectId(1)); await page.locator('[data-thread="1"]').click();
  assert.equal(await page.locator('[data-message="1"] .message-text').textContent(),'Sent in first project');
  assert.equal(await page.locator('.message').count(),1);
}));

test('the reply field sits above its actions on desktop and beside Send on a phone',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([incoming(1,'Please check this draft'),{id:2,sender:0,at:1720000020,text:'I will review it.'}],{title:'Draft review'})];
  data.reads[1]=2;
  await manualPolling(page);await page.setViewportSize({width:1440,height:850});await reloadPage(page);
  await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  for(const width of [1440,320]){
    await page.setViewportSize({width,height:850});
    const layout=await page.locator('#message-form').evaluate(form=>{
      const field=form.querySelector('textarea').getBoundingClientRect(),send=form.querySelector('button.primary').getBoundingClientRect(),box=form.getBoundingClientRect();
      return {fieldAbove:field.bottom<=send.top+1,fieldWide:field.width>=Math.min(box.width-40,800),
        inline:field.right<send.left && Math.abs(field.bottom-send.bottom)<2 && field.width>=135,
        sendInside:send.right<=box.right+1,overflow:document.documentElement.scrollWidth-innerWidth};
    });
    assert.ok((width===320 ? layout.inline : layout.fieldAbove&&layout.fieldWide) && layout.sendInside&&layout.overflow<=0,`${width}px: ${JSON.stringify(layout)}`);
  }
}));

test('bounded stalled message receipt becomes unconfirmed and releases the composer without another POST',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([])];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  await page.evaluate(()=>{const original=AbortSignal.timeout;AbortSignal.timeout=ms=>original(ms===60000?100:ms);});
  const held=await holdMessageReceipt(page);
  try{
    await page.locator('#message-form textarea').fill('Fictional pending reply');
    await page.locator('#message-form button[type=submit]').click();await held.started;
    await page.waitForFunction(()=>pendingSends.size===0,null,{timeout:2000});
    assert.match(await page.locator('[data-pending-message] .message-delivery').textContent(),/Delivery unconfirmed/);
    assert.equal(await page.locator('#message-form button[type=submit]').isEnabled(),true);
    assert.equal(await page.locator('#message-form textarea').inputValue(),'Fictional pending reply');
    assert.equal(data.threads[0].messages.length,1,'server committed the message');
    assert.equal(data.requests.filter(row=>row.url==='/messages').length,1,'no blind retry');
  }finally{held.release();await held.remove();}
}));

test('bounded stalled draft write keeps local text and recovers only after explicit retry',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([])];const key=`${projectId(1)}:1`;
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>draftEntry(state.selectedProject,1).loaded);
  await page.evaluate(()=>{const original=AbortSignal.timeout;AbortSignal.timeout=ms=>original(ms===60000?100:ms);});
  const held=await holdRequest(page,url=>url.pathname==='/threads/1/draft','PUT');
  try{
    await page.locator('#message-form textarea').fill('Fictional saved-later text');
    await page.evaluate(()=>saveVisibleDraft());await held.started;
    await page.waitForFunction(()=>{const entry=draftEntry(state.selectedProject,1);return entry.blocked&&!entry.pending;},null,{timeout:2000});
    assert.equal(await page.locator('#message-form textarea').inputValue(),'Fictional saved-later text');
    assert.match(await page.locator('#draft-status').textContent(),/Draft not synced.*Retry sync/);
    assert.equal(data.draftRequests.filter(row=>row.method==='PUT').length,0,'blocked request never reached fixture');
  }finally{held.release();await held.remove();}
  await page.locator('[data-draft-retry]').click();
  await page.waitForFunction(()=>!draftEntry(state.selectedProject,1).dirty&&draftEntry(state.selectedProject,1).loaded);
  assert.equal(data.serverDrafts[key]?.text,'Fictional saved-later text');
  assert.equal(data.draftRequests.filter(row=>row.method==='PUT').length,1,'only explicit retry saved the draft');
}));
