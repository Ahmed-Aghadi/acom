const {
  test, assert, fs, path, projectId, settings, fixture, reloadPage, visibleControl, openLaunch,
  openSidebar, incoming, conversation, selectText, manualPolling, loadAllActivity, openVisualFilters,
  applyVisualFilters, designAgents
} = require('./helpers.cjs');

test('server defaults are a draft that can be discarded or saved',async()=>fixture(async(page,data)=>{
  data.globalSettings={usage_poll_secs:75,metrics_sample_secs:9};
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=application]').click();
  await page.waitForFunction(()=>serverSettings.value);
  const useDefaults=page.getByRole('button',{name:'Use defaults',exact:true});
  const discard=page.getByRole('button',{name:'Discard changes'}), save=page.locator('[form=server-settings-form]');
  const usage=page.locator('[name=usage_poll_secs]'),sampling=page.locator('[name=metrics_sample_secs]');
  assert.equal(await discard.isDisabled(),true);
  await useDefaults.click();
  assert.equal(await usage.inputValue(),'120');assert.equal(await sampling.inputValue(),'5');
  assert.equal(await useDefaults.isDisabled(),true);assert.equal(await save.isEnabled(),true);
  await discard.click();await page.waitForFunction(()=>!serverSettings.loading);
  assert.equal(await usage.inputValue(),'75');assert.equal(await sampling.inputValue(),'9');
  assert.equal(data.requests.length,0);
  await useDefaults.click();await save.click();await page.waitForFunction(()=>!serverSettings.saving);
  assert.deepEqual(data.globalSettings,{usage_poll_secs:120,metrics_sample_secs:5});
  assert.equal(await discard.isDisabled(),true);assert.equal(await useDefaults.isDisabled(),true);
  await sampling.fill('7');await useDefaults.click();assert.equal(await save.isDisabled(),true);
}));

test('restoring browser defaults applies immediately and preserves other browser and server data',async()=>fixture(async(page,data)=>{
  await manualPolling(page);await page.emulateMedia({colorScheme:'dark'});await reloadPage(page);
  const restore=await visibleControl(page,'#browser-defaults');
  assert.equal(await restore.isDisabled(),true);
  await page.locator('#theme-toggle').click();assert.equal(await restore.isEnabled(),true);
  await page.locator('#message-layout-preference').selectOption('header');
  await page.locator('#confirm-agent-actions').uncheck();
  await page.evaluate(()=>localStorage.setItem('acom:thread-sort','title'));
  const usage=page.locator('[name=usage_poll_secs]');await usage.fill('45');
  await restore.click();
  assert.equal(await restore.isDisabled(),true);
  assert.equal(await page.locator('html').getAttribute('data-theme'),'dark');
  assert.equal(await page.locator('#theme-preference').inputValue(),'system');
  assert.equal(await page.locator('#message-layout-preference').inputValue(),'auto');
  assert.equal(await page.locator('#confirm-agent-actions').isChecked(),true);
  assert.equal(await page.locator('#preferences-status').textContent(),'Browser defaults restored.');
  assert.equal(await usage.inputValue(),'45');assert.equal(data.requests.length,0);
  assert.equal(await page.evaluate(()=>localStorage.getItem('acom:thread-sort')),'title');
  await reloadPage(page);assert.equal(await restore.isDisabled(),true);
}));

test('draft CAS conflicts retain both choices and require an explicit resolution before another save',async()=>fixture(async(page,data)=>{
  data.threads=[conversation([])];const key=`${projectId(1)}:1`;
  data.serverDrafts={[key]:{thread:1,text:'Original saved draft',version:'original',updated_at:1}};
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();
  await page.waitForFunction(()=>document.querySelector('#message-form textarea')?.value==='Original saved draft');
  data.serverDrafts[key]={thread:1,text:'Draft changed in another browser',version:'external',updated_at:2};
  await page.locator('#message-form textarea').fill('Keep my local edits');
  await page.waitForFunction(()=>draftEntry(state.selectedProject,1).conflict&&!draftEntry(state.selectedProject,1).pending);
  assert.equal(await page.locator('#message-form textarea').inputValue(),'Keep my local edits');assert.equal(data.serverDrafts[key].text,'Draft changed in another browser');
  const writes=data.draftRequests.filter(request=>request.method==='PUT').length;await page.waitForTimeout(650);await page.evaluate(()=>refresh());
  assert.equal(data.draftRequests.filter(request=>request.method==='PUT').length,writes,'a conflict is never automatically retried');
  await page.locator('[data-draft-use-saved]').click();assert.equal(await page.locator('#message-form textarea').inputValue(),'Draft changed in another browser');
  data.serverDrafts[key]={thread:1,text:'Another saved edit',version:'external-again',updated_at:3};
  await page.locator('#message-form textarea').fill('Explicitly keep this version');await page.waitForFunction(()=>draftEntry(state.selectedProject,1).conflict&&!draftEntry(state.selectedProject,1).pending);
  await page.locator('[data-draft-keep]').click();await page.waitForFunction(()=>!draftEntry(state.selectedProject,1).dirty&&!draftEntry(state.selectedProject,1).pending);
  assert.equal(data.serverDrafts[key].text,'Explicitly keep this version');
}));

