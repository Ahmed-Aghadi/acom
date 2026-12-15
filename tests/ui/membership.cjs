const {
  test, assert, fs, path, projectId, configId, settings, fixture, reloadPage, visibleControl,
  openSidebar, openThreadDetails, incoming, conversation, selectText, holdRequest, manualPolling,
  selectExactState
} = require('./helpers.cjs');

for (const viewport of [{width:1280,height:900,header:95,messages:400},{width:390,height:844,header:120,messages:350},{width:320,height:568,header:120,messages:250}]) {
  test(`compact thread header leaves reading space with many members at ${viewport.width}px`, async () => fixture(async (page,data) => {
    data.agents=Array.from({length:36},(_,i)=>({id:i+1,project:projectId(1),name:`Reviewer ${i+1} with a descriptive name`,state:'idle'}));
    const title='A long discussion title about reviewing the complete project and coordinating detailed follow-up work '.repeat(3);
    data.threads=[conversation([incoming(1,'A useful message remains easy to read.')],{title,members:[0,...data.agents.map(agent=>agent.id)],private:true,joinable:false,owner:1})];
    await manualPolling(page); await page.setViewportSize({width:viewport.width,height:viewport.height}); await reloadPage(page);
    await openSidebar(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
    await page.locator('#message-form textarea').waitFor();
    const height=await page.locator('.thread-header').evaluate(node=>node.getBoundingClientRect().height);
    assert.ok(height<=viewport.header,`collapsed header is ${height}px rather than at most ${viewport.header}px`);
    const readingHeight=await page.locator('#messages').evaluate(node=>node.clientHeight);
    assert.ok(readingHeight>=viewport.messages,`timeline is ${readingHeight}px rather than at least ${viewport.messages}px`);
    assert.equal(await page.locator('.thread-header h2').textContent(),title,'the full title remains available even when visually truncated');
    assert.equal(await page.locator('#thread-details').evaluate(details=>details.open),false);
    assert.match(await page.locator('#thread-summary').textContent(),/Thread #1.*Private.*37 members.*You’re a member/);
    assert.equal(await page.locator('#thread-metadata').isHidden(),true);
    assert.equal(await page.locator('#close-thread').isVisible(),true);
    assert.equal(await page.locator('#thread-unread').evaluate(node=>node.closest('#thread-details')===null),true,'unread navigation remains outside collapsed administration');
    assert.equal(await page.locator('#thread-read-error').evaluate(node=>node.closest('#thread-details')===null),true,'read failures are not concealed in details');
    if(viewport.width<600)assert.equal(await page.locator('#back-to-threads').isVisible(),true);
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
    const disclosure=page.locator('#thread-details > summary');
    await disclosure.focus(); await disclosure.press('Enter');
    assert.equal(await page.locator('#thread-details').evaluate(details=>details.open),true,'native disclosure is keyboard operable');
    assert.equal(await page.locator('.thread-header h2').textContent(),title,'expanded details keep the complete title in its original heading');
    assert.equal(await page.locator('.thread-header h2').evaluate(node=>getComputedStyle(node).whiteSpace),'normal','the original title expands in place');
    if(viewport.width<600)assert.equal(await page.locator('#back-to-threads').evaluate(node=>{
      const button=node.getBoundingClientRect(),header=node.closest('.thread-header').getBoundingClientRect();
      return button.top>=header.top&&button.bottom<=header.bottom;
    }),true,'expanded long titles keep Back within the visible header');
    assert.match(await page.locator('#thread-metadata').textContent(),/Owner: #1 Reviewer 1.*Members:.*Reviewer 36/);
    for(const id of ['copy-thread','thread-membership','add-thread-members','remove-thread-members','change-thread-owner'])assert.equal(await page.locator(`#${id}`).isVisible(),true,`${id} stays accessible in details`);
    assert.ok(await page.locator('#messages').evaluate(node=>node.clientHeight>=160),'expanded details still leave the timeline usable');
    assert.equal(await page.locator('#message-form button[type=submit]').evaluate(node=>node.getBoundingClientRect().bottom<=innerHeight),true,'expanded details keep the send button within the viewport');
    await disclosure.press('Space');
    assert.equal(await page.locator('#thread-details').evaluate(details=>details.open),false);
    assert.equal(data.requests.filter(request=>request.method!=='GET'&&!request.url.endsWith('/read')).length,0);
  }));
}

test('thread member picker is searchable and supports active/all selections without typing IDs',async()=>fixture(async(page,data)=> {
  data.agents=[{id:1,project:projectId(1),name:'Reviewer',state:'working',harness:'codex',model:'gpt-6-luna'}, {id:2,project:projectId(1),name:'Writer',state:'paused',harness:'claude',model:'claude-sonnet-5-5'}];
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-open=thread-dialog]').click();
  await (await visibleControl(page,'#thread-form [name=title]')).fill('Easy members');
  await page.locator('[data-member-pick=active]').click();
  assert.equal(await page.locator('[name=member][value="1"]').isChecked(),true);
  assert.equal(await page.locator('[name=member][value="2"]').isChecked(),false);
  await page.locator('[data-member-search]').fill('Writer');
  assert.equal(await page.locator('[data-member-row]').filter({hasText:'Reviewer'}).isVisible(),false);
  await (await visibleControl(page,'[name=member][value="2"]')).check();
  await page.locator('#thread-form button.primary').click();
  await page.locator('#message-form').waitFor();
  assert.deepEqual(data.requests.find(r=>r.url==='/threads').body.members,['1','2']);
  assert.equal(data.requests.find(r=>r.url==='/threads').body.include_user,true);
}));

test('thread filters distinguish participation; joining, leaving and adding members work',async()=>fixture(async(page,data)=> {
  data.agents=[{id:1,project:projectId(1),name:'One',state:'idle'},{id:2,project:projectId(1),name:'Two',state:'paused'}];
  data.threads=[{id:1,project:projectId(1),title:'Mine',members:[0,1],messages:[]},{id:2,project:projectId(1),title:'Agents talking',members:[1],messages:[]}];
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  assert.equal(await page.locator('[data-thread]').count(),1);
  await page.locator('[data-thread-filter=all]').click();
  await page.waitForFunction(()=>document.querySelector('#thread-list').getAttribute('aria-busy')==='false');
  assert.equal(await page.locator('[data-thread]').count(),2);
  await page.locator('[data-thread="2"]').click();
  await openThreadDetails(page); await page.locator('#thread-membership').waitFor();
  assert.equal(await page.locator('#thread-membership').textContent(),'Join thread');
  await openThreadDetails(page); await page.locator('#thread-membership').click();
  await page.waitForFunction(()=>document.querySelector('#thread-membership').textContent==='Leave thread');
  assert.ok(data.threads[1].members.includes(0));
  await openThreadDetails(page); await page.locator('#add-thread-members').click();
  assert.equal(await page.locator('#add-member-picker [name=member]').count(),1);
  await (await visibleControl(page,'#add-member-picker [name=member]')).check();
  await page.locator('#members-form button.primary').click();
  await page.waitForFunction(()=>!document.querySelector('#members-dialog').open);
  assert.ok(data.threads[1].members.includes('2'));
  await openThreadDetails(page); await page.locator('#thread-membership').click();
  await page.waitForFunction(()=>document.querySelector('#thread-membership').textContent==='Join thread');
  await page.locator('[data-thread-filter=agents]').click();
  await page.waitForFunction(()=>document.querySelector('#thread-list').getAttribute('aria-busy')==='false');
  assert.equal(await page.locator('[data-thread]').count(),1);
}));

test('live thread creation sends explicit state/group filters, retains user choice and never sends fixed members', async () => fixture(async (page, data) => {
  await page.locator('[data-page=threads]').click();
  const cases = [
    {states:['working'],groups:'',include:true},
    {states:['idle'],groups:'',include:true},
    {states:['working','idle'],groups:'review, writing',include:false},
    {states:['paused','done'],groups:'review',include:true},
    {states:[],groups:'review',include:true},
  ];
  for (const [index, c] of cases.entries()) {
    await page.locator('[data-open=thread-dialog]').click();
    await (await visibleControl(page,'#thread-form [name=title]')).fill(`Live ${index}`);
    await page.locator('#thread-mode').selectOption('live');
    for (const input of await page.locator('[name=watch_state]').all()) await input.setChecked(c.states.includes(await input.inputValue()));
    await (await visibleControl(page,'[name=watch_groups]')).fill(c.groups);
    await page.locator('[name=include_user]').setChecked(c.include);
    assert.equal(await page.locator('#thread-fixed-members').isHidden(), true);
    assert.equal(await page.locator('#thread-form [name=members]').isDisabled(), true);
    await page.locator('#thread-form button.primary').click();
    await page.waitForFunction(id => document.querySelector('#message-form')?.dataset.draftThread === String(id), index + 1);
    const request = data.requests.filter(r => r.url === '/threads').at(-1).body;
    assert.deepEqual([...request.watch].sort(), [...c.states,...c.groups.split(',').map(g=>g.trim()).filter(Boolean).map(g=>`group:${g}`)].sort());
    assert.equal(Object.hasOwn(request, 'members'), false);
    assert.equal(request.include_user, c.include);
    await openThreadDetails(page);
    assert.match(await page.locator('#thread-watch').textContent(), /Live filters:/);
    assert.equal(await page.locator('#add-thread-members').isHidden(), true);
    assert.equal(await page.locator('#thread-mode').inputValue(), 'fixed');
  }
}));

test('empty live filters are rejected locally and switching back to fixed members drops watch fields', async () => fixture(async (page, data) => {
  await page.locator('[data-page=threads]').click();
  await page.locator('[data-open=thread-dialog]').click();
  await (await visibleControl(page,'#thread-form [name=title]')).fill('Chosen members');
  await page.locator('#thread-mode').selectOption('live');
  await (await visibleControl(page,'[name=watch_state][value=working]')).uncheck();
  await (await visibleControl(page,'[name=watch_state][value=idle]')).uncheck();
  await page.locator('#thread-form button.primary').click();
  await page.waitForFunction(() => document.querySelector('#toast').textContent.includes('at least one state or group'));
  assert.deepEqual(data.requests, []);
  await (await visibleControl(page,'[name=watch_groups]')).fill('review');
  await page.locator('#thread-mode').selectOption('fixed');
  await page.locator('#thread-form button.primary').click();
  await page.locator('#message-form').waitFor();
  assert.deepEqual(data.requests.find(r => r.url === '/threads').body, {project:projectId(1),title:'Chosen members',members:[],include_user:true,private:false,joinable:true});
}));

test('thread creation distinguishes public open, public no-self-join and private access', async () => fixture(async (page, data) => {
  await page.locator('[data-page=threads]').click();
  for (const [index,access] of ['open','invite','private'].entries()) {
    await page.locator('[data-open=thread-dialog]').click();
    await page.locator('#thread-access').selectOption(access);
    await (await visibleControl(page,'#thread-form [name=title]')).fill(`${access} conversation`);
    if (access === 'private') await (await visibleControl(page,'#thread-form [name=include_user]')).uncheck();
    assert.equal(await page.locator('#thread-mode option[value=live]').evaluate(option=>option.disabled), access !== 'open');
    if (access === 'private') assert.match(await page.locator('#thread-access-help').textContent(), /Only member agents can read it.*always have access.*you or the thread owner can add members directly/);
    if (access === 'invite') assert.match(await page.locator('#thread-access-help').textContent(), /Anyone can read it.*you or the thread owner can add members directly/);
    await page.locator('#thread-form button.primary').click();
    await page.waitForFunction(id => state.thread?.id === id, index + 1);
    const body=data.requests.filter(r=>r.url==='/threads').at(-1).body;
    assert.equal(body.private, access === 'private');
    assert.equal(body.joinable, access === 'open');
    assert.equal(Object.hasOwn(body,'watch'), false);
    const label=access === 'private' ? 'Private · members only' : access === 'invite' ? 'Public · no self-join' : 'Public · open to join';
    assert.ok((await page.locator('#thread-summary').textContent()).includes(label));
    assert.ok((await page.locator(`[data-thread="${index+1}"] [data-part=summary]`).textContent()).includes(label));
    assert.equal(await page.locator('#thread-access').inputValue(), 'open', 'successful creation resets access for the next thread');
  }
  assert.equal(data.threads.at(-1).members.includes(0), false, 'not including the user does not hide the administrative thread view');
}));

test('no-self-join access switches live membership to fixed without discarding its filter selections', async () => fixture(async (page, data) => {
  data.agents=[{id:1,project:projectId(1),name:'Reviewer',state:'working'}];
  await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-open=thread-dialog]').click();
  await (await visibleControl(page,'#thread-member-picker [name=member][value="1"]')).check();
  await page.locator('#thread-mode').selectOption('live');
  await (await visibleControl(page,'[name=watch_groups]')).fill('review');
  await page.locator('#thread-access').selectOption('private');
  assert.equal(await page.locator('#thread-mode').inputValue(), 'fixed');
  assert.equal(await page.locator('#thread-live-filters').isHidden(), true);
  assert.match(await page.locator('#thread-mode-help').textContent(), /fixed members.*admit new agents automatically/);
  assert.equal(await page.locator('#thread-member-picker [name=member][value="1"]').isChecked(), true);
  await page.locator('#thread-access').selectOption('open'); await page.locator('#thread-mode').selectOption('live');
  assert.equal(await page.locator('[name=watch_groups]').inputValue(), 'review');
  await page.locator('#thread-access').selectOption('invite');
  await (await visibleControl(page,'#thread-form [name=title]')).fill('Fixed no-self-join'); await page.locator('#thread-form button.primary').click();
  await page.waitForFunction(()=>state.thread?.id===1);
  const body=data.requests.find(r=>r.url==='/threads').body;
  assert.deepEqual(body.members,['1']);
  assert.equal(Object.hasOwn(body,'watch'),false);
  assert.equal(body.joinable,false);
}));

test('user removal includes members absent from the bounded agent preview and preserves messages and history', async () => fixture(async (page, data) => {
  data.pageLimit=1; data.agents=[1,2,3].map(id=>({id,project:projectId(1),name:`Worker ${id}`,state:'idle'}));
  data.threads=[conversation([incoming(1,'Existing conversation')],{members:[0,1,3],private:true,joinable:false})]; data.reads[1]=1;
  await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await openThreadDetails(page); await page.locator('#remove-thread-members').click();
  assert.deepEqual(await page.locator('#remove-member-picker [name=member]').evaluateAll(nodes=>nodes.map(n=>Number(n.value))),[1,3]);
  assert.match(await page.locator('#remove-member-picker').textContent(), /Agent #1/);
  assert.equal(await page.locator('#remove-member-picker [name=member][value="0"]').count(),0);
  await page.locator('#remove-member-picker [data-member-search]').fill('1');
  assert.equal(await page.locator('#remove-member-picker [data-member-row]').filter({hasText:'Worker 3'}).isVisible(),false);
  await (await visibleControl(page,'#remove-member-picker [name=member][value="1"]')).check();
  await page.locator('#remove-members-form button.danger').click();
  await page.waitForFunction(()=>!document.querySelector('#remove-members-dialog').open);
  assert.deepEqual(data.threads[0].members,[0,3]);
  assert.deepEqual(data.requests.find(r=>r.url==='/threads/1/members/remove').body,{members:['1']});
  assert.equal(await page.locator('[data-message="1"] .message-text').textContent(),'Existing conversation');
  assert.match(await page.locator('#thread-event-rows').textContent(), /User removed agent #1/, 'first opening uses the latest saved membership');
  await openThreadDetails(page); await page.locator('#thread-history summary').click();
  assert.match(await page.locator('#thread-events').textContent(), /User removed agent #1/);
  await openThreadDetails(page); await page.locator('#remove-thread-members').click();
  assert.deepEqual(await page.locator('#remove-member-picker [name=member]').evaluateAll(nodes=>nodes.map(n=>Number(n.value))),[3]);
}));

test('live member removals explain durable exclusions and offer explicit restoration by ID', async () => fixture(async (page, data) => {
  data.threads=[conversation([],{watch:['working','idle'],excluded_members:[]})];
  await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await openThreadDetails(page); await page.locator('#remove-thread-members').click();
  assert.match(await page.locator('#remove-members-help').textContent(),/stay excluded.*until explicitly added/);
  await (await visibleControl(page,'#remove-member-picker [name=member][value="1"]')).check(); await page.locator('#remove-members-form button.danger').click();
  await page.waitForFunction(()=>!document.querySelector('#remove-members-dialog').open);
  assert.deepEqual(data.threads[0].excluded_members,[1]);
  assert.equal(await page.locator('#remove-thread-members').isDisabled(),true);
  assert.equal(await page.locator('#add-thread-members').textContent(),'Restore members');
  await openThreadDetails(page); await page.locator('#add-thread-members').click();
  assert.equal(await page.getByRole('dialog',{name:'Restore thread members',exact:true}).count(),1);
  assert.match(await page.locator('#members-help').textContent(),/matching the live filters/);
  assert.match(await page.locator('#add-member-picker').textContent(),/Agent #1/);
  await (await visibleControl(page,'#add-member-picker [name=member][value="1"]')).check(); await page.locator('#members-form button.primary').click();
  await page.waitForFunction(()=>!document.querySelector('#members-dialog').open);
  assert.deepEqual(data.threads[0].excluded_members,[]);
  assert.equal(await page.locator('#add-thread-members').isHidden(),true);
  assert.equal(await page.locator('#remove-thread-members').isDisabled(),false);
  assert.deepEqual(data.requests.find(r=>r.url==='/threads/1/members').body,{members:['1']});
}));

test('failed and empty member removals retain the dialog selection and do not retry mutations', async () => fixture(async (page, data) => {
  data.threads=[conversation([])]; data.removeMembersFailure=true;
  await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await openThreadDetails(page); await page.locator('#remove-thread-members').click();
  assert.match(await page.locator('#remove-members-help').textContent(), /join again because this thread is open/);
  await page.locator('#remove-members-form button.danger').click();
  assert.equal(data.requests.filter(r=>r.url.endsWith('/members/remove')).length,0);
  await (await visibleControl(page,'#remove-member-picker [name=member][value="1"]')).check(); await page.locator('#remove-members-form button.danger').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent.includes('could not be removed'));
  assert.equal(await page.locator('#remove-members-dialog').isVisible(),true);
  assert.equal(await page.locator('#remove-member-picker [name=member][value="1"]').isChecked(),true);
  assert.equal(await page.locator('#remove-members-form button.danger').isDisabled(),false);
  assert.equal(data.requests.filter(r=>r.url.endsWith('/members/remove')).length,1);
  assert.deepEqual(data.threads[0].members,[0,1]);
}));

test('ownership can transfer directly to an off-page agent without changing membership or creator', async () => fixture(async (page, data) => {
  data.pageLimit=1; data.agents=[1,2,3].map(id=>({id,project:projectId(1),name:`Worker ${id}`,state:'idle'}));
  data.threads=[conversation([],{created_by:0,owner:0,private:true,joinable:false})];
  await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  assert.match(await page.locator('#thread-metadata').textContent(), /Owner: you/);
  await openThreadDetails(page); await page.locator('#change-thread-owner').click();
  assert.equal(await page.getByRole('dialog',{name:'Change thread owner',exact:true}).count(),1);
  assert.match(await page.locator('#thread-owner-form').textContent(),/Ownership changes do not add or remove members/);
  assert.deepEqual(await page.locator('#thread-owner-options option').evaluateAll(nodes=>nodes.map(node=>Number(node.value))),[3]);
  await (await visibleControl(page,'#thread-owner-form [name=owner]')).fill('2'); await page.locator('#thread-owner-form button.primary').click();
  await page.waitForFunction(()=>!document.querySelector('#thread-owner-dialog').open);
  assert.deepEqual(data.requests.find(r=>r.url==='/threads/1/owner').body,{owner:2});
  assert.equal(data.threads[0].owner,2);
  assert.equal(data.threads[0].created_by,0);
  assert.deepEqual(data.threads[0].members,[0,1]);
  assert.match(await page.locator('#thread-metadata').textContent(),/Owner: #2/);
  await openThreadDetails(page); await page.locator('#thread-history summary').click();
  assert.match(await page.locator('#thread-events').textContent(),/User transferred ownership to Agent #2/);
  assert.equal(data.requests.filter(r=>/\/members(?:\/remove)?$/.test(r.url)).length,0);
}));

test('cancelling member selection preserves a draft only within its project',async()=>fixture(async(page,data)=> {
  data.agents=[{id:1,project:projectId(1),name:'First',state:'working'},{id:2,project:projectId(2),name:'Second',state:'idle'}];
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-open=thread-dialog]').click();
  await (await visibleControl(page,'[name=member][value="1"]')).check();
  await (await visibleControl(page,'[name=include_user]')).uncheck();
  await page.locator('[data-close=thread-dialog]:not(.dialog-close)').click();
  await page.locator('[data-open=thread-dialog]').click();
  assert.equal(await page.locator('[name=member][value="1"]').isChecked(),true);
  assert.equal(await page.locator('[name=include_user]').isChecked(),false);
  await page.locator('[data-close=thread-dialog]:not(.dialog-close)').click();
  await page.locator('#project-select').selectOption(projectId(2));
  await page.waitForFunction(()=>document.querySelector('#project-path').textContent==='/projects/other');
  await page.locator('[data-open=thread-dialog]').click();
  assert.equal(await page.locator('[name=member][value="2"]').isChecked(),false);
  assert.equal(await page.locator('[name=include_user]').isChecked(),true);
}));

test('reopening agent details can render unchanged thread memberships after the previous panel was cleared',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Reviewer',state:'idle'}];data.threads=[conversation([])];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-action=details]').click();await (await visibleControl(page,'#agent-threads > summary')).click();await page.locator('#agent-threads-items [data-agent-thread="1"]').waitFor();
  await page.locator('#agent-dialog .dialog-close').click();await page.locator('[data-action=details]').click();await (await visibleControl(page,'#agent-threads > summary')).click();
  await page.waitForFunction(()=>agentThreads&&!agentThreads.pending);
  assert.equal(await page.locator('#agent-threads-items [data-agent-thread="1"]').count(),1);
  assert.match(await page.locator('#agent-threads > summary').textContent(),/1/);assert.equal(data.requests.length,0);
}));

test('a delayed agent membership page is revalidated after the project thread revision changes',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Reviewer',state:'idle'}];
  data.threads=[conversation([],{id:1,title:'Original membership'}),conversation([],{id:2,title:'New membership',members:[0,2]})];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-action=details]').click();
  let release,entered;const gate=new Promise(resolve=>release=resolve),started=new Promise(resolve=>entered=resolve);
  const matcher=url=>url.pathname.endsWith('/threads')&&url.searchParams.get('members')==='1';
  const handler=async route=>{const response=await route.fetch();entered();await gate;await route.fulfill({response}).catch(()=>{});};
  await page.route(matcher,handler);await (await visibleControl(page,'#agent-threads > summary')).click();await started;
  data.threads[1].members.push(1);await page.evaluate(()=>refresh());
  release();await page.locator('#agent-threads-items [data-agent-thread="1"]').waitFor();await page.unroute(matcher,handler);
  await page.evaluate(()=>refresh());await page.locator('#agent-threads-items [data-agent-thread="2"]').waitFor();
  assert.equal(await page.locator('#agent-threads-items [data-agent-thread]').count(),2);
  assert.match(await page.locator('#agent-threads > summary').textContent(),/2/);
  assert.equal(data.requests.length,0);
}));

