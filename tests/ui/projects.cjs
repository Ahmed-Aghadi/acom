const {
  test, assert, fs, path, projectId, configId, settings, fixture, reloadPage, visibleControl,
  openSidebar, openProjectManagement, openThreadDetails, saveSettings, conversation, selectText, holdRequest,
  manualPolling, designAgents
} = require('./helpers.cjs');

test('add the first project from the dashboard and return there after removal', async () => fixture(async (page, data) => {
  data.projects = [];
  await page.goto(new URL('/',page.url()).href);
  await page.getByText('No projects yet.', {exact:true}).waitFor();
  await page.getByRole('button',{name:'Add project',exact:true}).click();
  await (await visibleControl(page,'#project-form [name=path]')).fill('/projects/new');
  await page.locator('#project-form button.primary').click();
  await page.waitForURL(url=>url.searchParams.get('project')===projectId(3));
  await openProjectManagement(page);
  await page.getByText('/projects/new',{exact:true}).first().waitFor();
  page.once('dialog', dialog => dialog.accept());
  await page.locator('#remove-project').click();
  await page.waitForURL(url=>!url.searchParams.has('project'));
  await page.getByText('No projects yet.', {exact:true}).waitFor();
  assert.equal(data.requests.at(-1).url, `/projects/${projectId(3)}/remove`);
}));

test('project removal remains single-flight through polling and unlocks after failure', async () => fixture(async (page, data) => {
  let release, started;
  const gate = new Promise(resolve => { release = resolve; });
  const pending = new Promise(resolve => { started = resolve; });
  let attempts = 0;
  await page.route(`**/projects/${projectId(1)}/remove`, async route => {
    attempts++; started(); await gate;
    await route.fulfill({status:409,contentType:'application/json',body:JSON.stringify({error:'Project changed; try again after inspecting it'})});
  });
  try {
    await openProjectManagement(page);
    await page.locator('#remove-project').click();
    await pending;
    await page.evaluate(() => refresh());
    assert.equal(await page.locator('#remove-project').isDisabled(), true);
    await page.locator('#remove-project').evaluate(button => button.click());
    assert.equal(attempts, 1);
    release();
    await page.waitForFunction(() => document.querySelector('#toast').textContent.includes('Project changed'));
    assert.equal(await page.locator('#remove-project').isEnabled(), true);
    assert.equal(await page.locator('#project-select').inputValue(), projectId(1));
    assert.equal(data.projects.length, 2);
  } finally { release(); }
}));

test('an older overview response cannot switch the UI back to another project', async () => fixture(async (page, data) => {
  data.delays = { [projectId(1)]: 350 };
  await page.locator('#project-select').selectOption(projectId(2));
  await page.locator('#project-select').selectOption(projectId(1));
  await page.locator('#project-select').selectOption(projectId(2));
  await page.waitForTimeout(450);
  assert.equal(await page.locator('#project-path').textContent(), '/projects/other');
  assert.equal(await page.locator('#project-select').inputValue(), projectId(2));
}));

test('late project record hydration cannot overwrite the committed overview after switching projects',async()=>fixture(async(page,data)=>{
  await manualPolling(page);await reloadPage(page);
  const held=await holdRequest(page,url=>url.pathname===`/projects/${projectId(1)}`,'GET');
  await page.route('**/overview*',async route=>{
    const url=new URL(route.request().url());
    if(url.searchParams.get('project')!==projectId(1))return route.continue();
    const response=await route.fetch(),body=await response.json();
    if(body.project)body.project={id:projectId(1),truncated:true};
    await route.fulfill({response,json:body});
  });
  try {
    await page.evaluate(()=>{state.overviewRevision=null;window.oldOverview=refresh();});await held.started;
    await page.locator('#project-select').selectOption(projectId(2));await page.waitForFunction(()=>state.selectedProject===projectId(2)&&state.project?.id===projectId(2));
    held.release();await held.remove();await page.evaluate(()=>window.oldOverview);
    assert.equal(await page.evaluate(()=>state.project.id),projectId(2));
    assert.equal(await page.locator('#project-path').textContent(),'/projects/other');
  } finally {held.release();await held.remove();}
}));