test('failed sends keep persistent drafts and successful sends clear only the submitted draft', async () => fixture(async (page, data) => {
  data.threads = [conversation([])]; data.messageFailure = true;
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('Unsent message');
  await page.locator('#message-form button[type=submit]').click();
  await page.waitForFunction(() => document.querySelector('#toast').textContent === 'Message send failed');
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  assert.equal(await page.locator('#message-form textarea').inputValue(), 'Unsent message');
  data.messageFailure = false;
  await page.locator('#message-form button[type=submit]').click();
  // Clearing the input precedes the post-send thread refresh. Wait for the
  // persisted row so reloading cannot abort WebKit's in-flight metadata read.
  await page.waitForFunction(() => document.querySelector('#message-form textarea').value === ''
    && state.thread?.messages.some(row => row.id > 0 && row.text === 'Unsent message')
    && !threadLoading && refreshPending === 0);
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  assert.equal(await page.locator('#message-form textarea').inputValue(), '');
  assert.equal(data.threads[0].messages[0].text, 'Unsent message');
}));

test('a failed read acknowledgement keeps badges and retries without losing the draft', async () => fixture(async (page, data) => {
  data.threads = [conversation([incoming(1)])]; data.readFailure = true;
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  await page.locator('#thread-read-error').waitFor();
  assert.equal(data.reads[1], undefined);
  assert.match(await page.locator('#unread-total').textContent(), /1 unread/);
  await page.locator('#message-form textarea').fill('Still here');
  data.readFailure = false;
  await page.waitForFunction(() => document.querySelector('#thread-read-error').hidden);
  assert.equal(data.reads[1], 1);
  assert.equal(await page.locator('#message-form textarea').inputValue(), 'Still here');
}));

test('a delayed read acknowledgement cannot clear a reply absent from its snapshot', async () => fixture(async (page, data) => {
  data.threads = [conversation([incoming(1)])]; data.readDelay = 800;
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  const ack = page.waitForRequest(r => r.url().endsWith('/read'));
  await page.locator('[data-thread="1"]').click(); await ack;
  await page.evaluate(() => { document.hasFocus = () => false; });
  data.threads[0].messages.push(incoming(2, 'Reply after the snapshot'));
  await page.evaluate(() => refresh());
  await page.waitForFunction(() => document.querySelector('#thread-unread').textContent.startsWith('1 unread'));
  assert.equal(data.reads[1], 1);
  assert.match(await page.locator('#unread-total').textContent(), /1 unread/);
  assert.equal(data.requests.filter(r => r.url.endsWith('/read')).at(-1).body.message, 1);
  data.readDelay = 0;
  await page.evaluate(() => { delete document.hasFocus; window.dispatchEvent(new Event('focus')); });
  await page.waitForFunction(() => document.querySelector('#unread-total').hidden);
  assert.equal(data.reads[1], 2);
}));

test('phone navigation overlays the workspace and restores keyboard focus without moving the reader', async () => fixture(async (page,data) => {
  data.agents=designAgents();await manualPolling(page);await page.setViewportSize({width:390,height:700});await reloadPage(page);
  await page.locator('#sidebar-toggle').focus();
  await page.keyboard.press('Enter');
  const drawer=page.getByRole('dialog',{name:'Workspace navigation'});
  assert.equal(await drawer.isVisible(),true);
  assert.ok(await page.locator('.workspace').evaluate(node=>node.inert));
  assert.equal(await drawer.locator('.sidebar-close').evaluate(node=>node===document.activeElement),true);
  await page.keyboard.press('Shift+Tab');
  assert.equal(await page.evaluate(()=>document.activeElement===document.querySelector('#system-menu summary')),true);
  await page.keyboard.press('Tab');
  assert.equal(await drawer.locator('.sidebar-close').evaluate(node=>node===document.activeElement),true);
  const position=await page.locator('#main-content').boundingBox();
  await page.keyboard.press('Escape');
  assert.equal(await page.locator('#sidebar-toggle').evaluate(node=>node===document.activeElement),true);
  assert.deepEqual(await page.locator('#main-content').boundingBox(),position);
  await openSidebar(page);
  const scrim=page.locator('.nav-scrim');
  await scrim.click({position:{x:(await scrim.boundingBox()).width-10,y:200}});
  assert.equal(await drawer.count(),0);
  assert.equal(await page.locator('.workspace').evaluate(node=>node.inert),false);
  await openSidebar(page);
  await page.locator('[data-page=settings]').click();
  await page.locator('#settings-jump-models').focus();
  await page.keyboard.press('ArrowRight');
  assert.equal(await page.locator('#settings-jump-limits').getAttribute('aria-selected'),'true');
}));

test('a timer racing navigation skips the overview read if the page hides before the next frame', async () => fixture(async page => {
  await page.addInitScript(()=>{
    const interval=window.setInterval;
    window.setInterval=(run,ms,...args)=>{
      if(ms!==2000)return interval(run,ms,...args);
      window.tickOverview=run;
      return 0;
    };
  });
  await reloadPage(page);
  await page.waitForFunction(()=>refreshPending===0);
  const counts=await page.evaluate(async()=>{
    const request=window.fetch;
    let reads=0;
    window.fetch=(path,...args)=>{
      if(String(path).startsWith('/overview?'))reads++;
      return request(path,...args);
    };
    tickOverview();
    Object.defineProperty(document,'visibilityState',{configurable:true,value:'hidden'});
    await new Promise(requestAnimationFrame);
    const hidden=reads;
    delete document.visibilityState;
    tickOverview();tickOverview();
    await new Promise(requestAnimationFrame);
    window.fetch=request;
    return {hidden,total:reads};
  });
  assert.deepEqual(counts,{hidden:0,total:1});
  await page.waitForFunction(()=>refreshPending===0);
}));