test('visual member selections clear with the CSV filter and never carry a checked user into another project',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([],{members:[0]}),conversation([],{project:projectId(2),members:[0]})];
  data.agents=[1,2].map(n=>({id:1,project:projectId(n),name:'Worker in project '+n,state:'idle'}));
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('#thread-search-filters > summary').click();
  await page.waitForFunction(()=>threadMemberPage&&!threadMemberPage.pending);
  const picker=page.locator('#thread-filter-members-picker');
  assert.match(await picker.textContent(),/Worker in project 1/);
  const user=page.locator('#thread-filter-members-picker [data-thread-member="0"]');
  await user.check();assert.equal(await page.locator('#thread-member-filter').inputValue(),'0');
  await page.locator('#thread-member-filter').fill('');await page.waitForFunction(()=>!document.querySelector('#thread-filter-members-picker [data-thread-member="0"]').checked);
  assert.equal(await user.isChecked(),false);
  await user.check();assert.equal(await page.locator('#thread-member-filter').inputValue(),'0');
  await page.locator('#project-select').selectOption(projectId(2));await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
  assert.equal(await page.locator('#thread-member-filter').inputValue(),'');assert.equal(await user.isChecked(),false);
  await page.waitForFunction(()=>!threadMemberPage?.pending);
  assert.match(await picker.textContent(),/Worker in project 2/);
  assert.doesNotMatch(await picker.textContent(),/Worker in project 1/);
  assert.equal(data.requests.length,0);
}));

