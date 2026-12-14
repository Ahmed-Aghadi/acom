const {test,assert,fixture,projectId,manualPolling,reloadPage,path,selectText} = require('./helpers.cjs');

const first = projectId(1), second = projectId(2), batch = projectId(21), version = projectId(51), token = projectId(61);
const mb = 1024**2;
const logs = {kind:'logs',project:first,project_name:'Orchard',agent:7,name:'Index worker',files:2,
  modified_at:1715000000,bytes:54*mb,estimated_bytes:0};
const trash = {kind:'trash',project:first,category:'native',batch,bytes:112*mb,estimated_bytes:112*mb,
  files:4,modified_at:1711000000,blocked:null};
const compact = {kind:'compact',project:first,database:'core',database_bytes:80*mb,bytes:12*mb,estimated_bytes:12*mb};
const projects = ['Orchard','Build utilities','Notes'].map((name,index)=>({
  kind:'project',project:projectId(index+1),project_name:name,files:400,
  core_bytes:(80-30*index)*mb,native_bytes:(212-102*index)*mb,logs_bytes:(54-19*index)*mb,
  metrics_bytes:4*mb,other_bytes:mb,bytes:(351-151*index)*mb
}));
const rows = {
  projects, cleanup:[trash,logs,compact],
  agents:[{...logs,kind:'agent',bytes:120*mb,activity_bytes:53*mb,stderr_bytes:mb,logs_bytes:54*mb,native_bytes:66*mb}],
  core:[{kind:'table',name:'messages',project:first,database:'core',bytes:38*mb,table_bytes:32*mb,index_bytes:6*mb},
    {kind:'free',name:'freelist',project:first,database:'core',bytes:12*mb,table_bytes:0,index_bytes:0}]
};
function data(params,source=rows) {
  const {view,project=null,category=null,older_than_days=null} = params;
  const limit = Number(params.limit), offset = Number(params.offset||0);
  const all = source[view].filter(row=>(!project || row.project===project) && (!category || row.kind===category) && (!older_than_days || row.modified_at));
  const items = all.slice(offset,offset+limit), more = offset+limit < all.length;
  return {view,project,category,older_than_days:older_than_days?Number(older_than_days):null,
    as_of:1720000000,scanned:34,skipped:0,limited:false,complete:true,version,total:all.length,
    limit,offset,items,has_more:more,next_offset:more?offset+limit:null};
}
async function prepare(page,source=rows) {
  await manualPolling(page); await reloadPage(page);
  const calls = [], writes = [];
  await page.route('**/storage/details*',route=>{
    const params = Object.fromEntries(new URL(route.request().url()).searchParams);
    calls.push(params);
    return route.fulfill({json:data(params,source)});
  });
  await page.route('**/storage/manage',route=>{
    const body = route.request().postDataJSON();
    writes.push(body);
    const row = source.cleanup.find(row=>row.kind===body.action);
    const result = {...row,action:body.action,preview:!body.confirm};
    if (!body.confirm) {
      Object.assign(result,{preview_token:token,expires_in:300});
      if(body.action==='trash')result.largest_files=[7,15,8,1].map((id,i)=>({name:id+'.db',bytes:[64,32,12,4][i]*mb}));
      if(body.action==='compact')result.minimum_temporary_bytes=3*row.database_bytes+64*mb;
    }
    else Object.assign(result,{applied:true,batch});
    return route.fulfill({json:result});
  });
  await page.locator('[data-page=storage]').click();
  return {calls,writes};
}
const view = (page,name) => page.locator(`[data-space-view=${name}]`).click();
const scan = async page => {
  await page.locator('#space-scan').click();
  await page.locator('#space-report:not([hidden])').waitFor();
  await page.waitForFunction(()=>!document.querySelector('#space-scan').matches('[aria-disabled=true]'));
};
const review = async (page,i) => {
  await page.locator('[data-space-link=review]').nth(i).click();
  await page.locator('#space-review-status').filter({hasText:'Review expires'}).waitFor();
};
async function capture(page,selector,name) {
  const size=page.viewportSize();
  for(const [width,theme] of [[1376,'light'],[1280,'dark'],[390,'light'],[390,'dark'],[320,'light']]) {
    await page.setViewportSize({width,height:1250});
    await page.evaluate(theme=>document.documentElement.dataset.theme=theme,theme);
    const panel = page.locator(selector);
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
    assert.equal(await panel.evaluate(n=>n.scrollWidth<=n.clientWidth+1),true,`${selector} at ${width}`);
    const out=process.env.ACOM_UI_SCREENSHOT_DIR;
    if(out)await panel.screenshot({path:path.join(out,`storage-${name}-${theme}-${width}.png`)});
  }
  await page.setViewportSize(size);
}