test('shared edits name affected projects; Custom starts from Default and stays isolated', async () => fixture(async (page, data) => {
  await page.locator('[data-page=settings]').click();
  await page.locator('#config-scope summary').click();
  assert.match(await page.locator('#config-scope').innerText(), /example, other/);
  await (await visibleControl(page,'[data-limit=active] [name=hard]')).fill('10');
  assert.equal(await page.locator('[form="settings-form"]').innerText(), 'Save for 2 projects');
  await saveSettings(page);
  assert.equal(data.settings.limits.active.hard, 10);
  await page.locator('#project-select').selectOption(projectId(2));
  await page.waitForFunction(() => document.querySelector('[data-limit=active] [name=hard]')?.value === '10');
  await (await visibleControl(page,'#config-select')).selectOption('custom');
  assert.equal(await page.locator('[data-limit=active] [name=hard]').inputValue(), '8');
  await (await visibleControl(page,'[data-limit=active] [name=soft]')).fill('');
  await (await visibleControl(page,'[data-limit=active] [name=hard]')).fill('2');
  await saveSettings(page);
  assert.equal(data.projects[1].config, null);
  assert.equal(data.projects[1].custom.limits.active.hard, 2);
  assert.equal(data.settings.limits.active.hard, 10);
  await reloadPage(page); await page.locator('[data-page=settings]').click();
  await page.waitForFunction(() => document.querySelector('#config-select')?.value === 'custom');
  assert.equal(await page.locator('[data-limit=active] [name=hard]').inputValue(), '2');
  await page.locator('#project-select').selectOption(projectId(1));
  await page.waitForFunction(() => document.querySelector('#config-select')?.value === configId(2));
  assert.equal(await page.locator('[data-limit=active] [name=hard]').inputValue(), '10');
  assert.doesNotMatch(await page.locator('#config-scope').textContent(), /other/);
}));

test('folder browsing starts at home, navigates, creates and chooses a new folder', async () => fixture(async (page,data)=> {
  await page.locator('[data-open=project-dialog]:visible').click();
  await page.locator('#browse-project').click();
  await page.waitForFunction(()=>document.querySelector('#folder-path').textContent==='/home/example');
  assert.match(await page.locator('#folder-list').textContent(),/note.txt.*File/);
  await page.locator('[data-folder="/home/example/work"]').click();
  await page.waitForFunction(()=>document.querySelector('#folder-path').textContent==='/home/example/work');
  await (await visibleControl(page,'#folder-form [name=name]')).fill('../unsafe');
  await page.locator('#folder-form [type=submit]').click();
  await page.waitForFunction(()=>document.querySelector('#folder-error').textContent.includes('not a path'));
  await (await visibleControl(page,'#folder-form [name=name]')).fill('new project');
  await page.locator('#folder-form [type=submit]').click();
  await page.waitForFunction(()=>document.querySelector('#folder-path').textContent.endsWith('/new project'));
  await page.locator('#folder-use').click();
  assert.equal(await page.locator('#project-form [name=path]').inputValue(),'/home/example/work/new project');
  await page.locator('#project-form button.primary').click();
  await page.waitForFunction(()=>!document.querySelector('#project-dialog').open);
  assert.equal(data.projects.at(-1).path,'/home/example/work/new project');
}));

