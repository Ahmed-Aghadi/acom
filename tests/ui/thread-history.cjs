const {
  test, assert, path, clipboardPermissions, projectId, fixture, reloadPage, openSidebar, openThreadDetails,
  incoming, conversation, selectText, holdRequest, manualPolling, messageIds, loadEarlierPage
} = require('./helpers.cjs');

test('thread disclosure resizing keeps latest readers at the bottom and does not move selected earlier messages', async () => fixture(async (page,data) => {
  data.reads[1]=30;
  data.agents=Array.from({length:12},(_,i)=>({id:i+1,project:projectId(1),name:`Reviewer ${i+1} with a descriptive name`,state:'idle'}));
  data.threads=[conversation(Array.from({length:30},(_,i)=>incoming(i+1,`Reply ${i+1}. ${'Detailed project update. '.repeat(8)}`)),{
    members:[0,...data.agents.map(agent=>agent.id)],
    events:Array.from({length:8},(_,i)=>({id:i+1,at:i+1,kind:'thread.joined',agent:i+1,actor:'acom',summary:'agent 1 joined · Review group matched',details:{reason:'Review group matched'}})),
  })];
  await manualPolling(page); await page.setViewportSize({width:1280,height:900}); await reloadPage(page);
  await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>{const messages=document.querySelector('#messages');return messages&&messages._followLatest&&messages.scrollHeight-messages.scrollTop-messages.clientHeight<2;});
  for(const selector of ['#thread-details','#thread-history','#thread-history','#thread-details']) {
    await page.locator(`${selector} > summary`).click();
    await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
    const position=await page.locator('#messages').evaluate(node=>({gap:node.scrollHeight-node.scrollTop-node.clientHeight,following:node._followLatest}));
    assert.ok(position.gap<2,`${selector} left the latest reader ${position.gap}px above the bottom`);
    assert.equal(position.following,true,`${selector} preserves follow-latest mode`);
  }
  await page.locator('#messages').evaluate(node=>{node.scrollTop=160;});
  const scroll=await page.locator('#messages').evaluate(node=>node.scrollTop);
  for(const selector of ['#thread-details','#thread-history','#thread-details']) {
    const summary=page.locator(`${selector} > summary`);
    await summary.focus();
    // WebKit clears a document selection on focus changes. Exercise expansion with text selected.
    const selected=await selectText(page,'[data-message="2"] .message-text');
    await summary.press('Enter');
    await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
    assert.equal(await page.locator('#messages').evaluate(node=>node.scrollTop),scroll,`${selector} keeps the earlier reading position`);
    assert.equal(await page.evaluate(()=>getSelection().toString()),selected,`${selector} preserves selected message text`);
  }
}));

test('live threads expose escaped membership history and mark outside-membership messages without counting them unread', async () => fixture(async (page, data) => {
  data.threads = [conversation([{...incoming(1,'Before you joined'),outside_membership:true},incoming(2,`Current reply\n${'Retained conversation context.\n'.repeat(30)}`)], {
    watch:['working','idle','group:review'],events_more:true,
    events:[{id:1,at:1,kind:'thread.joined',agent:1,actor:'user',summary:'agent 1 joined · group <review> matched',details:{reason:'group <review> matched'}}],
  })];
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.evaluate(() => { document.hasFocus = () => false; });
  await page.locator('[data-thread="1"]').click();
  await openThreadDetails(page); await page.locator('#thread-history').waitFor();
  assert.equal(await page.locator('#add-thread-members').isHidden(), true);
  assert.equal(await page.locator('#thread-membership').textContent(), 'Leave thread');
  await loadEarlierPage(page);
  assert.equal(await page.locator('[data-message="1"] .pill').textContent(), 'Outside your membership');
  assert.equal(await page.locator('[data-message="2"] .pill').count(), 0);
  assert.match(await page.locator('#unread-total').textContent(), /1 unread/);
  await openThreadDetails(page); await page.locator('#thread-history summary').click();
  assert.match(await page.locator('#thread-events').textContent(), /agent 1 joined.*group <review> matched/);
  assert.equal(await page.locator('#thread-events-older').isVisible(),true);
  assert.equal(await page.locator('#thread-events review').count(), 0);
  data.threads[0].events.push({id:2,at:2,kind:'thread.left',agent:1,actor:'system',summary:'agent 1 left · state changed',details:{reason:'state changed'}});
  data.threads[0].members = [0];
  await page.evaluate(() => refresh());
  assert.match(await page.locator('#thread-events').textContent(), /agent 1 left.*state changed/);
  assert.equal(await page.locator('#thread-history').evaluate(el=>el.open), true, 'polling preserves the opened history');
  await page.locator('#messages').evaluate(node=>{node.scrollTop=0;});
  await page.evaluate(() => { delete document.hasFocus; window.dispatchEvent(new Event('focus')); });
  assert.equal(await page.locator('#thread-unread').isVisible(),true,'earlier history does not acknowledge the unread reply');
  await page.locator('#thread-unread').click();
  await page.waitForFunction(() => document.querySelector('#unread-total').hidden);
  assert.equal(data.reads[1], 2);
  assert.equal(data.requests.filter(r=>r.url.endsWith('/read')).length, 1);
  await openThreadDetails(page); await page.locator('#thread-membership').click();
  await page.waitForFunction(() => document.querySelector('#thread-membership').textContent === 'Join thread');
  assert.equal(await page.locator('#add-thread-members').isHidden(), true);
}));