test('slow overview requests commit without overlapping polls discarding every response', async () => fixture(async (page, data) => {
  data.delays = {[projectId(1)]:2400};
  await reloadPage(page);
  await page.waitForFunction(() => document.querySelector('#live-text').textContent === 'live', null, {timeout:6000});
  assert.equal(await page.locator('#project-path').textContent(), '/projects/example');
  data.delays = {};
  await page.waitForFunction(() => refreshPending === 0);
}));

test('bounded log tails load older content, append deltas once and recover from rotation', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Worker',state:'working'}];
  data.agentLogs[1]=Array.from({length:300},(_,i)=>`Log line ${i}`);
  await manualPolling(page); await reloadPage(page); await page.locator('[data-action=details]').click();await page.locator('#agent-tabs-activity').click();
  await page.waitForFunction(()=>!agentLoading && document.querySelector('#agent-detail-status').textContent.startsWith('Live'));
  assert.equal(await page.locator('#log-rows .log-title').first().textContent(),'Log line 200');
  await loadAllActivity(page);
  data.agentLogs[1].push('New activity'); const start=data.getRequests.length;
  await page.evaluate(()=>refresh());
  assert.deepEqual(await page.locator('#log-rows .log-title').allTextContents(),data.agentLogs[1]);
  assert.ok(data.getRequests.slice(start).some(url=>url.startsWith('/agents/1/log?after=')));
  await page.evaluate(()=>refresh());
  assert.deepEqual(await page.locator('#log-rows .log-title').allTextContents(),data.agentLogs[1]);
  data.logVersions={1:'rotated'}; data.agentLogs[1]=[{id:1,revision:data.agentLogs[1].length,kind:'message',phase:'info',at:1720000050,updated_at:1720000050,title:'Replacement log',has_detail:false}];
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#log-rows .log-title').textContent(),'Replacement log');
  assert.equal(await page.locator('#log-older').isHidden(),true);
}));

test('notification waits retain working state and use a monotonic selection-safe countdown', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Watching',state:'working',waiting:{started_at:100,expires_at:200,remaining_secs:5,agents:[2],states:['idle','crashed'],status_text:true,usage:{provider:'claude',window:'five_hour',condition:'below',percent:80}}},{id:2,project:projectId(1),name:'Watched',state:'closed'}];
  await manualPolling(page); await reloadPage(page);
  const wait=page.locator('#agents [data-agent="1"] .agent-wait');
  assert.match(await wait.textContent(),/5s left.*agents #2.*states: idle, crashed.*status changes/);
  assert.match(await wait.textContent(),/claude \/ five_hour: below 80%/);
  assert.equal(await page.locator('#agents [data-agent="1"] .agent-name .pill').textContent(),'working');
  await page.evaluate(()=>{window.waitRow=document.querySelector('#agents [data-agent="1"]');const original=Date.now;Date.now=()=>original()+86400000;});
  await page.waitForTimeout(1100);
  await page.evaluate(()=>updateWaitTimers());
  assert.match(await wait.textContent(),/[34]s left/);
  const selected=await selectText(page,'#agents [data-agent="1"] .agent-wait');
  await page.waitForTimeout(1100); await page.evaluate(()=>updateWaitTimers());
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  await page.evaluate(()=>getSelection().removeAllRanges());
  data.agents[0].waiting.remaining_secs=2; await page.evaluate(()=>refresh());
  assert.equal(await page.evaluate(()=>window.waitRow===document.querySelector('#agents [data-agent="1"]')),true,'countdown updates do not rebuild the agent row');
  await page.locator('#agents [data-agent="1"] [data-action=details]').click();
  await page.waitForFunction(()=>document.querySelector('#agent-details dd [data-wait-agent="1"]'));
  assert.match(await page.locator('#agent-details').textContent(),/claude \/ five_hour: below 80%/);
  assert.equal(data.agents[0].state,'working');
  data.agents[0].waiting=null; await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#agents [data-agent="1"] .agent-wait').count(),0);
  assert.equal(await page.locator('#agent-details dd [data-wait-agent="1"]').count(),0);
}));

test('render helpers invalidate HTML caches after text writes',async()=>fixture(async(page)=>{
  const html=await page.evaluate(()=>{
    const probe=document.createElement('div');document.body.append(probe);
    setHTML(probe,'<b>First value</b>');setText(probe,'Plain value');setHTML(probe,'<b>First value</b>');
    const html=probe.innerHTML;probe.remove();return html;
  });
  assert.equal(html,'<b>First value</b>','returning to the previous HTML must not keep intervening plain text');
}));

test('clearing cached content cancels selected deferred updates instead of resurrecting them',async()=>fixture(async(page)=>{
  await page.evaluate(()=>{const probe=document.createElement('div');probe.id='render-probe';document.body.append(probe);setHTML(probe,'<span>Selected value</span>');});
  await selectText(page,'#render-probe span');
  assert.equal(await page.evaluate(()=>{const probe=document.querySelector('#render-probe');setHTML(probe,'<span>Queued value</span>');return deferredContent.has(probe);}),true);
  assert.equal(await page.evaluate(()=>{const probe=document.querySelector('#render-probe');clearContent(probe);return deferredContent.has(probe);}),false);
  await page.evaluate(()=>getSelection().removeAllRanges());await page.evaluate(()=>new Promise(requestAnimationFrame));
  assert.equal(await page.locator('#render-probe').textContent(),'');
  await page.evaluate(()=>setHTML(document.querySelector('#render-probe'),'<span>Selected value</span>'));
  assert.equal(await page.locator('#render-probe span').textContent(),'Selected value','reset content can render the same value again');
}));