test('late folder creation does not clear new names or navigate away from a newer location', async () => fixture(async (page, data) => {
  await page.locator('[data-open=project-dialog]:visible').click(); await page.locator('#browse-project').click();
  await page.waitForFunction(() => document.querySelector('#folder-path').textContent === '/home/example');
  const pending = await holdRequest(page, '**/folders');
  await (await visibleControl(page,'#folder-form [name=name]')).fill('Created');
  await page.locator('#folder-form button[type=submit]').click(); await pending.started;
  await page.locator('[data-folder="/home/example/work"]').click();
  await page.waitForFunction(() => document.querySelector('#folder-path').textContent === '/home/example/work');
  await page.locator('#folder-use:enabled').waitFor();
  assert.ok(await page.locator('#folder-form button[type=submit]').isDisabled(), 'a prior creation is still pending');
  await (await visibleControl(page,'#folder-form [name=name]')).fill('New folder draft');
  pending.release(); await pending.remove();
  await page.waitForFunction(() => !document.querySelector('#folder-form button[type=submit]').disabled);
  assert.ok(data.folders['/home/example/Created']);
  assert.equal(await page.locator('#folder-path').textContent(), '/home/example/work');
  assert.equal(await page.locator('#folder-form [name=name]').inputValue(), 'New folder draft');
}));

test('project switching invalidates ownership dialogs and prevents stale owner form submissions', async () => fixture(async (page, data) => {
  data.agents=[{id:2,project:projectId(1),name:'Target',state:'idle'}]; data.threads=[conversation([])];
  await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  await openThreadDetails(page); await page.locator('#change-thread-owner').click(); await (await visibleControl(page,'#thread-owner-form [name=owner]')).fill('2');
  await page.locator('#project-select').selectOption(projectId(2));
  await page.waitForFunction(()=>document.querySelector('#project-path').textContent==='/projects/other');
  assert.equal(await page.locator('#thread-owner-dialog').isVisible(),false);
  await page.evaluate(()=>document.querySelector('#thread-owner-form').dispatchEvent(new SubmitEvent('submit',{bubbles:true,cancelable:true})));
  assert.equal(data.requests.filter(r=>r.url.endsWith('/owner')).length,0);
  assert.equal(await page.locator('#thread-main .empty strong').textContent(),'Select a thread');
}));

test('switching projects invalidates open add and removal dialogs before a stale form can submit', async () => fixture(async (page, data) => {
  data.agents=[{id:2,project:projectId(1),name:'Additional',state:'idle'}]; data.threads=[conversation([])];
  await reloadPage(page); await page.locator('[data-page=threads]').click(); await page.locator('[data-thread="1"]').click();
  for(const [control,dialog,form] of [['#add-thread-members','#members-dialog','#members-form'],['#remove-thread-members','#remove-members-dialog','#remove-members-form']]) {
    await openThreadDetails(page);
    await page.locator(control).click();
    await (await visibleControl(page,`${form} [name=member]`)).check();
    const before=data.requests.filter(r=>/\/members(?:\/remove)?$/.test(r.url)).length;
    await page.locator('#project-select').selectOption(projectId(2));
    await page.waitForFunction(()=>document.querySelector('#project-path').textContent==='/projects/other');
    assert.equal(await page.locator(dialog).isVisible(),false);
    await page.evaluate(form=>document.querySelector(form).dispatchEvent(new SubmitEvent('submit',{bubbles:true,cancelable:true})),form);
    assert.equal(data.requests.filter(r=>/\/members(?:\/remove)?$/.test(r.url)).length,before);
    await page.locator('#project-select').selectOption(projectId(1));
    await page.locator('[data-thread="1"]').click();
  }
}));

test('shared project transitions preserve same-project selection but discard old-project deferred content',async()=>fixture(async(page,data)=>{
  await manualPolling(page);await reloadPage(page);const selected=await selectText(page,'#project-path');
  await page.evaluate(()=>{setSelectedProject(state.selectedProject);renderProject();});
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected,'refreshing the same project keeps selected text');
  await page.evaluate(()=>{state.project={...state.project,path:'/projects/renamed-example'};renderProject();});
  assert.equal(await page.evaluate(()=>deferredContent.has(document.querySelector('#project-path'))),true);
  await page.evaluate(project=>{setSelectedProject(project);state.project=state.projects.find(item=>item.id===project);renderProject();},projectId(2));
  assert.equal(await page.evaluate(()=>getSelection().isCollapsed),true,'a real project change clears selection through the shared transition helper');
  assert.equal(await page.locator('#project-path').textContent(),'/projects/other');
  assert.equal(await page.evaluate(()=>deferredContent.has(document.querySelector('#project-path'))),false);
  await page.evaluate(()=>new Promise(requestAnimationFrame));
  assert.equal(await page.locator('#project-path').textContent(),'/projects/other','queued old-project values cannot return after the transition');
  assert.equal(data.requests.length,0);
}));