for(const change of ['project','filter'])test(`a failed read-triggered unread-list refresh cannot overwrite a newer ${change} scope`,async()=>fixture(async(page,data)=>{
  data.threads=[conversation([incoming(1)]),conversation([],{project:projectId(2),title:'Other project'})];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread-filter=unread]').click();await page.locator('[data-thread="1"]').waitFor();
  let release,entered;const gate=new Promise(resolve=>release=resolve),started=new Promise(resolve=>entered=resolve);
  const matcher=url=>url.pathname===`/p/${projectId(1)}/threads`&&url.searchParams.get('category')==='unread';
  const handler=async route=>{entered();await gate;await route.fulfill({status:503,contentType:'application/json',body:JSON.stringify({error:'Old unread scope offline'})}).catch(()=>{});};
  await page.route(matcher,handler);await page.locator('[data-thread="1"]').click();await started;
  await page.evaluate(()=>{window.oldUnreadReload=state.pages.threads.pending;});
  if(change==='project') {await page.locator('#project-select').selectOption(projectId(2));await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);}
  else {await page.locator('[data-thread-filter=all]').click();await page.waitForFunction(()=>state.pages.threads?.scope===collectionPath('threads')&&!state.pages.threads.pending);}
  release();await page.evaluate(()=>window.oldUnreadReload?.catch(()=>{}));await page.unroute(matcher,handler);
  assert.doesNotMatch(await page.locator('#thread-sort-status').textContent(),/Old unread scope offline/);
  assert.equal(await page.evaluate(()=>state.threadFilterError||null),null,'an old failed reload does not label current results invalid');
}));

test('unread badges span projects, exclude own and agent-only messages, and persist across reloads', async () => fixture(async (page, data) => {
  data.threads = [
    conversation([incoming(1), { ...incoming(2), sender: 0 }]),
    conversation([incoming(3)], { id: 2, project:projectId(2) }),
    conversation([incoming(4)], { id: 3, members: [1] }),
  ];
  await reloadPage(page);
  await page.waitForFunction(() => document.querySelector('#unread-total').textContent === '2 unread');
  assert.equal(await page.locator('#all-projects-link #unread-total').textContent(),'2 unread');
  assert.equal(await page.locator('[data-page=threads] #project-unread').textContent(),'1 unread');
  await page.setViewportSize({width:375,height:800});
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  assert.match(await page.title(), /^\(2\)/);
  assert.match(await page.locator(`#project-select option[value="${projectId(2)}"]`).textContent(), /1 unread/);
  await openSidebar(page);
  await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread-filter=unread]').click();
  await page.locator('#thread-list[aria-busy="false"] [data-thread="1"]').waitFor();
  assert.equal(await page.locator('.thread-row').count(), 1);
  await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(() => document.querySelector('#unread-total').textContent === '1 unread');
  assert.equal(await page.locator('#project-unread').isHidden(),true);
  assert.equal(data.reads[1], 2);
  assert.equal(await page.locator('.thread-row').count(), 0);
  await reloadPage(page);
  await openSidebar(page);
  await page.locator('[data-page=threads]').click();
  assert.equal(await page.locator('.thread-row').count(), 0);
  assert.equal(data.reads[2], undefined);
  await openSidebar(page);
  await page.locator('#project-select').selectOption(projectId(2));
  await page.locator('[data-thread="2"]').waitFor();
  await page.locator('[data-thread="2"]').click();
  await page.waitForFunction(() => document.querySelector('#unread-total').hidden);
  assert.doesNotMatch(await page.title(), /^\(/);
}));

