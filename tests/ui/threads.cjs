const {
  test, assert, path, clipboardPermissions, projectId, configId, catalog, settings, fixture,
  reloadPage, visibleControl, openLaunch, openSidebar, openThreadDetails, incoming, conversation,
  submitMessageSearch, selectText, holdRequest, manualPolling, messageIds, loadEarlierPage,
  designAgents, holdMessageReceipt
} = require('./helpers.cjs');

test('identical local thread and message IDs retain separate drafts, read acknowledgements and send destinations',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([incoming(1,'First project message')]),conversation([incoming(1,'Second project message')],{project:projectId(2)})];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();
  const held=await holdRequest(page,url=>url.pathname==='/threads/1/read'&&url.searchParams.get('project')===projectId(1));
  await page.locator('[data-thread="1"]').click();await held.started;
  await page.locator('#message-form textarea').fill('First project draft');
  await page.locator('#project-select').selectOption(projectId(2));await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
  await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>state.thread?.project===projectId(2)&&state.thread.last_read===1);
  assert.match(await page.locator('#messages').textContent(),/Second project message/);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'');
  assert.equal(data.projectReads[`${projectId(2)}:1`],1);
  assert.equal(data.projectReads[`${projectId(1)}:1`],undefined,'a blocked receipt in another project does not share read state');
  await page.locator('#message-form textarea').fill('Reply in second project');await page.locator('#message-form button[type=submit]').click();
  await page.waitForFunction(()=>!pendingSends.size);
  assert.equal(data.threads[0].messages.length,1);assert.equal(data.threads[1].messages.at(-1).text,'Reply in second project');
  held.release();await held.remove();await page.waitForFunction(()=>reading.size===0);
  assert.equal(await page.evaluate(()=>state.thread.project),projectId(2));
  await page.locator('#project-select').selectOption(projectId(1));await page.waitForFunction(()=>state.selectedProject===projectId(1)&&refreshPending===0);
  await page.locator('[data-thread="1"]').click();await page.locator('#message-form textarea').waitFor();
  assert.equal(await page.locator('#message-form textarea').inputValue(),'First project draft');
}));

test('server-backed drafts survive browser cache removal and flush the original thread when it closes',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([])];const key=`${projectId(1)}:1`;
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>draftEntry(state.selectedProject,1).loaded);
  await page.locator('#message-form textarea').fill('Persistent server draft');await page.locator('#close-thread').click();
  await page.waitForFunction(()=>[...drafts.values()].every(entry=>!entry.dirty&&!entry.pending));
  assert.equal(data.serverDrafts[key].text,'Persistent server draft');
  await page.evaluate(()=>localStorage.clear());await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>document.querySelector('#message-form textarea')?.value==='Persistent server draft');
  assert.match(await page.locator('#draft-status').textContent(),/saved to server/);
  assert.equal(data.draftRequests.filter(request=>request.method==='PUT').length,1,'opening and reading a saved draft do not write it again');
}));

test('expanded thread details add controls and metadata without repeating the visible title or summary', async () => fixture(async (page,data) => {
  const title='One compact conversation';
  data.agents=[{id:1,project:projectId(1),name:'Reviewer',state:'idle'}];
  data.threads=[conversation([],{title,owner:1,watch:['working','idle'],events:[{id:1,at:1,kind:'thread.joined',agent:1,actor:'acom',summary:'agent 1 joined · Review started',details:{reason:'Review started'}}]})];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  const summary=await page.locator('#thread-summary').textContent();
  await openThreadDetails(page);
  const details=await page.locator('#thread-details .thread-details-content').textContent();
  assert.doesNotMatch(details,/One compact conversation|Thread #1|Public|You’re a member/,'details do not repeat the visible title, ID, access or participation');
  assert.match(details,/Owner: #1 Reviewer.*Members:.*Reviewer.*Live filters: working, idle/);
  for(const id of ['copy-thread','thread-membership','remove-thread-members','change-thread-owner','thread-history'])assert.equal(await page.locator(`#${id}`).isVisible(),true,`${id} remains available`);
  assert.equal(await page.locator('#thread-summary').textContent(),summary);
  assert.equal(await page.locator('.thread-header h2').count(),1);
  assert.equal(await page.locator('#thread-full-title').count(),0);
  await page.locator('#thread-history > summary').click();
  assert.match(await page.locator('#thread-events').textContent(),/Review started/);
}));

test('thread details preserve disclosure, selected metadata, draft and scroll across polling without leaking to another thread', async () => fixture(async (page,data) => {
  const messages=Array.from({length:30},(_,i)=>incoming(i+1,`Reply ${i+1}. ${'Detailed project update. '.repeat(8)}`));
  data.threads=[conversation(messages,{owner:0,watch:['working','idle','group:review'],events:[{id:1,at:1,kind:'thread.joined',agent:1,actor:'acom',summary:'agent 1 joined · working matched',details:{reason:'working matched'}}]}),conversation([],{id:2,title:'Other conversation'})];
  await manualPolling(page); await page.setViewportSize({width:1280,height:900}); await reloadPage(page);
  await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await openThreadDetails(page); await page.locator('#thread-history > summary').click();
  assert.match(await page.locator('#thread-watch').textContent(),/Live filters: working, idle, group:review/);
  assert.match(await page.locator('#thread-events').textContent(),/working matched/);
  await page.locator('#message-form textarea').fill('Retain this detailed conversation draft');
  await page.locator('#messages').evaluate(node=>{node.scrollTop=160;});
  const selected=await selectText(page,'#thread-metadata');
  const scroll=await page.locator('#messages').evaluate(node=>node.scrollTop);
  data.threads[0].owner=2;data.threads[0].messages.push(incoming(31,'Arrived while reading details'));
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#thread-details').evaluate(details=>details.open),true);
  assert.equal(await page.locator('#thread-history').evaluate(details=>details.open),true);
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  assert.equal(await page.evaluate(()=>window.selectedNode.isConnected),true);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Retain this detailed conversation draft');
  assert.equal(await page.locator('#messages').evaluate(node=>node.scrollTop),scroll);
  assert.equal(await page.locator('[data-message="31"] .message-text').textContent(),'Arrived while reading details');
  await page.evaluate(()=>getSelection().removeAllRanges());
  await page.waitForFunction(()=>document.querySelector('#thread-metadata').textContent.includes('Owner: #2'));
  await page.locator('[data-thread="2"]').click();
  await page.waitForFunction(()=>state.thread?.id===2);
  assert.equal(await page.locator('#thread-details').evaluate(details=>details.open),false,'another conversation starts with compact details');
  assert.equal((await page.locator('#thread-summary').textContent()).includes('Thread #2'),true);
  await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>state.thread?.id===1);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Retain this detailed conversation draft');
  assert.equal(await page.locator('#thread-details').evaluate(details=>details.open),false,'reopening does not inherit another pane’s disclosure state');
}));

test('project switching isolates threads; launch can target a different project', async () => fixture(async (page, data) => {
  data.threads.push({ id: 1, project:projectId(1), title: 'First project', members: [], messages: [] });
  await reloadPage(page);
  await page.locator('[data-page="threads"]').click();
  await page.locator('[data-thread-filter=all]').click();
  await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form').waitFor();
  await page.locator('#project-select').selectOption(projectId(2));
  await page.waitForFunction(() => document.querySelector('#project-path').textContent === '/projects/other');
  assert.equal(new URL(page.url()).searchParams.get('project'), projectId(2));
  assert.equal(await page.locator('#thread-list [data-thread]').count(), 0);
  assert.equal(await page.locator('#message-form').count(), 0);
  await openLaunch(page);
  assert.equal(await page.locator('#launch-project-select').inputValue(), projectId(2));
  await page.locator('#launch-project-select').selectOption(projectId(1));
  assert.match(await page.locator('#launch-project').textContent(), /\/projects\/example/);
  await (await visibleControl(page,'#launch-form [name=task]')).fill('Different project');
  await page.locator('#launch-form button.primary').click();
  await page.waitForFunction(() => !document.querySelector('#launch-dialog').open);
  assert.equal(data.requests.at(-1).body.project, projectId(1));
  await reloadPage(page);
  await page.waitForFunction(() => document.querySelector('#project-select').value === projectId(2));
  assert.equal(await page.locator('#project-path').textContent(), '/projects/other');
}));

test('missing owner metadata never implies that the original creator or user still owns the thread', async () => fixture(async (page, data) => {
  data.threads=[conversation([],{created_by:1,owner:2})];
  await manualPolling(page); await reloadPage(page);
  await page.route(/\/threads\/1\/metadata(?:\?|$)/,async route=>{
    const response=await route.fetch(), body=await response.json(); delete body.owner;
    await route.fulfill({response,json:body});
  });
  await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  assert.match(await page.locator('#thread-metadata').textContent(),/Owner: unavailable/);
  assert.doesNotMatch(await page.locator('#thread-metadata').textContent(),/Owner: #1|Owner: you/);
  await openThreadDetails(page); await page.locator('#change-thread-owner').click();
  assert.equal(await page.locator('#thread-owner-current').textContent(),'Current owner: unavailable');
  assert.equal(data.requests.filter(r=>r.url.endsWith('/owner')).length,0);
}));

test('an exact message ID absent from the current thread offers an explicit project-wide lookup without switching threads',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([]),conversation([incoming(83,'Message in the other thread')],{id:2,title:'Other thread'})];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('Keep this draft');await page.locator('#thread-message-search').click();
  await submitMessageSearch(page,{query:'83',mode:'id'});await page.locator('#message-search-all').waitFor();
  assert.equal(await page.evaluate(()=>state.selectedThread),1);assert.equal(await page.locator('#message-search-results [data-message-result]').count(),0);
  await page.locator('#message-search-all').click();await page.locator('[data-message-result="83"]').waitFor();
  assert.equal(await page.locator('#message-search-form [name=scope]').inputValue(),'all');
  assert.equal(await page.evaluate(()=>state.selectedThread),1,'broadening an ID lookup is not opening the other thread');
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Keep this draft');assert.equal(data.requests.length,0);
  await page.locator('[data-message-result="83"]').click();await page.locator('#messages [data-message="83"].message-target').waitFor();
  assert.equal(await page.evaluate(()=>state.selectedThread),2);assert.equal(data.reads[2],undefined,'opening historical context still does not acknowledge messages');
  const input=page.locator('#message-form textarea');
  assert.equal(await input.evaluate(el=>el===document.activeElement),false,'a search result opens for reading');
  await page.locator('[data-thread="2"]').click();
  assert.equal(await input.evaluate(el=>el===document.activeElement),true,'selecting the thread explicitly allows typing');
}));