test('confirmation preference applies immediately across projects, persists independently of Default and leaves other warnings enabled', async () => fixture(async (page,data) => {
  data.projects[0].config=configId(1);
  data.agents=[{id:1,project:projectId(1),name:'First',state:'working'},{id:2,project:projectId(2),name:'Second',state:'paused',pause_reason:'user'}];
  data.locks=[{id:1,project:projectId(1),name:'separate lock',holder:1}];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=application]').click();
  const checkbox=page.locator('#confirm-agent-actions');
  assert.equal(await checkbox.isChecked(),true); assert.equal(await checkbox.isEnabled(),true);
  assert.equal(await checkbox.evaluate(el=>el.closest('form')),null);
  assert.equal(await page.locator('[form=settings-form]').isDisabled(),true);
  const before=JSON.stringify(data.configs);
  await checkbox.uncheck(); assert.match(await page.locator('#preferences-status').textContent(),/Saved in this browser/);
  assert.equal(await page.locator('[form=settings-form]').isDisabled(),true); assert.equal(data.requests.length,0); assert.equal(JSON.stringify(data.configs),before);
  await page.locator('[data-page=overview]').click();
  let prompts=0;
  page.on('dialog',dialog=>{prompts++;dialog.dismiss();});
  await page.locator('[data-action=free-lock]').click(); assert.equal(prompts,1,'unrelated lock confirmation stays enabled');
  await page.locator('[data-action=pause]').click(); await page.waitForFunction(()=>agentTransitions.size===0&&refreshPending===0); assert.equal(prompts,1);
  await page.locator('#project-select').selectOption(projectId(2)); await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
  await page.locator('[data-action=resume]').click(); await page.waitForFunction(()=>agentTransitions.size===0&&refreshPending===0); assert.equal(prompts,1);
  await reloadPage(page); assert.equal(await checkbox.isChecked(),false);
  await page.locator('[data-page=application]').click(); await checkbox.check();
  await reloadPage(page); assert.equal(await checkbox.isChecked(),true); assert.equal(JSON.stringify(data.configs),before);
}));