test('closing a thread keeps membership and read history while future messages stay unread until reopened', async () => fixture(async (page, data) => {
  data.threads = [conversation([incoming(1)])];
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(() => document.querySelector('#unread-total').hidden);
  assert.equal(data.reads[1], 1);
  await page.locator('#close-thread').click();
  assert.equal(await page.locator('#thread-main .empty strong').textContent(), 'Select a thread');
  assert.equal(await page.locator('.thread-row.active').count(), 0);
  assert.deepEqual(data.threads[0].members, [0, 1]);
  assert.equal(data.reads[1], 1, 'closing does not undo an acknowledged read');
  const readsBefore = data.requests.filter(r => r.url.endsWith('/read')).length;
  data.threads[0].messages.push(incoming(2, 'After closing'));
  // Normal polling updates badges, but must not reopen or acknowledge the thread.
  await page.waitForFunction(() => document.querySelector('#unread-total').textContent === '1 unread');
  await page.waitForTimeout(2100);
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  assert.equal(await page.locator('#thread-main .empty strong').textContent(), 'Select a thread');
  assert.equal(data.reads[1], 1);
  assert.equal(data.requests.filter(r => r.url.endsWith('/read')).length, readsBefore);
  assert.equal(data.requests.filter(r => r.url.endsWith('/user')).length, 0, 'Close is not Leave');
  await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(() => document.querySelector('#unread-total').hidden);
  assert.equal(data.reads[1], 2);
  assert.equal(await page.locator('[data-message="2"] .message-text').textContent(), 'After closing');
}));

test('background, other pages and dialogs do not clear unread messages', async () => fixture(async (page, data) => {
  data.threads = [conversation([])];
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('Keep my draft');
  await page.evaluate(() => { document.hasFocus = () => false; });
  data.threads[0].messages.push(incoming(1));
  await page.evaluate(() => refresh());
  assert.equal(data.reads[1], undefined);
  assert.match(await page.locator('#thread-unread').textContent(), /1 unread/);
  await page.evaluate(() => {
    delete document.hasFocus;
    Object.defineProperty(document, 'visibilityState', { configurable: true, value: 'hidden' });
    window.dispatchEvent(new Event('focus'));
  });
  await page.evaluate(() => refresh());
  assert.equal(data.reads[1], undefined);
  await page.locator('[data-page=overview]').click();
  await page.evaluate(() => { delete document.visibilityState; document.dispatchEvent(new Event('visibilitychange')); });
  await page.evaluate(() => refresh());
  assert.equal(data.reads[1], undefined);
  await page.evaluate(() => document.querySelector('#thread-dialog').showModal());
  await page.evaluate(async () => {
    document.querySelector('#page-overview').classList.remove('active');
    document.querySelector('#page-threads').classList.add('active');
    await refresh();
  });
  assert.equal(data.reads[1], undefined);
  await page.locator('[data-close=thread-dialog]:not(.dialog-close)').click();
  await page.waitForFunction(() => document.querySelector('#unread-total').hidden);
  assert.equal(data.reads[1], 1);
  assert.equal(await page.locator('#message-form textarea').inputValue(), 'Keep my draft');
}));

test('scrolling history leaves new messages unread until jumping to latest', async () => fixture(async (page, data) => {
  data.threads = [conversation(Array.from({ length: 30 }, (_, i) => incoming(i + 1, 'History\n'.repeat(4))))];
  data.reads[1] = 30;
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('Unsent reply');
  await page.locator('#messages').evaluate(el => { el.scrollTop = 100; });
  await page.waitForTimeout(100);
  data.threads[0].messages.push(incoming(31, '<script>unsafe()</script>'));
  // Let the normal live poll deliver the new message.
  await page.locator('[data-message="31"]').waitFor();
  assert.equal(data.reads[1], 30);
  assert.equal(await page.locator('#messages').evaluate(el => el.scrollTop), 100);
  assert.equal(await page.locator('#message-form textarea').inputValue(), 'Unsent reply');
  assert.equal(await page.locator('[data-message="31"] script').count(), 0);
  await page.locator('#thread-unread').click();
  await page.waitForFunction(() => document.querySelector('#thread-unread').hidden);
  assert.equal(data.reads[1], 31);
  assert.equal(await page.locator('#message-form textarea').inputValue(), 'Unsent reply');
}));