test('workspace theme follows the system until changed and persists the explicit choice across reloads', async () => fixture(async page => {
  const background=()=>page.locator('body').evaluate(el=>getComputedStyle(el).backgroundColor);
  await manualPolling(page); await page.emulateMedia({colorScheme:'dark'}); await reloadPage(page);
  const dark=await background();
  await page.emulateMedia({colorScheme:'light'});
  await page.waitForFunction(dark=>getComputedStyle(document.body).backgroundColor!==dark,dark);
  const light=await background();
  await page.locator('#theme-toggle').click();
  assert.equal(await background(),dark);
  assert.equal(await page.evaluate(()=>localStorage.getItem('acom:theme')),'dark');
  await reloadPage(page);
  assert.equal(await background(),dark);
  await page.emulateMedia({colorScheme:'dark'}); await page.emulateMedia({colorScheme:'light'});
  assert.equal(await background(),dark,'a saved preference takes priority over later system changes');
  await page.locator('#theme-toggle').click();
  assert.equal(await background(),light);
  assert.equal(await page.evaluate(()=>localStorage.getItem('acom:theme')),'light');
  await page.emulateMedia({colorScheme:'dark'}); await reloadPage(page);
  assert.equal(await background(),light);
  const preference=await visibleControl(page,'#theme-preference');
  assert.equal(await preference.inputValue(),'light');
  await preference.selectOption('system');assert.equal(await background(),dark);
  assert.equal(await page.evaluate(()=>localStorage.getItem('acom:theme')),null);
  await page.emulateMedia({colorScheme:'light'});
  await page.waitForFunction(light=>getComputedStyle(document.body).backgroundColor===light,light);
}));

test('workspace theme stays usable when browser storage is unavailable', async () => fixture(async (page,data) => {
  await page.addInitScript(()=>Object.defineProperty(window,'localStorage',{get(){throw new Error('Storage blocked');}}));
  await page.emulateMedia({colorScheme:'light'}); await reloadPage(page);
  const before=await page.locator('body').evaluate(el=>getComputedStyle(el).backgroundColor);
  await page.locator('#theme-toggle').click();
  assert.notEqual(await page.locator('body').evaluate(el=>getComputedStyle(el).backgroundColor),before);
  await (await visibleControl(page,'#browser-defaults')).click();
  assert.equal(await page.locator('body').evaluate(el=>getComputedStyle(el).backgroundColor),before);
  assert.match(await page.locator('#preferences-status').textContent(),/this tab only/);
  await page.locator('[data-page=threads]').click();
  assert.equal(await page.locator('#page-threads').isVisible(),true);
  assert.equal(data.requests.length,0);
}));

test('missing or invalid confirmation preferences default to enabled and unavailable storage is reported', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Worker',state:'working'}];
  await manualPolling(page);
  for(const value of [null,'','0','FALSE',' false ','invalid','true']) {
    await page.evaluate(value=>value===null?localStorage.removeItem('acom:confirm-agent-actions'):localStorage.setItem('acom:confirm-agent-actions',value),value);
    await reloadPage(page); assert.equal(await page.locator('#confirm-agent-actions').isChecked(),true);
  }
  await page.addInitScript(()=>{for(const method of ['getItem','setItem'])Storage.prototype[method]=()=>{throw new Error('storage blocked');};});
  await reloadPage(page); await page.locator('[data-page=settings]').click(); await (await visibleControl(page,'#confirm-agent-actions')).uncheck();
  assert.match(await page.locator('#preferences-status').textContent(),/this tab only.*storage is unavailable.*reload/);
  let prompts=0; page.on('dialog',dialog=>{prompts++;dialog.dismiss();});
  await page.locator('[data-page=overview]').click(); await page.locator('[data-action=pause]').click(); await page.waitForFunction(()=>agentTransitions.size===0&&refreshPending===0);
  assert.equal(prompts,0,'failed persistence does not undo the explicit tab preference');
  await reloadPage(page); assert.equal(await page.locator('#confirm-agent-actions').isChecked(),true);
}));

test('typed advanced expressions import and edit without losing NOT chains or repeated fields', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),state:'idle',group:'Team',model:'good'},{id:2,project:projectId(1),state:'paused',pause_reason:'limit',group:'Team',model:'good'},
    {id:3,project:projectId(1),state:'idle',group:'Other',model:'good'},{id:4,project:projectId(1),state:'paused',pause_reason:'user',group:'Team',model:'good'}];
  await manualPolling(page);await reloadPage(page);
  await page.locator('#agent-search').fill('NOT NOT (state:idle OR pause_reason:limit) AND NOT NOT group:Team AND group:Team AND NOT model:bad');
  await page.waitForFunction(()=>!agentSearchTimer&&currentAgentQuery()?.value&&!state.pages.agentBrowser.pending&&state.pages.agentBrowser.total===2);
  await openVisualFilters(page);
  assert.equal(await page.locator('[data-filter-field]').evaluateAll(selects=>selects.filter(select=>select.value==='group').length),2);
  const modelId=await page.locator('[data-filter-field]').evaluateAll(selects=>selects.find(select=>select.value==='model').closest('[data-filter-node]').dataset.filterNode);
  await page.locator(`[data-filter-node="${modelId}"] [data-filter-value]`).fill('also-bad');await applyVisualFilters(page);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[2,1]);
  const raw=await page.locator('#agent-search').inputValue();
  assert.equal((raw.match(/group:/g)||[]).length,2,'repeated field clauses are retained rather than overwritten');
  assert.equal((raw.match(/NOT/g)||[]).length,5,'even NOT chains survive import and serialization');
  assert.equal(await page.locator('[data-filter-field]').evaluateAll(selects=>selects.filter(select=>select.value==='group').length),2);
}));