test('installation resources update and page independently of the project directory', async () => fixture(async (page,data) => {
  data.projects=[];
  data.usage=[{provider:'claude',win:'five_hour',used_pct:37}];
  data['global-locks']=[{id:1,name:'Build device',about:'Shared device',project_count:0,max_ttl:90},
    ...Array.from({length:5},(_,i)=>({id:i+2,name:`Device ${i+2}`,about:'Lab',max_ttl:90})),
    {id:7,name:'Test device',about:'Shared device',max_ttl:120,disabled:true}];
  await page.setViewportSize({width:320,height:568});
  await manualPolling(page);
  await page.goto(new URL('/',page.url()).href);
  const usage=page.locator('#page-dashboard [data-usage=claude]').first(), locks=page.locator('#dashboard-lock-list');
  await locks.getByText('Test device',{exact:true}).waitFor();
  assert.match(await locks.innerText(),/Disabled/);
  assert.equal(await page.locator('#dashboard-lock-count').innerText(),'5 of 7');
  assert.equal(await locks.locator('.global-lock-row').count(),5);
  const directoryTop = () => page.locator('.dashboard-directory').evaluate(node=>node.offsetTop);
  const top = await directoryTop();
  assert.ok(top<page.viewportSize().height/2,`project search starts in the upper half of a small phone (y=${top})`);
  await usage.click();
  assert.match(await page.locator('#usage-details').innerText(),/5-hour: 37%/);
  await page.keyboard.press('Escape');
  await page.locator('[data-more=installationLocks]').click();
  await locks.getByText('Build device',{exact:true}).waitFor();
  assert.equal(await locks.locator('.global-lock-row').count(),7);
  assert.equal(await page.locator('#dashboard-lock-count').innerText(),'7');
  assert.equal(await page.locator('[data-more=installationLocks]').isHidden(),true);
  assert.match(await locks.innerText(),/0 projects/);
  assert.equal(await locks.locator('button').count(),0);
  const failedUsage = '**/dashboard/usage*';
  await page.route(failedUsage,route=>route.fulfill({status:503,json:{error:'Usage unavailable'}}));
  data.usage[0].used_pct=41;
  data.usage[0].resets_at=Math.floor(Date.now()/1000)+3600;
  data['global-locks'].splice(1);
  await page.evaluate(()=>refresh());
  assert.match(await usage.innerText(),/37%/);
  assert.match(await page.locator('#connection-banner').innerText(),/account usage/);
  assert.equal(await locks.locator('.global-lock-row').count(),1);
  await page.unroute(failedUsage);
  await page.evaluate(()=>refresh());
  assert.match(await usage.innerText(),/41%/);
  assert.match(await usage.innerText(),/resets/);
  assert.equal(await directoryTop(),top,'usage updates and lock paging preserve the directory position');
  if (process.env.ACOM_UI_SCREENSHOT_DIR) {
    await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'dashboard-reset-320.png'),fullPage:true});
  }
  assert.equal(await page.locator('#connection-banner').isVisible(),false);
  assert.equal(await page.locator('#dashboard-rows tr').count(),0);
}));

test('startup hold can be released before any project has been added', async () => fixture(async (page,data) => {
  data.holdExceptions=[]; data.projects=[]; await page.goto(new URL('/',page.url()).href); await page.waitForFunction(()=>document.querySelector('#live-text').textContent==='live');
  const all=page.getByRole('button',{name:'Allow starts in all projects'});
  assert.equal(await page.getByRole('button',{name:'Allow starts in this project'}).isVisible(),false);
  assert.equal(await all.isEnabled(),true);
  if(process.env.ACOM_UI_SCREENSHOT_DIR){
    fs.mkdirSync(process.env.ACOM_UI_SCREENSHOT_DIR,{recursive:true});
    for(const width of [1440,390]){await page.setViewportSize({width,height:840});await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`startup-hold-empty-${width}.png`)});}
  }
  await all.click();await all.waitFor({state:'hidden'});
  assert.deepEqual(data.requests.map(r=>[r.url,r.body]),[['/release-hold',{}]]);
}));

test('switching projects away and back while Overview is hidden restores all three lists',async()=>fixture(async(page,data)=>{
  data.agents=designAgents();
  data.locks=[{id:1,project:projectId(1),name:'Shared build',holder:null}];
  data.activity=[{id:1,project:projectId(1),at:1720000001,actor:'user',what:'set up build'}];
  await manualPolling(page);await reloadPage(page);
  await page.locator('[data-page=application]').click();
  for (const id of [2,1]) {
    await page.locator('#project-select').selectOption(projectId(id));
    await page.waitForFunction(id=>state.project.id===id && !refreshPending,projectId(id));
  }
  await page.locator('[data-page=overview]').click();
  await page.waitForFunction(()=>!refreshPending);
  assert.equal(await page.locator('#agents [data-agent]').count(),4);
  assert.match(await page.locator('#locks').textContent(),/Shared build/);
  assert.match(await page.locator('#activity').textContent(),/set up build/);
}));

test('Jump to shows only installation views outside a project',async()=>fixture(async(page,data)=>{
  data.projects=[];await manualPolling(page);await page.goto(new URL('/',page.url()).href);
  await page.locator('#jump-open').click();
  const dialog=page.locator('#jump-dialog');
  assert.deepEqual(await dialog.locator('[role=option] > span:first-child').allTextContents(),['All projects','User guide','Application settings','Issues','Storage & archives']);
  await dialog.getByRole('option',{name:/Application settings/}).click();
  await page.locator('#page-application').waitFor();
  assert.equal(await dialog.isVisible(),false);
}));

