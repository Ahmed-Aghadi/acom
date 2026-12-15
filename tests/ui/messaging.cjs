const {
  test, assert, clipboardPermissions, projectId, fixture, reloadPage, visibleControl, incoming,
  conversation, submitMessageSearch, holdRequest, manualPolling, messageIds
} = require('./helpers.cjs');

test('a failed message-search page keeps the previous page and retry history',async()=>fixture(async(page,data)=>{
  data.pageLimit=2;data.threads=[conversation(Array.from({length:5},(_,index)=>incoming(index+1,'Matching needle')))];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('#open-message-search').click();
  await submitMessageSearch(page,{query:'needle'});await page.locator('[data-message-result="5"]').waitFor();
  let fail=true;
  await page.route(url=>url.pathname.endsWith('/messages/search')&&url.searchParams.get('before')==='4',route=>{
    if(fail){fail=false;return route.fulfill({status:503,json:{error:'Temporary search failure'}});}
    return route.continue();
  });
  await page.locator('#message-search-more').click();
  await page.locator('#message-search-status').filter({hasText:'Temporary search failure'}).waitFor();
  assert.deepEqual(await page.locator('#message-search-results [data-message-result]').evaluateAll(nodes=>nodes.map(node=>Number(node.dataset.messageResult))),[5,4]);
  assert.equal(await page.locator('#message-search-more').isVisible(),true,'the failed page can be retried');
  assert.equal(await page.locator('#message-search-previous').isHidden(),true,'failed paging does not commit navigation');
  await page.locator('#message-search-more').click();await page.locator('[data-message-result="3"]').waitFor();
  await page.locator('#message-search-previous').click();await page.locator('[data-message-result="5"]').waitFor();
  assert.equal(await page.locator('#message-search-previous').isHidden(),true,'one successful next page needs one previous navigation');
  await page.locator('#message-search-more').click();await page.locator('[data-message-result="3"]').waitFor();
  await page.route(url=>url.pathname.endsWith('/messages/search')&&url.searchParams.get('text')==='other',route=>route.fulfill({status:503,json:{error:'Temporary search failure'}}));
  await page.locator('#message-search-form [name=query]').fill('other');
  await page.locator('#message-search-form').evaluate(form=>form.requestSubmit());
  await page.locator('#message-search-status').filter({hasText:'Temporary search failure'}).waitFor();
  assert.equal(await page.locator('#message-search-previous').isHidden(),true,'editing discards the old navigation stack');
}));