test('open details update status and logs, preserve history scroll and recover from errors', async () => fixture(async (page, data) => {
  data.agents = [{ id: 1, project:projectId(1), name: 'Worker', state: 'working', status: 'Starting', locks: [], lost_locks: [] }];
  data.agentLogs[1] = Array.from({ length: 80 }, (_, i) => `Line ${i}`);
  await reloadPage(page); await page.locator('[data-action=details]').click();await page.locator('#agent-tabs-activity').click();
  await page.waitForFunction(() => !agentLoading && document.querySelector('#agent-detail-status').textContent.startsWith('Live'));
  assert.equal(await page.locator('#agent-log').evaluate(el => el.scrollHeight - el.scrollTop - el.clientHeight < 20), true);
  await page.locator('#agent-log').evaluate(el => { el.scrollTop = 35; });
  data.delays = {[projectId(1)]:3000}; // Details must not wait for a slow overview response.
  data.agents[0].status = 'Running tests'; data.agents[0].state = 'idle';
  data.agentLogs[1].push('<img src=x onerror=unsafe()>');
  await page.waitForFunction(() => document.querySelector('#agent-log').textContent.includes('<img'));
  assert.match(await page.locator('#agent-details').textContent(), /Running tests/);
  assert.match(await page.locator('#agent-details').textContent(), /idle/);
  assert.equal(await page.locator('#agent-log img').count(), 0);
  assert.equal(await page.locator('#agent-log').evaluate(el => el.scrollTop), 35);
  data.delays = {};
  data.detailFailure = true;
  await page.waitForFunction(() => document.querySelector('#agent-detail-status').textContent.includes('Updates unavailable'));
  const viewport=page.viewportSize();await page.setViewportSize({width:320,height:800});
  assert.equal(await page.locator('#agent-detail-status').evaluate(el=>el.scrollWidth<=el.clientWidth),true,'the failure and retry message wrap on a phone');
  await page.setViewportSize(viewport);
  assert.match(await page.locator('#agent-log').textContent(), /<img/);
  data.detailFailure = false; data.agentLogs[1].push('Recovered');
  await page.waitForFunction(() => document.querySelector('#agent-log').textContent.endsWith('Recovered'));
  await page.locator('#agent-dialog [data-close=agent-dialog]').click();
  await page.waitForTimeout(100);
  const requests = data.detailRequests.length;
  await page.waitForTimeout(2200);
  assert.equal(data.detailRequests.length, requests, 'closed details stop fetching');
}));

test('initial unread paging drains a fixed high-water before acknowledging, and later arrivals remain unread', async () => fixture(async (page,data) => {
  data.pageLimit=2; data.threads=[conversation(Array.from({length:9},(_,i)=>incoming(i+1)))]; data.reads[1]=3;
  await page.setViewportSize({width:1280,height:1300}); // All six replies fit once the pinned snapshot is complete.
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click();
  const middle=await holdRequest(page,/\/threads\/1\/messages\?after=5(?:&|$)/,'GET');
  await page.locator('[data-thread="1"]').click(); await middle.started;
  assert.deepEqual(await messageIds(page),[4,5]);
  assert.equal(data.requests.filter(r=>r.url.endsWith('/read')).length,0,'an incomplete catch-up is not acknowledged');
  data.threads[0].messages.push(incoming(10,'Arrived outside the pinned snapshot'));
  middle.release(); await middle.remove();
  await page.waitForFunction(()=>state.thread && !state.thread.loadingNew && !state.thread.resume);
  await page.waitForFunction(()=>state.thread.last_read===9);
  assert.deepEqual(await messageIds(page),[4,5,6,7,8,9]);
  assert.equal(data.reads[1],9); assert.match(await page.locator('#unread-total').textContent(),/1 unread/);
  await page.evaluate(()=>refresh());
  await page.waitForFunction(()=>state.thread.last_read===10);
  assert.deepEqual(await messageIds(page),[4,5,6,7,8,9,10]);
  assert.equal(data.reads[1],10);
}));

for (const change of ['confirming a send','hiding the unread button']) {
  test(`${change} at the latest message does not load an earlier page`, async () => fixture(async (page,data) => {
    const send=change==='confirming a send';
    if (send) data.pageLimit=2;
    data.reads[1]=send?4:2;
    data.threads=[conversation(Array.from({length:send?4:6},(_,i)=>incoming(i+1)))];
    // Leave room for the line of context above the unread divider.
    await page.setViewportSize({width:1280,height:send?720:840});
    await manualPolling(page); await reloadPage(page);
    const pending=await holdRequest(page,send?'**/messages':/\/threads\/1\/read$/);
    const older=[];
    page.on('request',req=>{if(req.url().includes('/threads/1/messages?before='))older.push(req.url());});
    const box=page.locator('#messages');
    const settle=()=>page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(()=>resolve()))));
    let top;
    try {
      await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
      if (send) {
        await page.locator('#message-form textarea').fill('A line of text\n'.repeat(11));
        await page.locator('#message-form button[type=submit]').click();
      }
      await pending.started; await settle();
      assert.deepEqual(await messageIds(page),send?[3,4]:[2,3,4,5,6]);
      top=await box.evaluate(el=>el.scrollTop);
      assert.ok(top>0 && top<=220,`expected a short scroll range, got ${top}`);
    } finally {pending.release();await pending.remove();}
    if (send) await page.waitForFunction(()=>state.thread.messages.some(m=>m.id===5));
    else await page.locator('#thread-unread').waitFor({state:'hidden'});
    await settle();
    assert.deepEqual(older,[]);
    assert.deepEqual(await messageIds(page),send?[3,4,5]:[2,3,4,5,6]);
    assert.ok(await box.evaluate((el,before)=>el.scrollTop<before && el.scrollHeight-el.scrollTop-el.clientHeight<2,top));
  }));
}

