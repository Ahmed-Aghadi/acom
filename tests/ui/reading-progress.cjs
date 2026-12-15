const {
  test, assert, path, fixture, reloadPage, openSidebar, manualPolling, incoming, conversation, holdRequest
} = require('./helpers.cjs');

const replies = (count, from = 1) => Array.from({length:count}, (_, i) => incoming(from+i, 'Reply '+(from+i)+' with a short progress update.'));
const reads = data => data.requests.filter(r => r.url.endsWith('/read')).map(r => r.body.message);
const settle = page => page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
const snapshot = async (page, name) => {
  if (process.env.ACOM_UI_SCREENSHOT_DIR) await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR, name+'.png')});
};
async function open(page, width = 1280, height = 800) {
  await manualPolling(page);
  await page.setViewportSize({width,height});
  await reloadPage(page);
  await openSidebar(page);
  await page.locator('[data-page=threads]:visible').click();
  await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(() => state.thread?.id === 1 && !state.thread.loadingNew);
  await settle(page);
}
const position = (page, id) => page.locator('[data-message="'+id+'"]').evaluate(node => {
  const box=node.parentElement.getBoundingClientRect(), row=node.getBoundingClientRect();
  return {top:row.top-box.top, bottom:row.bottom-box.top, height:box.height};
});
const through = page => page.locator('#messages').evaluate(box => {
  const edge=box.getBoundingClientRect().bottom;
  return Number([...box.querySelectorAll('[data-message]')].filter(node => node.getBoundingClientRect().bottom <= edge + 1).at(-1)?.dataset.message);
});
const progress = (page, id) => page.waitForFunction(id => state.thread?.last_read===id, id);
const scrollToEnd = (page,id) => page.locator('[data-message="'+id+'"]').evaluate(node => {
  const box=node.parentElement;
  box.scrollTop += node.getBoundingClientRect().bottom - box.getBoundingClientRect().bottom + 4;
});

for (const [width,height] of [[375,667],[1280,800]]) {
  test('opens at the first unread reply with bounded context and saves only completed replies at '+width+'px',async()=>fixture(async(page,data)=>{
    data.threads=[conversation(replies(25))]; data.reads[1]=5;
    await open(page,width,height);
    const first=await position(page,6);
    assert.ok(first.top>0 && first.top<first.height*.35, JSON.stringify(first));
    assert.ok((await position(page,5)).bottom>0, 'a little earlier context is visible');
    assert.equal(await page.locator('[data-unread-divider]').evaluate(el=>el.nextElementSibling.dataset.message),'6');
    const last=await through(page);
    assert.ok(last>=6 && last<25);
    await progress(page,last);
    assert.deepEqual(reads(data),[last]);
    assert.equal(await page.evaluate(()=>state.thread.unread),25-last);
    for (const selector of ['#unread-total','#project-unread','[data-thread="1"] [data-part=unread]','#dock-thread-unread']) {
      assert.equal(parseInt(await page.locator(selector).textContent(),10),25-last,selector);
    }
    await snapshot(page,'reading-'+width);
    await scrollToEnd(page,last+2);
    await progress(page,last+2);
    assert.deepEqual(reads(data),[last,last+2]);
    assert.equal(await page.locator('[data-unread-divider]').evaluate(el=>el.nextElementSibling.dataset.message),'6','the viewing session keeps its original divider');
    await open(page,width===375?1280:375,width===375?800:667);
    assert.equal(await page.locator('[data-unread-divider]').evaluate(el=>Number(el.nextElementSibling.dataset.message)),last+3);
    assert.ok((await position(page,last+3)).top>0, 'a fresh tab starts where the saved progress ended');
  }));
}

test('keeps a multi-screen reply unread until its last line and skips own and outside-membership messages',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([incoming(2,'Older discussion. '.repeat(400)),incoming(17,'Line of a long message.\n'.repeat(100)),
    {...incoming(20),sender:0},{...incoming(23),outside_membership:true},...replies(14,30)])];
  data.reads[1]=2;
  await open(page,320,640);
  const first=await position(page,17);
  assert.ok(first.top>0 && first.top<first.height*.35 && first.bottom>first.height, JSON.stringify(first));
  await page.locator('#messages').evaluate(box=>box.scrollTop+=box.clientHeight);
  await settle(page);
  await page.evaluate(()=>refresh());
  assert.deepEqual(reads(data),[]);
  await scrollToEnd(page,17);
  await progress(page,17);
  assert.equal(await page.evaluate(()=>state.thread.unread),14);
  await page.locator('#thread-first-unread').click();
  const next=await position(page,30);
  assert.ok(next.top>=0 && next.top<next.height*.35);
  await page.locator('#thread-unread').click();
  await progress(page,43);
  assert.equal(await page.locator('#thread-first-unread').isHidden(),true);
}));