test('thread directory distinguishes loading and empty projects and restores just the first page while checking for changes',async()=>fixture(async(page,data)=>{
  data.pageLimit=2;
  data.threads=Array.from({length:5},(_,i)=>conversation([],{id:i+1,title:`Conversation ${i+1}`}));
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click();
  const list=page.locator('#thread-list'), count=page.locator('#thread-count'), more=page.locator('[data-more=threads]');
  const rows=()=>list.locator('[data-thread]').evaluateAll(nodes=>nodes.map(node=>node.textContent));
  await list.locator('[data-thread="5"]').waitFor();
  const first=await rows(); assert.equal(first.length,2);
  await more.click(); await page.waitForFunction(()=>document.querySelectorAll('#thread-list [data-thread]').length===4);
  const cold=await holdRequest(page,url=>url.pathname==='/threads'&&url.searchParams.get('project')===projectId(2),'GET');
  const overview=await holdRequest(page,url=>url.pathname==='/overview'&&url.searchParams.get('project')===projectId(2),'GET');
  await page.locator('#project-select').selectOption(projectId(2)); await overview.started;
  assert.match(await page.locator('#locks').textContent(),/Loading project locks/);
  assert.match(await page.locator('#activity').textContent(),/Loading activity/);
  assert.equal(await page.locator('#lock-count').textContent(),'');
  overview.release(); await overview.remove(); await cold.started;
  assert.equal(await list.innerText(),'Loading threads…'); assert.equal(await count.textContent(),'');
  assert.equal(await more.isHidden(),true);
  cold.release(); await cold.remove();
  await list.getByText(/No threads you’ve joined/).waitFor(); assert.equal(await count.textContent(),'0');
  data.threads.push(conversation([],{id:6,title:'Added while away'}));
  const warm=await holdRequest(page,url=>url.pathname==='/threads'&&url.searchParams.get('project')===projectId(1)&&url.searchParams.has('since'),'GET');
  await page.locator('#project-select').selectOption(projectId(1)); await warm.started;
  assert.deepEqual(await rows(),first); assert.equal(await list.getAttribute('aria-busy'),'true');
  assert.match(await page.locator('#thread-sort-status').innerText(),/Checking for updates/);
  assert.equal(await more.isDisabled(),true);
  warm.release(); await warm.remove(); await list.getByText('Added while away',{exact:true}).waitFor();
  assert.equal(await count.textContent(),'6'); assert.equal((await rows()).length,2);
  await more.click(); await page.waitForFunction(()=>document.querySelectorAll('#thread-list [data-thread]').length===4);
  assert.deepEqual(await list.locator('[data-thread]').evaluateAll(nodes=>nodes.map(n=>n.dataset.thread)),['6','5','4','3']);
  await list.locator('[data-thread="6"]').click(); await page.locator('#messages').getByText('No messages yet').waitFor();
}));

test('thread directory failures distinguish unavailable data from saved rows and recover with an unchanged revision',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([])];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click();
  const list=page.locator('#thread-list'),status=page.locator('#thread-sort-status');
  const fail=route=>route.fulfill({status:503,json:{error:'Directory offline'}});
  const all=url=>url.pathname.endsWith('/threads')&&url.searchParams.get('category')==='all';
  await page.route(all,fail); await page.locator('[data-thread-filter=all]').click();
  await list.getByText('Thread list unavailable.').waitFor();
  assert.match(await status.innerText(),/Directory offline/); assert.equal(await page.locator('#thread-count').innerText(),'');
  await page.unroute(all,fail); await page.evaluate(()=>refresh()); await list.locator('[data-thread="1"]').waitFor();
  const mine=url=>url.pathname.endsWith('/threads')&&url.searchParams.get('category')==='mine';
  await page.route(mine,fail); await page.locator('[data-thread-filter=mine]').click();
  await status.getByText(/Showing the last available list/).waitFor();
  assert.equal(await status.evaluate(el=>el.scrollWidth<=el.clientWidth),true,'the complete retry explanation fits the directory column');
  assert.equal(await list.locator('[data-thread]').count(),1); assert.equal(await list.getAttribute('aria-busy'),'false');
  await page.unroute(mine,fail); await page.evaluate(()=>refresh());
  assert.equal(await status.innerText(),''); assert.equal(await list.getAttribute('aria-busy'),'false');
  const calls=data.getRequests.filter(url=>url.startsWith('/threads?')).length;
  await page.evaluate(()=>refresh());
  assert.equal(data.getRequests.filter(url=>url.startsWith('/threads?')).length,calls);
  await page.route(all,r=>r.fulfill({status:404,json:{error:'Project no longer available'}}));
  await page.locator('[data-thread-filter=all]').click(); await list.getByText('Thread list unavailable.').waitFor();
  assert.equal(await list.locator('[data-thread]').count(),0);
  const cold=await holdRequest(page,mine,'GET');
  await page.locator('[data-thread-filter=mine]').click(); await cold.started;
  assert.equal(await list.innerText(),'Loading threads…','a missing project discards saved rows across its filters');
  cold.release(); await cold.remove();
}));

test('thread directory evicts the least recently used filter and never restores a different query',async()=>fixture(async(page,data)=>{
  data.threads=Array.from({length:9},(_,i)=>conversation([],{id:i+1,title:`Subject ${i+1}`}));
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click();
  const search=async text=>page.evaluate(async text=>{
    document.querySelector('#thread-search').value=text;
    await applyThreadFilters();
  },text);
  for(let id=1;id<=8;id++)await search(`Subject ${id}`);
  await search('Subject 1'); await search('Subject 9');
  const requests=[];
  page.on('request',r=>{const u=new URL(r.url());if(u.pathname.endsWith('/threads'))requests.push(u.searchParams);});
  await search('Subject 1'); await search('Subject 2'); await search('Missing title');
  assert.deepEqual(requests.map(q=>q.has('since')),[true,false,false]);
  assert.equal(await page.locator('#thread-list').innerText(),'No threads match these filters.');
}));

test('narrow thread rows expose counts and access without clipping and Details opens the full roster',async()=>fixture(async(page,data)=>{
  data.threads=[conversation(Array.from({length:35},(_,i)=>incoming(i+1)),{private:true,joinable:false,members:Array.from({length:14},(_,i)=>i)})];
  await manualPolling(page); await page.setViewportSize({width:320,height:740}); await reloadPage(page); await openSidebar(page);
  await page.locator('[data-page=threads]').click();
  const row=page.locator('[data-thread="1"]');
  assert.deepEqual(await row.locator('.thread-fact').allTextContents(),['Thread #1','35 messages','14 members','Private · members only']);
  assert.equal(await row.evaluate(el=>{
    const summary=el.querySelector('[data-part=summary]'), bounds=el.getBoundingClientRect();
    return summary.scrollWidth<=summary.clientWidth && [...summary.children].every(span=>{
      const r=span.getBoundingClientRect();return r.left>=bounds.left && r.right<=bounds.right && span.scrollWidth<=span.clientWidth;
    });
  }),true);
  await row.click(); await openThreadDetails(page); await page.locator('#thread-metadata [data-id="13"]').waitFor();
  assert.match(await page.locator('#thread-metadata').innerText(),/35 messages/);
}));

test('X dismissal preserves separate thread and project drafts across switching and reload without confirmation', async () => fixture(async (page, data) => {
  data.threads = [conversation([]), conversation([], {id:2,title:'Other thread'}), conversation([], {id:3,project:projectId(2),title:'Other project'})];
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('Keep my draft');
  let confirmations = 0;
  page.on('dialog', dialog => { confirmations++; dialog.dismiss(); });
  assert.equal(await page.getByRole('button',{name:'Dismiss conversation pane'}).textContent(), '×');
  await page.locator('[data-thread="2"]').click();
  await page.waitForFunction(() => document.querySelector('#message-form')?.dataset.draftThread === '2');
  assert.equal(await page.locator('#message-form textarea').inputValue(), '');
  await page.locator('#message-form textarea').fill('Second thread draft');
  await page.locator('#close-thread').click();
  assert.equal(await page.locator('#thread-main .empty strong').textContent(), 'Select a thread');
  await page.locator('[data-thread="1"]').click();
  assert.equal(await page.locator('#message-form textarea').inputValue(), 'Keep my draft');
  await page.locator('#project-select').selectOption(projectId(2));
  await page.locator('[data-thread="3"]').click();
  await page.locator('#message-form textarea').fill('Other project draft');
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  assert.equal(await page.locator('#thread-main .empty strong').textContent(), 'Select a thread');
  await page.locator('[data-thread="3"]').click();
  assert.equal(await page.locator('#message-form textarea').inputValue(), 'Other project draft');
  await page.locator('#project-select').selectOption(projectId(1));
  await page.locator('[data-thread="1"]').click();
  assert.equal(await page.locator('#message-form textarea').inputValue(), 'Keep my draft');
  await page.locator('[data-thread="2"]').click();
  await page.waitForFunction(() => document.querySelector('#message-form')?.dataset.draftThread === '2');
  assert.equal(await page.locator('#message-form textarea').inputValue(), 'Second thread draft');
  assert.equal(confirmations, 0);
  assert.deepEqual(data.threads[0].members, [0, 1]);
  assert.equal(data.requests.length, 0);
}));