test('storage explorer scans only on request, drills down, preserves selected text and fits narrow layouts',async()=>fixture(async(page,model)=>{
  model.projects[0].name = 'Orchard';
  const {calls,writes} = await prepare(page);
  await page.evaluate(()=>refresh());
  assert.deepEqual(calls,[]);
  assert.match(await page.locator('#space-description').innerText(), /scanning changes nothing/i);
  await capture(page,'#space-panel','initial');
  await scan(page);
  assert.deepEqual(calls,[{view:'projects',limit:'10'}]);
  assert.match(await page.locator('#space-description').innerText(), /Cleanup/);
  await capture(page,'#space-panel','projects');
  const text = await selectText(page,'.space-id strong');
  await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>String(getSelection())),text);
  await page.locator('[data-space-link=agents]').first().click();
  await page.locator('.space-id strong').filter({hasText:'Index worker'}).waitFor();
  assert.equal(calls.at(-1).project,first);
  assert.match(await page.locator('#space-report').innerText(),/53 MiB/);
  await view(page,'core');await scan(page);
  assert.match(await page.locator('#space-report').innerText(),/Indexes 6 MiB/);
  await capture(page,'#space-panel','tables');
  await page.locator('[data-space-link=compact]').click();
  await page.locator('.space-id strong').filter({hasText:'Unused database pages'}).waitFor();
  assert.equal(calls.at(-1).category,'compact');
  await page.locator('#space-category').selectOption('');
  await scan(page);
  assert.match(await page.locator('#space-report li').nth(0).innerText(),/Permanently deletes/);
  assert.match(await page.locator('#space-report li').nth(2).innerText(),/Keeps every record/);
  await capture(page,'#space-panel','cleanup');
  await page.locator('#space-age').selectOption('30');
  assert.equal(await page.locator('#space-report').isHidden(),true);
  await scan(page);
  assert.equal(calls.at(-1).older_than_days,'30');
  assert.equal(await page.locator('#space-report li').count(),2);
  await page.locator('#space-scope').selectOption(second);
  await scan(page);await capture(page,'#space-panel','empty');
  assert.match(await page.locator('#space-report').innerText(),/No matching items/);
  assert.deepEqual(writes,[]);
}));

