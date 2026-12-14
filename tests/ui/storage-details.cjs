const {test,assert,fixture,projectId,manualPolling,reloadPage,path,selectText} = require('./helpers.cjs');

const first = projectId(1), second = projectId(2), batch = projectId(21), version = projectId(51), token = projectId(61);
const mb = 1024**2;
const logs = {kind:'logs',project:first,project_name:'Orchard',agent:7,name:'Index worker',files:2,
  modified_at:1715000000,bytes:54*mb,estimated_bytes:0};
const trash = {kind:'trash',project:first,category:'native',batch,bytes:112*mb,estimated_bytes:112*mb,
  files:4,modified_at:1711000000,blocked:null};
const compact = {kind:'compact',project:first,database:'core',bytes:12*mb,estimated_bytes:12*mb};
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
      if(body.action==='compact')result.minimum_temporary_bytes=304*mb;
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