test('thread list, header and membership-history selections survive polling while new messages and drafts remain live', async () => fixture(async (page, data) => {
  data.threads = [conversation([], {events:[{id:1,at:1,kind:'thread.joined',agent:1,actor:'acom',summary:'agent 1 joined · Initial join',details:{reason:'Initial join'}}]})];
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('Keep draft');
  await openThreadDetails(page); await page.locator('#thread-history summary').click();
  for (const selector of ['#thread-list strong','.thread-header h2','#thread-metadata','#thread-events .event > div']) {
    const selected = await selectText(page, selector);
    await page.evaluate(() => refresh());
    assert.equal(await page.evaluate(() => getSelection().toString()), selected);
    assert.equal(await page.evaluate(() => window.selectedNode.isConnected), true);
  }
  const selectedTitle = await selectText(page, '.thread-header h2');
  data.threads[0].title = 'Updated conversation';
  data.threads[0].messages.push(incoming(1,'Live while title selected'));
  await page.evaluate(() => refresh());
  assert.equal(await page.evaluate(() => getSelection().toString()), selectedTitle);
  assert.match(await page.locator('#messages').textContent(), /Live while title selected/);
  assert.equal(await page.locator('#message-form textarea').inputValue(), 'Keep draft');
  await page.evaluate(() => getSelection().removeAllRanges());
  await page.waitForFunction(() => document.querySelector('.thread-header h2').textContent === 'Updated conversation');
  const selectedRow = await selectText(page, '#thread-list strong');
  data.threads[0].title = 'Latest conversation';
  data.threads[0].messages.push(incoming(2,'Second live message'));
  await page.evaluate(() => refresh());
  assert.equal(await page.evaluate(() => getSelection().toString()), selectedRow);
  assert.match(await page.locator('#messages').textContent(), /Second live message/);
  assert.equal(await page.locator('.thread-header h2').textContent(), 'Latest conversation');
  await page.evaluate(() => getSelection().removeAllRanges());
  await page.waitForFunction(() => document.querySelector('#thread-list strong').textContent === 'Latest conversation');
}));