test('Storage details keep keyboard focus and announce results with named row actions', async () => fixture(async page => {
  const source = {...rows,projects:Array.from({length:11},(_,i)=>({
    ...projects[0],project:projectId(i+1),project_name:i ? 'Project '+(i+1) : 'Orchard'
  }))};
  const {calls,writes} = await prepare(page,source);
  const panel = page.getByRole('region',{name:'Storage details'});
  const status = panel.getByRole('status');
  const focused = locator => locator.evaluate(node=>document.activeElement===node);
  const scanButton = panel.locator('#space-scan');
  await panel.getByRole('button',{name:'Projects',exact:true}).focus();
  for(let i=0;i<4;i++) await page.keyboard.press('Tab');
  assert.equal(await focused(scanButton),true);

  const started = Promise.withResolvers(), release = Promise.withResolvers();
  const holdScan = async route=>{started.resolve();await release.promise;await route.fallback();};
  await page.route('**/storage/details*',holdScan);
  try {
    await page.keyboard.press('Enter');
    await started.promise;
    assert.equal(await focused(scanButton),true);
    assert.match(await status.ariaSnapshot(),/Scanning storage/);
    assert.equal(await scanButton.isDisabled(),true);
    await page.keyboard.press('Enter');
    await page.evaluate(()=>refresh());
    assert.equal(await focused(scanButton),true);
  } finally {release.resolve();await page.unroute('**/storage/details*',holdScan);}
  const results = panel.getByRole('region',{name:'Storage scan results'});
  await results.waitFor();
  assert.equal(calls.length,1);
  assert.match(await status.ariaSnapshot(),/11 results/);
  const firstPage = await results.ariaSnapshot();
  assert.match(firstPage,/- list:/);
  assert.match(firstPage,/button "Agents for Orchard/);
  assert.match(firstPage,/button "Agents for Project 2/);

  const next = panel.getByRole('button',{name:'Next',exact:true});
  await next.focus();
  await page.keyboard.press('Enter');
  await results.getByRole('button',{name:/Agents for Project 11/}).waitFor();
  assert.equal(await focused(results),true);
  assert.equal(await results.locator('ol').getAttribute('start'),'11');
  assert.match(await results.getAttribute('aria-describedby'),/space-range/);
  assert.equal(await panel.locator('#space-range').textContent(),'11–11 of 11');
  await page.keyboard.press('Tab');
  const action = results.getByRole('button',{name:/Agents for Project 11/});
  assert.equal(await focused(action),true);

  const previous = panel.getByRole('button',{name:'Previous',exact:true});
  const pageStarted = Promise.withResolvers(), releasePage = Promise.withResolvers();
  const holdPage = async route=>{pageStarted.resolve();await releasePage.promise;await route.fallback();};
  await page.route('**/storage/details*',holdPage);
  try {
    await previous.focus();
    await page.keyboard.press('Enter');
    await pageStarted.promise;
    assert.equal(await focused(previous),true);
    await scanButton.focus();
    await page.evaluate(()=>refresh());
  } finally {releasePage.resolve();await page.unroute('**/storage/details*',holdPage);}
  const cleanup = results.getByRole('button',{name:/Cleanup for Orchard/});
  await cleanup.waitFor();
  assert.equal(await focused(scanButton),true,'the response respects focus moved during paging');
  await cleanup.focus();
  await page.keyboard.press('Enter');
  const logs = results.getByRole('button',{name:/Review for Index worker/});
  await logs.waitFor();
  assert.equal(await focused(results),true);
  assert.equal(await logs.getAttribute('aria-haspopup'),'dialog');
  await logs.focus();
  await page.keyboard.press('Enter');
  const dialog = page.getByRole('dialog',{name:'Review cleanup'});
  const reviewStatus = dialog.getByRole('status');
  await reviewStatus.filter({hasText:'Review expires'}).waitFor();
  assert.equal(await dialog.getAttribute('aria-describedby'),'space-review-target');
  assert.match(await dialog.ariaSnapshot(),/Index worker #7/);
  await page.keyboard.press('Escape');
  await dialog.waitFor({state:'hidden'});
  assert.equal(await focused(logs),true);

  await page.keyboard.press('Enter');
  const apply = dialog.getByRole('button',{name:'Move logs to trash'});
  await reviewStatus.filter({hasText:'Review expires'}).waitFor();
  await apply.focus();
  await page.keyboard.press('Enter');
  await status.filter({hasText:'Logs moved to trash'}).waitFor();
  assert.equal(await focused(scanButton),true);
  assert.equal(writes.filter(body=>body.confirm).length,1);
}));

test('storage confirmation locks the reviewed target, reports loss and invalidates every earlier scan',async()=>fixture(async(page,model)=>{
  model.projects[0].name = 'Orchard';
  const {writes} = await prepare(page);
  await page.locator('#storage-calculate').click();await page.locator('#storage-report').waitFor();
  await view(page,'cleanup');await scan(page);
  const apply = page.locator('#space-apply');
  await review(page,0);
  assert.equal(await apply.isDisabled(),true);
  const dialog=page.getByRole('dialog',{name:'Review cleanup'});
  const impact=dialog.getByRole('region',{name:'Cleanup impact'});
  const acknowledgement=dialog.getByRole('checkbox',{name:/permanently deletes the entire batch/});
  assert.match(await impact.ariaSnapshot(),/only remaining copy/);
  assert.equal(await acknowledgement.getAttribute('aria-describedby'),'space-impact-summary');
  assert.equal(await apply.getAttribute('aria-describedby'),'space-review-target space-impact-summary');
  assert.match(await dialog.locator('#space-review-target').innerText(),new RegExp(batch));
  await page.locator('.space-sample summary').click();
  assert.match(await page.locator('.space-sample').innerText(),/7\.db/);
  await capture(page,'#space-review','delete');
  await page.keyboard.press('Escape');
  assert.deepEqual(writes,[{action:'trash',project:first,category:'native',batch}]);
  await review(page,1);
  assert.match(await page.locator('#space-impact').innerText(),/0 B/);
  assert.equal(await apply.isEnabled(),true);
  await apply.dblclick();
  await page.locator('#space-status').filter({hasText:'Logs moved to trash'}).waitFor();
  assert.equal(await page.locator('#storage-report').isHidden(),true);
  assert.equal(await page.locator('#space-report').isHidden(),true);
  assert.deepEqual(writes.slice(1),[{action:'logs',project:first,agent:7},
    {action:'logs',project:first,agent:7,confirm:true,preview_token:token}]);
  await scan(page);await review(page,0);
  await page.locator('#space-ack input').check();await apply.click();
  await page.locator('#space-status').filter({hasText:'permanently deleted'}).waitFor();
  assert.deepEqual(writes.at(-1),{...writes[0],confirm:true,preview_token:token});
  await scan(page);await review(page,2);
  const explanation = await page.locator('#space-impact').innerText();
  assert.match(explanation,/Free space required temporarily\s+304 MiB/);
  assert.match(explanation,/Estimated savings\s+12 MiB/);
  assert.match(explanation,/keeps every saved record/i);
  assert.equal((explanation.match(/12 MiB/g) || []).length,1);
  await capture(page,'#space-review','compact');
  await apply.click();
  await page.locator('#space-status').filter({hasText:'Database compacted'}).waitFor();
  assert.deepEqual(writes.at(-1),{action:'compact',project:first,confirm:true,preview_token:token});
}));

test('storage continuations reuse their version and stale results cannot cross project changes',async()=>fixture(async page=>{
  const source = {...rows,projects:Array.from({length:11},(_,i)=>({...projects[0],project:projectId(i+1),project_name:'Project '+(i+1)}))};
  const {calls} = await prepare(page,source);
  await scan(page);
  await page.locator('#space-next').click();
  await page.locator('.space-id strong').filter({hasText:'Project 11'}).waitFor();
  assert.deepEqual(calls.at(-1),{view:'projects',limit:'10',offset:'10',version});
  await page.locator('#space-previous').click();
  await page.locator('#space-report li').nth(9).waitFor();
  assert.equal(calls.at(-1).offset,'0');
  const wait = Promise.withResolvers(), started = Promise.withResolvers();
  await page.route('**/storage/details*',async route=>{started.resolve();await wait.promise;await route.fallback();});
  try {
    await view(page,'cleanup');await page.locator('#space-scan').click();await started.promise;
    assert.equal(await page.locator('#retention-check').isDisabled(),true);
    assert.equal(await page.locator('#storage-calculate').isDisabled(),true);
    for(const id of [second,first]){
      await page.locator('#project-select').selectOption(id);
      await page.waitForFunction(id=>state.selectedProject===id && refreshPending===0,id);
    }
  } finally {wait.resolve();}
  await page.waitForFunction(()=>!document.querySelector('#space-scan').matches('[aria-disabled=true]'));
  assert.equal(await page.locator('#space-report').isHidden(),true);
}));

test('compaction requires a current estimate and a temporary space requirement',async()=>fixture(async page=>{
  const {writes} = await prepare(page);
  await view(page,'cleanup');await scan(page);
  const preview = {action:'compact',...compact,preview:true,preview_token:token,expires_in:300};
  for(const extra of [{},{minimum_temporary_bytes:0},{minimum_temporary_bytes:304*mb,estimated_bytes:6*mb}]) {
    await page.route('**/storage/manage',route=>route.fulfill({json:{...preview,...extra}}),{times:1});
    await page.locator('[data-space-link=review]').nth(2).click();
    await page.waitForFunction(()=>!document.querySelector('#space-scan').matches('[aria-disabled=true]'));
    assert.equal(await page.locator('#space-apply').isDisabled(),true);
    assert.equal(await page.locator('#space-impact').isHidden(),true);
    await page.locator('#space-cancel').click();
  }
  assert.deepEqual(writes,[]);
}));

test('a changed or malformed preview never enables confirmation and an uncertain write clears the old result',async()=>fixture(async page=>{
  const {writes} = await prepare(page);
  await view(page,'cleanup');await scan(page);
  const preview = {action:'logs',...logs,preview:true,preview_token:token,expires_in:300};
  for(const response of [{...preview,agent:33},{...preview,files:3},{...preview,preview_token:null}]) {
    await page.route('**/storage/manage',route=>route.fulfill({json:response}),{times:1});
    await page.locator('[data-space-link=review]').nth(1).click();
    await page.locator('#space-review-status.inline-error').waitFor();
    assert.equal(await page.locator('#space-apply').isDisabled(),true);
    await page.locator('#space-cancel').click();
  }
  assert.deepEqual(writes,[]);
  await review(page,1);
  await page.route('**/storage/manage',route=>route.abort(),{times:1});
  await page.locator('#space-apply').click();
  await page.locator('#space-status').filter({hasText:'may have completed'}).waitFor();
  assert.equal(await page.locator('#space-report').isHidden(),true);
}));

const large = {...compact,project_name:'Orchard',database_bytes:5*1024*mb,bytes:1024*mb,estimated_bytes:1024*mb};
const pathQueue = '/storage/compactions', jobId = projectId(72);
const queueRows = Array.from({length:11},(_,i)=>({
  ...compact,project:projectId(i+1),project_name:'Project '+(i+1),
  ...(i===0 ? large : i===1 ? {blocked:'Pause active agents first'} : i===10 ? {database_bytes:600*mb} : {})
}));
function queuePreview(rows) {
  const items = rows.map(({project,project_name,database_bytes,estimated_bytes})=>({
    project,project_name,database_bytes,estimated_bytes,minimum_temporary_bytes:3*database_bytes+64*mb,
    warning:database_bytes>512*mb?'This may take a long time. Each record must fit in 64 MiB.':null
  }));
  return {items,estimated_bytes:items.reduce((n,item)=>n+item.estimated_bytes,0),
    minimum_temporary_bytes:Math.max(...items.map(item=>item.minimum_temporary_bytes)),preview:true,preview_token:token,expires_in:300};
}
function running(rows) {
  return {id:jobId,state:'running',items:queuePreview(rows).items.map((item,i)=>({...item,
    state:i?'queued':'running',phase:i?null:'checking',error:null,reclaimed_physical_bytes:null}))};
}
async function queueFixture(page,cleanup=queueRows) {
  const api = {reads:[],posts:[],job:null};
  await page.route('**/storage/compactions**',route=>{
    const request=route.request(), path=new URL(request.url()).pathname;
    if(request.method()==='GET') {
      api.reads.push(path);
      return route.fulfill({json:{job:api.job}});
    }
    const body=request.postDataJSON();
    api.posts.push({path,body});
    if(path===pathQueue+'/'+jobId+'/cancel') {
      api.job.state='cancelling';
      return route.fulfill({json:{job:api.job}});
    }
    const selected=body.projects.map(id=>cleanup.find(row=>row.project===id));
    if(!body.confirm)return route.fulfill({json:queuePreview(selected)});
    api.job=running(selected);
    return route.fulfill({json:{preview:false,job:api.job}});
  });
  Object.assign(api,await prepare(page,{...rows,cleanup}));
  await view(page,'cleanup');
  await page.locator('#space-scope').selectOption('');
  await page.locator('#space-category').selectOption('compact');
  await scan(page);
  return api;
}

test('database selection spans scan pages, excludes blocked rows and confirms the reviewed order once',async()=>fixture(async page=>{
  const api=await queueFixture(page);
  const checkboxes=page.locator('#space-report input[type=checkbox]');
  assert.equal(await checkboxes.count(),9);
  assert.match(await page.locator('#space-report li').nth(1).innerText(),/Pause active agents/);
  assert.equal(await page.locator('#space-report li').nth(1).getByRole('button').count(),0);
  const selected=page.getByRole('button',{name:'Review selected'});
  assert.equal(await selected.isDisabled(),true);
  await page.getByRole('button',{name:'Select page'}).click();
  assert.equal(await page.locator('#space-report input:checked').count(),9);
  await page.locator('#space-next').click();
  await page.locator('#space-range').filter({hasText:'11–11'}).waitFor();
  await checkboxes.first().check();
  assert.match(await page.locator('#space-selection').innerText(),/10 selected/);
  await page.locator('#space-previous').click();
  await page.locator('#space-range').filter({hasText:'1–10'}).waitFor();
  assert.equal(await page.locator('#space-report input:checked').count(),9);
  await page.getByRole('button',{name:'Clear selection'}).click();
  assert.equal(await selected.isDisabled(),true);
  await page.getByRole('checkbox',{name:/Orchard/}).check();
  await capture(page,'#space-panel','selection');
  await page.locator('#space-next').click();
  await page.locator('#space-range').filter({hasText:'11–11'}).waitFor();
  assert.equal(await checkboxes.first().isChecked(),false);
  await checkboxes.first().check();
  await page.evaluate(()=>refresh());
  await selected.click();
  await page.locator('#space-review-status').filter({hasText:'Review expires'}).waitFor();
  const projects=[first,projectId(11)];
  assert.deepEqual(api.posts,[{path:pathQueue,body:{projects}}]);
  const impact=await page.locator('#space-impact').innerText();
  for (const text of [/Orchard/,/Project 11/,/1\.01 GiB/,/15\.07 GiB/,/12 MiB/,/1\.83 GiB/,/64 MiB/,/over 2 GiB/,/may take a long time/i,/one at a time/i,/skip/i]) assert.match(impact,text);
  await capture(page,'#space-review','queue');
  await page.locator('#space-apply').dblclick();
  await page.locator('#space-job').filter({hasText:/Checking/}).waitFor();
  assert.deepEqual(api.posts.slice(1),[{path:pathQueue,body:{projects,confirm:true,preview_token:token}}]);
  assert.deepEqual(api.writes,[]);
  assert.equal(await page.locator('#space-report').isHidden(),true);
  await page.locator('#space-job summary').click();
  await capture(page,'#space-job','running');
}));

test('queue review rejects stale costs, reordered projects and dismissed or changed selections',async()=>fixture(async page=>{
  const rows=[large,queueRows[2]];
  const api=await queueFixture(page,rows);
  const selected=page.locator('#space-selected'), apply=page.locator('#space-apply');
  await page.locator('#space-select').click();
  const plan=queuePreview(rows);
  for (const extra of [{preview_token:null},{items:plan.items.toReversed()},{estimated_bytes:1},{minimum_temporary_bytes:0},
      {items:[plan.items[0],{...plan.items[1],database_bytes:compact.database_bytes+mb}]}]) {
    await page.route('**/storage/compactions',route=>route.fulfill({json:{...plan,...extra}}),{times:1});
    await selected.click();
    await page.locator('#space-review-status.inline-error').waitFor();
    assert.equal(await apply.isDisabled(),true);
    assert.equal(await page.locator('#space-impact').isHidden(),true);
    await page.locator('#space-cancel').click();
  }
  const pending=page.waitForRequest('**/storage/compactions'), release=Promise.withResolvers();
  await page.route('**/storage/compactions',async route=>{
    await release.promise;await route.fulfill({json:plan});
  },{times:1});
  try {
    await selected.click();await pending;
    await page.keyboard.press('Escape');
  } finally {release.resolve();}
  await page.waitForFunction(()=>!document.querySelector('#space-scan').hasAttribute('aria-disabled'));
  assert.equal(await apply.isDisabled(),true);
  await page.locator('#space-scope').selectOption(first);
  await scan(page);
  assert.equal(await selected.isDisabled(),true);
  await page.locator('#space-select').click();
  await scan(page);
  assert.equal(await selected.isDisabled(),true,'a fresh scan starts a new selection');
  assert.deepEqual(api.posts,[]);
  assert.deepEqual(api.writes,[]);
}));

test('large row reviews start background work, track it across projects and reload, and stop polling on completion',async()=>fixture(async page=>{
  const api=await queueFixture(page,[large]);
  assert.deepEqual(api.reads,[pathQueue,pathQueue],'startup and Storage visit');
  await page.evaluate(async()=>{await refresh();await refresh();});
  assert.equal(api.reads.length,2,'ordinary refreshes do not poll for jobs');
  await review(page,0);
  assert.match(await page.locator('#space-impact').innerText(),/5 GiB database/);
  await page.locator('#space-apply').click();
  await page.locator('#space-job').filter({hasText:/Checking/}).waitFor();
  assert.deepEqual(api.posts,[{path:pathQueue,body:{projects:[first]}},{path:pathQueue,body:{projects:[first],confirm:true,preview_token:token}}]);
  assert.deepEqual(api.writes,[]);
  for(const selector of ['#space-scan','#storage-calculate','#retention-check'])assert.equal(await page.locator(selector).isDisabled(),true);
  await page.locator('#project-select').selectOption(second);
  await page.waitForFunction(id=>state.selectedProject===id && !refreshPending,second);
  assert.match(await page.locator('#space-progress').innerText(),/Orchard/);
  await page.locator('[data-page=overview]').click();
  await page.locator('#space-job-badge').waitFor();
  await reloadPage(page);
  await page.locator('#space-job-badge').waitFor();
  api.job.items[0].phase='verifying';
  await page.locator('[data-page=storage]').click();
  await page.locator('#space-progress').filter({hasText:'Verifying'}).waitFor();
  await page.locator('#space-job summary').click();
  const text=await selectText(page,'#space-results li span strong');
  api.job.items[0].phase='applying';
  await page.locator('#space-progress').filter({hasText:'Applying changes'}).waitFor();
  assert.ok(api.reads.includes(pathQueue+'/'+jobId));
  assert.equal(await page.evaluate(()=>String(getSelection())),text);
  assert.equal(await page.locator('#space-stop').isDisabled(),true,'the final project is already being applied');
  await page.evaluate(()=>getSelection().removeAllRanges());
  api.job.state='completed';
  Object.assign(api.job.items[0],{state:'completed',phase:null,reclaimed_physical_bytes:960*mb,warning:null});
  await page.locator('#space-results').filter({hasText:'960 MiB freed on disk'}).waitFor();
  assert.equal(await page.locator('#space-job-badge').isHidden(),true);
  assert.equal(await page.locator('#space-scan').isEnabled(),true);
  const reads=api.reads.length;
  await page.waitForTimeout(2250);
  assert.equal(api.reads.length,reads,'finished jobs do not poll');
  assert.equal(api.posts.length,2);
}));

test('a reload during compaction keeps the project selected and offers progress until Overview returns',async()=>fixture(async page=>{
  const api=await queueFixture(page,[large]);
  api.job=running([large]);
  await page.route('**/overview*',route=>route.fulfill({json:{
    compacting:true, compaction_background:true, project:{id:first,name:'Orchard',path:'/projects/orchard'},
    revisions:{projects:'busy'},unread_total:0,startup_hold:{active:false}
  }}),{times:1});
  await reloadPage(page);
  await page.locator('#overview-compaction').waitFor();
  assert.equal(new URL(page.url()).searchParams.get('project'),first);
  assert.equal(await page.locator('#project-select').inputValue(),first);
  assert.equal(await page.locator('#workspace-project').textContent(),'Orchard');
  assert.equal(await page.locator('[data-open="launch-dialog"]').isDisabled(),true);
  assert.equal(await page.locator('#workspace-stats').isHidden(),true);
  await page.locator('#overview-progress').click();
  await page.locator('#space-job-summary').filter({hasText:'Checking'}).waitFor();
  api.job.state='completed';
  Object.assign(api.job.items[0],{state:'completed',phase:null,reclaimed_physical_bytes:mb});
  await page.locator('[data-page=overview]').click();
  await page.evaluate(()=>refresh());
  await page.locator('#workspace-stats').waitFor();
  assert.equal(await page.locator('#overview-compaction').isHidden(),true);
  assert.equal(await page.locator('[data-open="launch-dialog"]').isEnabled(),true);
}));

test('a synchronous single-project compaction does not link to an unrelated background job',async()=>fixture(async page=>{
  await page.route('**/overview*',route=>route.fulfill({json:{
    compacting:true, compaction_background:false, project:{id:first,name:'Orchard',path:'/projects/orchard'},
    revisions:{projects:'busy'},unread_total:0,startup_hold:{active:false}
  }}));
  await reloadPage(page);
  await page.locator('#overview-compaction').waitFor();
  assert.equal(await page.locator('#overview-progress').isHidden(),true);
}));

test('cancelling while applying stops only remaining projects and cannot be overwritten by an older poll',async()=>fixture(async page=>{
  const api=await queueFixture(page,[large,queueRows[2]]);
  api.job=running([large,queueRows[2]]);
  api.job.items[0].phase='applying';
  await reloadPage(page);
  await page.locator('[data-page=storage]').click();
  const stop=page.getByRole('button',{name:'Cancel remaining'});
  await stop.waitFor();
  assert.match(await page.locator('#space-progress').innerText(),/will finish/);
  const pending=page.waitForRequest('**/storage/compactions/'+jobId), release=Promise.withResolvers(), stale=structuredClone(api.job);
  await page.route('**/storage/compactions/'+jobId,async route=>{
    await release.promise;await route.fulfill({json:{job:stale}});
  },{times:1});
  try {
    await pending;
    await stop.dblclick();
    await page.locator('#space-job-title').filter({hasText:'cancelling'}).waitFor();
  } finally {release.resolve();}
  await page.locator('#space-job summary').click();
  assert.deepEqual(api.posts,[{path:pathQueue+'/'+jobId+'/cancel',body:{}}]);
  assert.equal(await page.locator('#space-stop').isDisabled(),true);
  api.job.state='cancelled';
  Object.assign(api.job.items[0],{phase:null,state:'completed',warning:null,reclaimed_physical_bytes:512*mb});
  api.job.items[1].state='cancelled';
  await page.locator('#space-job-summary').filter({hasText:/1 compacted.*1 cancelled/}).waitFor();
  assert.match(await page.locator('#space-results').innerText(),/512 MiB freed on disk/);
  assert.equal(await page.locator('#space-stop').isHidden(),true);
}));

test('a lost queue confirmation is checked without retrying and reports individual failures and unknown savings',async()=>fixture(async page=>{
  const rows=[large,queueRows[2],queueRows[3]];
  const api=await queueFixture(page,rows);
  await page.locator('#space-select').click();await page.locator('#space-selected').click();
  await page.locator('#space-review-status').filter({hasText:'Review expires'}).waitFor();
  let writes=0;
  await page.route('**/storage/compactions',route=>{
    writes++;
    api.job=running(rows);api.job.state='completed';
    Object.assign(api.job.items[0],{phase:null,state:'completed',warning:'Measurement unavailable'});
    Object.assign(api.job.items[1],{state:'skipped',error:'Project now active'});
    Object.assign(api.job.items[2],{state:'failed',error:'<img> No space'});
    return route.abort();
  },{times:1});
  await page.locator('#space-apply').click();
  await page.locator('#space-job-summary').filter({hasText:/1 compacted.*1 skipped.*1 failed/}).waitFor();
  assert.match(await page.locator('#toast').textContent(),/may have completed/);
  await page.locator('#space-job summary').click();
  const results=page.locator('#space-results');
  assert.equal(await results.locator('img').count(),0);
  assert.match(await results.innerText(),/Savings unknown/);
  assert.match(await results.innerText(),/Measurement unavailable/);
  assert.match(await results.innerText(),/Project now active/);
  assert.match(await results.innerText(),/<img> No space/);
  assert.equal(await page.locator('#space-report').isHidden(),true);
  assert.equal(writes,1);
  assert.equal(api.posts.length,1,'only the preview reached the normal route');
  await capture(page,'#space-job','results');
}));

test('one checkbox uses the queue even at 2 GiB, while plain Review still uses single cleanup',async()=>fixture(async page=>{
  const row={...compact,project_name:'Orchard',database_bytes:2048*mb};
  const api=await queueFixture(page,[row]);
  await review(page,0);
  await page.locator('#space-cancel').click();
  assert.deepEqual(api.writes,[{action:'compact',project:first}]);
  assert.deepEqual(api.posts,[]);
  await page.getByRole('checkbox',{name:/Orchard/}).check();
  await page.locator('#space-selected').click();
  await page.locator('#space-review-status').filter({hasText:'Review expires'}).waitFor();
  assert.deepEqual(api.posts,[{path:pathQueue,body:{projects:[first]}}]);
  await page.route('**/storage/compactions',route=>{
    api.job=running([row]);
    api.job.state='completed';
    Object.assign(api.job.items[0],{state:'completed',phase:null,warning:null,reclaimed_physical_bytes:0});
    return route.fulfill({json:{preview:false,job:api.job}});
  },{times:1});
  await page.locator('#space-apply').click();
  await page.locator('#space-job-summary').filter({hasText:'0 B freed on disk'}).waitFor();
  assert.equal(await page.locator('#space-stop').isHidden(),true);
  assert.equal(await page.locator('#space-scan').isEnabled(),true);
}));

test('database selection respects the 200-project limit and never selects a later page implicitly',async()=>fixture(async page=>{
  const rows=Array.from({length:201},(_,i)=>({...compact,project:projectId(i+1),project_name:'Project '+(i+1)}));
  const api=await queueFixture(page,rows);
  for(let offset=10;offset<=200;offset+=10) {
    await page.locator('#space-select').click();
    await page.locator('#space-next').click();
    await page.locator('#space-report ol[start="'+(offset+1)+'"]').waitFor();
  }
  assert.match(await page.locator('#space-selection').innerText(),/200 selected.*limit/);
  assert.equal(await page.locator('#space-select').isDisabled(),true);
  const last=page.locator('#space-report input');
  assert.equal(await last.isDisabled(),true);
  assert.equal(await last.isChecked(),false);
  await page.locator('#space-selected').click();
  await page.locator('#space-review-status').filter({hasText:'Review expires'}).waitFor();
  assert.deepEqual(api.posts,[{path:pathQueue,body:{projects:rows.slice(0,200).map(row=>row.project)}}]);
  assert.equal(await page.locator('#space-impact li').count(),200);
  await page.locator('#space-cancel').click();
  await page.locator('#space-clear').click();
  assert.equal(await last.isEnabled(),true);
}));

test('unknown cancellation and server restart surface uncertainty without replaying work',async()=>fixture(async page=>{
  const api=await queueFixture(page,[large]);
  await review(page,0);await page.locator('#space-apply').click();
  await page.locator('#space-stop').waitFor();
  const path=pathQueue+'/'+jobId;
  await page.route('**'+path+'/cancel',route=>route.abort(),{times:1});
  const cancel=page.waitForRequest('**'+path+'/cancel');
  await page.locator('#space-stop').click();
  assert.deepEqual((await cancel).postDataJSON(),{});
  await page.locator('#space-job-error').filter({hasText:/Could not confirm cancellation/}).waitFor();
  await page.route('**'+path,route=>route.fulfill({status:404,json:{error:'Job missing after restart'}}),{times:1});
  api.job=null;
  await page.locator('#space-job-error').filter({hasText:/Job missing/}).waitFor();
  assert.equal(await page.locator('#space-stop').isHidden(),true);
  assert.equal(await page.locator('#space-scan').isEnabled(),true);
  await page.locator('#space-retry').click();
  await page.locator('#space-job').waitFor({state:'hidden'});
  assert.equal(api.posts.length,2,'neither the original confirmation nor cancellation was replayed');
}));
