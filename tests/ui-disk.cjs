// Disk usage browser regressions, registered by tests/ui.cjs.
module.exports = ({test,assert,fixture,projectId,configId,manualPolling,reloadPage,visibleControl,holdRequest,selectText}) => {
test('disk usage is calculated only on demand and stays independent of project settings', async () => fixture(async (page,data) => {
  data.projects[0].config=configId(1);
  await manualPolling(page); await reloadPage(page);
  assert.equal(data.getRequests.filter(url=>url.startsWith('/storage')).length,0);
  await page.locator('[data-page=settings]').click();
  assert.equal(await page.locator('#storage-report').isHidden(),true);
  assert.match(await page.locator('#storage-status').textContent(),/not calculated|calculate|not measured/i);
  assert.equal(await page.locator('#storage-calculate').isEnabled(),true,'Default remains measurable');
  assert.equal(await page.locator('[form=settings-form]').isDisabled(),true);
  assert.equal(await page.locator('#storage-calculate').evaluate(node=>node.closest('form')),null);
  const configs=JSON.stringify(data.configs);
  for(let i=0;i<3;i++)await page.evaluate(()=>refresh());
  await page.locator('[data-page=overview]').click();await page.locator('[data-page=settings]').click();
  assert.equal(data.getRequests.filter(url=>url.startsWith('/storage')).length,0,'polls and opening Settings do not scan');
  await (await visibleControl(page,'#storage-calculate')).click();
  await page.waitForFunction(()=>!document.querySelector('#storage-report').hidden);
  assert.equal(data.getRequests.filter(url=>url.startsWith('/storage')).length,1);
  assert.equal(data.getRequests.find(url=>url.startsWith('/storage')),`/storage?project=${projectId(1)}`);
  assert.match(await page.locator('#storage-project').textContent(),/^0\s*(?:B|bytes)$/);
  assert.match(await page.locator('#storage-total').textContent(),/16.*KiB/);
  assert.match(await page.locator('#storage-scanned').textContent(),/\d/);
  assert.match(await page.locator('#storage-panel').textContent(),/chang|snapshot|scan/i);
  assert.match(await page.locator('#storage-panel').textContent(),/native|Claude.*Codex/i);
  for(let i=0;i<3;i++)await page.evaluate(()=>refresh());
  assert.equal(data.getRequests.filter(url=>url.startsWith('/storage')).length,1);
  assert.equal(await page.locator('[form=settings-form]').isDisabled(),true);
  assert.equal(JSON.stringify(data.configs),configs);assert.equal(data.requests.length,0);
  await reloadPage(page);await page.locator('[data-page=settings]').click();
  assert.equal(await page.locator('#storage-report').isHidden(),true,'reload does not present a stale persisted measurement');
  assert.equal(data.getRequests.filter(url=>url.startsWith('/storage')).length,1,'reload never scans automatically');
}));

test('disk usage remains single-flight and rejects stale results after project A to B to A', async () => fixture(async (page,data) => {
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=settings]').click();
  const held=await holdRequest(page,'**/storage*','GET');
  try {
    await (await visibleControl(page,'#storage-calculate')).click();await held.started;
    assert.equal(await page.locator('#storage-calculate').isDisabled(),true);
    assert.equal(await page.locator('#storage-panel').getAttribute('aria-busy'),'true');
    await page.locator('#storage-calculate').dispatchEvent('click');await page.evaluate(()=>refresh());
    await page.locator('#project-select').selectOption(projectId(2));
    await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
    assert.match(await page.locator('#storage-scope').textContent(),new RegExp(`Project #${projectId(2)}.*other`));
    assert.equal(await page.locator('#storage-report').isHidden(),true);
    assert.match(await page.locator('#storage-status').textContent(),/previous selection/i);
    await page.locator('#storage-calculate').dispatchEvent('click');
    await page.locator('#project-select').selectOption(projectId(1));
    await page.waitForFunction(()=>state.selectedProject===projectId(1)&&refreshPending===0);
    held.release();await held.remove();
    await page.waitForFunction(()=>!document.querySelector('#storage-calculate').disabled);
    assert.equal(data.getRequests.filter(url=>url.startsWith('/storage')).length,1);
    assert.equal(await page.locator('#storage-report').isHidden(),true,'an earlier calculation is stale even when its project becomes selected again');
    assert.match(await page.locator('#storage-status').textContent(),/not calculated/i);
    await (await visibleControl(page,'#storage-calculate')).click();
    await page.waitForFunction(()=>!document.querySelector('#storage-report').hidden);
    assert.equal(data.getRequests.filter(url=>url.startsWith('/storage')).length,2);
  } finally {held.release();await held.remove();}
}));

test('disk usage invalidates asynchronous project selection before its first render', async () => fixture(async page => {
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=settings]').click();
  const scan=await holdRequest(page,'**/storage*','GET'),overview=await holdRequest(page,new RegExp(`/overview\\?project=${projectId(3)}(?:&|$)`),'GET');
  try {
    await (await visibleControl(page,'#storage-calculate')).click();await scan.started;
    await page.locator('[data-open=project-dialog]:visible').click();
    await (await visibleControl(page,'#project-form [name=path]')).fill('/projects/third');
    await page.locator('#project-form button.primary').click();await overview.started;
    assert.equal(await page.evaluate(()=>state.selectedProject),projectId(3),'selection changes before the new overview renders');
    await page.locator('[data-close=project-dialog]:not(.dialog-close)').click();
    // Exercise the selection handler even while the DOM still displays its prior value.
    await page.locator('#project-select').selectOption(projectId(1));
    await page.waitForFunction(()=>state.selectedProject===projectId(1));
    scan.release();await scan.remove();
    await page.waitForFunction(()=>!document.querySelector('#storage-calculate').disabled);
    assert.equal(await page.locator('#storage-report').isHidden(),true,'an intervening unrendered selection also invalidates the earlier calculation');
    assert.match(await page.locator('#storage-status').textContent(),/not calculated/i);
  } finally {scan.release();overview.release();await scan.remove();await overview.remove();}
}));