test('late thread creation keeps reopened drafts and cannot open another project conversation', async () => fixture(async (page, data) => {
  await page.locator('[data-page=threads]').click();
  const pending = await holdRequest(page, '**/threads');
  await page.locator('[data-open=thread-dialog]').click();
  await (await visibleControl(page,'#thread-form [name=title]')).fill('Created in first');
  await page.locator('#thread-form button.primary').click(); await pending.started;
  await page.locator('[data-close=thread-dialog]:not(.dialog-close)').click();
  await page.locator('#project-select').selectOption(projectId(2));
  await page.waitForFunction(() => document.querySelector('#project-path').textContent === '/projects/other');
  await page.locator('[data-open=thread-dialog]').click();
  await (await visibleControl(page,'#thread-form [name=title]')).fill('New draft in second');
  pending.release(); await pending.remove();
  await page.waitForFunction(() => !document.querySelector('#thread-form button.primary').disabled);
  assert.equal(data.threads[0].project, projectId(1));
  assert.equal(await page.locator('#thread-dialog').isVisible(), true);
  assert.equal(await page.locator('#thread-form [name=title]').inputValue(), 'New draft in second');
  assert.equal(await page.locator('#thread-main .empty strong').textContent(), 'Select a thread');
  assert.equal(await page.locator('#project-path').textContent(), '/projects/other');
}));