test('scrolling near older messages shares one request with the button and preserves the reading position', async () => fixture(async (page,data) => {
  data.pageLimit=2; data.threads=[conversation(Array.from({length:6},(_,i)=>incoming(i+1,`Message ${i+1}\n${'Long history line\n'.repeat(35)}`)))]; data.reads[1]=6;
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>state.thread && !state.thread.loadingNew);
  assert.deepEqual(await messageIds(page),[5,6]);
  await page.locator('#message-form textarea').fill('Keep this draft');
  const pending=await holdRequest(page,/\/threads\/1\/messages\?before=5(?:&|$)/,'GET');
  const requests=[];
  page.on('request',r=>{if(r.url().includes('/threads/1/messages?before='))requests.push(r.url());});
  const older=page.locator('#thread-older'), messages=page.locator('#messages');
  const buttonBox=await older.boundingBox();
  assert.ok(buttonBox.y+buttonBox.height<=(await messages.boundingBox()).y,'the paging control is above the viewport when opening at the latest message');
  await messages.evaluate(el=>{el.scrollTop=80;});
  await page.getByRole('button',{name:'Loading history…'}).waitFor();
  assert.equal((await older.boundingBox()).width,buttonBox.width);
  await older.click();
  await messages.evaluate(el=>{el.scrollTop=25;});
  const selected=await selectText(page,'[data-message="5"] .message-text');
  const anchorTop=()=>page.locator('[data-message="5"]').evaluate(el=>el.getBoundingClientRect().top);
  const top=await anchorTop();
  await pending.started; pending.release(); await pending.remove();
  await page.locator('[data-message="3"]').waitFor({state:'attached'});
  assert.deepEqual(await messageIds(page),[3,4,5,6]);
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  assert.equal(await page.evaluate(()=>document.querySelector('[data-message="5"] .message-text')===window.selectedNode),true);
  assert.ok(Math.abs(await anchorTop()-top)<2);
  assert.equal(requests.length,1);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Keep this draft');
  await page.evaluate(()=>getSelection().removeAllRanges());
  const lastPage=await holdRequest(page,/\/threads\/1\/messages\?before=3(?:&|$)/,'GET');
  await older.focus(); await older.press('Enter'); await lastPage.started;
  const finalAnchor=page.locator('[data-message="3"]');
  const finalTop=await finalAnchor.evaluate(el=>el.getBoundingClientRect().top);
  lastPage.release(); await lastPage.remove();
  await older.waitFor({state:'hidden'});
  assert.deepEqual(await messageIds(page),[1,2,3,4,5,6]);
  assert.ok(Math.abs(await finalAnchor.evaluate(el=>el.getBoundingClientRect().top)-finalTop)<2,'reaching the beginning keeps the same text on screen');
  assert.equal(await messages.evaluate(el=>el===document.activeElement),true);
  assert.equal(requests.length,2);
}));

test('cached thread restores loaded pages and reading position, checks access, and fetches only new messages', async () => fixture(async (page,data) => {
  data.pageLimit=2; data.reads[1]=6;
  data.threads=[conversation(Array.from({length:6},(_,i)=>incoming(i+1,`Message ${i+1}\n${'History line\n'.repeat(30)}`)))];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click();
  const thread=page.locator('[data-thread="1"]'), box=page.locator('#messages');
  await thread.click(); await loadEarlierPage(page);
  assert.deepEqual(await messageIds(page),[3,4,5,6]);
  const anchor=box.locator('[data-message="4"]');
  const offset=()=>anchor.evaluate(el=>el.getBoundingClientRect().top-el.parentElement.getBoundingClientRect().top);
  await anchor.evaluate(el=>{const box=el.parentElement;box.scrollTop+=el.getBoundingClientRect().top-box.getBoundingClientRect().top+20;});
  const top=await offset();
  await page.keyboard.press('Escape'); await box.waitFor({state:'detached'});
  const requests=[];
  page.on('request',req=>{const url=new URL(req.url());if(url.pathname.endsWith('/threads/1/messages'))requests.push(url.searchParams);});
  const verify=await holdRequest(page,/\/threads\/1\/metadata(?:\?|$)/,'GET');
  await thread.click(); await verify.started;
  assert.equal(await page.locator('[data-message]').count(),0);
  verify.release(); await verify.remove();
  await anchor.waitFor({state:'attached'});
  assert.deepEqual(await messageIds(page),[3,4,5,6]);
  assert.ok(Math.abs(await offset()-top)<2);
  assert.equal(requests.length,0);
  await page.locator('#close-thread').click();
  data.threads[0].messages.push(incoming(7));
  await thread.click(); await box.locator('[data-message="7"]').waitFor({state:'attached'});
  assert.deepEqual(await messageIds(page),[3,4,5,6,7]);
  assert.deepEqual(requests.map(q=>q.get('after')),['6']);
  assert.ok(Math.abs(await offset()-top)<2);
  assert.equal(data.reads[1],6,'restoring an earlier reading position leaves the new message unread');
  await page.locator('#close-thread').click();
  data.threads[0].messages.push(...Array.from({length:501},(_,i)=>incoming(8+i)));
  requests.length=0;
  await thread.click(); await page.locator('#thread-live').waitFor();
  assert.ok(Math.abs(await offset()-top)<2);
  assert.equal(requests.length,1,'a reader in history does not download hundreds of new messages on reopen');
  assert.equal(data.reads[1],6);
}));