test('installation directory gives an actionable project scan across themes and widths', async () => fixture(async (page,data) => {
  data.agents=[
    {id:1,project:projectId(1),state:'working',name:'Builder',harness:'codex'},
    {id:2,project:projectId(1),state:'crashed',name:'Reviewer',harness:'codex'},
    {id:3,project:projectId(2),state:'paused',name:'Writer',harness:'claude'}
  ];
  data.threads=[{id:1,project:projectId(2),title:'Review',members:[0],messages:[{id:1,sender:3,at:1720000000,text:'Please review'}]}];
  await page.goto(new URL('/',page.url()).href);
  await page.locator('#dashboard-rows tr').last().waitFor();
  assert.equal(await page.locator('[data-total=total_projects]').innerText(),'2');
  assert.equal(await page.locator('.dashboard-summary strong').count(),2,'the summary adds active and review counts without repeating column totals');
  assert.equal(await page.locator('[data-dashboard-summary=active]').innerText(),'1');
  assert.equal(await page.locator('[data-dashboard-summary=attention]').innerText(),'2');
  assert.equal(await page.locator('[data-total=total_unread]').innerText(),'1');
  const projectRows=page.locator('#dashboard-rows tr');
  assert.equal(await projectRows.first().locator('.dashboard-next-action').getAttribute('href'),`/?project=${projectId(1)}#agents-crashed`);
  assert.equal(await projectRows.last().locator('.dashboard-next-action').getAttribute('href'),`/?project=${projectId(2)}#threads-unread`);
  assert.match(await projectRows.last().locator('.dashboard-signal').innerText(),/1 unread/);
  await page.locator('#dashboard-issues').click();
  await page.locator('#page-issues.active').waitFor();
  await page.locator('#all-projects-link').click();
  for(const theme of ['light','dark'])for(const width of [1440,390,320]) {
    await page.setViewportSize({width,height:800});await page.emulateMedia({colorScheme:theme});await page.evaluate(theme=>{document.documentElement.dataset.theme=theme;},theme);await page.waitForTimeout(180);
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1),true,`${theme} ${width}px directory fits`);
    assert.equal(await projectRows.first().locator('.dashboard-next-action').isVisible(),true);
    if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`directory-populated-${theme}-${width}.png`),fullPage:true});
  }
  const nextAction=projectRows.first().locator('.dashboard-next-action');
  await nextAction.focus();
  data.agents[1].state='done';await page.evaluate(()=>refresh());
  assert.equal(await nextAction.getAttribute('href'),`/?project=${projectId(1)}`);
  assert.equal(await nextAction.evaluate(node=>node===document.activeElement),true,'polling keeps the focused project action');
  assert.equal(await page.locator('[data-dashboard-summary=attention]').innerText(),'1');
  data.agents=[];data.threads=[];data.projects=[];
  await page.evaluate(()=>refresh());
  await page.getByText('No projects yet.',{exact:true}).waitFor();
  for(const theme of ['light','dark'])for(const width of [1440,390]) {
    await page.setViewportSize({width,height:800});await page.emulateMedia({colorScheme:theme});await page.evaluate(theme=>{document.documentElement.dataset.theme=theme;},theme);await page.waitForTimeout(180);
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1),true,`${theme} ${width}px empty directory fits`);
    if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`directory-empty-${theme}-${width}.png`),fullPage:true});
  }
}));