test('late config and member saves preserve newer dialog input', async () => fixture(async (page, data) => {
  await page.locator('[data-page=settings]').click(); await page.locator('#save-config-as').click();
  const config = await holdRequest(page, '**/configs');
  await (await visibleControl(page,'#config-form [name=name]')).fill('Saved copy');
  await (await visibleControl(page,'#config-form button.primary')).click(); await config.started;
  await (await visibleControl(page,'#config-form [name=name]')).fill('Next copy draft');
  config.release(); await config.remove();
  await page.waitForFunction(() => document.querySelector('#toast').textContent === 'Settings saved');
  assert.equal(await page.locator('#config-dialog').isVisible(), true);
  assert.equal(await page.locator('#config-form [name=name]').inputValue(), 'Next copy draft');
  await page.locator('[data-close=config-dialog]:not(.dialog-close)').click();
  data.agents = [1,2].map(id => ({id,project:projectId(1),name:`Worker ${id}`,state:'idle'}));
  data.threads = [conversation([], {members:[0]})];
  await page.evaluate(() => refresh()); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click(); await openThreadDetails(page); await page.locator('#add-thread-members').click();
  const members = await holdRequest(page, '**/threads/1/members');
  await (await visibleControl(page,'#add-member-picker [name=member][value="1"]')).check();
  await page.locator('#members-form button.primary').click(); await members.started;
  await (await visibleControl(page,'#add-member-picker [name=member][value="1"]')).uncheck();
  await (await visibleControl(page,'#add-member-picker [name=member][value="2"]')).check();
  members.release(); await members.remove();
  await page.waitForFunction(() => !document.querySelector('#members-form button.primary').disabled);
  assert.equal(await page.locator('#members-dialog').isVisible(), true);
  assert.equal(await page.locator('#add-member-picker [name=member][value="2"]').isChecked(), true);
  assert.deepEqual(data.requests.find(r=>r.url === '/threads/1/members').body.members, ['1']);
}));