test('a large cached thread keeps the reading position within its budget and can return to live messages', async () => fixture(async (page,data) => {
  data.threads=[conversation(Array.from({length:510},(_,i)=>incoming(i+1)))];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click();
  const thread=page.locator('[data-thread="1"]');
  await thread.click(); await page.locator('#thread-unread').click();
  await page.waitForFunction(()=>state.thread?.last_read===510);
  const anchor=page.locator('[data-message="3"]');
  const offset=()=>anchor.evaluate(el=>el.getBoundingClientRect().top-el.parentElement.getBoundingClientRect().top);
  await anchor.evaluate(el=>{const box=el.parentElement;box.scrollTop+=el.getBoundingClientRect().top-box.getBoundingClientRect().top+5;});
  const top=await offset();
  await page.locator('#close-thread').click(); await thread.click();
  await page.locator('#thread-live').waitFor();
  assert.equal((await messageIds(page)).length,500);
  assert.ok(Math.abs(await offset()-top)<2);
  await page.locator('#thread-newer').click(); await page.locator('[data-message="510"]').waitFor({state:'attached'});
  assert.equal(new Set(await messageIds(page)).size,(await messageIds(page)).length);
  await page.locator('#thread-live').click(); await page.waitForFunction(()=>state.thread && !state.thread.messageWindow);
  assert.equal((await messageIds(page)).at(-1),510);
  await page.locator('#close-thread').click();
  data.threads[0].messages.push(...Array.from({length:501},(_,i)=>incoming(511+i)));
  data.projectReads[`${projectId(1)}:1`]=1011;
  const requests=[];
  page.on('request',req=>{if(new URL(req.url()).pathname.endsWith('/threads/1/messages'))requests.push(req.url());});
  await thread.click(); await page.locator('[data-message="1011"]').waitFor({state:'attached'});
  assert.equal(requests.length,2,'a reader at latest skips a large backlog already read elsewhere');
  assert.ok((await messageIds(page)).length<=50);
}));

test('a failed older message request leaves a manual retry and a late result cannot change a reopened thread', async () => fixture(async (page,data) => {
  data.pageLimit=2; data.threads=[conversation(Array.from({length:4},(_,i)=>incoming(i+1,'Long message\n'.repeat(40))))]; data.reads[1]=4;
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>state.thread && !state.thread.loadingNew);
  const pattern=/\/threads\/1\/messages\?before=3(?:&|$)/;
  let requests=0;
  await page.route(pattern,async route=>{
    requests++;
    await route.fulfill({status:503,json:{error:'History temporarily unavailable'}});
  });
  const messages=page.locator('#messages');
  await messages.evaluate(el=>{el.scrollTop=70;});
  const retry=page.getByRole('button',{name:'Retry older messages'});
  await retry.waitFor();
  await messages.evaluate(el=>{el.scrollTop=20;});
  await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
  assert.equal(requests,1,'scrolling closer during the same attempt does not repeat a failed request');
  assert.deepEqual(await messageIds(page),[3,4]);
  await page.unroute(pattern);
  const pending=await holdRequest(page,pattern,'GET');
  await retry.click(); await pending.started;
  await page.locator('#close-thread').click();
  await page.locator('[data-thread="1"]').click();
  await page.getByRole('button',{name:'Load older messages'}).waitFor();
  const response=page.waitForResponse(pattern);
  pending.release(); await pending.remove(); await (await response).finished();
  assert.deepEqual(await messageIds(page),[3,4]);
  await page.getByRole('button',{name:'Load older messages'}).click();
  await page.locator('#thread-older').waitFor({state:'hidden'});
  assert.deepEqual(await messageIds(page),[1,2,3,4]);
}));