test('disk usage labels partial lower bounds, escapes paths and preserves selected values through polling', async () => fixture(async (page,data) => {
  const home='/home/<img src=x onerror="window.storageInjection=true">/.acom';
  data.storageReports={[projectId(1)]:{home,project:projectId(1),started_at:1720000000,completed_at:1720000001,complete:false,limited:true,entries:50,skipped:3,bytes:{project:0,project_core:0,project_logs:0,project_metrics:0,project_native:0,all_project_logs:4096,database:8192,metrics:0,native:0,trash:0,other:4096,total:16384}}};
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=settings]').click();
  await (await visibleControl(page,'#storage-calculate')).click();await page.waitForFunction(()=>!document.querySelector('#storage-report').hidden);
  assert.match(await page.locator('#storage-status').textContent(),/Partial.*scan limit reached.*lower bounds.*3.*skipped/i);
  for(const selector of ['project','all-projects','database','other','total'])assert.match(await page.locator(`#storage-${selector}`).textContent(),/^At least /);
  assert.equal(await page.locator('#storage-home').textContent(),home);
  assert.equal(await page.locator('#storage-home img').count(),0);assert.equal(await page.evaluate(()=>window.storageInjection),undefined);
  const selected=await selectText(page,'#storage-home');
  for(let i=0;i<3;i++)await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  assert.equal(await page.evaluate(()=>window.selectedNode.isConnected),true);
  assert.equal(data.getRequests.filter(url=>url.startsWith('/storage')).length,1);
  assert.equal(await page.getByRole('status',{name:'Disk usage calculation',exact:true}).count(),1);
}));

test('disk usage errors retain only the current scope result and invalid values never become zero', async () => fixture(async (page,data) => {
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=settings]').click();
  await (await visibleControl(page,'#storage-calculate')).click();await page.waitForFunction(()=>!document.querySelector('#storage-report').hidden);
  const total=await page.locator('#storage-total').textContent(),scanned=await page.locator('#storage-scanned').textContent();
  data.storageError='Scan unavailable <script>window.storageInjection=true</script>';
  await (await visibleControl(page,'#storage-calculate')).click();await page.waitForFunction(()=>document.querySelector('#storage-status').textContent.includes('Calculation failed'));
  assert.match(await page.locator('#storage-status').textContent(),/Previous result retained/);
  assert.equal(await page.locator('#storage-total').textContent(),total);assert.equal(await page.locator('#storage-scanned').textContent(),scanned);
  assert.equal(await page.locator('#storage-status script').count(),0);assert.equal(await page.evaluate(()=>window.storageInjection),undefined);
  await page.locator('#project-select').selectOption(projectId(2));await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
  assert.equal(await page.locator('#storage-report').isHidden(),true);assert.match(await page.locator('#storage-status').textContent(),/not calculated/i);
  await (await visibleControl(page,'#storage-calculate')).click();await page.waitForFunction(()=>document.querySelector('#storage-status').textContent.includes('Calculation failed'));
  assert.equal(await page.locator('#storage-report').isHidden(),true,'another project never inherits the prior result');
  data.storageError=null;
  for(const invalid of [null,-1,'0']) {
    data.storageReports={[projectId(2)]:{home:'/tmp/acom',project:projectId(2),started_at:1720000000,completed_at:1720000001,complete:true,limited:false,entries:0,skipped:0,bytes:{project:0,project_core:0,project_logs:invalid,project_metrics:0,project_native:0,all_project_logs:4096,database:8192,metrics:0,native:0,trash:0,other:4096,total:16384}}};
    await (await visibleControl(page,'#storage-calculate')).click();
    await page.waitForFunction(()=>!document.querySelector('#storage-calculate').disabled);
    assert.match(await page.locator('#storage-status').textContent(),/Invalid disk usage response/);
    assert.equal(await page.locator('#storage-report').isHidden(),true);
  }
}));

test('disk usage supports all-project totals without requiring a selected project', async () => fixture(async (page,data) => {
  data.projects=[];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=settings]').click();
  assert.equal(data.getRequests.filter(url=>url.startsWith('/storage')).length,0);
  await (await visibleControl(page,'#storage-calculate')).click();await page.waitForFunction(()=>!document.querySelector('#storage-report').hidden);
  assert.equal(data.getRequests.find(url=>url.startsWith('/storage')),'/storage');
  assert.match(await page.locator('#storage-scope').textContent(),/all projects.*no project selected/i);
  assert.equal(await page.locator('#storage-project').isHidden(),true);
  assert.match(await page.locator('#storage-all-projects').textContent(),/4.*KiB/);
  assert.match(await page.locator('#storage-total').textContent(),/16.*KiB/);
}));
};