test('late removal keeps reopened selections and never removes members from a different thread', async () => fixture(async (page, data) => {
  data.threads=[conversation([]),conversation([],{id:2,title:'Second',members:[0,2]})];
  await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await openThreadDetails(page); await page.locator('#remove-thread-members').click(); await (await visibleControl(page,'#remove-member-picker [name=member][value="1"]')).check();
  const pending=await holdRequest(page,'**/threads/1/members/remove');
  await page.locator('#remove-members-form button.danger').click(); await pending.started;
  await page.locator('[data-close=remove-members-dialog]:not(.dialog-close)').click(); await page.locator('[data-thread="2"]').click();
  await openThreadDetails(page); await page.locator('#remove-thread-members').click(); await (await visibleControl(page,'#remove-member-picker [name=member][value="2"]')).check();
  pending.release(); await pending.remove();
  await page.waitForFunction(()=>!document.querySelector('#remove-members-form button.danger').disabled);
  assert.equal(await page.locator('#remove-members-dialog').isVisible(),true);
  assert.equal(await page.locator('#remove-member-picker [name=member][value="2"]').isChecked(),true);
  assert.deepEqual(data.threads[0].members,[0]);
  assert.deepEqual(data.threads[1].members,[0,2]);
  assert.equal(data.requests.filter(r=>r.url.endsWith('/members/remove')).length,1);
  await page.locator('[data-close=remove-members-dialog]:not(.dialog-close)').click();
  await openThreadDetails(page); await page.locator('#remove-thread-members').click();
  await page.evaluate(()=>resetThread());
  assert.equal(await page.locator('#remove-members-dialog').isVisible(),false);
  assert.equal(await page.locator('#thread-main .empty strong').textContent(),'Select a thread');
}));