test('workspace rail keeps primary routes visible and project administration folded', async()=>fixture(async(page)=>{
  await manualPolling(page);await page.setViewportSize({width:1440,height:900});await reloadPage(page);
  const rail=page.locator('#workspace-sidebar');
  assert.equal(await rail.isVisible(),true);
  assert.ok(await rail.evaluate(node=>getComputedStyle(node).backgroundColor!==getComputedStyle(document.body).backgroundColor),'the project rail has a distinct surface');
  for(const route of ['overview','threads','usage'])assert.equal(await rail.locator(`[data-page=${route}]`).isVisible(),true);
  assert.equal(await page.locator('#project-management').evaluate(node=>node.open),false);
  assert.equal(await page.locator('#project-bulk').evaluate(node=>node.open),false);
  await page.locator('#project-management > summary').click();
  assert.equal(await page.locator('#remove-project').isVisible(),true);
  await page.locator('#project-bulk > summary').click();
  assert.equal(await page.locator('#pause-project').isVisible(),true);
  await page.locator('#system-menu > summary').click();
  assert.equal(await page.locator('#pause-all').isVisible(),true);
}));

for (const [width, height] of [[1280,840], [375,780], [320,680]]) {
  test(`a long folder listing keeps the folder choice visible at ${width}px`, async () => fixture(async (page,data) => {
    data.folders['/home/example'].entries = Array.from({length:60}, (_, i) => ({
      name:'folder-' + i, path:'/home/example/folder-' + i, directory:true,
    }));
    await page.setViewportSize({width,height}); await manualPolling(page); await reloadPage(page);
    await openSidebar(page); await page.locator('[data-open=project-dialog]:visible').click();
    await page.locator('#browse-project').click();
    await page.locator('#folder-more').waitFor();
    const layout = await page.locator('#folder-dialog').evaluate(dialog => {
      const list = dialog.querySelector('#folder-list');
      return {
        action:dialog.querySelector('#folder-use').getBoundingClientRect().bottom,
        bottom:dialog.getBoundingClientRect().bottom,
        scrollable:list.scrollHeight > list.clientHeight && list.clientHeight >= 120,
        fits:dialog.scrollWidth <= dialog.clientWidth,
      };
    });
    assert.ok(layout.action <= layout.bottom - 4, JSON.stringify(layout));
    assert.ok(layout.scrollable && layout.fits);
  }));
}

test('folder actions wait for the listing, recover from failed navigation and ignore stale responses',async()=>fixture(async(page,data)=>{
  await manualPolling(page);await page.setViewportSize({width:375,height:667});await reloadPage(page);
  await openSidebar(page);await page.locator('[data-open=project-dialog]:visible').click();
  const create=page.locator('#folder-form button[type=submit]'),use=page.locator('#folder-use'),list=page.locator('#folder-list');
  const load=await holdRequest(page,url=>url.pathname==='/folders' && url.searchParams.get('path')==='/home/example/work','GET');
  try {
    await page.locator('#project-form [name=path]').fill('/home/example/work');
    await page.locator('#browse-project').click();await load.started;
    assert.equal(await create.isDisabled(),true);
    assert.equal(await use.isDisabled(),true);
    assert.equal(await list.getAttribute('aria-busy'),'true');
    assert.match(await list.textContent(),/Loading folder/);
    await page.locator('#folder-form [name=name]').fill('Draft');
    await page.locator('#folder-form').evaluate(form=>form.requestSubmit());
    assert.equal(data.requests.filter(r=>r.url==='/folders').length,0);
    if (process.env.ACOM_UI_SCREENSHOT_DIR) await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'folder-loading.png')});
    await page.locator('#folder-home').click();
    await page.locator('[data-folder="/home/example/work"]').waitFor();
  } finally {load.release();await load.remove();}
  assert.ok(await create.isEnabled() && await use.isEnabled());
  assert.equal(await page.locator('#folder-path').textContent(),'/home/example');
  await page.locator('#folder-up').click();await page.locator('#folder-error').filter({hasText:'Cannot open folder'}).waitFor();
  assert.ok(await create.isDisabled() && await use.isDisabled());
  assert.equal(await list.getAttribute('aria-busy'),'false');
  assert.doesNotMatch(await list.textContent(),/Loading folder/);
  await page.locator('#folder-home').click();
  await page.locator('[data-folder="/home/example/work"]').waitFor();
  assert.equal(await page.locator('#folder-form [name=name]').inputValue(),'Draft');
  assert.equal(await create.isEnabled(),true);
}));