test('a structural edit cannot replay an old Exclude checkbox after a later real click', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),state:'idle',group:'Team',model:'good'},{id:2,project:projectId(1),state:'idle',group:'Other',model:'good'}];
  await manualPolling(page);await reloadPage(page);await page.locator('#agent-search').fill('group:Team model:good');
  await page.waitForFunction(()=>!agentSearchTimer&&currentAgentQuery()?.value&&!state.pages.agentBrowser.pending&&state.agentBrowser[0]?.id===1);
  await openVisualFilters(page);await selectText(page,'[data-filter-root] > .filter-node-head > label:first-child');
  await page.locator('.filter-condition').filter({has:page.locator('[data-filter-field] option:checked[value=model]')}).locator('[data-remove-filter-node]').click();
  await page.locator('[data-filter-root] > .filter-node-head [data-filter-exclude]').check();
  await page.evaluate(()=>{getSelection().removeAllRanges();document.dispatchEvent(new Event('selectionchange'));});
  assert.equal(await page.locator('[data-filter-root] > .filter-node-head [data-filter-exclude]').isChecked(),true,'a deferred structural snapshot must not undo the newer visible exclusion');
  assert.equal(await page.locator('.filter-condition').count(),1);
  await applyVisualFilters(page);assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[2]);
}));

test('invalid queries stay local, hide old results and pagination, and never silently broaden', async () => fixture(async (page,data) => {
  data.pageLimit=1;data.agents=[{id:1,project:projectId(1),name:'First',state:'idle'},{id:2,project:projectId(1),name:'Second',state:'paused',pause_reason:'limit'}];
  await manualPolling(page);await reloadPage(page);
  assert.equal(await page.locator('#page-overview [data-more=agentBrowser]').isVisible(),true);
  for(const source of ['unknown:foo','group:','group:"unterminated','state:paused,','provider:made-up','state:idle OR','NOT','()','state:idle AND OR state:paused','(state:idle']) {
    const before=data.getRequests.filter(url=>url.startsWith('/agents?')).length;
    await page.locator('#agent-search').fill(source);await page.waitForFunction(()=>!agentSearchTimer&&!!currentAgentQuery()?.error);
    assert.equal(await page.locator('#agent-search').getAttribute('aria-invalid'),'true');
    assert.equal(await page.locator('#agent-query-error').isVisible(),true);assert.match(await page.locator('#agents').textContent(),/Invalid search query/);
    assert.equal(await page.locator('#agents [data-agent]').count(),0);assert.equal(await page.locator('#page-overview [data-more=agentBrowser]').isVisible(),false);
    await page.evaluate(()=>refresh());assert.equal(await page.locator('#live-text').textContent(),'live');assert.equal(await page.locator('#connection-banner').isVisible(),false);
    assert.equal(data.getRequests.filter(url=>url.startsWith('/agents?')&&new URL(url,'http://test').searchParams.get('search')===source).length,0);
    assert.ok(data.getRequests.filter(url=>url.startsWith('/agents?')).length>=before,'ordinary unfiltered member pickers remain separate');
  }
  await page.locator('#clear-agent-filters').click();await page.waitForFunction(()=>!!currentAgentQuery()?.value&&!state.pages.agentBrowser.pending);
  assert.equal(await page.locator('#agent-search').getAttribute('aria-invalid'),'false');assert.equal(await page.locator('#agent-query-error').isVisible(),false);
  assert.equal(await page.locator('#agent-count').textContent(),'Showing 1 of 2 matches · 2 total');
}));

test('overview snapshot contention is retried as live churn rather than a connection outage',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Retained worker',state:'idle'}];
  await manualPolling(page);await reloadPage(page);
  await page.route('**/overview*',route=>route.fulfill({status:409,contentType:'application/json',body:JSON.stringify({error:'record changed; restart reading'})}));
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#connection-banner').isVisible(),false);
  assert.equal(await page.locator('#live-text').textContent(),'live');
  assert.match(await page.locator('[data-agent="1"]').textContent(),/Retained worker/);
}));