test('paged project, config and member selectors expose omitted choices and All means every agent', async () => fixture(async (page,data) => {
  data.pageLimit=2;
  data.projects=Array.from({length:6},(_,i)=>({id:projectId(i+1),name:`Project ${i+1}`,path:`/projects/${i+1}`,config:configId(2)}));
  data.configs.push(...[3,4,5,6].map(id=>({id:configId(id),name:`Config ${id}`,settings:settings()})));
  data.agents=Array.from({length:6},(_,i)=>({id:i+1,project:projectId(1),name:`Agent ${i+1}`,state:i%2?'closed':'working'}));
  await manualPolling(page); await reloadPage(page);
  assert.equal(await page.locator('#project-select').inputValue(),projectId(1),'the selected project stays reachable outside the first page');
  while(await page.locator('.project-banner [data-more=projects]').isVisible()) {await page.locator('.project-banner [data-more=projects]').click();await page.waitForFunction(()=>!state.pages.projects.pending);}
  assert.equal(await page.locator('#project-select option').count(),6);
  await page.locator('[data-page=settings]').click();
  while(await page.locator('#settings-form [data-more=configs]').isVisible()) {await (await visibleControl(page,'#settings-form [data-more=configs]')).click();await page.waitForFunction(()=>!state.pages.configs.pending);}
  await (await visibleControl(page,'#config-select')).selectOption(configId(3)); await page.waitForFunction(()=>state.editor.config===configId(3));
  assert.equal(await page.locator('[name=config_name]').inputValue(),'Config 3');
  await page.locator('[data-page=threads]').click(); await page.locator('[data-open=thread-dialog]').click();
  await page.locator('#thread-member-picker [data-member-pick=all]').click();
  await page.waitForFunction(()=>document.querySelectorAll('#thread-member-picker [name=member]:checked').length===6);
  await page.locator('#thread-member-picker [data-member-pick=active]').click();
  assert.deepEqual(await page.locator('#thread-member-picker [name=member]:checked').evaluateAll(nodes=>nodes.map(n=>Number(n.value))),[5,3,1], 'member choices follow the paged agent directory order');
}));

test('live thread reordering preserves retained row nodes, selected metadata and a scrolled list anchor',async()=>fixture(async(page,data)=>{
  data.threads=Array.from({length:20},(_,index)=>conversation([incoming(index+1)],{id:index+1,title:`Conversation ${index+1}`}));
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();
  const row=page.locator('[data-thread="10"]');await row.scrollIntoViewIfNeeded();
  const selected=await selectText(page,'[data-thread="10"] strong'),top=await row.evaluate(node=>node.getBoundingClientRect().top);
  await page.evaluate(()=>window.retainedThread=document.querySelector('[data-thread="10"]'));
  data.threads[0].messages.push({...incoming(21),at:500});await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>state.threads[0].id),1,'a new message moves an older thread to the top');
  assert.equal(await page.evaluate(()=>document.querySelector('[data-thread="10"]')===window.retainedThread),true);
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  assert.ok(Math.abs(await row.evaluate(node=>node.getBoundingClientRect().top)-top)<2,'live ordering does not move the reader’s anchor');
}));