test('a pending thread fetch cannot reopen or auto-read a thread after Close', async () => fixture(async (page, data) => {
  data.threads = [conversation([incoming(1)])];
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(() => document.querySelector('#unread-total').hidden);
  let release;
  const gate = new Promise(resolve => { release = resolve; });
  const threadPattern = /\/threads\/1\/messages(?:\?|$)/;
  await page.route(threadPattern, async route => { await gate; await route.continue(); });
  data.threads[0].messages.push(incoming(2, 'While fetch was pending'));
  const pending = page.waitForRequest(r => new URL(r.url()).pathname.endsWith('/threads/1/messages'));
  await page.evaluate(() => { window.pendingThread = refreshThread(); });
  await pending;
  await page.locator('#close-thread').click();
  release();
  await page.evaluate(async () => { await window.pendingThread; });
  await page.unroute(threadPattern);
  await page.evaluate(() => refresh());
  assert.equal(await page.locator('#thread-main .empty strong').textContent(), 'Select a thread');
  assert.match(await page.locator('#unread-total').textContent(), /1 unread/);
  assert.equal(data.reads[1], 1);
  assert.deepEqual(data.threads[0].members, [0, 1]);
  assert.equal(data.requests.filter(r => r.url.endsWith('/read')).length, 1);
}));

test('workspace expands with the viewport and sidebar collapse preserves conversation state', async () => fixture(async (page,data) => {
  data.threads=[conversation([incoming(1,'Select this reply without losing the draft.')])];
  await manualPolling(page); await page.setViewportSize({width:1280,height:900}); await reloadPage(page);
  assert.ok(await page.locator('.top').evaluate(node=>node.getBoundingClientRect().height<=60));
  await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('Keep this draft');
  const selected=await selectText(page,'[data-message="1"] .message-text');
  const width=await page.locator('#main-content').evaluate(node=>node.clientWidth);
  await page.locator('#sidebar-toggle').click();
  assert.equal(await page.locator('#sidebar-toggle').getAttribute('aria-expanded'),'false');
  assert.equal(await page.locator('#workspace-sidebar').evaluate(node=>node.inert),true);
  assert.ok(await page.locator('#main-content').evaluate((node,width)=>node.clientWidth>=width+200,width));
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Keep this draft');
  await page.evaluate(()=>getSelection().removeAllRanges());
  await reloadPage(page);
  assert.equal(await page.locator('#sidebar-toggle').getAttribute('aria-expanded'),'false');
  await page.locator('#sidebar-toggle').focus(); await page.keyboard.press('Enter');
  assert.equal(await page.locator('#sidebar-toggle').getAttribute('aria-expanded'),'true');
  await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Keep this draft');
  await page.setViewportSize({width:2400,height:1600});
  assert.ok(await page.locator('#main-content').evaluate(node=>node.getBoundingClientRect().width>2000),'wide and zoomed-out workspaces use available width');
  assert.ok(await page.locator('.thread-layout').evaluate(node=>node.getBoundingClientRect().height>1300),'tall workspaces are not capped at the old height');
  assert.ok(await page.locator('.thread-layout').evaluate(node=>node.getBoundingClientRect().bottom<=innerHeight));
  assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
}));

test('mobile sidebar defaults closed and navigation gives the conversation the viewport', async () => fixture(async (page,data) => {
  data.threads=[conversation([])];
  await manualPolling(page); await page.setViewportSize({width:320,height:568}); await reloadPage(page);
  assert.equal(await page.locator('#sidebar-toggle').getAttribute('aria-expanded'),'false');
  assert.equal(await page.locator('#workspace-sidebar').isVisible(),false);
  await openSidebar(page);
  assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  await page.locator('[data-page=threads]').click();
  assert.equal(await page.locator('#sidebar-toggle').getAttribute('aria-expanded'),'false');
  await page.locator('[data-thread="1"]').click();
  assert.ok(await page.locator('#message-form button[type=submit]').evaluate(node=>node.getBoundingClientRect().bottom<=innerHeight));
  assert.ok(await page.locator('#messages').evaluate(node=>node.clientHeight>=100));
  assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
}));