test('oversized thread summaries retain exact participation and unread filters without inventing missing member details', async () => fixture(async (page,data) => {
  const title='Long thread title ☃ '.repeat(1800);
  data.threads=[conversation([incoming(1)],{title})]; data.readFailure=true;
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click();
  const filterThreads=async filter=>{
    await page.locator(`[data-thread-filter=${filter}]`).click();
    await page.waitForFunction(()=>document.querySelector('#thread-list').getAttribute('aria-busy')==='false');
  };
  for(const filter of ['mine','unread','all']) {
    await filterThreads(filter);
    const row=page.locator('[data-thread="1"]');
    assert.equal(await row.count(),1);
    assert.equal(await row.locator('[data-part=participation]').textContent(),'You’re a member');
    assert.deepEqual((await row.locator('.thread-fact').allTextContents()).slice(1,3),['1 message','See members in Details']);
    assert.doesNotMatch(await row.textContent(),/Agent-only|no members/);
  }
  await filterThreads('agents'); assert.equal(await page.locator('[data-thread="1"]').count(),0);
  await filterThreads('unread'); await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>state.thread && !state.thread.loadingNew);
  assert.equal(await page.locator('.thread-header h2').textContent(),title);
  assert.deepEqual(await messageIds(page),[1]);
}));

test('chunked oversized outside-membership messages keep their context and do not become unread arrivals', async () => fixture(async (page,data) => {
  const text='Outside membership 😀 '.repeat(2000);
  data.threads=[conversation([incoming(1)])]; data.reads[1]=1;
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>state.thread && !state.thread.loadingNew);
  data.threads[0].messages.push({...incoming(2,text),outside_membership:true});
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('[data-message="2"] .message-text').textContent(),text.trimEnd(),'Markdown normalizes presentation whitespace, not the stored source');
  assert.equal(await page.evaluate(()=>state.thread.messages.find(message=>message.id===2).text),text);
  await page.context().grantPermissions(clipboardPermissions); await page.locator('[data-copy-message="2"]').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Message copied');
  assert.equal(await page.evaluate(()=>navigator.clipboard.readText()),text,'copy retains even the trailing source whitespace');
  assert.match(await page.locator('[data-message="2"] .message-head').textContent(),/Outside your membership/);
  assert.equal(await page.evaluate(()=>state.thread.unread),0);
  assert.equal(data.requests.filter(r=>r.url.endsWith('/read')).length,0);
  assert.ok(data.getRequests.some(url=>url.startsWith('/messages/2?agent=0&offset=')));
}));

test('rejoining backfills earlier unread messages in order and a failed middle page cannot acknowledge unseen history', async () => fixture(async (page,data) => {
  data.pageLimit=2;
  data.threads=[conversation(Array.from({length:6},(_,i)=>incoming(i+1,`Message ${i+1}\n${'Long retained history\n'.repeat(25)}`)),{members:[1]})];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread-filter=all]').click(); await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>state.thread && !state.thread.loadingNew);
  assert.deepEqual(await messageIds(page),[5,6]);
  const prefetch=await holdRequest(page,/\/threads\/1\/messages\?before=5(?:&|$)/,'GET');
  await openThreadDetails(page);
  await page.locator('#message-form textarea').fill('Retain rejoin draft');
  const selected=await selectText(page,'[data-message="5"] .message-text');
  await page.locator('#messages').evaluate(async node=>{
    await new Promise(requestAnimationFrame);
    node.scrollTop=10;
    await new Promise(requestAnimationFrame);
  });
  const top=await page.locator('[data-message="5"]').evaluate(node=>node.getBoundingClientRect().top-node.parentElement.getBoundingClientRect().top);
  await page.getByRole('button',{name:'Loading history…'}).waitFor();
  const held=await holdRequest(page,/\/threads\/1\/messages\?after=2(?:&|$)/,'GET');
  let failed=false;
  await page.route(/\/threads\/1\/messages\?after=2(?:&|$)/,route=>{
    if(!failed) {failed=true;return route.fulfill({status:503,contentType:'application/json',body:JSON.stringify({error:'Backfill temporarily unavailable'})});}
    return route.fallback();
  });
  await openThreadDetails(page); await page.locator('#thread-membership').click();
  await page.waitForFunction(()=>state.thread?.resume?.after===2 && !state.thread.loadingNew);
  assert.deepEqual(await messageIds(page),[1,2,5,6]);
  assert.equal(data.requests.filter(r=>r.url.endsWith('/read')).length,0);
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  assert.equal(await page.evaluate(()=>document.querySelector('[data-message="5"] .message-text')===window.selectedNode),true);
  const afterTop=await page.locator('[data-message="5"]').evaluate(node=>node.getBoundingClientRect().top-node.parentElement.getBoundingClientRect().top);
  assert.ok(Math.abs(afterTop-top)<2,`retained anchor moved from ${top} to ${afterTop}`);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Retain rejoin draft');
  await page.evaluate(()=>{window.retryBackfill=refresh();}); await held.started;
  assert.equal(data.requests.filter(r=>r.url.endsWith('/read')).length,0);
  held.release(); await held.remove(); await page.evaluate(()=>window.retryBackfill);
  prefetch.release(); await prefetch.remove();
  await page.waitForFunction(()=>!document.querySelector('#thread-older').hasAttribute('aria-busy'));
  assert.equal(await page.locator('#thread-older').isHidden(),true,'an overlapping older response keeps the completed history closed to further paging');
  assert.deepEqual(await messageIds(page),[1,2,3,4,5,6]);
  const finalTop=await page.locator('[data-message="5"]').evaluate(node=>node.getBoundingClientRect().top-node.parentElement.getBoundingClientRect().top);
  assert.ok(Math.abs(finalTop-top)<2,`later backfill moved the visible message from ${top} to ${finalTop}`);
  assert.equal(data.requests.filter(r=>r.url.endsWith('/read')).length,0,'the reader is still viewing the retained anchor, not the latest message');
  await page.evaluate(()=>getSelection().removeAllRanges());
  await page.locator('#thread-unread').click(); await page.waitForFunction(()=>state.thread.last_read===6);
  assert.equal(data.reads[1],6);
}));