test('workspace membership and usage scheduling remain single-flight through pane and dialog reopening', async () => fixture(async (page,data) => {
  data.threads=[conversation([])];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  const membership=await holdRequest(page,'**/threads/1/user');
  await openThreadDetails(page); await page.locator('#thread-membership').click(); await membership.started;
  await page.locator('#close-thread').click(); await page.locator('[data-thread="1"]').click();
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#thread-membership').isDisabled(),true);
  await page.locator('#thread-membership').dispatchEvent('click');
  membership.release(); await membership.remove();
  await page.waitForFunction(()=>document.querySelector('#thread-membership').textContent==='Join thread' && !document.querySelector('#thread-membership').disabled);
  assert.equal(data.requests.filter(r=>r.url==='/threads/1/user').length,1);
  assert.equal(data.threads[0].members.includes(0),false);
  await page.locator('[data-page=overview]').click(); await page.locator('[data-usage=codex]').click();
  const usage=await holdRequest(page,'**/usage/check');
  await page.locator('[data-check-usage=codex]').click(); await usage.started;
  await page.locator('#usage-dialog').getByRole('button',{name:'Close',exact:true}).click();
  await page.locator('[data-usage=codex]').click(); await page.evaluate(()=>refresh());
  assert.equal(await page.locator('[data-check-usage=codex]').isDisabled(),true);
  await page.locator('[data-check-usage=codex]').dispatchEvent('click');
  usage.release(); await usage.remove();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Usage check scheduled');
  assert.equal(await page.locator('[data-check-usage=codex]').isEnabled(),true);
  assert.equal(data.requests.filter(r=>r.url==='/usage/check').length,1);
}));

test('a selected agent leaving a live filter is retained without stale actions and can rejoin before deselection',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Selected worker',state:'working',task:'Text being read'},{id:2,project:projectId(1),name:'Other worker',state:'working',total_tokens:1,token_usage_state:'final'}];
  await manualPolling(page);await reloadPage(page);await selectExactState(page,'working');await page.waitForFunction(()=>!state.pages.agentBrowser.pending&&state.agentFilter==='working');
  const selected=await selectText(page,'[data-agent="1"] .agent-task');
  data.agents[0].state='idle';data.agents[1].total_tokens=2;await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  assert.equal(await page.locator('[data-agent="1"]').getAttribute('data-retained-selection'),'true');
  assert.equal(await page.locator('[data-agent="1"] [data-action=pause]').isDisabled(),true);assert.equal(await page.locator('[data-agent="1"] [data-action=details]').isEnabled(),true);
  assert.match(await page.locator('[data-agent="2"] .token-summary').textContent(),/2/);
  assert.match(await page.locator('#agent-count').textContent(),/1 of 1 matches/,'server counts exclude the temporarily retained row');
  data.agents[0].state='working';await page.evaluate(()=>refresh());
  assert.equal(await page.locator('[data-agent="1"]').getAttribute('data-retained-selection'),null);
  assert.equal(await page.locator('[data-agent="1"] [data-action=pause]').isEnabled(),true);
  data.agents[0].state='idle';await page.evaluate(()=>refresh());
  await page.evaluate(()=>{getSelection().removeAllRanges();document.dispatchEvent(new Event('selectionchange'));});
  assert.equal(await page.locator('[data-agent="1"]').count(),0);assert.equal(await page.locator('[data-agent="2"]').count(),1);
}));

test('thread access, closure and reopening preserve drafts and distinguish pane dismissal', async()=>fixture(async(page,data)=>{
  data.threads=[conversation([])];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('Finish tomorrow');
  await openThreadDetails(page);await page.locator('#change-thread-access').click();
  await page.getByLabel('Thread access',{exact:true}).selectOption('private');
  await page.getByRole('button',{name:'Save access'}).click();
  await page.waitForFunction(()=>state.thread.private===true);
  await page.locator('#toggle-thread-closed').click();
  await page.waitForFunction(()=>state.thread.closed===true);
  assert.equal(await page.locator('#message-form').isVisible(),false);
  assert.match(await page.locator('#thread-readonly').textContent(),/closed/i);
  assert.equal(await page.locator('#copy-closed-draft').isVisible(),true);
  if(process.env.ACOM_UI_SCREENSHOT_DIR) {
    fs.mkdirSync(process.env.ACOM_UI_SCREENSHOT_DIR,{recursive:true});
    for(const width of [1440,390]){
      await page.setViewportSize({width,height:850});
      await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`closed-thread-${width}.png`)});
    }
  }
  await page.locator('#close-thread').click();await page.locator('[data-thread="1"]').click();
  await openThreadDetails(page);await page.locator('#toggle-thread-closed').click();
  await page.locator('#message-form textarea').waitFor();
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Finish tomorrow');
  assert.equal(data.threads[0].private,true);
}));

test('malformed successful thread creation receipt preserves the creation draft and reports uncertainty',async()=>fixture(async(page,data)=>{
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();
  await page.route('**/threads',async route=>{
    if(route.request().method()!=='POST')return route.continue();
    await route.fetch();
    await route.fulfill({status:200,contentType:'application/json',body:'{}'});
  });
  await page.locator('[data-open=thread-dialog]').click();
  await page.locator('#thread-form [name=title]').fill('Fictional new topic');
  await page.locator('#thread-form button.primary').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent.length>0,null,{timeout:2000});
  assert.equal(data.threads.length,1,'fixture committed the thread before replacing the receipt');
  assert.equal(await page.locator('#thread-dialog').evaluate(node=>node.open),true);
  assert.equal(await page.locator('#thread-form [name=title]').inputValue(),'Fictional new topic');
  assert.match(await page.locator('#toast').textContent(),/may have completed|unconfirmed/i);
  assert.equal(await page.evaluate(()=>state.selectedThread),null);
}));