for(const theme of ['light','dark'])for(const width of [1600,1024,390,320])test(`workspace design has readable metadata and bounded views in ${theme} theme at ${width}px`,async()=>fixture(async(page,data)=>{
  await manualPolling(page);await page.setViewportSize({width,height:1000});await page.emulateMedia({colorScheme:theme});await reloadPage(page);
  assert.equal(await page.locator('html').getAttribute('data-theme'),theme);
  const capture=async name=>{
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true,`${name} does not widen the viewport`);
    assert.equal(await page.locator('dialog[open]').evaluateAll(nodes=>nodes.every(node=>{const box=node.getBoundingClientRect();return box.left>=0&&box.right<=innerWidth&&box.top>=0&&box.bottom<=innerHeight;})),true,`${name} keeps dialogs within the viewport`);
    if(process.env.ACOM_UI_SCREENSHOT_DIR&&[1600,390].includes(width)){
      fs.mkdirSync(process.env.ACOM_UI_SCREENSHOT_DIR,{recursive:true});
      await page.evaluate(()=>document.activeElement?.blur());
      await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`design-${name}-${theme}-${width}.png`),fullPage:name!=='conversation'&&!await page.locator('dialog[open]').count()});
    }
  };
  await capture('overview-empty');data.agents=designAgents();data.threads=[conversation([incoming(1,'The **boundary checks** are ready.\n\n- No missing records\n- No duplicated records'),{id:2,sender:0,at:1720000020,text:'Thanks. Please check the remaining page boundary.'}],{title:'Pagination review'})];
  await page.evaluate(()=>refresh());
  const metadata=await page.locator('.agent .meta,.agent .pill,.meter-label,.usage-heading span,.stat-note,.group-title,.panel-caption,button.small').evaluateAll(nodes=>nodes.filter(node=>node.checkVisibility()&&node.textContent.trim()).map(node=>({text:node.textContent.slice(0,60),size:parseFloat(getComputedStyle(node).fontSize)})));
  assert.ok(metadata.length>20,'check populated agent and overview metadata, not an empty shell');
  assert.deepEqual(metadata.filter(node=>node.size<12),[],'visible metadata and compact controls stay at least 12px');
  const surfaces=await page.evaluate(()=>['--bg','--panel','--surface'].map(name=>{const probe=document.createElement('span');probe.style.color=`var(${name})`;document.body.append(probe);const rgb=getComputedStyle(probe).color.match(/[\d.]+/g).slice(0,3).map(Number);probe.remove();return {name,spread:Math.max(...rgb)-Math.min(...rgb)};}));
  assert.ok(surfaces.every(surface=>surface.spread<=12),`workspace surfaces stay neutral rather than blue-tinted: ${JSON.stringify(surfaces)}`);
  const contrast=await page.locator('.agent .meta,.agent .pill,.agent-buttons button,.meter-label,.stat-label,.stat-note,.group-title,.sidebar-label,.project-banner code,.navigation button').evaluateAll(nodes=>{
    const rgb=value=>{const parts=value.match(/[\d.]+/g).map(Number);return [...parts.slice(0,3),parts[3]??1];};
    const blend=(foreground,background)=>foreground.slice(0,3).map((value,index)=>value*foreground[3]+background[index]*(1-foreground[3]));
    const luminance=color=>color.map(value=>{value/=255;return value<=.04045?value/12.92:((value+.055)/1.055)**2.4;}).reduce((sum,value,index)=>sum+value*[.2126,.7152,.0722][index],0);
    return nodes.filter(node=>node.checkVisibility()&&!node.disabled&&node.textContent.trim()).map(node=>{
      const ancestors=[];for(let parent=node;parent;parent=parent.parentElement)ancestors.unshift(parent);
      const background=ancestors.reduce((color,parent)=>blend(rgb(getComputedStyle(parent).backgroundColor),color),[255,255,255]);
      const foreground=blend(rgb(getComputedStyle(node).color),background),a=luminance(foreground),b=luminance(background);
      return {text:node.textContent.slice(0,60),ratio:(Math.max(a,b)+.05)/(Math.min(a,b)+.05)};
    });
  });
  assert.deepEqual(contrast.filter(node=>node.ratio<4.5),[],'metadata, state labels and enabled controls maintain normal-text contrast');
  await capture('overview');
  await page.locator('[data-action=details]').first().click();await (await visibleControl(page,'#agent-field-task')).waitFor();await capture('agent-details');
  for(const section of ['activity','usage','coordination','configuration']){await page.locator('#agent-tabs-'+section).click();await page.waitForFunction(()=>!agentLoading);await capture('agent-'+section);}
  await page.locator('#agent-dialog .dialog-close').click();
  await openLaunch(page);await capture('launch');await page.locator('#launch-dialog .dialog-close').click();
  await openSidebar(page);await page.locator('[data-page=settings]').click();await page.waitForFunction(()=>state.editor);await capture('settings');
  for(const section of ['application','storage','usage']){await openSidebar(page);await page.locator(`[data-page=${section}]`).click();await capture(section);}
  await openSidebar(page);await page.locator('[data-page=threads]').click();await page.locator('[data-thread="1"]').click();await page.locator('[data-message="2"]').waitFor();await capture('conversation');
}));

test('modal scrolling contains wheel gestures at both boundaries without moving the background', async () => fixture(async (page,data) => {
  data.agents=Array.from({length:35},(_,i)=>({id:i+1,project:projectId(1),name:`Worker ${i+1}`,state:'paused',task:i===9?'Detail line\n'.repeat(90):'Review the example'}));
  data.agentLogs[10]=Array.from({length:80},(_,i)=>`Activity ${i}`);
  await manualPolling(page); await page.setViewportSize({width:1280,height:720}); await reloadPage(page);
  await page.locator('[data-agent="10"] [data-action=details]').click(); await (await visibleControl(page,'#agent-field-task')).waitFor();
  const dialog=page.locator('#agent-dialog .agent-sections');
  assert.ok(await page.evaluate(()=>document.scrollingElement.scrollHeight>innerHeight),'the underlying page must genuinely be scrollable');
  assert.ok(await dialog.evaluate(node=>node.scrollHeight>node.clientHeight),'the detail modal must genuinely be scrollable');
  const background=await page.evaluate(()=>scrollY);
  assert.ok(background>0,'a downward-scrolled background also makes upward scroll leakage observable');
  const wheel=async (selector,delta)=>{
    const box=await page.locator(selector).boundingBox();
    await page.mouse.move(box.x+box.width-24,box.y+Math.min(90,box.height/2)); await page.mouse.wheel(0,delta); await page.waitForTimeout(160);
  };
  await dialog.evaluate(node=>{node.scrollTop=0;}); await wheel('#agent-dialog .agent-sections',450);
  assert.ok(await dialog.evaluate(node=>node.scrollTop>0),'wheel gestures still scroll modal content normally');
  assert.equal(await page.evaluate(()=>scrollY),background);
  await dialog.evaluate(node=>{node.scrollTop=node.scrollHeight;});
  await wheel('#agent-dialog .agent-sections',900);
  assert.equal(await page.evaluate(()=>scrollY),background,'a downward gesture at the modal end cannot scroll the document');
  await page.locator('#agent-tabs-activity').click();await page.waitForFunction(()=>agentLog&&!agentLoading);
  await page.locator('#agent-log').evaluate(node=>{node.scrollTop=node.scrollHeight;});
  await wheel('#agent-log',900);
  assert.equal(await page.evaluate(()=>scrollY),background,'nested output scroll boundaries cannot reach the document');
  await dialog.evaluate(node=>{node.scrollTop=0;});
  await wheel('#agent-dialog .agent-sections',-900);
  assert.equal(await page.evaluate(()=>scrollY),background,'an upward gesture at the modal start cannot scroll the document');
}));