test('persisted message IDs, copy references and deep links remain distinct from raw message copying and local send IDs',async()=>fixture(async(page,data)=>{
  const source='**Original markdown**\nExact trailing spaces.  ';
  data.threads=[conversation([incoming(1,source)])];data.reads[1]=1;
  await manualPolling(page);await reloadPage(page);
  await page.context().grantPermissions(clipboardPermissions);
  await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  assert.match(await page.locator('[data-message="1"] [data-message-id]').textContent(),/#1/);
  await page.locator('[data-copy-message="1"]').click();
  await page.waitForFunction(text=>navigator.clipboard.readText().then(value=>value===text),source);
  await page.locator('[data-copy-message-reference="1"]').click();
  await page.waitForFunction(()=>navigator.clipboard.readText().then(value=>/thread #1/i.test(value)&&/message #1/i.test(value)));
  await page.locator('[data-copy-message-link="1"]').click();
  await page.waitForFunction(()=>navigator.clipboard.readText().then(value=>/^https?:/.test(value)));
  const link=await page.evaluate(()=>navigator.clipboard.readText());const url=new URL(link);
  assert.equal(url.searchParams.get('project'),projectId(1));assert.equal(url.searchParams.get('thread'),'1');assert.equal(url.searchParams.get('message'),'1');
  const held=await holdRequest(page,'**/messages');await page.locator('#message-form textarea').fill('Pending reply');await page.locator('#message-form button[type=submit]').click();await held.started;
  const pending=page.locator('[data-pending-message]');await pending.waitFor();
  assert.equal(await pending.locator('[data-message-id],[data-copy-message-reference],[data-copy-message-link],[data-message-details]').count(),0,'local attempt IDs are never exposed as persisted references');
  held.release();await held.remove();await page.locator('[data-message="2"] [data-message-id]').waitFor();
  await page.waitForFunction(()=>!refreshPending && !threadLoading);
  await page.goto(link);await page.waitForFunction(()=>state.selectedThread===1&&document.querySelector('#messages [data-message="1"].message-target'));
  assert.equal(await page.locator('#message-form textarea').evaluate(el=>el===document.activeElement),false,'a link to a specific message opens for reading');
  assert.equal(await page.locator('#page-threads').evaluate(node=>node.classList.contains('active')),true);
  assert.match(await page.locator('#messages [data-message="1"] .message-text').textContent(),/Original markdown\nExact trailing spaces\./);
}));

test('thread sender details reopen an off-page agent once without losing the conversation or draft', async () => fixture(async (page,data) => {
  await manualPolling(page);
  data.pageLimit=1;
  data.agents=[1,2,3].map(id=>({id,project:projectId(1),name:`Reviewer ${id}`,state:id===2?'closed':'idle'}));
  data.agents.push({id:2,project:projectId(2),name:'Other project',state:'closed'});
  data.threads=[conversation([{...incoming(1),sender:2}],{members:[0,2]})];
  await reloadPage(page);
  await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  const draft=page.locator('#message-form textarea');
  await draft.fill('A follow-up for the reviewer');
  assert.equal(await page.evaluate(()=>!!findAgent(2)),false);
  const sender=page.locator('[data-message="1"] .message-author').getByRole('button',{name:'agent 2'});
  assert.equal(await sender.getAttribute('aria-haspopup'),'dialog');
  await sender.focus();
  await page.keyboard.press('Enter');
  const dialog=page.getByRole('dialog',{name:'Reviewer 2 · #2'}),reopen=dialog.getByRole('button',{name:'Reopen agent',exact:true});
  await reopen.waitFor();
  const focused=locator=>locator.evaluate(node=>document.activeElement===node);
  const overview=dialog.getByRole('heading',{name:'Overview',exact:true});
  await overview.focus();
  await page.keyboard.press('Tab');
  assert.equal(await focused(reopen),true);
  const detailAX=await dialog.ariaSnapshot();
  assert.match(detailAX,/status: closed/);
  assert.match(detailAX,/button "Reopen agent"/);
  await dialog.locator('#agent-identity').evaluate(node=>{
    window.agentAnnouncementChanges=0;
    new MutationObserver(records=>{window.agentAnnouncementChanges+=records.length;}).observe(node,{childList:true});
  });
  await page.evaluate(()=>refresh());
  assert.equal(await focused(reopen),true);
  assert.equal(await page.evaluate(()=>window.agentAnnouncementChanges),0,'unchanged polls leave the live state text alone');
  const prompts=[];
  page.on('dialog',async d=>{prompts.push(d.message());if(prompts.length===1)await d.dismiss();else await d.accept();});
  const posts=()=>data.wireRequests.filter(r=>r.method==='POST' && r.url.endsWith('/reopen'));
  await page.keyboard.press('Enter');
  assert.match(prompts[0],/Reopen .*Reviewer 2.*#2.*quota/);
  assert.equal(posts().length,0);
  assert.equal(await focused(reopen),true);
  const pending=await holdRequest(page,'**/agents/2/reopen');
  try {
    await page.keyboard.press('Enter'); await pending.started;
    await page.evaluate(()=>refresh());
    assert.equal(await reopen.isDisabled(),true);
    assert.equal(await focused(reopen),true);
    assert.match(await dialog.ariaSnapshot(),/status: Updating agent/);
    await page.keyboard.press('Enter');
    await reopen.dispatchEvent('click');
  } finally {pending.release();await pending.remove();}
  await page.waitForFunction(()=>!agentTransitions.size && document.querySelector('#agent-field-state')?.textContent==='idle');
  assert.equal(prompts.length,2);
  assert.deepEqual(posts().map(r=>r.url),[`/p/${projectId(1)}/agents/2/reopen`]);
  assert.equal(data.agents.at(-1).state,'closed');
  assert.equal(await reopen.isVisible(),false);
  assert.equal(await dialog.isVisible(),true);
  assert.equal(await focused(overview),true);
  assert.match(await dialog.ariaSnapshot(),/status: idle/);
  assert.equal(await page.evaluate(()=>window.agentAnnouncementChanges),1,'one state change updates the live region once');
  await page.keyboard.press('Escape');
  await dialog.waitFor({state:'hidden'});
  assert.equal(await focused(sender),true);
  assert.equal(await page.locator('#page-threads.active [data-message="1"]').isVisible(),true);
  assert.equal(await draft.inputValue(),'A follow-up for the reviewer');
}));

test('a restart-paused sender can resume from a conversation even if the roster still says working', async () => fixture(async (page,data) => {
  await manualPolling(page);
  const agent={id:1,project:projectId(1),name:'Session reviewer',state:'working'};
  data.agents=[agent];
  data.threads=[conversation([incoming(1)])];
  await reloadPage(page);
  await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  const sender=page.locator('[data-message="1"] .message-author .agent-reference');
  await sender.waitFor();
  Object.assign(agent,{state:'paused',pause_reason:'restart'});
  await sender.click();
  const dialog=page.locator('#agent-dialog'), resume=dialog.getByRole('button',{name:'Resume agent',exact:true});
  await dialog.locator('#agent-field-state').waitFor();
  assert.equal(await resume.isVisible(),true);
  assert.match(await dialog.locator('#agent-identity').innerText(),/Paused after restart/);
  assert.match(await dialog.innerText(),/restart interrupted this turn/i);
  const prompts=[];
  page.on('dialog',async d=>{prompts.push(d.message());await d.accept();});
  await resume.click();
  await page.waitForFunction(()=>!agentTransitions.size && document.querySelector('#agent-field-state')?.textContent==='working');
  assert.equal(prompts.length,1);
  assert.match(prompts[0],/Resume .*Session reviewer.*#1.*quota/);
  assert.equal(data.requests.filter(r=>r.url==='/agents/1/resume').length,1);
  assert.equal(await resume.isVisible(),false);
  Object.assign(agent,{state:'crashed',problem:'Synthetic failure'});
  await page.evaluate(()=>refresh());
  await dialog.getByRole('button',{name:'Retry same model'}).click();
  await page.waitForFunction(()=>!agentTransitions.size && document.querySelector('#agent-field-state')?.textContent==='working');
  assert.equal(prompts.length,2);
  assert.match(prompts[1],/Retry .*Session reviewer.*#1.*same model/);
  await dialog.locator('.dialog-close').click();
  assert.equal(await sender.isVisible(),true);
}));

test('a lost message receipt stays unconfirmed, flushes polled messages, and never silently retries', async () => fixture(async (page,data) => {
  data.threads=[conversation([])];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  const abort=async route=>{await route.fetch(); await route.abort('failed');};
  await page.route('**/messages',abort);
  await page.locator('#message-form textarea').fill('Possibly saved'); await page.locator('#message-form button[type=submit]').click();
  await page.waitForFunction(()=>document.querySelector('.message.unconfirmed'));
  assert.match(await page.locator('.message-delivery').textContent(),/^Delivery unconfirmed/);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Possibly saved');
  await page.evaluate(()=>refreshThread());
  assert.deepEqual(await messageIds(page),[1]);
  assert.equal(await page.locator('.message.unconfirmed').count(),1,'matching text does not invent request identity');
  assert.equal(data.requests.filter(request=>request.url==='/messages').length,1);
  page.once('dialog',dialog=>dialog.dismiss()); await page.locator('#message-form button[type=submit]').click();
  assert.equal(data.requests.filter(request=>request.url==='/messages').length,1,'retry requires an explicit uncertainty confirmation');
  await page.unroute('**/messages',abort);
}));

test('a malformed successful message receipt cannot clear a draft or claim delivery', async () => fixture(async (page,data) => {
  data.threads=[conversation([])];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await page.route('**/messages',route=>route.fulfill({status:200,contentType:'application/json',body:'{}'}));
  await page.locator('#message-form textarea').fill('Keep this without a receipt ID'); await page.locator('#message-form button[type=submit]').click();
  await page.waitForFunction(()=>document.querySelector('.message.unconfirmed'));
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Keep this without a receipt ID');
  assert.equal(await page.locator('[data-message]').count(),0);
  assert.match(await page.locator('#toast').textContent(),/did not contain a message ID/);
  assert.equal(data.requests.filter(request=>request.url==='/messages').length,0);
}));

test('message layout preference overrides resizing, survives reload and synchronizes with other tabs',async()=>fixture(async page=>{
  const layout=()=>page.locator('html').getAttribute('data-message-layout');
  await manualPolling(page);await page.setViewportSize({width:1200,height:800});await reloadPage(page);
  assert.equal(await layout(),'side');
  const pref=await visibleControl(page,'#message-layout-preference');
  await pref.selectOption('header');assert.equal(await layout(),'header');
  await reloadPage(page);assert.equal(await layout(),'header');
  const other=await page.context().newPage();
  try {
    await other.goto(page.url());const second=await visibleControl(other,'#message-layout-preference');
    assert.equal(await second.inputValue(),'header');
    await second.selectOption('side');
    await page.waitForFunction(()=>document.documentElement.dataset.messageLayout==='side');
    await page.setViewportSize({width:375,height:760});assert.equal(await layout(),'side');
    await second.selectOption('auto');
    await page.waitForFunction(()=>document.documentElement.dataset.messageLayout==='header');
    assert.equal(await page.locator('#message-layout-preference').inputValue(),'auto');
    await page.setViewportSize({width:1200,height:800});
    await page.waitForFunction(()=>document.documentElement.dataset.messageLayout==='side');
    assert.equal(await page.evaluate(()=>localStorage.getItem('acom:message-layout')),null);
  } finally {await other.close();}
}));