test('jumping past unseen replies offers a way back and an explicit jump to latest keeps the draft',async()=>fixture(async(page,data)=>{
  data.threads=[conversation(replies(45))];
  await open(page,320,640);
  const first=await through(page);
  assert.ok(first<10);
  await progress(page,first);
  await page.locator('#message-form textarea').fill('Keep this text');
  await page.locator('#messages').evaluate(box=>box.scrollTop=box.scrollHeight);
  await settle(page);
  await page.evaluate(()=>refresh());
  assert.equal(data.reads[1],first, 'skipping a whole screen is not reading through it');
  await page.locator('#thread-first-unread').waitFor();
  await snapshot(page,'offscreen-unread');
  const row=await page.evaluate(()=>{
    const a=document.querySelector('#thread-first-unread').getBoundingClientRect();
    const b=document.querySelector('#thread-unread').getBoundingClientRect();
    return a.top===b.top && a.right<=b.left && b.right<=innerWidth;
  });
  assert.ok(row);
  await page.locator('#thread-first-unread').click();
  assert.ok((await position(page,first+1)).top>=0);
  await page.locator('#thread-unread').click();
  await progress(page,45);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Keep this text');
  assert.equal(await page.locator('#thread-unread').isHidden(),true);
}));

test('a late read receipt flushes the latest visible progress without acknowledging a newer arrival',async()=>fixture(async(page,data)=>{
  data.threads=[conversation(replies(32))];
  const held=await holdRequest(page,'**/threads/1/read');
  let end;
  try {
    await open(page);
    await held.started;
    const first=await through(page);
    assert.ok(first<10);
    for(let step=1;step<=3;step++) {
      await scrollToEnd(page,first+step);
      await settle(page);
    }
    end=first+3;
    data.threads[0].messages.push(incoming(33));
    await page.evaluate(()=>refresh());
  } finally { held.release(); await held.remove(); }
  await progress(page,end);
  assert.deepEqual(reads(data),[end-3,end]);
  assert.equal(await page.evaluate(()=>state.thread.unread),33-end);
}));

test('tiny catch-up pages stay anchored while loading and never mark unseen replies',async()=>fixture(async(page,data)=>{
  data.threads=[conversation(replies(24))]; data.pageLimit=2;
  const held=await holdRequest(page,/\/threads\/1\/messages\?after=4(?:&|$)/,'GET');
  try {
    await manualPolling(page); await reloadPage(page);
    await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
    await held.started;
    assert.equal(await page.locator('[data-message]').count(),4);
    assert.deepEqual(reads(data),[]);
  } finally { held.release(); await held.remove(); }
  await page.waitForFunction(()=>state.thread && !state.thread.loadingNew);
  const first=await position(page,1);
  assert.ok(first.top>=0 && first.top<first.height*.35,JSON.stringify(first));
  const last=await through(page);
  assert.ok(last<10);
  await progress(page,last);
  assert.deepEqual(reads(data),[last]);
  await page.locator('#thread-unread').click(); await progress(page,24);
  assert.equal(await page.locator('#thread-first-unread').isHidden(),true);
}));

test('a phone returning from the list starts at the first of a burst of hidden messages',async()=>fixture(async(page,data)=>{
  data.threads=[conversation(replies(15))]; data.reads[1]=15;
  await open(page,375,667);
  await page.locator('#back-to-threads').click();
  data.threads[0].messages.push(...replies(22,16));
  await page.evaluate(()=>refresh());
  assert.deepEqual(reads(data),[]);
  await page.locator('[data-thread="1"]').click(); await settle(page);
  const first=await position(page,16);
  assert.ok(first.top>=0 && first.top<first.height*.35,JSON.stringify(first));
  const last=await through(page);
  assert.ok(last>=16 && last<37);
  await progress(page,last);
  const anchor=await position(page,15);
  await page.locator('#close-thread').click();
  await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>state.thread && !state.thread.loadingNew);
  assert.ok(Math.abs((await position(page,15)).top-anchor.top)<2,'dismissal keeps the first visible message in place');
  assert.equal(await page.locator('[data-unread-divider]').evaluate(el=>Number(el.nextElementSibling.dataset.message)),last+1);
}));