test('modal dismissal stays accessible after scrolling and preserves native keyboard focus', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Long details',state:'paused',task:'Read this long detail\n'.repeat(90)}];
  await manualPolling(page); await page.setViewportSize({width:1280,height:720}); await reloadPage(page);
  const trigger=page.locator('[data-agent="1"] [data-action=details]');
  await trigger.click(); await (await visibleControl(page,'#agent-field-task')).waitFor();
  const dialog=page.locator('#agent-dialog'), close=dialog.locator('.dialog-close');
  assert.equal(await close.count(),1,'each modal has one always-accessible close control');
  assert.match(await close.getAttribute('aria-label'),/^Close\b/);
  for(const id of ['agent-subscription-items','agent-diagnostics-items','agent-lifecycle-items']) {
    const region=page.locator(`#${id}`);
    assert.equal(await region.getAttribute('role'),'region'); assert.equal(await region.getAttribute('tabindex'),'0');
    assert.ok((await region.getAttribute('aria-label'))?.trim(),'nested activity regions have names for keyboard and screen-reader navigation');
  }
  await page.locator('#agent-dialog .agent-sections').evaluate(node=>{node.scrollTop=node.scrollHeight;});
  const bounds=await dialog.boundingBox(), button=await close.boundingBox();
  assert.ok(button.y>=bounds.y&&button.y+button.height<=bounds.y+Math.min(bounds.height,70),'Close stays in the modal’s top-right corner while its content scrolls');
  assert.ok(button.x+button.width>=bounds.x+bounds.width-70);
  await close.click(); assert.equal(await dialog.isVisible(),false);
  assert.equal(await trigger.evaluate(node=>document.activeElement===node),true,'closing restores focus to the launching control');
  await trigger.click(); await page.keyboard.press('Escape'); assert.equal(await dialog.isVisible(),false);
  assert.equal(await trigger.evaluate(node=>document.activeElement===node),true,'Escape preserves native focus restoration');
  assert.deepEqual(data.requests,[],'dismissing a detail modal never mutates an agent');
}));

test('modal backdrop dismissal ignores inside interactions and drags that began in content', async () => fixture(async (page,data) => {
  await manualPolling(page); await reloadPage(page); await openLaunch(page);
  const dialog=page.locator('#launch-dialog');
  await (await visibleControl(page,'#launch-form [name=task]')).fill('Keep this unsubmitted task');
  await page.locator('#launch-title').click(); assert.equal(await dialog.isVisible(),true);
  const title=await page.locator('#launch-title').boundingBox();
  await page.mouse.move(title.x+15,title.y+title.height/2); await page.mouse.down(); await page.mouse.move(5,5); await page.mouse.up();
  assert.equal(await dialog.isVisible(),true,'text selection ending on the backdrop must not dismiss a modal');
  await page.mouse.click(5,5); assert.equal(await dialog.isVisible(),false,'a complete backdrop click dismisses the modal');
  assert.deepEqual(data.requests,[],'backdrop dismissal must not submit the form');
  await openLaunch(page);
  assert.equal(await page.locator('#launch-form [name=task]').inputValue(),'Keep this unsubmitted task','dismissing and reopening does not erase entered form data');
}));

test('closing a nested modal restores its parent without unlocking or dismissing it', async () => fixture(async (page,data) => {
  await manualPolling(page); await reloadPage(page);
  await page.locator('[data-open=project-dialog]:visible').click();
  await (await visibleControl(page,'#project-form [name=path]')).fill('/projects/unsubmitted');
  await page.locator('#browse-project').click(); await page.locator('#folder-dialog').waitFor();
  await page.locator('#folder-dialog .dialog-close').click();
  assert.equal(await page.locator('#folder-dialog').isVisible(),false);
  assert.equal(await page.locator('#project-dialog').isVisible(),true);
  assert.equal(await page.locator('#browse-project').evaluate(node=>document.activeElement===node),true);
  assert.equal(await page.locator('#project-form [name=path]').inputValue(),'/projects/unsubmitted');
  await page.locator('#browse-project').click(); await page.keyboard.press('Escape');
  assert.equal(await page.locator('#folder-dialog').isVisible(),false);
  assert.equal(await page.locator('#project-dialog').isVisible(),true);
  await page.mouse.click(5,5); assert.equal(await page.locator('#project-dialog').isVisible(),false);
  assert.deepEqual(data.requests,[]);
}));