test('thread identifiers are visible and copyable for references in another conversation', async () => fixture(async (page, data) => {
  data.threads = [conversation([]),conversation([], {id:2,title:'Follow-up'})];
  await reloadPage(page); await page.context().grantPermissions(clipboardPermissions);
  await page.locator('[data-page=threads]').click();
  assert.match(await page.locator('[data-thread="1"] [data-part=summary]').textContent(), /Thread #1/);
  await page.locator('[data-thread="1"]').click();
  assert.match(await page.locator('#thread-summary').textContent(), /Thread #1/);
  await openThreadDetails(page); await page.locator('#copy-thread').click();
  await page.waitForFunction(() => document.querySelector('#toast').textContent === 'Copied thread #1');
  assert.equal(await page.evaluate(() => navigator.clipboard.readText()), 'thread #1');
  await page.locator('[data-thread="2"]').click();
  await page.locator('#message-form textarea').fill('See thread #1');
  await page.locator('#message-form button[type=submit]').click();
  await page.locator('[data-message] .message-text').waitFor();
  assert.equal(data.threads[1].messages[0].text, 'See thread #1');
}));

test('a stalled GET times out and polling recovers while pending read acknowledgements keep messages live', async () => fixture(async (page, data) => {
  const overview = await holdRequest(page, '**/overview*', 'GET');
  await page.evaluate(() => { window.pendingOverview = refresh(); });
  await overview.started;
  await page.waitForFunction(() => document.querySelector('#live-text').textContent === 'connection error', null, {timeout:18000});
  overview.release(); await overview.remove();
  await page.evaluate(() => window.pendingOverview);
  await page.waitForFunction(() => document.querySelector('#live-text').textContent === 'live');
  data.threads = [conversation([incoming(1)])];
  await page.evaluate(() => refresh());
  const read = await holdRequest(page, '**/threads/1/read');
  await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click(); await read.started;
  data.threads[0].messages.push(incoming(2, 'While read acknowledgement is pending'));
  await page.locator('[data-message="2"]').waitFor({timeout:5000});
  assert.equal(data.reads[1], undefined);
  read.release(); await read.remove();
  await page.waitForFunction(() => document.querySelector('#unread-total').hidden);
}));

test('switching threads removes old controls immediately and closing the loading pane keeps drafts', async () => fixture(async (page, data) => {
  data.threads = [conversation([], {title:'First conversation'}), conversation([], {id:2,title:'Second conversation',members:[1]})];
  await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread-filter=all]').click();
  await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('First draft');
  const next = await holdRequest(page, /\/threads\/2\/messages(?:\?|$)/, 'GET');
  await page.locator('[data-thread="2"]').click(); await next.started;
  assert.match(await page.locator('#thread-main').textContent(), /Thread #2.*Loading conversation/s);
  for (const selector of ['#message-form','#thread-membership','#add-thread-members','#copy-thread']) assert.equal(await page.locator(selector).count(), 0);
  await page.locator('#close-thread').click(); next.release(); await next.remove();
  await page.waitForTimeout(100);
  assert.equal(await page.locator('#thread-main .empty strong').textContent(), 'Select a thread');
  await page.locator('[data-thread="1"]').click();
  assert.equal(await page.locator('#message-form textarea').inputValue(), 'First draft');
  await page.locator('[data-thread="2"]').click();
  await page.waitForFunction(() => document.querySelector('#thread-membership')?.textContent === 'Join thread');
  await openThreadDetails(page); await page.locator('#thread-membership').click();
  await page.waitForFunction(() => document.querySelector('#thread-membership')?.textContent === 'Leave thread');
  assert.deepEqual(data.requests.find(r => r.url === '/threads/2/user').body, {joined:true});
}));

test('late ownership transfers preserve edited or reopened owner drafts and never target another thread', async () => fixture(async (page, data) => {
  data.agents=[2,3].map(id=>({id,project:projectId(1),name:`Worker ${id}`,state:'idle'}));
  data.threads=[conversation([],{owner:0}),conversation([],{id:2,title:'Second',owner:0})];
  await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await openThreadDetails(page); await page.locator('#change-thread-owner').click(); await (await visibleControl(page,'#thread-owner-form [name=owner]')).fill('2');
  const first=await holdRequest(page,'**/threads/1/owner');
  await page.locator('#thread-owner-form button.primary').click(); await first.started;
  await (await visibleControl(page,'#thread-owner-form [name=owner]')).fill('3');
  first.release(); await first.remove();
  await page.waitForFunction(()=>!document.querySelector('#thread-owner-form button.primary').disabled);
  assert.equal(data.threads[0].owner,2);
  assert.equal(await page.locator('#thread-owner-dialog').isVisible(),true);
  assert.equal(await page.locator('#thread-owner-form [name=owner]').inputValue(),'3');
  assert.match(await page.locator('#thread-owner-current').textContent(), /Current owner: #2 Worker 2/);
  const second=await holdRequest(page,'**/threads/1/owner');
  await page.locator('#thread-owner-form button.primary').click(); await second.started;
  await page.locator('[data-close=thread-owner-dialog]:not(.dialog-close)').click(); await page.locator('[data-thread="2"]').click();
  await openThreadDetails(page); await page.locator('#change-thread-owner').click(); await (await visibleControl(page,'#thread-owner-form [name=owner]')).fill('2');
  second.release(); await second.remove();
  await page.waitForFunction(()=>!document.querySelector('#thread-owner-form button.primary').disabled);
  assert.equal(data.threads[0].owner,3);
  assert.equal(data.threads[1].owner,0);
  assert.equal(await page.locator('#thread-owner-dialog').isVisible(),true);
  assert.equal(await page.locator('#thread-owner-form [name=owner]').inputValue(),'2');
  assert.equal(data.requests.filter(r=>r.url.endsWith('/owner')).length,2);
}));

test('thread cache evicts the least recently visited conversation and keeps project-local IDs separate', async () => fixture(async (page,data) => {
  data.threads=Array.from({length:9},(_,i)=>conversation([incoming(i+1)],{id:i+1,title:`Thread ${i+1}`}));
  data.threads.push(conversation([incoming(1,'Second project text')],{project:projectId(2)}));
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click();
  const open=async id=>{
    await page.locator(`[data-thread="${id}"]`).click();
    await page.waitForFunction(id=>state.thread?.id===id && !state.thread.loadingNew,id);
  };
  for(let id=1;id<=8;id++)await open(id);
  await open(1); await open(9); await page.locator('#close-thread').click();
  const requests=[];
  page.on('request',req=>{const path=new URL(req.url()).pathname;if(path.endsWith('/messages'))requests.push(path);});
  await open(1); await open(2);
  assert.deepEqual(requests,[`/p/${projectId(1)}/threads/2/messages`]);
  await page.locator('#project-select').selectOption(projectId(2));
  await page.locator('[data-thread="1"]').waitFor(); await open(1);
  assert.equal(await page.locator('[data-message="1"] .message-text').textContent(),'Second project text');
}));

test('an old incremental page cannot replace a newly selected conversation or its draft', async () => fixture(async (page,data) => {
  data.threads=[conversation([incoming(1)]),conversation([incoming(2)],{id:2,title:'Second'})]; data.reads={1:1,2:2};
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('First draft');
  const pending=await holdRequest(page,/\/threads\/1\/messages\?after=1(?:&|$)/,'GET');
  data.threads[0].messages.push(incoming(3)); await page.evaluate(()=>{window.pendingDelta=refresh();}); await pending.started;
  await page.locator('[data-thread="2"]').click(); await page.locator('#message-form[data-draft-thread="2"]').waitFor();
  await page.locator('#message-form textarea').fill('Second draft');
  pending.release(); await pending.remove(); await page.evaluate(()=>window.pendingDelta);
  assert.deepEqual(await messageIds(page),[2]); assert.equal(await page.evaluate(()=>state.thread.id),2);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Second draft');
  await page.locator('[data-thread="1"]').click(); await page.locator('#message-form[data-draft-thread="1"]').waitFor();
  assert.equal(await page.locator('#message-form textarea').inputValue(),'First draft');
}));

test('oversized UTF-8 message and config chunks stay lossless and incomplete text is not acknowledged', async () => fixture(async (page,data) => {
  const text='☃"\\\n😀'.repeat(5000);
  data.settings.prompts.launch=text;
  data.threads=[conversation([incoming(1,text)])];
  await manualPolling(page); await reloadPage(page);
  await page.locator('[data-page=settings]').click();
  assert.equal(await page.locator('[name=prompt_launch]').inputValue(),text);
  await page.locator('[data-page=threads]').click();
  const pending=await holdRequest(page,url=>url.pathname==='/messages/1'&&Number(url.searchParams.get('offset'))>0,'GET');
  await page.locator('[data-thread="1"]').click(); await pending.started;
  assert.equal(data.requests.filter(r=>r.url.endsWith('/read')).length,0);
  pending.release(); await pending.remove();
  await page.locator('[data-message="1"]').waitFor();
  assert.equal(data.reads[1],undefined,'loading the complete text still leaves its unseen lines unread');
  await page.locator('#thread-unread').click();
  await page.waitForFunction(()=>state.thread?.last_read===1);
  assert.equal(await page.locator('[data-message="1"] .message-text').textContent(),text);
  assert.equal(await page.locator('[data-message]').count(),1);
  assert.ok(data.getRequests.some(url=>url.startsWith(`/configs/${configId(2)}?offset=`)));
  assert.ok(data.getRequests.some(url=>url.startsWith('/messages/1?agent=0&offset=')));
}));

test('unchanged polls use only slim Overview and message deltas; activity updates incrementally and metadata stays cached', async () => fixture(async (page,data) => {
  data.pageLimit=2; data.threads=[conversation([incoming(1)])]; data.reads[1]=1;
  data.activity=[{id:1,at:1,actor:'user',what:'Old event'}];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>state.thread && !state.thread.loadingNew);
  const catalogs=data.getRequests.filter(url=>url==='/catalog').length;
  let start=data.getRequests.length;
  await page.evaluate(()=>refresh()); await page.evaluate(()=>refresh());
  const paths=data.getRequests.slice(start).map(url=>new URL(url,'http://localhost').pathname);
  const receipts='/threads/1/message-receipts';
  assert.deepEqual(paths.filter(path=>path!==receipts),['/overview','/threads/1/messages','/overview','/threads/1/messages']);
  const checks=data.getRequests.slice(start).filter(path=>path.startsWith(receipts)).map(path=>new URL(path,'http://localhost').searchParams);
  assert.ok(checks.length<=2 && checks.every(query=>query.get('ids')==='1'));
  if(checks.length===2)assert.ok(checks[1].has('since'),'unchanged receipts use a conditional read');
  data.activity.push(...[2,3,4,5,6].map(id=>({id,at:id,actor:'acom',what:`Event ${id}`})));
  start=data.getRequests.length; await page.evaluate(()=>refresh());
  assert.equal(data.getRequests.slice(start).some(url=>url.startsWith('/activity?')),false,'hidden activity waits for Overview');
  await page.locator('[data-page=overview]').click();
  await page.waitForFunction(()=>refreshPending===0);
  const activity=data.getRequests.slice(start).filter(url=>url.startsWith('/activity?'));
  assert.deepEqual(activity.map(url=>Number(new URL(url,'http://localhost').searchParams.get('after'))),[1,3,5]);
  assert.match(await page.locator('#activity').textContent(),/Event 6/);
  assert.equal(new Set(await page.evaluate(()=>state.activity.map(e=>e.id))).size,await page.evaluate(()=>state.activity.length));
  assert.equal(data.getRequests.filter(url=>url==='/catalog').length,catalogs);
  await openLaunch(page);
  await page.waitForFunction(()=>!document.querySelector('#launch-form button.primary').disabled);
  assert.ok(data.getRequests.at(-1).startsWith(`/settings?project=${projectId(1)}`));
}));

test('malformed success responses retain the conversation and its cursor until a valid page arrives', async () => fixture(async (page,data) => {
  data.threads=[conversation([incoming(1)])]; data.reads[1]=1;
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>state.thread && !state.thread.loadingNew);
  await page.locator('#message-form textarea').fill('Keep draft through protocol failure');
  data.threads[0].messages.push(incoming(2));
  const matcher=/\/threads\/1\/messages\?after=/;
  for(const body of ['', '{', '[]', 'null', '"not an object"']) {
    await page.route(matcher,route=>route.fulfill({status:200,contentType:'application/json',body}));
    await page.evaluate(()=>refresh());
    assert.deepEqual(await messageIds(page),[1]);
    assert.equal(await page.evaluate(()=>state.thread.messages.at(-1).id),1);
    assert.equal(await page.locator('#message-form textarea').inputValue(),'Keep draft through protocol failure');
    assert.equal(data.requests.filter(r=>r.url.endsWith('/read')).length,0);
    await page.unroute(matcher);
  }
  await page.evaluate(()=>refresh()); await page.waitForFunction(()=>state.thread.last_read===2);
  assert.deepEqual(await messageIds(page),[1,2]);
}));

test('thread ordering is server-paged, stable across ties and never limited to the currently loaded IDs',async()=>fixture(async(page,data)=>{
  data.pageLimit=2;
  data.threads=[
    conversation([incoming(1)],{id:1,title:'Gamma',created_at:1}),
    conversation([{...incoming(2),at:300}],{id:2,title:'Beta',created_at:2}),
    conversation([{...incoming(3),at:300}],{id:3,title:'Alpha',created_at:3}),
    conversation([],{id:4,title:'Delta',created_at:4}),
    conversation([{...incoming(4),at:400}],{id:5,title:'Epsilon',created_at:5}),
  ];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();
  assert.equal(await page.locator('#thread-sort').inputValue(),'latest_message');
  assert.deepEqual(await page.evaluate(()=>state.threads.map(thread=>thread.id)),[5,3]);
  // Activate without scrolling, which can itself load the next page.
  for (const count of [4,5]) {
    await page.locator('[data-more=threads]').evaluate(button => button.focus({preventScroll:true}));
    await page.keyboard.press('Enter');
    await page.waitForFunction(count => state.threads.length === count, count);
  }
  assert.deepEqual(await page.evaluate(()=>state.threads.map(thread=>thread.id)),[5,3,2,1,4]);
  assert.equal(new Set(await page.evaluate(()=>state.threads.map(thread=>thread.id))).size,5);
  assert.ok(data.getRequests.filter(url=>url.startsWith('/threads?')).some(url=>new URL(url,'http://test').searchParams.has('cursor')));
  assert.ok(data.getRequests.filter(url=>url.startsWith('/threads?')).every(url=>{const query=new URL(url,'http://test').searchParams;return !query.has('before')&&!query.has('through');}));
  for(const [sort,expected] of [['newest',[5,4]],['oldest',[1,2]],['title',[3,2]]]) {
    await page.locator('#thread-sort').selectOption(sort);
    await page.waitForFunction(expected=>state.pages.threads?.scope===collectionPath('threads')&&state.threads.map(thread=>thread.id).join(',')===expected.join(','),expected);
  }
  await reloadPage(page);assert.equal(await page.locator('#thread-sort').inputValue(),'title','the browser retains its chosen order');
}));

test('changing thread sort preserves an open conversation, its selection, draft and scroll, and rejects stale sort responses',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([incoming(1,'Retained long message. '.repeat(200))],{id:1,title:'Zeta',created_at:1}),conversation([],{id:2,title:'Alpha',created_at:2})];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  await page.locator('[data-message="1"]').waitFor();await page.locator('#message-form textarea').fill('Retain this draft');
  await page.locator('#messages').evaluate(node=>node.scrollTop=100);
  const selected=await selectText(page,'[data-message="1"] .message-text'),scroll=await page.locator('#messages').evaluate(node=>node.scrollTop);
  const held=await holdRequest(page,url=>url.pathname==='/threads'&&url.searchParams.get('sort')==='oldest','GET');
  await page.locator('#thread-sort').selectOption('oldest');await held.started;
  await page.locator('#thread-sort').selectOption('title');
  await page.waitForFunction(()=>state.pages.threads?.scope===collectionPath('threads')&&state.threads[0]?.id===2);
  held.release();await held.remove();await page.waitForFunction(()=>!state.pages.threads.pending);
  assert.equal(await page.locator('#thread-sort').inputValue(),'title');
  assert.deepEqual(await page.evaluate(()=>state.threads.map(thread=>thread.id)),[2,1]);
  assert.equal(await page.evaluate(()=>state.selectedThread),1);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Retain this draft');
  assert.equal(await page.locator('#messages').evaluate(node=>node.scrollTop),scroll);
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
}));