test('a saved message link opens history and can return to the first live unread reply on a phone',async()=>fixture(async(page,data)=>{
  data.threads=[conversation(replies(40))]; data.reads[1]=4;
  await manualPolling(page); await page.setViewportSize({width:320,height:620});
  await page.goto(page.url()+'&thread=1&message=32');
  await page.locator('[data-message="32"].message-target').waitFor();
  await page.locator('#thread-first-unread').waitFor();
  await snapshot(page,'history-link');
  assert.deepEqual(reads(data),[]);
  assert.equal(await page.getByRole('button',{name:/Jump to latest/}).count(),1);
  await page.locator('#thread-first-unread').click();
  await page.waitForFunction(()=>state.thread?.id===1 && !state.thread.messageWindow && !state.thread.loadingNew);
  assert.ok((await position(page,5)).top>0);
  assert.equal(new URL(page.url()).searchParams.has('message'),false);
  const last=await through(page); assert.ok(last<32);
  await progress(page,last);
}));

test('saving progress recovers after a failed read and cannot bleed into another thread',async()=>fixture(async(page,data)=>{
  data.threads=[conversation(replies(25)),conversation([incoming(44)],{id:2,title:'Another thread'})];
  data.readFailure=true;
  await open(page);
  await page.locator('#thread-read-error').waitFor();
  assert.equal(data.reads[1],undefined);
  assert.equal(await page.evaluate(()=>state.thread.unread),25);
  data.readFailure=false;
  await page.evaluate(()=>refresh());
  await page.locator('#thread-read-error').waitFor({state:'hidden'});
  const first=await through(page);
  assert.ok(first>0 && first<10);
  await progress(page,first);
  const held=await holdRequest(page,'**/threads/1/read');
  try {
    await scrollToEnd(page,first+2); await held.started;
    await page.locator('[data-thread="2"]').click();
    await progress(page,44);
  } finally { held.release(); await held.remove(); }
  await page.waitForFunction(()=>state.thread.id===2 && state.thread.unread===0);
  assert.equal(data.reads[2],44);
  assert.equal(await page.locator('#thread-unread').isHidden(),true);
}));

test('live arrivals follow the latest reader without skipping a burst or displacing a reader in history',async()=>fixture(async(page,data)=>{
  data.threads=[conversation(replies(18))]; data.reads[1]=18;
  await open(page,375,667);
  const box=page.locator('#messages');
  data.threads[0].messages.push(incoming(19));
  await page.evaluate(()=>refresh()); await progress(page,19);
  assert.ok(await box.evaluate(el=>el.scrollHeight-el.clientHeight-el.scrollTop<2));
  data.threads[0].messages.push(...replies(20,20));
  await page.evaluate(()=>refresh()); await settle(page);
  const start=await position(page,20);
  assert.ok(start.top>=0 && start.top<start.height*.35,JSON.stringify(start));
  const last=await through(page);
  assert.ok(last>=20 && last<39);
  await progress(page,last);
  await box.evaluate(el=>el.scrollTop=50); await settle(page);
  await page.locator('#message-form textarea').fill('Reply while reading earlier history');
  await page.locator('#message-form button[type=submit]').click();
  await page.waitForFunction(()=>!pendingSends.size);
  data.threads[0].messages.push(incoming(41));
  await page.evaluate(()=>refresh()); await settle(page);
  assert.equal(await box.evaluate(el=>el.scrollTop),50);
  assert.equal(data.reads[1],last,'an outgoing reply does not advance the unread position');
}));

test('a late save after reopening the same thread cannot leave the new view waiting for a poll',async()=>fixture(async(page,data)=>{
  data.threads=[conversation(replies(23))];
  const held=await holdRequest(page,'**/threads/1/read');
  let first;
  try {
    await open(page);
    await held.started;
    first=await through(page);
    await page.locator('#close-thread').click();
    await page.locator('[data-thread="1"]').click();
    await page.waitForFunction(()=>state.thread?.id===1 && !state.thread.loadingNew);
    await settle(page);
  } finally { held.release(); await held.remove(); }
  await progress(page,first);
  assert.deepEqual(reads(data),[first]);
  assert.equal(await page.evaluate(()=>state.thread.unread),23-first);
}));