test('section navigation is keyboard accessible and retains drafts, read-only access and hidden validation',async()=>fixture(async(page,data)=>{
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=settings]').click();
  const models=page.locator('#settings-jump-models');
  assert.equal(await page.locator('#settings-jump').getAttribute('aria-orientation'),'vertical');
  await models.focus();await models.press('ArrowDown');
  assert.equal(await page.locator('#settings-jump-limits').getAttribute('aria-selected'),'true');
  assert.equal(await page.locator('#settings-jump-limits').evaluate(node=>document.activeElement===node),true);
  await page.locator('[data-limit=active] [name=soft]').fill('4');
  await page.locator('#settings-jump-behavior').click();await page.locator('[name=max_lock_ttl_secs]').fill('0');
  await page.locator('#settings-jump-models').click();await page.locator('[form=settings-form]').click();
  assert.equal(await page.locator('#settings-jump-behavior').getAttribute('aria-selected'),'true','invalid hidden fields reveal their section');
  assert.equal(data.requests.length,0,'invalid drafts never reach the server');
  await page.locator('[name=max_lock_ttl_secs]').fill('900');
  await page.locator('[data-page=application]').click();await page.locator('[data-page=settings]').click();
  await page.locator('#settings-jump-limits').click();assert.equal(await page.locator('[data-limit=active] [name=soft]').inputValue(),'4');
  await page.evaluate(()=>refresh());assert.equal(await page.locator('[data-limit=active] [name=soft]').inputValue(),'4');
  await page.locator('#config-select').selectOption('default');
  await page.locator('#settings-jump-prompts').click();
  assert.equal(await page.locator('[name=prompt_launch]').isVisible(),true);
  assert.equal(await page.locator('[name=prompt_launch]').isDisabled(),true);
  assert.equal(await page.locator('#settings-jump-prompts').isEnabled(),true,'read-only does not disable navigation');
}));

test('Jump to handles keyboard selection, empty results and a narrow viewport',async()=>fixture(async(page)=>{
  await page.setViewportSize({width:320,height:650});
  const open=page.locator('#jump-open'),dialog=page.locator('#jump-dialog'),query=dialog.getByRole('combobox');
  assert.ok(await page.locator('.top').evaluate(el=>el.scrollWidth<=el.clientWidth+1));
  await open.click();await query.fill('not-a-real-view');
  assert.equal(await dialog.getByRole('option').count(),0);
  await query.press('Enter');assert.ok(await dialog.isVisible());
  await query.fill('settings');
  const selected=()=>query.evaluate(el=>document.getElementById(el.getAttribute('aria-activedescendant'))?.textContent);
  const initial=await selected();await query.press('ArrowDown');assert.notEqual(await selected(),initial);
  await query.press('ArrowUp');assert.equal(await selected(),initial);
  assert.ok(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth+1));
  await query.press('Escape');assert.equal(await dialog.isVisible(),false);
  assert.ok(await open.evaluate(button=>document.activeElement===button));
  await open.click();assert.equal(await query.inputValue(),'');
  await query.fill('archives');await query.press('Enter');
  assert.ok(await page.locator('#page-storage').isVisible());
  assert.equal(await page.locator('#storage-status').textContent(),'Not calculated yet.');
}));

test('phone dock switches primary views and More preserves drawer keyboard access', async()=>fixture(async(page,data)=>{
  data.threads=[conversation([])];await manualPolling(page);await page.setViewportSize({width:390,height:844});await reloadPage(page);
  const dock=page.locator('.mobile-dock');
  assert.equal(await dock.isVisible(),true);
  assert.equal(await page.locator('#workspace-project').isVisible(),true,'the selected project remains identifiable on a phone');
  for(const route of ['overview','threads','usage'])assert.equal(await dock.locator(`[data-dock-page=${route}]`).isVisible(),true);
  await dock.locator('[data-dock-page=threads]').click();
  assert.equal(await page.locator('#page-threads').evaluate(node=>node.classList.contains('active')),true);
  assert.equal(await dock.locator('[data-dock-page=threads]').getAttribute('aria-current'),'page');
  await dock.locator('#mobile-more').click();
  const drawer=page.getByRole('dialog',{name:'Workspace navigation'});
  assert.equal(await drawer.isVisible(),true);
  assert.equal(await dock.evaluate(node=>node.inert),true);
  await page.keyboard.press('Escape');
  assert.equal(await page.locator('#mobile-more').evaluate(node=>node===document.activeElement),true);
  assert.equal(await dock.evaluate(node=>node.inert),false);
  await dock.locator('#mobile-more').click();
  assert.equal(await drawer.locator('#project-select').isVisible(),true,'More keeps the project switcher reachable');
  await drawer.locator('[data-page=settings]').click();
  assert.equal(await dock.locator('#mobile-more').evaluate(node=>node.classList.contains('contains-current')),true,'secondary views are represented in the dock');
  await dock.locator('[data-dock-page=usage]').click();
  assert.equal(await page.locator('#page-usage').evaluate(node=>node.classList.contains('active')),true);
  await page.setViewportSize({width:320,height:568});
  await dock.locator('[data-dock-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form button[type=submit]').waitFor();
  assert.equal(await dock.isVisible(),false,'the dock yields reading space in a short conversation');
  const clearance=await page.evaluate(()=>({
    composer:document.querySelector('#message-form button[type=submit]').getBoundingClientRect().bottom,
    viewport:innerHeight,
  }));
  assert.ok(clearance.composer<=clearance.viewport,`composer must remain in the viewport: ${JSON.stringify(clearance)}`);
  await page.locator('#back-to-threads').click();
  assert.equal(await dock.isVisible(),true,'Back restores primary navigation');
  await dock.locator('#mobile-all-projects-link').click();
  await page.waitForURL(url=>!url.searchParams.has('project'));
  assert.equal(await dock.locator('#mobile-all-projects-link').getAttribute('aria-current'),'page');
  assert.equal(await dock.locator('[data-dock-page=overview]').isVisible(),false,'project routes are hidden until a project is selected');
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
}));