test('workspace mobile Back preserves the selected conversation and draft without reading hidden arrivals', async () => fixture(async (page,data) => {
  const history=Array.from({length:30},(_,i)=>incoming(i+1,`Earlier reply ${i+1}. ${'A useful update from the project team. '.repeat(3)}`));
  data.threads=[conversation(history),conversation([],{id:2,title:'Other discussion'})];
  await manualPolling(page); await page.setViewportSize({width:390,height:844}); await reloadPage(page);
  await openSidebar(page);
  await page.locator('[data-page=threads]').click();
  assert.equal(await page.locator('.thread-list').isVisible(),true);
  await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>{
    const button=document.querySelector('#message-form button[type=submit]');
    return button && button.getBoundingClientRect().top>=0 && button.getBoundingClientRect().bottom<=innerHeight;
  });
  assert.ok(await page.locator('#messages').evaluate(el=>el.clientHeight>=100),'the mobile conversation leaves useful reading space above the composer');
  assert.equal(await page.locator('#messages').evaluate(el=>el===document.activeElement),true);
  await page.locator('#thread-unread').click();
  await page.waitForFunction(()=>document.querySelector('#thread-unread').hidden);
  assert.equal(data.reads[1],30);
  await page.locator('#message-form textarea').fill('Keep this mobile draft');
  assert.equal(await page.locator('.thread-list').isHidden(),true);
  assert.equal(await page.locator('.thread-layout').evaluate(el=>el.classList.contains('conversation-open')),true);
  await page.locator('#back-to-threads').click();
  assert.equal(await page.locator('.thread-list').isVisible(),true);
  assert.equal(await page.locator('#thread-main').isHidden(),true);
  assert.equal(await page.evaluate(()=>state.selectedThread),1);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Keep this mobile draft');
  data.threads[0].messages.push({id:31,sender:1,at:Date.now()/1000,text:'Arrived while browsing threads'});
  await page.evaluate(()=>refresh());
  assert.equal(data.reads[1],30,'a hidden conversation does not acknowledge unseen messages');
  assert.match(await page.locator('[data-thread="1"]').textContent(),/1 unread/);
  await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').waitFor();
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Keep this mobile draft');
  await page.waitForFunction(()=>document.querySelector('[data-message="31"] .message-text')?.textContent==='Arrived while browsing threads');
  await page.waitForFunction(()=>!document.querySelector('#thread-unread') || document.querySelector('#thread-unread').hidden);
  assert.equal(data.reads[1],31);
  await page.locator('#messages').evaluate(el=>{el.scrollTop=0;});
  const historyScroll=await page.locator('#messages').evaluate(el=>el.scrollTop);
  await page.locator('#back-to-threads').click();
  data.threads[0].messages.push(incoming(32,'Arrived while reading earlier history'));
  await page.evaluate(()=>refresh());
  await page.locator('[data-thread="1"]').click();
  await page.locator('[data-message="32"]').waitFor();
  assert.equal(await page.locator('#messages').evaluate(el=>el.scrollTop),historyScroll,'Back and reopen preserve a reader’s earlier history position');
  assert.equal(await page.locator('#thread-unread').isVisible(),true);
  assert.equal(data.reads[1],31,'returning to earlier history does not acknowledge a reply at the bottom');
  await page.locator('#thread-unread').click();
  await page.waitForFunction(()=>document.querySelector('#thread-unread').hidden);
  assert.equal(data.reads[1],32);
  await page.setViewportSize({width:1280,height:900});
  assert.equal(await page.locator('.thread-list').isVisible(),true);
  assert.equal(await page.locator('#thread-main').isVisible(),true);
  assert.equal(await page.locator('#message-form button[type=submit]').evaluate(el=>el.getBoundingClientRect().bottom<=innerHeight),true,'the composer stays in view after changing to a desktop viewport');
  await page.waitForFunction(()=>{
    const messages=document.querySelector('#messages');
    return messages.scrollHeight-messages.scrollTop-messages.clientHeight<36;
  });
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Keep this mobile draft');
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
  assert.equal(data.requests.filter(r=>r.url==='/messages').length,0);
}));

test('a hash ID search can narrow a page of text mentions to the exact agent', async () => fixture(async (page,data) => {
  data.pageLimit=1;
  data.agents=[
    {id:1,project:projectId(1),state:'idle',name:'Original'},
    {id:2,project:projectId(1),state:'idle',name:'Reviewer',task:'Ask #1 for a review'},
    {id:10,project:projectId(1),state:'idle',name:'Other'}
  ];
  await manualPolling(page); await reloadPage(page);
  await page.locator('[data-agent-filter=active]').click();
  const search=page.getByRole('searchbox',{name:'Search agents'});
  await search.fill('#1');
  await page.waitForFunction(()=>state.pages.agentBrowser.total===2 && state.agentBrowser[0]?.id===2);
  const exact=page.getByRole('button',{name:'Only ID #1',exact:true});
  await exact.click({timeout:3000});
  await page.waitForFunction(()=>state.agentBrowser[0]?.id===1 && state.pages.agentBrowser.total===1);
  assert.equal(await search.inputValue(),'id:1');
  assert.equal(await search.evaluate(el=>document.activeElement===el),true);
  assert.equal(await page.locator('[data-agent-filter=active]').getAttribute('aria-pressed'),'true');
  assert.equal(await exact.count(),0);
}));

test('collection contention retains its last page without a connection warning or blocking an open conversation', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Worker',state:'idle'}];
  data.threads=[conversation([incoming(1,'First retained message')])];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await page.locator('[data-message="1"]').waitFor();
  await page.waitForFunction(()=>state.thread.last_read===1);
  const top=await page.locator('#messages').evaluate(node=>node.getBoundingClientRect().top);
  await page.route(/\/agents\?/,route=>route.fulfill({status:409,contentType:'application/json',body:JSON.stringify({error:'collection changed; restart paging without a cursor'})}));
  data.agents[0].status='Force a new collection revision';
  data.threads[0].messages.push(incoming(2,'Arrived during collection contention'));
  await page.evaluate(()=>refresh());
  await page.waitForFunction(()=>state.thread.last_read===2);
  assert.equal(await page.locator('#connection-banner').isVisible(),false,'changing snapshots are not network outages');
  assert.equal(await page.locator('#live-text').textContent(),'live');
  assert.deepEqual(await messageIds(page),[1,2],'an independent conversation still refreshes');
  assert.ok(Math.abs(await page.locator('#messages').evaluate(node=>node.getBoundingClientRect().top)-top)<2,'retry feedback does not shift the conversation');
  assert.equal(await page.locator('[data-agent="1"]').count(),1,'the last consistent collection remains visible');
}));

test('connection feedback does not resize an open conversation or move its reading position', async () => fixture(async (page,data) => {
  data.threads=[conversation([incoming(1,'Retained conversation. '.repeat(200))])];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await page.locator('[data-message="1"]').waitFor();
  await page.locator('#messages').evaluate(node=>node.scrollTop=100);
  const before=await page.locator('#messages').evaluate(node=>({top:node.getBoundingClientRect().top,height:node.clientHeight,scroll:node.scrollTop}));
  await page.route('**/overview*',route=>route.fulfill({status:503,contentType:'application/json',body:JSON.stringify({error:'Temporarily unavailable'})}));
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#connection-banner').isVisible(),true);
  assert.deepEqual(await page.locator('#messages').evaluate(node=>({top:node.getBoundingClientRect().top,height:node.clientHeight,scroll:node.scrollTop})),before);
}));

test('sending messages appear immediately, remain copyable, and confirm without waiting for a refresh', async () => fixture(async (page,data) => {
  data.threads=[conversation([])];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  const pending=await holdRequest(page,'**/messages');
  const text='Keep exact text <tag>\nwith another line';
  await page.locator('#message-form textarea').fill(text); await page.locator('#message-form button[type=submit]').click(); await pending.started;
  assert.equal(await page.locator('.message.sending .message-text').textContent(),text);
  assert.equal(await page.locator('.message-delivery').textContent(),'Sending…');
  assert.equal(await page.locator('.message.sending').evaluate(node=>getComputedStyle(node).opacity),'1');
  assert.equal(await page.locator('.message.sending .message-text').evaluate(node=>getComputedStyle(node).opacity),'0.75');
  assert.equal(await page.locator('#messages .empty').count(),0);
  await page.context().grantPermissions(clipboardPermissions);
  await page.locator('.message.sending [data-copy-message]').click();
  assert.equal(await page.evaluate(()=>navigator.clipboard.readText()),text);
  await page.route(/\/threads\/1\/messages(?:\?|$)/,route=>route.fulfill({status:503,contentType:'application/json',body:JSON.stringify({error:'Refresh unavailable'})}));
  pending.release(); await pending.remove();
  await page.waitForFunction(()=>document.querySelector('#message-form textarea').value==='');
  assert.equal(await page.locator('[data-message="1"] .message-text').textContent(),text);
  assert.equal(await page.locator('.message.sending, .message-delivery').count(),0);
  assert.deepEqual(await page.evaluate(()=>state.thread.messages.map(message=>message.id)),[],'the POST confirmation cannot move the polling cursor');
  await page.locator('[data-message="1"] [data-copy-message]').click();
  assert.equal(await page.evaluate(()=>navigator.clipboard.readText()),text);
  assert.equal(data.requests.filter(request=>request.url==='/messages').length,1);
}));