test('a slow receipt check does not hold up newly arrived messages',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([incoming(1)])];data.reads[1]=1;
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>visibleReceiptMessages.size);
  const held=await holdRequest(page,url=>url.pathname==='/threads/1/message-receipts','GET');
  try {
    await page.evaluate(()=>{void refreshThread();});await held.started;
    data.threads[0].messages.push(incoming(2,'New arrival'));
    await page.evaluate(()=>{void refreshThread();});
    await page.locator('[data-message="2"]').waitFor({timeout:2500});
  }finally{held.release();await held.remove();}
}));

test('thread history scrolls back without duplicating events or losing changes between polls',async()=>fixture(async(page,data)=>{
  data.eventPageLimit=3;
  const events=Array.from({length:22},(_,i)=>({id:i+1,at:1720000000+i,kind:'thread.joined',summary:`Agent #${i+1} joined`}));
  data.threads=[conversation([],{allEvents:[],watch:['working']})];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();await openThreadDetails(page);await page.locator('#thread-history > summary').click();
  await page.locator('#thread-events-empty').waitFor();
  data.threads[0].allEvents=events;await page.evaluate(()=>refresh());
  const older=page.locator('#thread-events-older');
  await older.waitFor();
  // Keyboard activation without scrolling the button into view isolates the manual path.
  await older.evaluate(button=>button.focus({preventScroll:true}));
  await page.keyboard.press('Enter');
  const list=page.locator('#thread-event-rows .event');
  await page.waitForFunction(()=>document.querySelectorAll('#thread-event-rows .event').length===6);
  await page.locator('#thread-events').evaluate(el=>{el.scrollTop=el.scrollHeight});
  await page.waitForFunction(()=>{const box=document.querySelector('#thread-events');return box.scrollTop>2&&box._timelineTop===box.scrollTop;});
  await page.locator('#thread-events').evaluate(el=>el.scrollTop=2);
  await page.waitForFunction(()=>document.querySelectorAll('#thread-event-rows .event').length===9);
  data.threads[0].allEvents.push(...Array.from({length:8},(_,i)=>({id:i+23,at:1720000030+i,kind:'thread.left',summary:`Agent #${i+23} left`})));
  for(let i=0;i<4;i++) {
    await page.evaluate(()=>refresh());
    await page.waitForFunction(()=>!document.querySelector('#thread-events')._history.loading);
  }
  assert.deepEqual(await list.evaluateAll(nodes=>nodes.map(n=>Number(n.dataset.viewKey))),Array.from({length:17},(_,i)=>i+14));
}));

test('thread rows put the unread signal beside the title and an empty list keeps one creation action',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([incoming(1,'Please review the final notes')],{title:'Review integration'})];
  await manualPolling(page);await page.setViewportSize({width:320,height:700});await reloadPage(page);
  await openSidebar(page);await page.locator('[data-page=threads]').click();
  const row=page.locator('[data-thread="1"]');await row.waitFor();
  const heading=await row.evaluate(node=>{
    const title=node.querySelector('strong').getBoundingClientRect(),unread=node.querySelector('[data-part=unread]').getBoundingClientRect();
    return {aligned:Math.abs(title.top-unread.top)<18,contained:unread.right<=node.getBoundingClientRect().right+1};
  });
  assert.equal(heading.aligned&&heading.contained,true,'title and unread count form one scannable row at 320px');
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
  data.threads=[];await page.evaluate(()=>refresh());
  await page.locator('#thread-list .empty').filter({hasText:'Use New above'}).waitFor();
  assert.equal(await page.locator('[data-open="thread-dialog"]').count(),1,'empty guidance does not duplicate the primary action');
  await page.locator('.thread-list .panel-head [data-open="thread-dialog"]').click();
  assert.equal(await page.locator('#thread-dialog').isVisible(),true);
}));