test('jump to latest during a poll acknowledges the displayed snapshot before dismissal',async()=>fixture(async(page,data)=>{
  data.threads=[conversation(replies(26))];
  await open(page);
  const first=await through(page); await progress(page,first);
  const held=await holdRequest(page,url=>url.pathname==='/threads/1/messages' && url.searchParams.get('after')==='26','GET');
  try {
    await page.evaluate(()=>{window.pendingRefresh=refreshThread(false);});
    await held.started;
    await page.locator('#thread-unread').click();
    await progress(page,26);
    assert.equal(reads(data).at(-1),26);
    await page.locator('#close-thread').click();
    data.threads[0].messages.push(incoming(27));
  } finally {held.release();await held.remove();await page.evaluate(()=>window.pendingRefresh);}
  assert.equal(data.reads[1],26);
}));

test('reopening a cached tail follows a newer read position beyond the first catch-up page',async()=>fixture(async(page,data)=>{
  data.pageLimit=2;
  data.threads=[conversation(replies(8))]; data.reads[1]=8;
  await open(page);
  await page.locator('#close-thread').click();
  data.threads[0].messages.push(...replies(32,9));
  data.reads[1]=16;
  await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>state.thread?.id===1 && !state.thread.loadingNew);
  await settle(page);
  const next=await position(page,17);
  assert.ok(next.top>=0 && next.top<next.height*.35,JSON.stringify(next));
  assert.ok(await through(page)<40);
  await progress(page,await through(page));
}));

test('opening context during a live arrival keeps the original snapshot and the later reply unread',async()=>fixture(async(page,data)=>{
  data.threads=[conversation(replies(22))]; data.reads[1]=4;
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click();
  const held=await holdRequest(page,url=>url.pathname==='/threads/1/messages/context','GET');
  try {
    await page.locator('[data-thread="1"]').click(); await held.started;
    data.threads[0].messages.push(incoming(23));
    assert.deepEqual(reads(data),[]);
  } finally {held.release();await held.remove();}
  await page.waitForFunction(()=>state.thread?.id===1 && !state.thread.loadingNew);
  const last=await through(page);
  assert.ok(last>=5 && last<22);
  assert.equal(await page.locator('[data-message="23"]').count(),0);
  await progress(page,last);
  assert.equal(await page.evaluate(()=>state.thread.unread),23-last);
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('[data-message="23"]').count(),1);
  assert.equal(data.reads[1],last);
}));

test('one new reply needs only the preceding message for context',async()=>fixture(async(page,data)=>{
  data.threads=[conversation(replies(100))]; data.reads[1]=99;
  await open(page);
  await progress(page,100);
  const request=data.getRequests.find(url=>url.startsWith('/threads/1/messages/context?'));
  assert.equal(new URL(request,page.url()).searchParams.get('limit'),'2');
  assert.deepEqual(await page.locator('[data-message]').evaluateAll(rows=>rows.map(row=>row.dataset.message)),['99','100']);
}));

test('a fresh server position clears a lost receipt warning without resending the read',async()=>fixture(async(page,data)=>{
  data.threads=[conversation(replies(25))];
  await page.route('**/threads/1/read',async route=>{
    const saved=await route.fetch();
    await route.fulfill({response:saved,json:{}});
  });
  await open(page);
  await page.locator('#thread-read-error').waitFor();
  const first=await through(page);
  assert.equal(data.reads[1],first);
  await page.evaluate(()=>refresh());
  await progress(page,first);
  assert.equal(await page.locator('#thread-read-error').isHidden(),true);
  assert.deepEqual(reads(data),[first]);
}));

test('a long live reply starts at its first line while the previous read is saving',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([incoming(1)])];
  const held=await holdRequest(page,'**/threads/1/read');
  try {
    await open(page,375,667);
    await held.started;
    data.threads[0].messages.push(incoming(2,'Another update.\n'.repeat(100)));
    await page.evaluate(()=>refresh()); await settle(page);
    const next=await position(page,2);
    assert.ok(next.top>=0 && next.top<next.height*.35 && next.bottom>next.height,JSON.stringify(next));
  } finally {held.release();await held.remove();}
  await progress(page,1);
  await page.evaluate(()=>refresh()); await settle(page);
  assert.deepEqual(reads(data),[1]);
  await scrollToEnd(page,2);
  await progress(page,2);
}));