test('post confirmations cannot skip intervening peer messages or duplicate paged results', async () => fixture(async (page,data) => {
  data.threads=[conversation([incoming(10)])]; data.reads={1:10}; data.pageLimit=1;
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>state.thread?.messages.at(-1)?.id===10&&!threadLoading);
  const pattern=/\/threads\/1\/messages\?after=10(?:&|$)/, poll=await holdRequest(page,pattern,'GET');
  const started=page.waitForRequest(request=>request.method()==='GET'&&pattern.test(request.url()),{timeout:5000});
  await page.evaluate(()=>{window.heldMessagePoll=refreshThread();}); await started;
  data.threads[0].messages.push(incoming(11,'Intervening peer message'));
  await page.locator('#message-form textarea').fill('Confirmed outgoing'); await page.locator('#message-form button[type=submit]').click();
  await page.waitForFunction(()=>document.querySelector('#message-form textarea').value==='');
  assert.deepEqual(await messageIds(page),[10,12]);
  assert.deepEqual(await page.evaluate(()=>state.thread.messages.map(message=>message.id)),[10]);
  poll.release(); await poll.remove(); await page.evaluate(()=>window.heldMessagePoll);
  assert.deepEqual(await messageIds(page),[10,11,12]);
  assert.equal(await page.locator('[data-message="12"]').count(),1);
  assert.equal(await page.locator('[data-pending-message]').count(),0);
  assert.deepEqual(await page.evaluate(()=>state.thread.messages.map(message=>message.id)),[10,11,12]);
  assert.ok(data.getRequests.some(url=>url.startsWith('/threads/1/messages?after=10')));
  await page.evaluate(()=>refreshThread()); assert.deepEqual(await messageIds(page),[10,11,12]);
}));

test('definite message rejections show Failed, retain the draft, and permit an explicit retry', async () => fixture(async (page,data) => {
  data.threads=[conversation([])]; data.messageFailure=true; data.messageFailureStatus=400;
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('Retry this rejected message'); await page.locator('#message-form button[type=submit]').click();
  await page.waitForFunction(()=>document.querySelector('.message.failed'));
  assert.match(await page.locator('.message-delivery').textContent(),/^Failed/);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Retry this rejected message');
  assert.equal(data.threads[0].messages.length,0);
  data.messageFailure=false; await page.locator('#message-form button[type=submit]').click();
  await page.waitForFunction(()=>document.querySelector('#message-form textarea').value==='');
  assert.equal(await page.locator('.message').count(),1);
  assert.equal(await page.locator('.message-delivery').count(),0);
  assert.equal(data.requests.filter(request=>request.url==='/messages').length,2);
}));

test('sticky message headers keep the full date and actions with their message on a phone',async()=>fixture(async(page,data)=>{
  const source='A **long** reply with an exact copy.\n\n'.repeat(100);
  const at=Date.UTC(2024,8,10,12,34)/1000;
  data.threads=[conversation([{...incoming(1,source),at},{id:2,sender:0,at,text:source},incoming(3,'The next reply')])];
  data.reads[1]=3;
  await manualPolling(page);await page.setViewportSize({width:375,height:760});await reloadPage(page);
  await page.evaluate(()=>Object.defineProperty(navigator,'clipboard',{value:{writeText:async value=>{window.lastCopy=value;}}}));
  await openSidebar(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  for(const id of [1,2]) {
    const row=page.locator(`[data-message="${id}"]`),head=row.locator('.message-head');
    await row.waitFor();
    assert.match(await head.locator('time').textContent(),/2024/);
    for(const fraction of [.25,.75]) {
      const metrics=await row.evaluate((el,fraction)=>{
        const box=el.closest('#messages'),top=box.getBoundingClientRect().top;
        box.scrollTop+=el.getBoundingClientRect().top-top+el.clientHeight*fraction;
        const header=el.querySelector('.message-head').getBoundingClientRect();
        return {top:header.top-top,aligned:Math.abs(header.width-el.querySelector('.message-bubble').getBoundingClientRect().width)<=1,visible:el.getBoundingClientRect().bottom>=header.bottom,overflow:box.scrollWidth-box.clientWidth};
      },fraction);
      assert.ok(Math.abs(metrics.top)<=2 && metrics.aligned && metrics.visible && metrics.overflow<=1,JSON.stringify(metrics));
    }
    await head.getByRole('button',{name:'Copy message',exact:true}).click();
    assert.equal(await page.evaluate(()=>window.lastCopy),source);
    const details=head.locator('[data-message-details]');
    await details.focus();await page.keyboard.press('Enter');
    await page.locator('#message-receipts-dialog[open]').waitFor();
    assert.equal(await page.locator('#message-receipts-title').textContent(),`Message #${id} details`);
    assert.match(await page.locator('#receipt-sent').textContent(),/2024/);
    await page.locator('#receipt-reference').click();
    assert.equal(await page.evaluate(()=>window.lastCopy),`thread #1, message #${id}`);
    await page.locator('#receipt-link').click();
    const link=new URL(await page.evaluate(()=>window.lastCopy));
    assert.equal(link.searchParams.get('project'),projectId(1));
    assert.equal(link.searchParams.get('thread'),'1');assert.equal(link.searchParams.get('message'),String(id));
    await page.keyboard.press('Escape');
    assert.equal(await details.evaluate(el=>el===document.activeElement),true);
  }
  assert.ok(await page.locator('[data-message="1"] .message-head').evaluate(el=>el.getBoundingClientRect().bottom<=el.closest('#messages').getBoundingClientRect().top),'the previous header leaves with its message');
}));

for(const viewport of [{width:1280,height:900},{width:375,height:760}])test(`message metadata floats outside the correct side of short, medium and long bubbles at ${viewport.width}px`,async()=>fixture(async(page,data)=>{
  const source='Review paragraph with **emphasis** and an exact copy.\n\n'.repeat(100);
  const medium=Array.from({length:6},(_,index)=>`Medium line ${index+1}`).join('\n');
  data.threads=[conversation([incoming(1,source),{id:2,sender:0,at:2,text:source},incoming(3,'Short agent reply'),{id:4,sender:0,at:4,text:'Short user reply'},incoming(5,medium),{id:6,sender:0,at:6,text:medium},incoming(7,'Keep space after the medium replies.\n'.repeat(30))])]; data.reads[1]=7;
  await manualPolling(page); await page.setViewportSize(viewport); await reloadPage(page);
  if (viewport.width===375) await (await visibleControl(page,'#message-layout-preference')).selectOption('side');
  await page.context().grantPermissions(clipboardPermissions);
  await openSidebar(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  for(const id of [1,2,3,4,5,6]) {
    for(const progress of id<=2?[.25,.5,.75]:[.5]) {
      await page.locator(`[data-message="${id}"]`).evaluate((node,{progress,topAligned})=>{
        const messages=node.closest('#messages'), message=node.getBoundingClientRect(), box=messages.getBoundingClientRect();
        messages.scrollTop+=message.top-box.top+(topAligned?-12:message.height*progress-messages.clientHeight/2);
      },{progress,topAligned:id>=5});
      await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
      const placement=await page.locator(`[data-message="${id}"] .message-head`).evaluate(node=>{
        const head=node.getBoundingClientRect(), messages=node.closest('#messages').getBoundingClientRect(), bubble=node.closest('.message').querySelector('.message-bubble');
        if(!bubble)return {external:false};
        const body=bubble.getBoundingClientRect(), visibleTop=Math.max(body.top,messages.top), visibleBottom=Math.min(body.bottom,messages.bottom);
        return {external:node.parentElement===bubble.parentElement&&!bubble.contains(node),background:getComputedStyle(node.parentElement).backgroundColor,bubbleBackground:getComputedStyle(bubble).backgroundColor,inside:head.top>=messages.top&&head.bottom<=messages.bottom&&head.top>=0&&head.bottom<=innerHeight,center:(head.top+head.bottom)/2,visibleCenter:(visibleTop+visibleBottom)/2,head:{left:head.left,right:head.right},body:{left:body.left,right:body.right}};
      });
      assert.equal(placement.external,true,'sender, date and copy are outside the message bubble, not inside its border/background');
      assert.equal(placement.background,'rgba(0, 0, 0, 0)','the layout row must not extend the bubble background behind metadata');
      assert.notEqual(placement.bubbleBackground,'rgba(0, 0, 0, 0)','only the separate bubble has the message background');
      assert.equal(placement.inside,true,`metadata stays visible while reading message ${id} at ${progress}`);
      assert.ok(id%2===1?placement.head.left>=placement.body.right+4:placement.head.right<=placement.body.left-4,`agent metadata belongs to the right and user metadata to the left of message ${id}`);
      assert.ok(Math.abs(placement.center-placement.visibleCenter)<=4,`metadata floats at the visible bubble midpoint for message ${id} at ${progress}, not pinned to its top: ${JSON.stringify(placement)}`);
      assert.match(await page.locator(`[data-message="${id}"] .message-head`).textContent(),id%2===1?/agent 1/:/you/);
      if(id<=2&&progress===.5) {
        const before=await page.locator('#messages').evaluate(node=>node.scrollTop);
        await page.locator(`[data-copy-message="${id}"]`).click();
        assert.equal(await page.evaluate(()=>navigator.clipboard.readText()),source);
        assert.equal(await page.locator('#messages').evaluate(node=>node.scrollTop),before,'copying midway through a long message does not jump to its top');
      }
    }
  }
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true,'metadata does not introduce horizontal page overflow');
}));

test('new-message divider survives read acknowledgements, earlier paging and polling until a conversation is reopened',async()=>fixture(async(page,data)=>{
  data.pageLimit=2; data.reads[1]=3;
  data.threads=[conversation([incoming(1),incoming(2),incoming(3),{id:4,sender:0,at:4,text:'Own reply'}, {...incoming(5),outside_membership:true},incoming(6),incoming(7)])];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  const boundary=page.locator('[data-unread-divider]');
  await boundary.waitFor(); assert.equal(await boundary.count(),1); assert.equal(await boundary.textContent(),'New messages');
  assert.equal(await boundary.evaluate(node=>node.nextElementSibling?.dataset.message),'6','the marker identifies the first real unread peer message, not earlier own or catch-up messages');
  await page.waitForFunction(()=>state.thread.unread===0); assert.equal(data.reads[1],7);
  await page.evaluate(()=>refresh()); assert.equal(await boundary.count(),1,'automatic read ACK does not immediately erase the reading boundary');
  while(await page.locator('#thread-older').isVisible()) {
    await loadEarlierPage(page);
    await page.waitForFunction(()=>{const button=document.querySelector('#thread-older');return button.hidden||!button.hasAttribute('aria-busy');});
  }
  assert.deepEqual(await page.locator('#messages [data-message]').evaluateAll(nodes=>nodes.map(node=>Number(node.dataset.message))),[1,2,3,4,5,6,7]);
  assert.equal(await boundary.evaluate(node=>node.previousElementSibling?.dataset.message),'5');
  assert.equal(await boundary.evaluate(node=>node.nextElementSibling?.dataset.message),'6');
  await page.evaluate(()=>{document.hasFocus=()=>false;document.querySelector('#messages').scrollTop=0;});
  data.threads[0].messages.push(incoming(8)); await page.evaluate(()=>refresh());
  assert.equal(await boundary.count(),1); assert.equal(await boundary.evaluate(node=>node.nextElementSibling?.dataset.message),'6','new arrivals cannot move an existing session boundary');
  await page.locator('#close-thread').click(); await page.locator('[data-thread="1"]').click();
  await boundary.waitFor();
  assert.equal(await boundary.count(),1); assert.equal(await boundary.evaluate(node=>node.nextElementSibling?.dataset.message),'8','reopening starts a new reading session from the current unread boundary');
}));

test('new-message divider excludes own, catch-up, pending and agent-only messages',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([{id:1,sender:0,at:1,text:'Own reply'},{...incoming(2),outside_membership:true}]),conversation([incoming(4)],{id:2,title:'Agent-only discussion',members:[1]})];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await page.locator('[data-message="2"]').waitFor();
  assert.equal(await page.locator('[data-unread-divider]').count(),0);
  const receipt=await holdMessageReceipt(page);
  try {
    await page.locator('#message-form textarea').fill('Pending own reply'); await page.locator('#message-form button[type=submit]').click(); await receipt.started;
    assert.equal(await page.locator('[data-unread-divider]').count(),0,'a local outgoing attempt cannot create an unread boundary');
  } finally {receipt.release();await receipt.remove();}
  await page.waitForFunction(()=>pendingSends.size===0);
  await page.evaluate(()=>{document.hasFocus=()=>false;});
  data.threads[0].messages.push(incoming(6,'First peer reply after opening')); await page.evaluate(()=>refresh());
  assert.equal(await page.locator('[data-unread-divider]').count(),1);
  assert.equal(await page.locator('[data-unread-divider]').evaluate(node=>node.nextElementSibling?.dataset.message),'6');
  await page.locator('[data-thread-filter=all]').click(); await page.locator('[data-thread="2"]').click();
  await page.waitForFunction(()=>state.thread?.id===2&&!state.thread.loadingNew);
  assert.equal(await page.locator('[data-unread-divider]').count(),0,'reading an agent-only public conversation does not invent user unread state');
}));

test('expanded thread metadata scrolls without hiding close or disclosure controls',async()=>fixture(async(page,data)=>{
  data.agents=Array.from({length:70},(_,i)=>({id:i+1,project:projectId(1),name:`Reviewer ${i+1} with a descriptive name`,state:'idle'}));
  data.threads=[conversation(Array.from({length:12},(_,i)=>incoming(i+1,'Read the earlier message\n'.repeat(4))),{members:[0,...data.agents.map(agent=>agent.id)]})]; data.reads[1]=12;
  await manualPolling(page); await page.setViewportSize({width:640,height:800}); await reloadPage(page);
  await openSidebar(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await page.locator('#messages').evaluate(node=>{node.scrollTop=120;});
  await openThreadDetails(page);
  const reading=await page.locator('#messages').evaluate(node=>node.scrollTop);
  const metadata=page.locator('#thread-details');
  assert.ok(await metadata.evaluate(node=>node.scrollHeight>node.clientHeight),'the large member list must exercise the metadata scroll boundary');
  await metadata.evaluate(node=>{node.scrollTop=node.scrollHeight;});
  const reachable=await page.locator('.thread-header').evaluate(header=>{
    const bounds=header.getBoundingClientRect();
    return ['#close-thread','#thread-details > summary'].every(selector=>{
      const node=header.querySelector(selector), box=node.getBoundingClientRect();
      return box.top>=bounds.top&&box.bottom<=bounds.bottom&&box.top>=0&&box.bottom<=innerHeight;
    });
  });
  assert.equal(reachable,true,'expanded metadata cannot scroll the conversation’s close and Details controls out of view');
  assert.equal(await page.locator('#thread-events').getAttribute('role'),'region');
  assert.equal(await page.locator('#thread-events').getAttribute('tabindex'),'0');
  assert.ok((await page.locator('#thread-events').getAttribute('aria-label'))?.trim());
  assert.equal(await page.locator('#messages').evaluate(node=>node.scrollTop),reading);
  await page.locator('#thread-details > summary').click(); assert.equal(await page.locator('#thread-details').evaluate(node=>node.open),false);
  assert.equal(await page.locator('#messages').evaluate(node=>node.scrollTop),reading);
  await page.locator('#close-thread').click(); assert.equal(await page.locator('#messages').count(),0);
}));

test('long thread titles cannot clip metadata or its management controls on a small screen',async()=>fixture(async(page,data)=>{
  const title='A descriptive thread title with enough context to stay understandable. '.repeat(12);
  data.agents=Array.from({length:20},(_,i)=>({id:i+1,project:projectId(1),name:`Reviewer ${i+1}`,state:'idle'}));
  data.threads=[conversation([incoming(1)],{title,members:[0,...data.agents.map(agent=>agent.id)]})]; data.reads[1]=1;
  await manualPolling(page); await page.setViewportSize({width:320,height:568}); await reloadPage(page);
  await openSidebar(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await openThreadDetails(page);
  assert.equal(await page.locator('.thread-header h2').textContent(),title,'bounded title presentation retains the entire original title');
  assert.ok(await page.locator('#thread-details').evaluate(node=>node.clientHeight>0),'the title cannot consume all available Details space');
  await page.locator('#thread-details').evaluate(node=>{node.scrollTop=node.scrollHeight;});
  for(const selector of ['#close-thread','#thread-details > summary','#change-thread-owner']) {
    assert.equal(await page.locator(selector).evaluate(node=>{
      const box=node.getBoundingClientRect(), x=box.left+box.width/2, y=box.top+box.height/2;
      return box.width>0&&box.height>0&&x>=0&&x<innerWidth&&y>=0&&y<innerHeight&&node.contains(document.elementFromPoint(x,y));
    }),true,`${selector} is hit-testable, not merely present behind clipped metadata`);
  }
  await page.locator('#change-thread-owner').click(); assert.equal(await page.locator('#thread-owner-dialog').isVisible(),true);
  await page.locator('#thread-owner-dialog .dialog-close').click();
  await page.locator('#thread-details > summary').click();
  assert.equal(await page.locator('#thread-details').evaluate(node=>node.open),false);
  await page.locator('#close-thread').click(); assert.equal(await page.locator('#messages').count(),0);
}));

test('a stale access edit cannot publish a thread that became private',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([])];await manualPolling(page);await reloadPage(page);
  await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  await openThreadDetails(page);await page.locator('#change-thread-access').click();
  await page.getByLabel('Thread access',{exact:true}).selectOption('public-no-join');
  data.threads[0].private=true;data.threads[0].joinable=false;
  await page.getByRole('button',{name:'Save access'}).click();
  await page.waitForFunction(()=>!document.querySelector('#thread-access-dialog').open && state.thread.private);
  assert.equal(data.threads[0].private,true);
  await page.locator('#change-thread-access').click();
  await page.getByLabel('Thread access',{exact:true}).selectOption('public-no-join');
  assert.match(await page.locator('#thread-access-note').textContent(),/entire conversation/);
  await page.getByRole('button',{name:'Make public'}).click();
  await page.waitForFunction(()=>!state.thread.private && state.thread.joinable===false);
}));

test('thread agent references open scoped details and keep the conversation in place', async () => fixture(async (page,data) => {
  data.agents = [1,2].map(id=>({id,project:projectId(1),name:`Reviewer ${id}`,state:'idle',task:`Work ${id}`}));
  data.threads = [conversation([incoming(1),{id:2,sender:0,at:2,text:'My message'},...Array.from({length:18},(_,i)=>incoming(i+3))],{
    owner:2,members:[0,1,2],events:[{id:1,at:1,kind:'thread.joined',agent:1,actor:'agent 2',summary:'Agent #2 added agent #1',details:{}}],
  })]; data.reads[1]=20;
  data.recipientRows={2:[{id:1,name:'Reviewer 1',mark:'handled'}]};
  await manualPolling(page); await reloadPage(page);
  await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  const draft=page.locator('#message-form textarea'), agent=page.locator('#agent-dialog');
  await draft.fill('Continue this draft'); await openThreadDetails(page);
  assert.equal(await page.locator('#thread-metadata [data-action="details"]').count(),3);
  assert.equal(await page.locator('#thread-main [data-action="details"][data-id="0"], #thread-list [data-action="details"]').count(),0);
  const verify=async(button,id)=>{
    await button.focus();
    const scroll=await page.locator('#messages').evaluate(box=>box.scrollTop);
    await button.press('Enter');
    await agent.waitFor(); await page.waitForFunction(name=>document.querySelector('#agent-title').textContent.includes(name),`Reviewer ${id}`);
    await page.keyboard.press('Escape'); await agent.waitFor({state:'hidden'});
    assert.equal(await button.evaluate(el=>document.activeElement===el),true);
    assert.equal(await draft.inputValue(),'Continue this draft');
    assert.equal(await page.locator('#messages').evaluate(box=>box.scrollTop),scroll);
  };
  await verify(page.locator('#thread-metadata [data-id="2"]').first(),2);
  await verify(page.locator('#thread-metadata [data-id="1"]'),1);
  await page.locator('#thread-history summary').click();
  await verify(page.locator('#thread-events [data-id="2"]'),2);
  await page.locator('#thread-details > summary').click();
  await verify(page.locator('[data-message="1"] .message-head [data-action="details"]'),1);
  await page.locator('[data-message-receipts="2"]').click();
  await verify(page.locator('#receipt-items [data-id="1"]'),1);
  assert.equal(await page.locator('#message-receipts-dialog').isVisible(),true);
  await page.locator('#receipt-items [data-id="1"]').click();
  await (await visibleControl(page,'#agent-threads > summary')).click();
  await (await visibleControl(page,'#agent-threads-view-all')).click();
  assert.equal(await page.locator('dialog[open]').count(),0);
  assert.equal(await page.locator('#thread-member-filter').inputValue(),'1');
}));

test('Escape dismisses the visible conversation after nested dialogs and restores its draft and list focus',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([incoming(1)])];
  await manualPolling(page);await reloadPage(page);
  await page.locator('[data-page=threads]').click();
  const row=page.locator('[data-thread="1"]');
  await row.click();
  const composer=page.getByRole('textbox',{name:'Message',exact:true});
  await composer.fill('Return to this draft');
  await page.locator('#thread-message-search').click();
  await page.keyboard.press('Escape');
  assert.equal(await composer.isVisible(),true);
  await composer.press('Escape');
  await row.waitFor();
  assert.equal(await page.locator('#message-form').count(),0);
  assert.equal(await row.evaluate(node=>node===document.activeElement),true);
  await row.click();
  assert.equal(await composer.inputValue(),'Return to this draft');
  await page.keyboard.type(' again');
  assert.equal(await composer.inputValue(),'Return to this draft again');
  assert.equal(data.requests.filter(request=>request.url==='/messages').length,0);
}));

test('a slow thread open respects a later focus choice, and read-only threads focus their messages',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([]),conversation([],{id:2,title:'Archived',closed:true})];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();
  const slow=await holdRequest(page,/\/threads\/1\/messages(?:\?|$)/,'GET');
  await page.locator('[data-thread="1"]').click();await slow.started;
  const search=page.locator('#thread-search');
  await search.focus();slow.release();await slow.remove();
  await page.locator('#message-form textarea').waitFor();
  assert.equal(await search.evaluate(el=>document.activeElement===el),true);
  await page.locator('[data-thread="2"]').focus();await page.keyboard.press('Enter');
  await page.locator('#thread-readonly').waitFor();
  assert.equal(await page.locator('#messages').evaluate(el=>document.activeElement===el),true);
  await page.locator('#thread-message-search').focus();await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#thread-message-search').evaluate(el=>document.activeElement===el),true);
}));

test('on phones Escape dismisses a loading conversation and gives a navigation drawer priority',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([incoming(1)])];await manualPolling(page);await page.setViewportSize({width:390,height:800});await reloadPage(page);
  await openSidebar(page);await page.locator('[data-page=threads]').click();
  const row=page.locator('[data-thread="1"]');
  const held=await holdRequest(page,url=>url.pathname==='/threads/1/metadata','GET');
  try {
    await row.click();await held.started;
    await openSidebar(page);await page.keyboard.press('Escape');
    assert.equal(await page.locator('#close-thread').isVisible(),true);
    await page.keyboard.press('Escape');
    held.release();await page.waitForFunction(()=>!threadLoading);
    assert.equal(await row.evaluate(node=>document.activeElement===node),true);
    assert.equal(await page.locator('#message-form').count(),0);
  } finally {held.release();await held.remove();}
}));

test('closing outer thread details suspends history paging and reopening catches up',async()=>fixture(async(page,data)=>{
  const changes=(start,count)=>Array.from({length:count},(_,i)=>({id:start+i,at:1720000000+i,kind:'thread.joined',summary:`Agent #${start+i} joined`}));
  data.eventPageLimit=3;
  data.threads=[conversation([],{allEvents:changes(1,3),watch:['working']})];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();await openThreadDetails(page);await page.locator('#thread-history > summary').click();
  const list=page.locator('#thread-event-rows .event');
  await list.last().getByText('Agent #3').waitFor();
  await page.locator('#thread-details > summary').click();
  data.threads[0].allEvents.push(...changes(4,8));
  const before=data.getRequests.length;
  await page.evaluate(()=>refresh());
  await page.waitForFunction(()=>!document.querySelector('#thread-events')._history.loading);
  assert.equal(data.getRequests.slice(before).some(url=>url.includes('/threads/1/events?')),false,'collapsed history must not request the missing pages');
  assert.equal(await list.count(),3);
  await openThreadDetails(page);
  for(let i=0;i<4;i++) {
    await page.evaluate(()=>refresh());await page.waitForFunction(()=>!document.querySelector('#thread-events')._history.loading);
  }
  assert.deepEqual(await list.evaluateAll(nodes=>nodes.map(n=>Number(n.dataset.viewKey))),Array.from({length:11},(_,i)=>i+1));
}));

test('thread polling skips the hidden roster, locks and activity and catches up on return', async () => fixture(async (page,data) => {
  data.agents=designAgents();
  data.threads=[conversation([])];
  await manualPolling(page);
  await reloadPage(page);
  await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('Keep this draft');
  data.getRequests.length=0;
  data.agents[0].status='Work updated in the background';
  data.locks=[{id:1,project:projectId(1),name:'Build machine',holder:null}];
  data.activity=[{id:1,project:projectId(1),at:1720000001,actor:'user',what:'registered a new resource'}];
  await page.evaluate(()=>refresh());
  const hiddenReads=data.getRequests.filter(url=>/^\/(locks|global-locks|activity)\?|^\/agents\?.*category=/.test(url));
  assert.deepEqual(hiddenReads,[]);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Keep this draft');
  await page.locator('[data-page=overview]').click();
  await page.getByText('Work updated in the background',{exact:false}).first().waitFor();
  assert.match(await page.locator('#locks').textContent(),/Build machine/);
  assert.match(await page.locator('#activity').textContent(),/registered a new resource/);
}));

test('short replies fit their text without pushing the conversation metadata across the workspace',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([incoming(1,'Reviewed.'),{id:2,sender:0,at:10,text:'Thanks!'}])];
  await manualPolling(page);await page.setViewportSize({width:1600,height:820});await reloadPage(page);
  await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  await page.locator('#messages [data-message="2"]').waitFor();
  const bubbles=await page.locator('.message-bubble').evaluateAll(nodes=>nodes.map(node=>node.getBoundingClientRect().width));
  assert.equal(bubbles.length,2);
  assert.ok(bubbles.every(width=>width>40 && width<240),JSON.stringify(bubbles));
}));

test('wide conversations keep short-message actions together without wrapping the time suffix onto its own line',async()=>fixture(async(page,data)=>{
  const at=Date.UTC(2025,11,30,21,48,45)/1000;
  data.threads=[conversation([{...incoming(1,'Reviewed.'),at},{id:2,sender:0,at,text:'Thanks!'}])];
  await manualPolling(page);await page.setViewportSize({width:1600,height:820});await reloadPage(page);
  await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  for(const id of [1,2]){
    const head=page.locator('[data-message="'+id+'"] .message-head');await head.waitFor();
    const layout=await head.evaluate(el=>{
      const tools=el.querySelector('.message-tools').getBoundingClientRect();
      const receipts=el.querySelector('.receipt-button').getBoundingClientRect();
      const time=el.querySelector('time'),range=new Range();range.selectNodeContents(time);
      return {together:Math.max(tools.top,receipts.top)<Math.min(tools.bottom,receipts.bottom),
        visible:el.scrollWidth<=el.clientWidth+1,lastLine:[...range.getClientRects()].at(-1).width};
    });
    assert.ok(layout.together&&layout.visible&&layout.lastLine>28,JSON.stringify(layout));
  }
}));

test('conversation list and reading view remain bounded in light and dark at desktop and 320px',async()=>fixture(async(page,data)=>{
  await manualPolling(page);
  for(const theme of ['light','dark'])for(const width of [1440,320]){
    data.threads=[];data.reads[1]=0;
    await page.setViewportSize({width,height:720});await page.emulateMedia({colorScheme:theme});
    await page.goto(new URL(`/?project=${projectId(1)}`,page.url()).href);
    await page.waitForFunction(()=>document.querySelector('#live-text').textContent==='live');
    await openSidebar(page);await page.locator('[data-page=threads]').click();
    await page.locator('#thread-list .thread-empty').waitFor();
    const capture=async name=>{
      assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true,`${theme} ${width}px ${name} fits the viewport`);
      if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`conversation-${name}-${theme}-${width}.png`)});
    };
    await capture('list-empty');
    data.threads=[conversation([],{title:'Review notes'})];await page.evaluate(()=>refresh());
    const row=page.locator('[data-thread="1"]');await row.waitFor();await capture('list-populated');
    await row.click();await page.locator('#messages .empty').waitFor();await capture('thread-empty');
    await page.locator('#thread-details > summary').click();await capture('thread-details');
    if(width===320){
      await page.locator('#toggle-thread-closed').scrollIntoViewIfNeeded();
      assert.equal(await page.locator('#toggle-thread-closed').evaluate(button=>{const rect=button.getBoundingClientRect(),pane=button.closest('#thread-details').getBoundingClientRect();return rect.top>=pane.top&&rect.bottom<=pane.bottom;}),true,'thread management remains reachable inside the phone disclosure');
    }
    await page.locator('#thread-details > summary').click();
    data.threads[0].messages.push({...incoming(1,'The review notes are ready. Please check the open questions.'),at:1720000000},{id:2,sender:0,at:1720000020,text:'I will check them and reply here.'});
    await page.evaluate(()=>refresh());await page.locator('[data-message="2"]').waitFor();
    await capture('thread-populated');
    if(width===320){
      const controls=await page.locator('#thread-message-search,#thread-details > summary,#close-thread,#message-form button.primary').evaluateAll(nodes=>nodes.map(node=>{const box=node.getBoundingClientRect();return {left:box.left,right:box.right,top:box.top,bottom:box.bottom};}));
      assert.ok(controls.every(box=>box.left>=0&&box.right<=width&&box.top>=0&&box.bottom<=720),`${theme} phone controls remain in view: ${JSON.stringify(controls)}`);
    }
  }
}));
