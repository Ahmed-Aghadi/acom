const {
  test, assert, path, projectId, configId, catalog, settings, fixture, reloadPage, visibleControl,
  openLaunch, openSidebar, openProjectManagement, openProjectBulk, openGlobalActions, saveSettings,
  conversation, holdRequest, manualPolling, openVisualFilters, addVisualCondition, applyVisualFilters,
  designAgents
} = require('./helpers.cjs');

test('global server settings are independent of Default, project selection and project configuration saves',async()=>fixture(async(page,data)=>{
  data.projects[0].config=configId(1);
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=application]').click();
  await page.waitForFunction(()=>serverSettings.value);
  const usage=page.locator('#server-settings-form [name=usage_poll_secs]'),sampling=page.locator('#server-settings-form [name=metrics_sample_secs]'),save=page.locator('[form=server-settings-form]');
  assert.equal(await page.locator('[form=settings-form]').isDisabled(),true);
  assert.equal(await save.isDisabled(),true);
  await usage.fill('45');await sampling.fill('3');
  await page.locator('#project-select').selectOption(projectId(2));await page.waitForFunction(()=>state.selectedProject===projectId(2)&&refreshPending===0);
  assert.equal(await usage.inputValue(),'45','global drafts survive project switches');
  assert.equal(await sampling.inputValue(),'3');
  await save.click();await page.waitForFunction(()=>!serverSettings.saving&&!serverSettings.dirty);
  assert.deepEqual(data.globalSettings,{usage_poll_secs:45,metrics_sample_secs:3});
  assert.deepEqual(data.requests,[{url:'/global-settings',method:'PUT',body:{if_settings:{usage_poll_secs:120,metrics_sample_secs:5},settings:{usage_poll_secs:45,metrics_sample_secs:3}}}]);
  assert.equal(Object.hasOwn(data.settings,'usage_poll_secs'),false);
  assert.equal(await save.isDisabled(),true);
  await usage.fill('60');await usage.fill('45');assert.equal(await save.isDisabled(),true,'reverting a draft disables Save');
  await reloadPage(page);await page.locator('[data-page=application]').click();await page.waitForFunction(()=>serverSettings.value);
  assert.equal(await usage.inputValue(),'45');
}));

test('server settings show a retry after a failed load and leave space between status and actions',async()=>fixture(async(page,data)=>{
  data.globalSettingsError='Temporarily unavailable';
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=application]').click();
  const retry=page.getByRole('button',{name:'Retry loading'});await retry.waitFor();
  assert.equal(await page.locator('[name=usage_poll_secs]').inputValue(),'');
  assert.equal(await page.locator('#server-settings-defaults').isDisabled(),true);
  delete data.globalSettingsError;await retry.click();
  await page.waitForFunction(()=>serverSettings.value);
  for(const width of [1280,320]) {
    await page.setViewportSize({width,height:800});
    const gap=await page.locator('#server-settings-status').evaluate(status=>{
      const text=status.getBoundingClientRect(),actions=status.nextElementSibling.getBoundingClientRect();
      return Math.max(actions.left-text.right,actions.top-text.bottom);
    });
    assert.ok(gap>=12,`Status and actions at ${width}px have a ${gap}px gap`);
  }
}));

test('server settings refuse another tab’s stale draft between polls',async()=>fixture(async(page,data)=>{
  const other=await page.context().newPage();
  try {
    await manualPolling(page);await reloadPage(page);await manualPolling(other);await other.goto(page.url());
    for(const tab of [page,other]) {
      await tab.locator('[data-page=application]').click();await tab.waitForFunction(()=>serverSettings.value&&!serverSettings.loading);
    }
    await page.locator('[name=usage_poll_secs]').fill('45');await other.locator('[name=metrics_sample_secs]').fill('15');
    await page.locator('[form=server-settings-form]').click();await page.waitForFunction(()=>!serverSettings.saving);
    await other.locator('[form=server-settings-form]').click();await other.waitForFunction(()=>serverSettings.conflict);
    assert.deepEqual(data.globalSettings,{usage_poll_secs:45,metrics_sample_secs:5});
    assert.equal(await other.locator('[name=metrics_sample_secs]').inputValue(),'15');
    assert.equal(await other.locator('[form=server-settings-form]').isDisabled(),true);
    await other.getByRole('button',{name:'Discard changes'}).click();await other.waitForFunction(()=>!serverSettings.loading);
    assert.equal(await other.locator('[name=usage_poll_secs]').inputValue(),'45');
  } finally {await other.close();}
}));

test('global settings detect external edits without replacing a draft or accepting a stale overwrite',async()=>fixture(async(page,data)=>{
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=application]').click();await page.waitForFunction(()=>serverSettings.value);
  await (await visibleControl(page,'#server-settings-form [name=usage_poll_secs]')).fill('60');
  data.globalSettings.usage_poll_secs=90;await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#server-settings-form [name=usage_poll_secs]').inputValue(),'60');
  assert.match(await page.locator('#server-settings-status').textContent(),/changed elsewhere/);
  assert.equal(await page.locator('#server-settings-defaults').isDisabled(),true);
  assert.equal(await page.locator('[form=server-settings-form]').isDisabled(),true);
  await page.locator('#server-settings-form').evaluate(form=>form.dispatchEvent(new Event('submit',{cancelable:true,bubbles:true})));
  assert.equal(data.requests.length,0);
  await (await visibleControl(page,'#server-settings-reset')).click();
  await page.waitForFunction(()=>!serverSettings.loading&&!serverSettings.conflict);
  assert.equal(await page.locator('#server-settings-form [name=usage_poll_secs]').inputValue(),'90');
}));

test('global settings writes remain single-flight, preserve failed drafts and enforce numeric form bounds',async()=>fixture(async(page,data)=>{
  await manualPolling(page);await reloadPage(page);await page.locator('[data-page=application]').click();await page.waitForFunction(()=>serverSettings.value);
  const usage=page.locator('#server-settings-form [name=usage_poll_secs]'),sampling=page.locator('#server-settings-form [name=metrics_sample_secs]'),save=page.locator('[form=server-settings-form]');
  await usage.fill('0');await save.click();assert.equal(data.requests.length,0);
  await usage.fill('45');await sampling.fill('0');await save.click();assert.equal(data.requests.length,0);
  await sampling.fill('2');
  const held=await holdRequest(page,'**/global-settings','PUT');
  await save.click();await held.started;
  await page.evaluate(()=>refresh());
  assert.equal(await save.isDisabled(),true);assert.equal(await usage.isDisabled(),true);
  await page.locator('#server-settings-form').evaluate(form=>form.dispatchEvent(new Event('submit',{cancelable:true,bubbles:true})));
  data.globalSettingsError='Settings store unavailable';held.release();await held.remove();
  await page.waitForFunction(()=>!serverSettings.saving);
  assert.equal(await usage.inputValue(),'45');assert.equal(await sampling.inputValue(),'2');
  assert.equal(await page.evaluate(()=>serverSettings.dirty),true);
  assert.match(await page.locator('#server-settings-status').textContent(),/unavailable/);
  await page.evaluate(()=>refresh());assert.equal(data.requests.filter(request=>request.url==='/global-settings').length,1,'failed writes are never retried automatically');
}));

test('saved configurations offer new catalog choices without opting in automatically', async () => fixture(async (page, data) => {
  const astra = { id: 'gpt-6.3-astra', name: 'GPT-6.3 Astra', efforts: ['low', 'medium', 'high', 'xhigh', 'max', 'ultra', 'persistent'] };
  await page.route('**/catalog*', route => route.fulfill({json: {...catalog, codex: [astra, ...catalog.codex]}}));
  await reloadPage(page);
  await page.locator('[data-page="settings"]').click();
  const root = page.locator('[data-harness="codex"]');
  await (await visibleControl(page,root.locator('.model-picker summary'))).click();
  const model = root.locator('[name=allowed_model][value="gpt-6.3-astra"]');
  const effort = root.locator('[name=allowed_effort][value=persistent]');
  assert.equal(await model.isChecked(), false);
  assert.equal(await effort.isChecked(), false);
  await model.check();
  await effort.check();
  assert.equal(await root.locator('[name=effort] option[value=persistent]').count(), 0);
  await root.locator('[name=model]').selectOption(astra.id);
  await root.locator('[name=effort]').selectOption('persistent');
  await saveSettings(page);
  assert.equal(data.settings.harnesses.codex.model, astra.id);
  assert.equal(data.settings.harnesses.codex.effort, 'persistent');
}));

test('custom launch uses the full ID without mutating settings', async () => fixture(async (page, data) => {
  await openLaunch(page);
  await page.locator('#launch-harness').selectOption('codex');
  await page.locator('#launch-model').selectOption('__custom__');
  await page.locator('#launch-custom-model').fill('gpt-new-release');
  await (await visibleControl(page,'#launch-form [name=task]')).fill('Test a new model');
  await page.locator('#launch-form button.primary').click();
  await page.waitForFunction(() => !document.querySelector('#launch-dialog').open);
  assert.equal(data.settings.harnesses.codex.models.includes('gpt-new-release'), false);
  assert.equal(data.requests.filter(r => r.url.startsWith('/configs')).length, 0);
  assert.equal(data.requests.at(-1).body.model, 'gpt-new-release');
  assert.equal(data.requests.at(-1).body.harness, 'codex');
  assert.equal('custom_model' in data.requests.at(-1).body, false);
}));

test('a delayed project removal preserves another project selection and unsaved settings', async () => fixture(async (page, data) => {
  let release, started;
  const gate = new Promise(resolve => { release = resolve; });
  const pending = new Promise(resolve => { started = resolve; });
  await page.route(`**/projects/${projectId(1)}/remove`, async route => { started(); await gate; await route.continue(); });
  try {
    await openProjectManagement(page);
    await page.locator('#remove-project').click();
    await pending;
    await page.locator('#project-select').selectOption(projectId(2));
    await page.locator('[data-page=settings]').click();
    await (await visibleControl(page,'[name=max_lock_ttl_secs]')).fill('777');
    const response = page.waitForResponse(response => response.url().endsWith(`/projects/${projectId(1)}/remove`));
    release();
    await response;
    await page.waitForFunction(() => !state.projects.some(project => project.id === projectId(1)) && refreshPending === 0);
    assert.equal(await page.locator('#project-select').inputValue(), projectId(2));
    assert.equal(await page.locator('[name=max_lock_ttl_secs]').inputValue(), '777');
    assert.equal(await page.locator('#settings-save-state').textContent(), 'Unsaved changes');
    assert.deepEqual(data.requests.map(request => request.url), [`/projects/${projectId(1)}/remove`]);
  } finally { release(); }
}));

test('settings preserve quoted argument boundaries and reject unclosed quotes', async () => fixture(async (page, data) => {
  const flags = ['--allowedTools', 'Bash(cargo *)', '--config', 'key="quoted"', 'back\\slash'];
  data.settings.harnesses.claude.flags = flags;
  await reloadPage(page);
  await page.locator('[data-page="settings"]').click();
  const input = page.locator('[data-harness=claude] [name=flags]');
  await input.waitFor();
  assert.equal(await page.locator('[form=settings-form]').isDisabled(), true);
  await page.locator('#settings-jump-prompts').click();
  await (await visibleControl(page,'[name=prompt_launch]')).fill('Changed launch guidance');
  await saveSettings(page);
  assert.deepEqual(data.settings.harnesses.claude.flags, flags);
  const writes = data.requests.length;
  await page.locator('#settings-jump-models').click();
  await (await visibleControl(page,input)).fill('--allowedTools "unclosed');
  await (await visibleControl(page,'[form="settings-form"]')).click();
  await page.waitForFunction(() => document.querySelector('#toast').textContent === 'Unclosed quote in launch flags.');
  assert.equal(data.requests.length, writes);
  assert.equal(await page.locator('[form="settings-form"]').isEnabled(), true);
}));

test('replacement, limit and crash reasons remain visible with matching controls', async () => fixture(async (page, data) => {
  data.agents = [
    { id: 1, name: 'Replaced agent', project:projectId(1), state: 'replaced', problem: 'Prior stream failure <example>', harness: 'codex', model: 'gpt-6.1-sol', effort: 'medium' },
    { id: 2, name: 'Limit agent', project:projectId(1), state: 'paused', pause_reason: 'limit', problem: 'Usage limit reached' },
    { id: 3, name: 'Crash agent', project:projectId(1), state: 'crashed', problem: 'Stream disconnected' },
  ];
  await reloadPage(page);
  await page.locator('[data-agent="1"]').waitFor();
  assert.equal(await page.locator('[data-agent="1"] .problem').textContent(), 'Previous crash: Prior stream failure <example>');
  assert.deepEqual(await page.locator('[data-agent="1"] [data-action]').evaluateAll(buttons => buttons.map(button => button.dataset.action)), ['details']);
  assert.equal(await page.locator('[data-agent="1"] .pill').textContent(), 'replaced');
  assert.equal(await page.locator('[data-agent="2"] .problem').textContent(), 'Usage limit: Usage limit reached');
  assert.equal(await page.locator('[data-agent="3"] .problem').textContent(), 'Crashed: Stream disconnected');
}));

test('project identity and settings fit a narrow screen', async () => fixture(async (page, data) => {
  data.projects[0].path = '/projects/' + 'long-folder-name-'.repeat(10);
  await page.setViewportSize({ width: 390, height: 844 });
  await reloadPage(page);
  await openProjectManagement(page);
  assert.ok(await page.locator('#project-select').evaluate(node=>node.clientWidth>=140));
  assert.ok(await page.locator('.project-actions button').first().evaluate(node=>node.clientWidth>=60));
  await page.locator('[data-page=settings]').click();
  await page.locator('[data-harness=codex]').waitFor();
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await openLaunch(page);
  assert.ok(await page.evaluate(() => document.querySelector('#launch-dialog').scrollWidth <= document.querySelector('#launch-dialog').clientWidth));
}));

test('named configs can be saved, reused, renamed and removed only when unused', async () => fixture(async (page, data) => {
  await page.locator('[data-page=settings]').click();
  await (await visibleControl(page,'[data-limit=active] [name=hard]')).fill('12');
  await page.locator('#save-config-as').click();
  await (await visibleControl(page,'#config-form button.primary')).click();
  assert.equal(await page.locator('#config-dialog').isVisible(), true);
  await page.locator('[data-close=config-dialog]:not(.dialog-close)').click();
  assert.equal(data.requests.length, 0);
  assert.equal(await page.locator('[data-limit=active] [name=hard]').inputValue(), '12');
  await page.locator('#save-config-as').click();
  await (await visibleControl(page,'#config-form [name=name]')).fill('Large jobs');
  await (await visibleControl(page,'#config-form button.primary')).click();
  await page.waitForFunction(() => !document.querySelector('#config-dialog').open);
  assert.equal(data.projects[0].config, configId(3));
  assert.equal(data.configs[2].settings.limits.active.hard, 12);
  assert.equal(data.settings.limits.active.hard, 8);
  assert.equal(await page.locator('#remove-config').isDisabled(), true);
  await page.locator('#project-select').selectOption(projectId(2));
  await page.waitForFunction(() => document.querySelector('#config-select')?.value === configId(2));
  await (await visibleControl(page,'#config-select')).selectOption(configId(3));
  await saveSettings(page);
  assert.deepEqual(data.projects.map(p => p.config), [configId(3),configId(3)]);
  await (await visibleControl(page,'[name=config_name]')).fill('Bigger jobs');
  await saveSettings(page);
  assert.equal(data.configs[2].name, 'Bigger jobs');
  for (const project of [projectId(1),projectId(2)]) {
    await page.locator('#project-select').selectOption(project);
    await page.waitForFunction(() => !!document.querySelector('#config-select'));
    await (await visibleControl(page,'#config-select')).selectOption(configId(1));
    await saveSettings(page);
  }
  await (await visibleControl(page,'#config-select')).selectOption(configId(3));
  assert.equal(await page.locator('#remove-config').isEnabled(), true);
  page.once('dialog', d => d.accept()); await page.locator('#remove-config').click();
  await page.waitForFunction(() => !document.querySelector(`#config-select option[value="${configId(3)}"]`));
  assert.equal(data.configs.length, 2);
  assert.equal(await page.locator('#remove-config').count(), 0);
}));

test('partial Save as new config retries only its missing project binding',async()=>fixture(async(page,data)=>{
  let bindings=0;
  await page.route(`**/projects/${projectId(1)}/config`,route=>{
    bindings++;
    return bindings===1?route.fulfill({status:503,json:{error:'Synthetic binding failure'}}):route.continue();
  });
  await page.locator('[data-page=settings]').click();
  await (await visibleControl(page,'[data-limit=active] [name=hard]')).fill('12');
  await page.locator('#save-config-as').click();
  await (await visibleControl(page,'#config-form [name=name]')).fill('Synthetic large jobs');
  await (await visibleControl(page,'#config-form button.primary')).click();
  await page.locator('#toast').filter({hasText:'created, but project application could not be confirmed'}).waitFor();
  assert.equal(data.configs.length,3);
  assert.equal(data.projects[0].config,configId(2));
  assert.equal(await page.locator('#config-dialog').isVisible(),false);
  assert.equal(await page.locator('#config-select').inputValue(),configId(3));
  assert.equal(await page.locator('[form=settings-form]').innerText(),'Apply configuration');
  await page.locator('[form=settings-form]').click();
  await page.locator('#toast').filter({hasText:'Settings saved'}).waitFor();
  assert.equal(data.projects[0].config,configId(3));
  assert.equal(data.configs.length,3);
  assert.equal(bindings,2);
  assert.equal(data.requests.filter(request=>request.url==='/configs'&&request.method==='POST').length,1);
}));

test('cross-field safeguard error reveals and focuses its input across settings tabs',async()=>fixture(async(page,data)=>{
  await page.locator('[data-page=settings]').click();
  await page.locator('#settings-jump-limits').click();
  const details=page.locator('#settings-limits details').filter({has:page.locator('[name=max_agents_created]')});
  await (await visibleControl(page,details.locator(':scope > summary'))).click();
  await details.locator('[data-crash-provider=claude] [name=failures]').fill('3');
  await page.locator('#settings-jump-prompts').click();
  await page.locator('[form=settings-form]').click();
  await page.locator('#toast').filter({hasText:'both a failure count and a window'}).waitFor();
  assert.equal(await page.locator('#settings-jump-limits').getAttribute('aria-selected'),'true');
  const missing=details.locator('[data-crash-provider=claude] [name=window_secs]');
  assert.equal(await missing.isVisible(),true);
  assert.equal(await missing.evaluate(input=>input===document.activeElement),true);
  assert.equal(data.requests.length,0);
  await missing.fill('3600');
  await page.locator('[form=settings-form]').click();
  await page.locator('#toast').filter({hasText:'Settings saved'}).waitFor();
  assert.equal(data.settings.limits.provider_crashes.claude.window_secs,3600);
}));

test('partial shared edit keeps committed settings and retries only a changed project binding',async()=>fixture(async(page,data)=>{
  data.configs.push({id:configId(3),name:'Alternate',settings:settings()});
  await reloadPage(page);
  await page.locator('[data-page=settings]').click();
  await (await visibleControl(page,'#config-select')).selectOption(configId(3));
  await (await visibleControl(page,'[data-limit=active] [name=hard]')).fill('12');
  let bindings=0;
  await page.route(`**/projects/${projectId(1)}/config`,route=>{
    bindings++;
    return bindings===1?route.fulfill({status:503,json:{error:'Synthetic binding failure'}}):route.continue();
  });
  await page.locator('[form=settings-form]').click();
  await page.locator('#toast').filter({hasText:'saved, but project application could not be confirmed'}).waitFor();
  assert.equal(data.configs[2].settings.limits.active.hard,12);
  assert.equal(data.projects[0].config,configId(2));
  assert.equal(await page.locator('#settings-save-state').textContent(),'Selection not applied');
  await page.locator('[form=settings-form]').click();
  await page.locator('#toast').filter({hasText:'Settings saved'}).waitFor();
  assert.equal(data.projects[0].config,configId(3));
  assert.equal(bindings,2);
  assert.equal(data.requests.filter(request=>request.url===`/configs/${configId(3)}`&&request.method==='PUT').length,1);
}));

test('editing an already applied shared config avoids an unrelated binding write',async()=>fixture(async(page,data)=>{
  await page.locator('[data-page=settings]').click();
  await (await visibleControl(page,'[data-limit=active] [name=hard]')).fill('12');
  await saveSettings(page);
  assert.equal(data.settings.limits.active.hard,12);
  assert.equal(data.requests.filter(request=>request.url===`/projects/${projectId(1)}/config`).length,0);
}));

test('duplicate config names keep the draft and dialog for correction', async () => fixture(async (page, data) => {
  await page.locator('[data-page=settings]').click();
  await (await visibleControl(page,'[data-limit=active] [name=hard]')).fill('9');
  await page.locator('#save-config-as').click();
  await (await visibleControl(page,'#config-form [name=name]')).fill('Default');
  await (await visibleControl(page,'#config-form button.primary')).click();
  await page.waitForFunction(() => document.querySelector('#toast').textContent.includes('already exists'));
  assert.equal(await page.locator('#config-dialog').isVisible(), true);
  assert.equal(await page.locator('#config-form button.primary').isEnabled(), true);
  assert.equal(await page.locator('[data-limit=active] [name=hard]').inputValue(), '9');
  assert.equal(data.configs.length, 2);
  assert.equal(data.projects[0].config, configId(2));
}));

test('project/config switches ask before discarding drafts, and cancelled switches keep them', async () => fixture(async page => {
  await page.locator('[data-page=settings]').click();
  await (await visibleControl(page,'[data-limit=active] [name=hard]')).fill('9');
  for (const selector of ['#project-select', '#config-select']) {
    page.once('dialog', d => d.dismiss());
    await page.locator(selector).selectOption(selector === '#project-select' ? projectId(2) : 'custom');
    assert.equal(await page.locator(selector).inputValue(), selector === '#project-select' ? projectId(1) : configId(2));
    assert.equal(await page.locator('[data-limit=active] [name=hard]').inputValue(), '9');
  }
  page.once('dialog', d => d.accept());
  await page.locator('#project-select').selectOption(projectId(2));
  await page.waitForFunction(() => document.querySelector('[data-limit=active] [name=hard]')?.value === '8');
}));

test('config selection alone survives polling and switches without discard confirmations', async () => fixture(async (page, data) => {
  let dialogs = 0;
  page.on('dialog', dialog => { dialogs++; dialog.dismiss(); });
  await page.locator('[data-page=settings]').click();
  for (const config of [1,2,1,2,1].map(configId)) {
    await (await visibleControl(page,'#config-select')).selectOption(config);
    await page.evaluate(() => refresh());
    assert.equal(await page.locator('#config-select').inputValue(), config);
    assert.equal(await page.evaluate(() => state.editor.dirty), false);
  }
  assert.equal(dialogs, 0);
  assert.equal(data.requests.length, 0, 'selection requires explicit Save to apply');
  assert.equal(await page.locator('[form=settings-form]').isEnabled(), true);
  await saveSettings(page);
  assert.equal(data.projects[0].config, configId(1));
  assert.deepEqual(data.requests, [{url:`/projects/${projectId(1)}/config`,method:'PUT',body:{config:configId(1)}}]);
  assert.equal(await page.locator('[form=settings-form]').isDisabled(), true);
  await (await visibleControl(page,'#config-select')).selectOption(configId(2));
  await (await visibleControl(page,'#config-select')).selectOption(configId(1));
  assert.equal(dialogs, 0);
  assert.equal(await page.locator('[form=settings-form]').isDisabled(), true);
}));

test('loading a configuration locks dependent editing and survives polling without saving the previous shared config', async () => fixture(async (page, data) => {
  await manualPolling(page);
  const next=settings(); next.prompts.launch='x'.repeat(20000); next.max_lock_ttl_secs=1234;
  data.configs.push({id:configId(3),name:'Large config',settings:next});
  await reloadPage(page); await page.locator('[data-page=settings]').click();
  const pending=await holdRequest(page,`**/configs/${configId(3)}*`,'GET');
  try {
    await (await visibleControl(page,'#config-select')).selectOption(configId(3)); await pending.started;
    assert.match(await page.locator('#settings-save-state').textContent(),/loading.*config/i);
    for(const selector of ['[name=max_lock_ttl_secs]','[name=config_name]','#save-config-as','#remove-config','[form=settings-form]'])assert.equal(await page.locator(selector).isDisabled(),true,selector);
    assert.equal(await page.locator('#config-select').isEnabled(),true);
    assert.equal(await page.locator('#project-select').isEnabled(),true);
    const input=await page.locator('[name=max_lock_ttl_secs]').elementHandle();
    data.projects[0].name='Updated project'; await page.evaluate(()=>refresh());
    assert.equal(await page.locator('[name=max_lock_ttl_secs]').evaluate((node,previous)=>node===previous,input),true,'polling preserves the loading editor DOM');
    assert.equal(await page.locator('[name=max_lock_ttl_secs]').isDisabled(),true);
    assert.equal(await page.evaluate(()=>state.editor.dirty),false,'loading is not an edit');
    await page.locator('#save-config-as').dispatchEvent('click');
    await page.locator('#remove-config').dispatchEvent('click');
    await page.locator('#settings-form').dispatchEvent('submit');
    await page.locator('#config-form').dispatchEvent('submit');
    assert.equal(await page.locator('#config-dialog').isVisible(),false);
    assert.deepEqual(data.requests,[],'forced events cannot mutate the previous config');
    pending.release(); await pending.remove();
    await page.waitForFunction(()=>state.editor.config===configId(3));
    assert.equal(await page.locator('[name=max_lock_ttl_secs]').inputValue(),'1234');
    assert.equal(await page.locator('[name=max_lock_ttl_secs]').isEnabled(),true);
    await (await visibleControl(page,'[name=max_lock_ttl_secs]')).fill('777'); await saveSettings(page);
    assert.equal(data.configs.find(config=>config.id===configId(2)).settings.max_lock_ttl_secs,900);
    assert.equal(data.configs.find(config=>config.id===configId(3)).settings.max_lock_ttl_secs,777);
    assert.equal(data.projects[0].config,configId(3));
  } finally {pending.release();await pending.remove();}
}));

test('a forced submit during configuration loading never writes the previously selected shared config', async () => fixture(async (page, data) => {
  await manualPolling(page);
  const next=settings();next.prompts.launch='x'.repeat(20000);
  data.configs.push({id:configId(3),name:'Large config',settings:next});
  await reloadPage(page);await page.locator('[data-page=settings]').click();
  const pending=await holdRequest(page,`**/configs/${configId(3)}*`,'GET');
  try {
    await (await visibleControl(page,'#config-select')).selectOption(configId(3));await pending.started;
    await page.locator('[name=max_lock_ttl_secs]').evaluate(input=>{input.value='777';input.dispatchEvent(new Event('input',{bubbles:true}));});
    await page.locator('#settings-form').dispatchEvent('submit');
    await page.waitForTimeout(100);
    assert.deepEqual(data.requests,[]);
    assert.equal(data.configs.find(config=>config.id===configId(2)).settings.max_lock_ttl_secs,900);
    assert.equal(await page.locator('[form=settings-form]').isDisabled(),true);
    pending.release();await pending.remove();await page.waitForFunction(()=>state.editor.config===configId(3));
    assert.equal(await page.locator('[name=max_lock_ttl_secs]').inputValue(),'900');
  } finally {pending.release();await pending.remove();}
}));

test('late configuration failures cannot reset or unlock a newer pending selection', async () => fixture(async (page, data) => {
  await manualPolling(page);
  for(const id of [3,4]) {const next=settings();next.prompts.launch='x'.repeat(20000);next.max_lock_ttl_secs=id*100;data.configs.push({id:configId(id),name:`Large ${id}`,settings:next});}
  await reloadPage(page);await page.locator('[data-page=settings]').click();
  while(await page.locator('#settings-form [data-more=configs]').isVisible()) {await (await visibleControl(page,'#settings-form [data-more=configs]')).click();await page.waitForFunction(()=>!state.pages.configs.pending);}
  let release,started;
  const gate=new Promise(resolve=>{release=resolve;}),entered=new Promise(resolve=>{started=resolve;});
  const reject=async route=>{started();await gate;await route.fulfill({status:503,contentType:'application/json',body:JSON.stringify({error:'Old config unavailable'})});};
  await page.route(`**/configs/${configId(3)}*`,reject);
  const newer=await holdRequest(page,`**/configs/${configId(4)}*`,'GET');
  try {
    await (await visibleControl(page,'#config-select')).selectOption(configId(3));await entered;
    await (await visibleControl(page,'#config-select')).selectOption(configId(4));await newer.started;
    release();await page.waitForTimeout(100);
    assert.equal(await page.locator('#config-select').inputValue(),configId(4));
    assert.equal(await page.locator('[name=max_lock_ttl_secs]').isDisabled(),true);
    assert.match(await page.locator('#settings-save-state').textContent(),/loading.*config/i);
    assert.doesNotMatch(await page.locator('#toast').textContent(),/Old config unavailable/);
    newer.release();await newer.remove();await page.waitForFunction(()=>state.editor.config===configId(4));
    assert.equal(await page.locator('[name=max_lock_ttl_secs]').inputValue(),'400');
    assert.equal(await page.locator('[name=max_lock_ttl_secs]').isEnabled(),true);
    assert.deepEqual(data.requests,[]);
  } finally {release();newer.release();await newer.remove();await page.unroute(`**/configs/${configId(3)}*`,reject);}
}));

test('rapid configuration A to B to A selections accept only the latest load, even before the editor changes', async () => fixture(async (page,data)=>{
  await manualPolling(page);
  for(const id of [3,4]) {const next=settings();next.prompts.launch='x'.repeat(20000);next.max_lock_ttl_secs=id*100;data.configs.push({id:configId(id),name:`Large ${id}`,settings:next});}
  await reloadPage(page);await page.locator('[data-page=settings]').click();
  while(await page.locator('#settings-form [data-more=configs]').isVisible()) {await (await visibleControl(page,'#settings-form [data-more=configs]')).click();await page.waitForFunction(()=>!state.pages.configs.pending);}
  const requests=[];
  const hold=async route=>{
    if(new URL(route.request().url()).searchParams.has('offset'))return route.continue();
    let release;const gate=new Promise(resolve=>{release=resolve;});requests.push({id:new URL(route.request().url()).pathname.split('/').at(-1),release});
    await gate;await route.continue().catch(()=>{});
  };
  const matcher=new RegExp(`/configs/(${configId(3)}|${configId(4)})(?:\\?|$)`);
  await page.route(matcher,hold);
  try {
    for(const [index,id] of [3,4,3].entries()) {await (await visibleControl(page,'#config-select')).selectOption(configId(id));for(let attempt=0;attempt<100&&requests.length<=index;attempt++)await page.waitForTimeout(20);assert.equal(requests.length,index+1);}
    for(const index of [0,1]) {
      requests[index].release();await page.waitForTimeout(100);
      assert.equal(await page.locator('#config-select').inputValue(),configId(3));
      assert.equal(await page.evaluate(()=>state.editor.config),configId(2));
      assert.equal(await page.locator('[name=max_lock_ttl_secs]').isDisabled(),true);
      assert.equal(await page.evaluate(()=>state.configs.find(config=>config.id===configId(3)).settings),undefined,'stale hydration does not replace the cache');
    }
    requests[2].release();await page.waitForFunction(()=>state.editor.config===configId(3));
    assert.equal(await page.locator('[name=max_lock_ttl_secs]').inputValue(),'300');
    assert.equal(await page.locator('[name=max_lock_ttl_secs]').isEnabled(),true);
    assert.deepEqual(data.requests,[]);
  } finally {requests.forEach(request=>request.release());await page.unroute(matcher,hold);}
}));

test('configuration load failures from an earlier project selection leave the current draft untouched after switching away and back', async () => fixture(async (page,data)=>{
  await manualPolling(page);
  const next=settings();next.prompts.launch='x'.repeat(20000);data.configs.push({id:configId(3),name:'Large config',settings:next});
  await reloadPage(page);await page.locator('[data-page=settings]').click();
  let release,started;
  const gate=new Promise(resolve=>{release=resolve;}),entered=new Promise(resolve=>{started=resolve;});
  const reject=async route=>{started();await gate;await route.fulfill({status:503,contentType:'application/json',body:JSON.stringify({error:'Obsolete config failure'})});};
  await page.route(`**/configs/${configId(3)}*`,reject);
  try {
    await (await visibleControl(page,'#config-select')).selectOption(configId(3));await entered;
    for(const project of [projectId(2),projectId(1)]) {await page.locator('#project-select').selectOption(project);await page.waitForFunction(id=>state.selectedProject===id&&refreshPending===0&&!!state.editor,project);}
    await (await visibleControl(page,'[name=max_lock_ttl_secs]')).fill('777');
    release();await page.waitForTimeout(100);
    assert.equal(await page.locator('#config-select').inputValue(),configId(2));
    assert.equal(await page.locator('[name=max_lock_ttl_secs]').inputValue(),'777');
    assert.equal(await page.locator('[name=max_lock_ttl_secs]').isEnabled(),true);
    assert.equal(await page.evaluate(()=>state.editor.dirty),true);
    assert.equal(await page.locator('[form=settings-form]').isEnabled(),true);
    assert.doesNotMatch(await page.locator('#toast').textContent(),/Obsolete config failure/);
    assert.deepEqual(data.requests,[]);
  } finally {release();await page.unroute(`**/configs/${configId(3)}*`,reject);}
}));

test('Save reflects semantic settings, names and bindings; reverted edits leave the applied config unchanged', async () => fixture(async (page, data) => {
  await page.locator('[data-page=settings]').click();
  const save = page.locator('[form=settings-form]');
  assert.equal(await save.isDisabled(), true);
  assert.equal(await page.locator('#config-applied').textContent(), 'Applied configuration: Mine');
  await (await visibleControl(page,'[data-limit=active] [name=hard]')).fill('9');
  assert.equal(await save.isEnabled(), true);
  await (await visibleControl(page,'[data-limit=active] [name=hard]')).fill('08');
  assert.equal(await save.isDisabled(), true, 'numeric spelling alone is not a settings change');
  await (await visibleControl(page,'[name=config_name]')).fill('Mine renamed');
  assert.equal(await save.isEnabled(), true);
  await (await visibleControl(page,'[name=config_name]')).fill(' Mine ');
  assert.equal(await save.isDisabled(), true, 'names are trimmed by the backend');
  await (await visibleControl(page,'[name=auto_resume]')).uncheck();
  assert.equal(await save.isEnabled(), true);
  await (await visibleControl(page,'[name=auto_resume]')).check();
  assert.equal(await save.isDisabled(), true);
  await (await visibleControl(page,'#config-select')).selectOption(configId(1));
  assert.equal(await save.isEnabled(), true);
  assert.equal(await page.locator('#config-applied').textContent(), 'Applied configuration: Mine');
  await (await visibleControl(page,'#config-select')).selectOption(configId(2));
  assert.equal(await save.isDisabled(), true);
  await (await visibleControl(page,'#add-retry-rule')).click();
  assert.equal(await save.isEnabled(), true);
  await page.locator('[data-remove-retry]').click();
  assert.equal(await save.isDisabled(), true);
  await (await visibleControl(page,'#config-select')).selectOption('custom');
  assert.equal(await save.isEnabled(), true, 'Custom is a real binding change even with matching settings');
  await (await visibleControl(page,'#config-select')).selectOption(configId(2));
  assert.equal(await save.isDisabled(), true);
  assert.deepEqual(data.requests, []);
  await page.locator('#project-select').selectOption(projectId(2));
  await page.waitForFunction(() => document.querySelector('#config-select')?.value === configId(2));
  assert.equal(await save.isDisabled(), true);
}));

test('Default is read-only, copied settings are editable, and busy restoration preserves read-only controls', async () => fixture(async (page, data) => {
  data.settings.limits.active.hard = 9;
  data.writeDelay = 250;
  const originalDefault = structuredClone(data.configs[0].settings);
  await reloadPage(page); await page.locator('[data-page=settings]').click();
  await (await visibleControl(page,'#config-select')).selectOption(configId(1));
  assert.match(await page.locator('#config-scope').textContent(), /Default is read-only.*Selection is not applied yet/);
  assert.equal(await page.locator('#config-select').isEnabled(), true);
  assert.equal(await page.locator('#save-config-as').isEnabled(), true);
  for (const selector of ['[data-limit=active] [name=hard]','[name=auto_resume]','[name=prompt_launch]','[data-harness=codex] [name=model]','#add-retry-rule']) {
    assert.equal(await page.locator(selector).isDisabled(), true, selector);
  }
  await saveSettings(page);
  assert.equal(await page.locator('[data-limit=active] [name=hard]').isDisabled(), true);
  assert.equal(await page.locator('[name=prompt_launch]').isDisabled(), true);
  assert.equal(await page.locator('#config-select').isEnabled(), true);
  assert.equal(await page.locator('#save-config-as').isEnabled(), true);
  await page.locator('#save-config-as').click();
  await (await visibleControl(page,'#config-form [name=name]')).fill('Personal');
  await (await visibleControl(page,'#config-form button.primary')).click();
  await page.waitForFunction(() => !document.querySelector('#config-dialog').open);
  assert.equal(data.projects[0].config, configId(3));
  assert.equal(await page.locator('[data-limit=active] [name=hard]').isEnabled(), true);
  await (await visibleControl(page,'[data-limit=active] [name=hard]')).fill('12'); await saveSettings(page);
  assert.equal(data.configs[2].settings.limits.active.hard, 12);
  assert.deepEqual(data.configs[0].settings, originalDefault);
  assert.equal(data.settings.limits.active.hard, 9, 'Mine persists independently of Default and copies');
  assert.equal(data.requests.some(request => request.url === `/configs/${configId(1)}`), false);
}));

test('without projects Default is read-only while Mine and copied configs remain editable', async () => fixture(async (page, data) => {
  data.projects = []; await reloadPage(page);
  await page.locator('[data-page=settings]').click();
  assert.equal(await page.locator('[data-limit=active] [name=hard]').isDisabled(), true);
  assert.equal(await page.locator('[form=settings-form]').isDisabled(), true);
  await (await visibleControl(page,'#config-select')).selectOption(configId(2));
  await (await visibleControl(page,'[data-limit=active] [name=hard]')).fill('9');
  await saveSettings(page);
  assert.equal(data.settings.limits.active.hard, 9);
  await page.locator('#save-config-as').click();
  await (await visibleControl(page,'#config-form [name=name]')).fill('Unused');
  await (await visibleControl(page,'#config-form button.primary')).click();
  await page.waitForFunction(() => !document.querySelector('#config-dialog').open);
  assert.equal(await page.locator('#config-select').inputValue(), configId(3));
  assert.equal(data.projects.length, 0);
  assert.equal(data.requests.some(r => r.url.startsWith('/projects')), false);
}));

test('polling cannot unlock project controls during a settings save', async () => fixture(async (page, data) => {
  data.writeDelay = 2400;
  await openProjectManagement(page);
  await page.locator('[data-page=settings]').click();
  await (await visibleControl(page,'[data-limit=active] [name=hard]')).fill('9');
  await page.locator('[form=settings-form]').click();
  await page.waitForFunction(() => document.querySelector('#toast').textContent === 'Saving settings…');
  await page.waitForTimeout(2100);
  for (const selector of ['#project-select', '#remove-project', '[data-open=project-dialog]:visible', '[form=settings-form]']) {
    assert.equal(await page.locator(selector).isDisabled(), true, selector);
  }
  await page.waitForFunction(() => document.querySelector('#toast').textContent === 'Settings saved');
  assert.equal(await page.locator('#project-select').isEnabled(), true);
  assert.equal(data.projects[0].config, configId(2));
  assert.equal(data.settings.limits.active.hard, 9);
}));

test('unavailable browser storage keeps drafts in-tab and reports the persistence limit without breaking the UI', async () => fixture(async (page, data) => {
  data.threads = [conversation([])];
  await page.addInitScript(() => Object.defineProperty(window, 'localStorage', {get() {throw new Error('Storage blocked');}}));
  await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('[data-thread="1"]').click();
  await page.locator('#message-form textarea').fill('In-tab draft');
  assert.match(await page.locator('#toast').textContent(), /browser storage is unavailable/i);
  await page.locator('#close-thread').click();
  await page.locator('[data-thread="1"]').click();
  assert.equal(await page.locator('#message-form textarea').inputValue(), 'In-tab draft');
  await page.locator('[data-thread-filter=all]').click();
  assert.equal(data.requests.length, 0);
}));

test('Fable weekly usage has an independent meter and threshold', async () => fixture(async (page, data) => {
  data.settings.limits.usage.claude_seven_day = {soft:50,hard:90};
  data.usage = [{provider:'claude',win:'seven_day_fable',used_pct:80,resets_at:Date.now()/1000+86400}];
  await reloadPage(page);
  assert.match(await page.locator('[data-window=seven_day_fable] .meter-label').textContent(), /Fable weekly.*80%/);
  assert.equal(await page.locator('[data-window=seven_day_fable] .fill.warn').count(), 0);
  await page.locator('[data-window=seven_day_fable]').click();
  assert.match(await page.locator('#usage-details').textContent(), /Fable weekly: 80%/);
  await page.locator('#usage-dialog button').filter({hasText:'Close'}).click();
  await page.locator('[data-page=settings]').click();
  const fable = page.locator('[data-limit="usage.claude_seven_day_fable"]');
  assert.equal(await fable.locator('[name=hard]').inputValue(), '');
  await (await visibleControl(page,fable.locator('[name=soft]'))).fill('60'); await (await visibleControl(page,fable.locator('[name=hard]'))).fill('95');
  await saveSettings(page);
  assert.deepEqual(data.settings.limits.usage.claude_seven_day_fable, {soft:60,hard:95});
  assert.deepEqual(data.settings.limits.usage.claude_seven_day, {soft:50,hard:90});
  await page.evaluate(() => refresh());
  assert.equal(await page.locator('[data-window=seven_day_fable] .fill.warn').count(), 1);
  await page.setViewportSize({width:375,height:800});
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
}));

test('next-turn config follows untouched fields, preserves drafts and rejects stale saves',async()=>fixture(async(page,data)=>{
  const agent={id:1,project:projectId(1),name:'Worker',state:'working',harness:'codex',model:'gpt-6.1-sol',effort:'medium'};
  data.agents=[agent];await manualPolling(page);await reloadPage(page);await page.locator('[data-action=details]').click();
  const save=await visibleControl(page,'#save-agent-config'), effort=page.locator('[name=agent_effort]'), model=page.locator('[name=agent_model]');
  assert.equal(await save.isDisabled(),true);
  agent.effort='high';await page.evaluate(()=>refreshAgentDetails());
  assert.equal(await effort.inputValue(),'high');assert.equal(await save.isDisabled(),true);
  await effort.selectOption('low');agent.model='gpt-6-luna';await page.evaluate(()=>refreshAgentDetails());
  assert.equal(await model.inputValue(),'gpt-6-luna');assert.equal(await effort.inputValue(),'low');
  agent.effort='medium';await save.click();
  await page.waitForFunction(()=>document.querySelector('#agent-config-status').textContent.includes('changed elsewhere'));
  assert.equal(await save.isDisabled(),true);assert.equal(agent.effort,'medium');assert.equal(await effort.inputValue(),'low');
  await page.waitForFunction(()=>document.querySelector('#agent-config-status').textContent.includes('gpt-6-luna, medium'));
  await page.locator('#discard-agent-config').click();assert.equal(await effort.inputValue(),'medium');assert.equal(await save.isDisabled(),true);
  await effort.selectOption('max');agent.effort='high';await page.evaluate(()=>refreshAgentDetails());
  assert.equal(await save.isDisabled(),true);assert.equal(await effort.inputValue(),'max');
  await page.locator('#discard-agent-config').click();assert.equal(await effort.inputValue(),'high');
  assert.equal(data.requests.length,1,'only the guarded, rejected save was attempted');
}));

test('mobile project settings keep the save action on screen while changes are pending',async()=>fixture(async(page,data)=>{
  data.projects[0].config=data.configs[1].id;
  await manualPolling(page);await page.setViewportSize({width:375,height:800});await reloadPage(page);
  const effort=await visibleControl(page,'#settings-form [data-harness=codex] [name=effort]');
  const original=await effort.inputValue(), choice=await effort.evaluate(el=>[...el.options].find(o=>!o.disabled&&o.value!==el.value).value);
  await effort.selectOption(choice);await effort.evaluate(el=>el.scrollIntoView({block:'center'}));
  const save=page.locator('[form=settings-form]');
  assert.equal(await save.isEnabled(),true);
  assert.equal(await save.evaluate(el=>{const b=el.getBoundingClientRect();return b.top>=0&&b.bottom<=innerHeight&&el.contains(document.elementFromPoint(b.left+b.width/2,b.top+b.height/2));}),true);
  await effort.selectOption(original);assert.equal(await save.isDisabled(),true);
}));

test('details distinguish the actual running configuration from next-turn choices without clearing selections', async () => fixture(async (page, data) => {
  data.agents = [{id:1,project:projectId(1),name:'Worker',state:'working',harness:'codex',model:'gpt-6-luna',effort:'max',running_configuration:{model:'gpt-6.1-sol',effort:'ultra'}}];
  await reloadPage(page); await page.locator('[data-action=details]').click();
  const details = page.locator('#agent-details');
  const current = details.locator('dt[data-key=running_configuration] + dd');
  await current.waitFor();
  assert.equal(await details.locator('dt[data-key=model]').textContent(), 'next-turn model');
  assert.equal(await details.locator('dt[data-key=effort]').textContent(), 'next-turn effort');
  assert.equal(await details.locator('dt[data-key=model] + dd').textContent(), 'gpt-6-luna');
  assert.equal(await current.textContent(), 'codex / gpt-6.1-sol / effort ultra');
  await page.evaluate(() => {
    const el = document.querySelector('dt[data-key=running_configuration]').nextElementSibling;
    window.selectedConfiguration = el;
    const range = document.createRange(); range.selectNodeContents(el);
    getSelection().removeAllRanges(); getSelection().addRange(range);
  });
  data.agents[0].model = 'gpt-6-sol';
  data.agents[0].effort = 'high';
  await page.evaluate(() => refresh());
  assert.equal(await current.textContent(), 'codex / gpt-6.1-sol / effort ultra');
  assert.equal(await details.locator('dt[data-key=model] + dd').textContent(), 'gpt-6-sol');
  assert.equal(await page.evaluate(() => getSelection().getRangeAt(0).toString()), 'codex / gpt-6.1-sol / effort ultra');
  data.agents[0].running_configuration = null;
  data.agents[0].state = 'idle';
  await page.evaluate(() => refresh());
  assert.equal(await current.textContent(), 'codex / gpt-6.1-sol / effort ultra', 'selected changed region waits for deselection');
  assert.equal(await page.evaluate(() => document.querySelector('dt[data-key=running_configuration]').nextElementSibling === window.selectedConfiguration), true);
  await page.evaluate(() => { getSelection().removeAllRanges(); document.dispatchEvent(new Event('selectionchange')); });
  assert.equal(await current.textContent(), '— (no running turn)');
}));

test('a delayed configuration save keeps newer continuation drafts and rejects continuation after the turn stops', async () => fixture(async (page, data) => {
  data.agents = [{id:1,project:projectId(1),name:'Worker',state:'working',harness:'codex',model:'gpt-6.1-sol',effort:'medium'}];
  data.agentConfigDelay = 500;
  await reloadPage(page); await page.locator('[data-action=details]').click();
  const config = page.locator('#agent-config');
  await (await visibleControl(page,config.locator('#save-agent-config'))).waitFor();
  await (await visibleControl(page,config.locator('[name=agent_continue]'))).check();
  await (await visibleControl(page,config.locator('[name=agent_continuation]'))).fill('Submitted continuation');
  await (await visibleControl(page,config.locator('#save-agent-config'))).click();
  await (await visibleControl(page,config.locator('[name=agent_continuation]'))).fill('Newer instruction draft');
  await page.waitForFunction(() => !document.querySelector('#save-agent-config').disabled);
  assert.equal(data.agents[0].continuation.text, 'Submitted continuation');
  assert.equal(await config.locator('[name=agent_continuation]').inputValue(), 'Newer instruction draft');
  assert.equal(await config.locator('[name=agent_continue]').isChecked(), true);
  data.agents[0].state = 'idle';
  await page.evaluate(() => refresh());
  const writes = data.requests.length;
  assert.equal(await config.locator('#save-agent-config').isDisabled(),true);
  assert.match(await config.locator('#agent-config-status').textContent(),/Continuation requires an unfinished working turn/);
  assert.equal(data.requests.length, writes);
  assert.equal(await config.locator('[name=agent_continuation]').inputValue(), 'Newer instruction draft');
  await (await visibleControl(page,config.locator('[name=agent_continue]'))).uncheck();
  assert.equal(await config.locator('[name=agent_continue]').isDisabled(), true);
}));

test('own-history crash warnings require explicit confirmation before a single acknowledged configure retry', async () => fixture(async (page, data) => {
  data.agents = [{id:1,project:projectId(1),name:'Worker',state:'working',harness:'codex',model:'gpt-6.1-sol',effort:'medium'}];
  data.agentConfigError = {status:409,message:'Previous crashes for gpt-6-luna in your own agent history/replacement lineage: agent 1, history /history/1.jsonl. Review before acknowledging.'};
  await reloadPage(page); await page.locator('[data-action=details]').click();
  const config = page.locator('#agent-config');
  await (await visibleControl(page,config.locator('#save-agent-config'))).waitFor();
  await (await visibleControl(page,config.locator('[name=agent_model]'))).selectOption('gpt-6-luna');
  await (await visibleControl(page,config.locator('[name=agent_effort]'))).selectOption('max');
  await (await visibleControl(page,config.locator('[name=agent_continue]'))).check();
  await (await visibleControl(page,config.locator('[name=agent_continuation]'))).fill('Review new task');
  let confirmations = 0;
  page.once('dialog', dialog => { confirmations++; const message = dialog.message(); dialog.dismiss(); assert.match(message, /own agent history\/replacement lineage.*agent 1.*history.*reviewed/is); });
  await (await visibleControl(page,config.locator('#save-agent-config'))).click();
  await page.waitForFunction(() => !document.querySelector('#save-agent-config').disabled);
  assert.equal(data.requests.length, 1);
  assert.equal(data.agents[0].model, 'gpt-6.1-sol');
  assert.equal(await config.locator('[name=agent_continuation]').inputValue(), 'Review new task');
  page.once('dialog', dialog => { confirmations++; dialog.accept(); });
  await (await visibleControl(page,config.locator('#save-agent-config'))).click();
  await page.waitForFunction(() => document.querySelector('#toast').textContent.includes('one continuation queued'));
  assert.equal(confirmations, 2);
  assert.equal(data.requests.length, 3);
  assert.equal(Object.hasOwn(data.requests[1].body, 'ack_crashes'), false);
  assert.deepEqual(data.requests[2].body, {...data.requests[1].body,ack_crashes:true});
  assert.equal(data.agents[0].model, 'gpt-6-luna');
  assert.equal(data.agents[0].continuation.text, 'Review new task');
}));

test('replaced agents expose history and replacement details without restart or configure controls', async () => fixture(async (page, data) => {
  data.agents = [
    {id:1,project:projectId(1),name:'Predecessor',state:'replaced',harness:'codex',model:'gpt-6.1-sol',effort:'high',conversation_history:'/history/old.jsonl',activity_command:'acom log 1',retry:{source:'gpt-6.1-sol',handled:1,replacement:2,blocked:null,same_model_attempts:0,effort:'high'}},
    {id:2,project:projectId(1),name:'Replacement',state:'working',harness:'claude',model:'claude-sonnet-5-5',effort:'high'},
  ];
  data.agentLogs[1] = ['Retained predecessor history'];
  await reloadPage(page);
  assert.deepEqual(await page.locator('[data-agent="1"] [data-action]').evaluateAll(buttons => buttons.map(button => button.dataset.action)), ['details','details']);
  assert.equal(await page.locator('[data-agent="1"] [data-action=details][data-id="2"]').textContent(),'Replacement agent #2');
  await page.locator('[data-agent="1"] [data-action=details][data-id="1"]').click();await page.locator('#agent-tabs-activity').click();
  await page.locator('#agent-details dt[data-key=replacement]').waitFor({state:'attached'});
  await page.waitForFunction(()=>agentLog&&!agentLoading);
  assert.match(await page.locator('#agent-field-conversation_history').textContent(), /\/history\/old.jsonl/);
  assert.match(await page.locator('#agent-field-replacement').textContent(), /Replacement agent #2/);
  assert.equal(await page.locator('#log-rows .log-title').textContent(), 'Retained predecessor history');
  assert.equal(await page.locator('#agent-config').textContent(), '');
  await page.locator('#agent-dialog [data-close=agent-dialog]').click();
  await page.locator('[data-agent="2"] [data-action=details]').click();await page.locator('#agent-tabs-activity').click();
  await (await visibleControl(page,'#save-agent-config')).waitFor();
  assert.equal(await page.locator('#save-agent-config').count(), 1);
  data.agents[1].state = 'replaced';
  data.agents[1].retry = {source:'claude-sonnet-5-5',handled:1,replacement:3,blocked:null};
  await page.evaluate(() => refresh());
  assert.equal(await page.locator('#save-agent-config').count(), 0, 'polling removes controls after replacement');
  assert.deepEqual(await page.locator('[data-agent="2"] [data-action]').evaluateAll(buttons => buttons.map(button => button.dataset.action)), ['details','details']);
  assert.equal(await page.locator('[data-agent="2"] [data-action=details][data-id="3"]').textContent(),'Replacement agent #3');
  assert.equal(data.requests.length, 0);
}));

test('active views and filters and each limit input expose their context to assistive technology', async () => fixture(async page => {
  assert.equal(await page.locator('[data-page=overview]').getAttribute('aria-current'), 'page');
  for (const view of ['threads','settings','overview']) {
    await page.locator(`[data-page=${view}]`).click();
    assert.equal(await page.locator('[data-page][aria-current=page]').count(), 1);
    assert.equal(await page.locator(`[data-page=${view}]`).getAttribute('aria-current'), 'page');
  }
  await page.locator('[data-page=threads]').click();
  for (const [filter,name] of [['unread','Unread'],['all','All'],['agents','Agent-only'],['mine','Mine']]) {
    await page.locator(`[data-thread-filter=${filter}]`).click();
    assert.equal(await page.getByRole('button', {name,exact:true,pressed:true}).count(), 1);
    assert.equal(await page.locator('[data-thread-filter][aria-pressed=true]').count(), 1);
  }
  await page.locator('[data-page=settings]').click();
  await page.locator('#settings-jump-limits').click();
  for (const name of ['Active agents soft limit','Active agents hard limit','Claude weekly subscription % soft limit','Claude weekly subscription % hard limit','Context tokens soft limit','Context tokens hard limit']) {
    assert.equal(await page.getByRole('spinbutton', {name,exact:true}).count(), 1);
  }
}));

test('selected configs outside the current page refresh external edits without clearing an unsaved editor', async () => fixture(async (page,data) => {
  data.pageLimit=2; data.configs.push(...[3,4,5,6,7,8].map(id=>({id:configId(id),name:`Config ${id}`,settings:settings()})));
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=settings]').click();
  assert.equal(await page.locator('#config-select').inputValue(),configId(2));
  data.settings.max_lock_ttl_secs=1234; await page.evaluate(()=>refresh());
  assert.equal(await page.locator('[name=max_lock_ttl_secs]').inputValue(),'1234');
  await (await visibleControl(page,'[name=max_lock_ttl_secs]')).fill('4321');
  data.settings.max_lock_ttl_secs=1222; await page.evaluate(()=>refresh());
  assert.equal(await page.locator('[name=max_lock_ttl_secs]').inputValue(),'4321');
  assert.equal(await page.evaluate(()=>state.settings.max_lock_ttl_secs),1222);
}));

test('changed record versions restart chunk hydration instead of stitching old and new settings', async () => fixture(async (page,data) => {
  const old='Old ☃ instruction\n'.repeat(2000),fresh='New 😀 instruction\n'.repeat(2000);
  data.settings.prompts.launch=old;
  let changed=false;
  await page.route(url=>url.pathname===`/configs/${configId(2)}`&&Number(url.searchParams.get('offset'))>0,async route=>{
    if(!changed) {changed=true;data.settings.prompts.launch=fresh;}
    await route.continue();
  });
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=settings]').click();
  assert.equal(changed,true);
  assert.equal(await page.locator('[name=prompt_launch]').inputValue(),fresh);
  assert.equal(await page.evaluate(()=>state.editor.settings.prompts.launch),fresh);
}));

test('Keep paused converts only a limit pause and stays available during worker cleanup', async()=>fixture(async(page,data)=>{
  data.agents=['limit','restart','user'].map((pause_reason,index)=>({id:index+1,project:projectId(1),name:'Worker',state:'paused',pause_reason,stopping:index===0}));
  await manualPolling(page); await reloadPage(page);
  const hold=page.getByRole('button',{name:'Keep paused',exact:true});
  assert.equal(await hold.count(),1);
  assert.equal(await hold.isEnabled(),true);
  const dialogs=[];
  page.on('dialog',async d=>{dialogs.push(d.message());if(dialogs.length===1)await d.dismiss();else await d.accept();});
  await hold.click();
  assert.equal(data.requests.length,0);
  await hold.click();
  // The directory may update before the filtered agent cards have rendered.
  await page.waitForFunction(()=>refreshPending===0 && state.agents.find(a=>a.id===1)?.pause_reason==='user');
  assert.equal(await hold.count(),0);
  assert.equal(await page.locator('[data-agent="1"] [data-action=resume]').isDisabled(),true);
  assert.match(dialogs[0],/Keep .*#1.*paused after usage recovers/);
  assert.deepEqual(data.requests,[{url:'/agents/1/keep-paused',method:'POST',body:{}}]);
}));

test('explicit Details hydration restores the action controls of an oversized agent preview without replacing config drafts', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Large agent name ☃ '.repeat(1500),state:'working',harness:'codex',model:'gpt-6.1-sol',effort:'medium',task:'Full task',locks:[],token_usage_state:'partial',total_tokens:123,fresh_in:100,cache_write:0,cache_read:20,output:3}];
  await manualPolling(page); await reloadPage(page);
  assert.equal(await page.locator('[data-action=pause]').count(),0);
  assert.match(await page.locator('[data-agent="1"]').textContent(),/Total tokens: 123.*Partial \(incomplete\)/,'a bounded stub uses its explicit total and completeness status');
  assert.equal(data.detailRequests.length,0,'the token preview does not eagerly hydrate the record');
  await page.locator('[data-action=details]').click();
  await page.waitForFunction(()=>document.querySelector('#agent-detail-status').textContent.startsWith('Live'));
  assert.equal(await page.locator('[data-action=pause]').count(),1);
  assert.equal(await page.locator('#agent-field-total_tokens').textContent(),'123','chunked Details retain the reported total');
  assert.match(await page.locator('[data-agent="1"]').textContent(),/Total tokens: 123.*Partial \(incomplete\)/);
  const model=page.locator('#agent-config [name=agent_model]');
  await (await visibleControl(page,model)).selectOption('gpt-6-luna');
  await page.evaluate(()=>refresh());
  assert.equal(await model.inputValue(),'gpt-6-luna');
  assert.equal(await page.locator('[data-action=close]').count(),1);
}));

test('oversized selector previews retain unique ID labels and hydrate only the chosen config or project', async () => fixture(async (page,data) => {
  const large='Long preview ☃ '.repeat(1800);
  const custom=settings(); custom.prompts.launch=large;
  data.configs.push({id:configId(3),name:'Large config',settings:custom});
  data.projects.push({id:projectId(3),name:large,path:'/projects/large',config:configId(2)});
  data.agents=[{id:1,project:projectId(1),name:large,state:'working',harness:'codex',model:'gpt-6.1-sol'}];
  await manualPolling(page); await reloadPage(page);
  assert.equal(await page.locator(`#project-select option[value="${projectId(3)}"]`).textContent(),`Project #${projectId(3)}`);
  assert.equal(data.getRequests.filter(url=>url.startsWith(`/projects/${projectId(3)}`)||url.startsWith(`/configs/${configId(3)}`)).length,0);
  await page.locator('[data-page=settings]').click();
  assert.equal(await page.locator(`#config-select option[value="${configId(3)}"]`).textContent(),`Config #${configId(3)}`);
  await (await visibleControl(page,'#config-select')).selectOption(configId(3)); await page.waitForFunction(()=>state.editor.config===configId(3));
  assert.equal(await page.locator('[name=config_name]').inputValue(),'Large config');
  assert.equal(await page.locator('[name=prompt_launch]').inputValue(),large);
  await page.locator('[data-page=threads]').click(); await page.locator('[data-open=thread-dialog]').click();
  assert.match(await page.locator('#thread-member-picker [data-member-row]').textContent(),/Agent #1.*working.*Details exceed the preview budget/);
  assert.doesNotMatch(await page.locator('#thread-member-picker').textContent(),/undefined/);
  await page.locator('#thread-dialog [data-close=thread-dialog]:not(.dialog-close)').click();
  page.once('dialog',dialog=>dialog.accept());
  await page.locator('#project-select').selectOption(projectId(3));
  await page.waitForFunction(()=>state.selectedProject===projectId(3)&&refreshPending===0);
  assert.equal(await page.locator('#project-path').textContent(),'/projects/large');
  assert.ok(data.getRequests.some(url=>url.startsWith(`/projects/${projectId(3)}?offset=`)||url.startsWith(`/overview?project=${projectId(3)}&offset=`)));
}));

test('pending first startup uses replacement-specific suspended actions and allows configuration but not continuation', async () => fixture(async (page,data) => {
  data.agents=[{id:2,project:projectId(1),name:'Waiting successor',state:'done',harness:'codex',model:'gpt-6.1-sol',effort:'medium',pause_reason:'limit',wake_queued_at:1,wake_reason:'Do not show normal wake',replacement_pending:false,replacement_start_pending:true,replacement_start:{predecessor:1,blocked:'Usage <hard> limit',attempted:0}}];
  await manualPolling(page); await reloadPage(page);
  const target=page.locator('[data-agent="2"]');
  assert.equal(await target.locator('[data-action=pause]').textContent(),'Pause replacement');
  assert.equal(await target.locator('[data-action=close]').textContent(),'Close replacement');
  assert.doesNotMatch(await target.textContent(),/Auto-resume is on|Do not show normal wake|wake queued since/);
  data.agents[0].state='paused'; await page.evaluate(()=>refresh());
  assert.match(await target.textContent(),/Replacement waiting.*Startup is paused.*Resume replacement to continue/s);
  assert.equal(await target.locator('[data-action=resume]').textContent(),'Resume replacement');
  assert.equal(await target.locator('[data-action=another-model]').count(),0);
  data.agents[0].state='closed'; await page.evaluate(()=>refresh());
  assert.match(await target.textContent(),/Startup is closed.*Reopen replacement to continue/s);
  assert.equal(await target.locator('[data-action=reopen]').textContent(),'Reopen replacement');
  await (await visibleControl(page,target.locator('[data-action=details][data-id="2"]'))).click();
  await page.locator('#agent-details dt[data-key=replacement_start]').waitFor();
  assert.equal(await page.locator('#agent-details dt[data-key=replacement_pending],#agent-details dt[data-key=replacement_start_pending]').count(),0);
  assert.equal(await page.locator('#agent-config-title').textContent(),'First-session configuration');
  assert.match(await page.locator('#agent-config-explainer').textContent(),/has not started.*paused or closed startup stays suspended.*Continuation is unavailable/s);
  assert.equal(await page.locator('#agent-config [name=agent_continue]').isDisabled(),true);
  await (await visibleControl(page,'#agent-config [name=agent_model]')).selectOption('gpt-6-luna');
  data.agents[0].replacement_start.blocked='Changed capacity reason'; await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#agent-config [name=agent_model]').inputValue(),'gpt-6-luna');
  assert.equal(await page.locator('#save-agent-config').textContent(),'Apply to first session');
  await (await visibleControl(page,'#save-agent-config')).click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Model and effort saved');
  assert.equal(data.requests[0].body.model,'gpt-6-luna');
  assert.equal(Object.hasOwn(data.requests[0].body,'continuation'),false);
  await page.waitForFunction(()=>!refreshPending&&agentLoading===null&&document.querySelector('#agent-config').dataset.saving!=='true');
  Object.assign(data.agents[0],{state:'crashed',replacement_start:null,replacement_start_pending:false,problem:'First provider start failed',pause_reason:null});
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#agent-details dt[data-key=replacement_start]').count(),0);
  assert.equal(await page.locator('#agent-config-title').textContent(),'Next-turn configuration');
  await page.locator('#agent-dialog [data-close=agent-dialog]').click();
  assert.doesNotMatch(await target.textContent(),/Replacement waiting/);
  assert.equal(await target.locator('[data-action=resume]').textContent(),'Retry same model');
  assert.equal(await target.locator('[data-action=another-model]').count(),1);
}));

test('a pending source replacement locks configuration without discarding drafts and cancellation restores editing', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Original worker',state:'working',harness:'codex',model:'gpt-6.1-sol',effort:'medium'},{id:2,project:projectId(1),name:'Other worker',state:'working',harness:'codex',model:'gpt-6.1-sol',effort:'medium'}];
  await manualPolling(page); await reloadPage(page); await page.locator('[data-agent="1"] [data-action=details][data-id="1"]').click();
  await (await visibleControl(page,'#save-agent-config')).waitFor();
  const model=page.locator('#agent-config [name=agent_model]');
  await (await visibleControl(page,model)).selectOption('gpt-6-luna');
  await (await visibleControl(page,'#agent-config [name=agent_continue]')).check();
  await (await visibleControl(page,'#agent-config [name=agent_continuation]')).fill('Keep this unapplied draft');
  data.agents[0].replacement_request={harness:'claude',model:'claude-sonnet-5-5',blocked:null};
  await page.evaluate(()=>refresh());
  assert.equal(await model.inputValue(),'gpt-6-luna');
  assert.equal(await model.isDisabled(),true);
  assert.equal(await page.locator('#save-agent-config').isDisabled(),true);
  assert.equal(await page.locator('#agent-continuation-toggle').isHidden(),true);
  assert.equal(await page.locator('#agent-config [name=agent_continuation]').inputValue(),'Keep this unapplied draft');
  assert.match(await page.locator('#agent-config-explainer').textContent(),/read-only while a replacement is queued.*draft is kept/s);
  await page.evaluate(()=>document.querySelector('#save-agent-config').click());
  assert.equal(data.requests.length,0);
  data.agents[0].replacement_request=null;
  await page.evaluate(()=>refresh());
  assert.equal(await model.inputValue(),'gpt-6-luna');
  assert.equal(await model.isEnabled(),true);
  assert.equal(await page.locator('#save-agent-config').isEnabled(),true);
  assert.equal(await page.locator('#agent-config [name=agent_continue]').isChecked(),true);
  assert.equal(await page.locator('#agent-config [name=agent_continuation]').inputValue(),'Keep this unapplied draft');
  assert.equal(await page.locator('#agent-config [name=agent_continuation]').isEnabled(),true);
  assert.equal(await page.locator('#agent-continuation-toggle').isVisible(),true);
  assert.equal(data.requests.length,0);
  data.agents[0].replacement_request={harness:'claude',model:'claude-sonnet-5-5',blocked:null}; await page.evaluate(()=>refresh());
  await page.locator('#agent-dialog [data-close=agent-dialog]').click();
  await page.locator('[data-agent="2"] [data-action=details][data-id="2"]').click(); await (await visibleControl(page,'#save-agent-config')).waitFor();
  assert.equal(await page.locator('#agent-config [name=agent_model]').isEnabled(),true);
  await page.locator('#agent-dialog [data-close=agent-dialog]').click();
  await page.locator('[data-agent="1"] [data-action=details][data-id="1"]').click(); await page.locator('#agent-details dt[data-key=replacement_request]').waitFor();
  assert.equal(await model.isDisabled(),true);
  data.agents[0].replacement_request=null; await page.evaluate(()=>refresh());
  assert.equal(await model.isEnabled(),true,'reopened editor owns a fresh lock snapshot');
  assert.equal(data.requests.length,0);
}));

test('Resume restart-paused uses an exact all-project count and leaves manual and limit pauses unchanged', async () => fixture(async (page,data) => {
  data.pageLimit=1;
  data.agents=[
    {id:1,project:projectId(1),name:'Manual pause',state:'paused',pause_reason:'user'},
    {id:2,project:projectId(1),name:'Usage pause',state:'paused',pause_reason:'limit'},
    {id:3,project:projectId(2),name:'Restart one',state:'paused',pause_reason:'restart'},
    {id:4,project:projectId(2),name:'Restart two',state:'paused',pause_reason:'restart'},
    {id:5,project:projectId(1),name:'Already crashed',state:'crashed',pause_reason:'restart'},
    {id:6,project:projectId(1),name:'Already done',state:'done',pause_reason:'restart'},
  ];
  await manualPolling(page); await reloadPage(page);
  await openGlobalActions(page);
  const button=page.locator('#resume-restart');
  assert.equal(await button.textContent(),'Resume restart-paused (2 · all projects)');
  assert.equal(await button.isEnabled(),true);
  assert.equal(await page.locator('[data-agent]').count(),1,'selected-project previews remain bounded');
  assert.equal(await page.locator('[data-agent="3"],[data-agent="4"]').count(),0,'no restart-paused preview is needed for the global action');
  await button.click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Resumed 2 restart-paused agents across all projects.');
  assert.deepEqual(data.requests,[{url:'/resume-restart',method:'POST',body:{}}]);
  assert.deepEqual(data.agents.map(a=>[a.id,a.state,a.pause_reason]),[[1,'paused','user'],[2,'paused','limit'],[3,'working',null],[4,'working',null],[5,'crashed','restart'],[6,'done','restart']]);
  assert.equal(await button.textContent(),'Resume restart-paused (0 · all projects)');
  assert.equal(await button.isDisabled(),true);
  assert.equal(await page.locator('#project-select').inputValue(),projectId(1),'global resume does not change the selected project');
  assert.equal(await page.locator('#resume-all').textContent(),'Resume all (2 · all projects)');
}));

test('disabling lifecycle confirmations bypasses each individual and bulk control, not launch limit warnings', async () => fixture(async (page,data) => {
  await manualPolling(page); await reloadPage(page);
  await page.locator('[data-page=settings]').click(); await (await visibleControl(page,'#confirm-agent-actions')).uncheck(); await page.locator('[data-page=overview]').click();
  await openProjectBulk(page);
  let prompts=0; page.on('dialog',dialog=>{prompts++;dialog.dismiss();});
  for(const [initial,action] of [['working','pause'],['paused','resume'],['crashed','resume'],['idle','close'],['closed','reopen']]) {
    data.agents=[{id:1,project:projectId(1),state:initial,pause_reason:'user'}]; await page.evaluate(()=>refresh());
    const before=data.requests.length;
    await page.locator(`[data-agent="1"] [data-action=${action}]`).click(); await page.waitForFunction(()=>agentTransitions.size===0&&refreshPending===0);
    assert.equal(data.requests.length,before+1); assert.equal(prompts,0);
  }
  for(const button of ['pause-project','resume-project','resume-project-restart','pause-all','resume-all','resume-restart']) {
    data.agents=[{id:1,project:projectId(1),state:button.startsWith('pause')?'idle':'paused',pause_reason:'restart'}]; await page.evaluate(()=>refresh()); await openGlobalActions(page);
    const before=data.requests.length;
    await page.locator(`#${button}`).click(); await page.waitForFunction(()=>!bulkAction&&refreshPending===0);
    assert.equal(data.requests.length,before+1); assert.equal(prompts,0);
  }
  data.hardLimit=true; await openLaunch(page); await (await visibleControl(page,'#launch-form [name=task]')).fill('Review before a forced launch'); await page.locator('#launch-form button.primary').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent.includes('hard limit reached'));
  assert.equal(prompts,1,'hard-limit confirmation is not a lifecycle preference'); assert.equal(await page.locator('#launch-dialog').evaluate(dialog=>dialog.open),true);
  assert.equal(data.requests.filter(request=>request.url==='/agents').length,1,'canceling the limit warning does not force launch');
}));

test('visual Boolean filters build idle OR limit without typing query syntax', async () => fixture(async (page,data) => {
  data.pageLimit=1;
  data.agents=[{id:1,project:projectId(1),name:'Idle',state:'idle'},{id:2,project:projectId(1),name:'Limit',state:'paused',pause_reason:'limit'},{id:3,project:projectId(1),name:'Manual',state:'paused',pause_reason:'user'}];
  await manualPolling(page);await reloadPage(page);await page.locator('#agent-filters > summary').click();
  assert.equal(await page.locator('#agent-filter-builder').count(),1,'the filter picker exposes a visual Boolean builder');
  const root=page.locator('[data-filter-root]');
  await (await visibleControl(page,root.locator('[data-filter-op]').first())).selectOption('or');
  assert.equal(await root.locator('[data-filter-op]').first().inputValue(),'or','an empty group retains Match any');
  await addVisualCondition(page,root,'state',['idle']);
  assert.equal(await root.locator('[data-filter-op]').first().inputValue(),'or','adding the first child does not silently switch to Match all');
  await addVisualCondition(page,root,'pause_reason',['limit']);
  assert.equal(await page.locator('#agent-search').inputValue(),'','editing a visual draft does not apply it');
  assert.equal(await page.locator('[data-agent-count=all]').textContent(),'3');
  await applyVisualFilters(page);
  assert.equal(await page.locator('[data-agent-count=all]').textContent(),'2');
  assert.equal(await page.locator('[data-agent-count=active]').textContent(),'1');
  assert.equal(await page.locator('[data-agent-count=attention]').textContent(),'1');
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[2]);
  assert.match(await page.locator('#agent-search').inputValue(),/state:.*idle.* OR pause_reason:.*limit/);
  await page.locator('#page-overview [data-more=agentBrowser]').click();await page.waitForFunction(()=>!state.pages.agentBrowser.pending);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[2,1]);
  await page.evaluate(()=>refresh());
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[2,1],'polling preserves loaded matches without duplicates');
  await page.locator('[data-agent-filter=active]').click();await page.waitForFunction(()=>!state.pages.agentBrowser.pending&&state.pages.agentBrowser.total===1);
  assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[1],'category remains separate from the Boolean query');
  assert.equal(data.requests.length,0);
}));

test('visual limits count exact-field alternatives separately from Text clauses', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),state:'idle',task:'needle',group:'g1'}];
  await manualPolling(page);await reloadPage(page);
  const source=Array(63).fill('needle').join(' ')+' group:'+Array.from({length:66},(_,i)=>`g${i}`).join(',');
  await page.locator('#agent-search').fill(source);await page.waitForFunction(()=>!agentSearchTimer&&currentAgentQuery()?.value&&!state.pages.agentBrowser.pending&&state.agentBrowser[0]?.id===1);
  await openVisualFilters(page);
  assert.equal(await page.locator('[data-filter-field]').count(),64);
  const group=page.locator('.filter-condition').filter({has:page.locator('[data-filter-field] option:checked[value=group]')});
  assert.equal(await group.locator('[data-filter-value]').count(),66);
  await group.locator('[data-filter-value]').last().fill('new-group');
  assert.equal(await page.locator('#agent-filter-draft-error').isVisible(),false,'63 text leaves do not consume the separate field-value budget');
  await applyVisualFilters(page);assert.deepEqual(await page.evaluate(()=>state.agentBrowser.map(agent=>agent.id)),[1]);
}));

test('workspace sections separate settings scopes and keep agent reading and editing distinct',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'API implementation',state:'working',status:'Adding request validation',task:'Implement pagination and validate request parameters.',subscription_start_error:'Could not start <wake>',limits:'Active agents: soft 6, hard 8',harness:'codex',model:'gpt-6.1-sol',effort:'high',locks:[],lost_locks:[]}];
  data.threads=[{id:1,project:projectId(1),title:'Implementation review',members:[0,1],messages:[{id:1,sender:1,text:'Pagination is ready for review. Please check the boundary tests.',at:1720000000}]}];
  await reloadPage(page);
  await page.locator('[data-page=settings]').click();
  assert.equal(await page.locator('#server-settings-form').isVisible(),false,'project settings must not include installation controls');
  assert.equal(await page.locator('#storage-panel').isVisible(),false,'storage has its own destination');
  await page.locator('[data-page=application]').click();
  assert.equal(await page.locator('#server-settings-form').isVisible(),true);
  assert.equal(await page.locator('#settings-form').isVisible(),false);
  await page.locator('[data-page=storage]').click();
  assert.equal(await page.locator('#storage-panel').isVisible(),true);
  await page.locator('[data-page=overview]').click();
  await page.locator('[data-action=details]').first().click();
  assert.equal(await page.locator('#agent-config').isVisible(),false,'opening details is read-only');
  assert.equal(await page.locator('#agent-field-subscription_start_error').textContent(),'Could not start <wake>');
  await page.getByRole('tab',{name:'Configuration',exact:true}).click();
  assert.equal(await page.locator('#agent-config').isVisible(),true);
  assert.equal(await page.locator('#agent-field-limits').textContent(),'Active agents: soft 6, hard 8');
  await page.getByRole('tab',{name:'Overview',exact:true}).click();
  assert.equal(await page.locator('#agent-config').isVisible(),false);
}));

test('agent sections retain configuration drafts and stop hidden output requests',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Worker',state:'idle',harness:'codex',model:'gpt-6.1-sol',effort:'medium',task:'Review request validation.'}];
  data.agentLogs[1]=['First recorded output'];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-action=details]').click();
  assert.equal(data.getRequests.filter(url=>url.includes('/agents/1/log')).length,0);
  await page.locator('#agent-tabs-configuration').click();await page.locator('[name=agent_effort]').selectOption('high');
  await page.locator('#agent-tabs-activity').click();await page.waitForFunction(()=>document.querySelector('#agent-log').textContent.includes('First recorded'));
  await page.locator('#agent-tabs-overview').click();await page.evaluate(()=>refresh());
  const count=data.getRequests.filter(url=>url.includes('/agents/1/log')).length;
  data.agentLogs[1].push('Second recorded output');await page.evaluate(()=>refresh());
  assert.equal(data.getRequests.filter(url=>url.includes('/agents/1/log')).length,count,'hidden output does not poll');
  await page.locator('#agent-tabs-configuration').click();assert.equal(await page.locator('[name=agent_effort]').inputValue(),'high');
  await page.locator('#agent-tabs-activity').click();await page.waitForFunction(()=>document.querySelector('#agent-log').textContent.includes('Second recorded'));
  await page.locator('[data-close=agent-dialog]').click();await page.locator('[data-action=details]').click();
  assert.equal(await page.locator('#agent-tabs-overview').getAttribute('aria-selected'),'true');
  assert.equal(await page.locator('#agent-config').isVisible(),false);
}));

test('validation reveals the first invalid settings section when several sections contain invalid fields',async()=>fixture(async(page,data)=>{
  await page.locator('[data-page=settings]').click();await page.locator('#settings-jump-limits').click();
  await page.locator('[data-limit=active] [name=soft]').fill('-1');
  await page.locator('#settings-jump-behavior').click();await page.locator('[name=max_lock_ttl_secs]').fill('0');
  await page.locator('#settings-jump-prompts').click();await page.locator('[form=settings-form]').click();
  assert.equal(await page.locator('#settings-jump-limits').getAttribute('aria-selected'),'true');
  assert.equal(await page.locator('[data-limit=active] [name=soft]').evaluate(node=>document.activeElement===node),true);
  assert.equal(data.requests.length,0);
}));

test('installation settings and storage work from the dashboard without selecting a project', async () => fixture(async (page,data) => {
  await page.goto(new URL('/',page.url()).href);
  await page.getByRole('heading',{name:'All projects'}).waitFor();
  await page.locator('[data-page=application]').click();
  const interval=page.locator('[name=usage_poll_secs]');
  await page.waitForFunction(()=>document.querySelector('[name=usage_poll_secs]').value==='120');
  await interval.fill('90');
  data.globalSettings.usage_poll_secs=240;
  await page.evaluate(()=>refresh());
  assert.equal(await interval.inputValue(),'90');
  assert.match(await page.locator('#server-settings-status').textContent(),/changed elsewhere/);
  await page.locator('[data-page=storage]').click();
  assert.match(await page.locator('#storage-scope').textContent(),/no project selected/);
  await page.locator('#all-projects-link').click();
  await page.getByRole('heading',{name:'All projects'}).waitFor();
  assert.equal(new URL(page.url()).search,'');
}));

test('project safeguard settings accept zero budgets and require a complete rolling threshold', async () => fixture(async (page,data)=>{
  await page.locator('[data-page=settings]').click();
  const details=page.locator('#settings-limits details').filter({has:page.locator('[name=max_agents_created]')});
  await (await visibleControl(page,details.locator(':scope > summary'))).click();
  const status=details.locator('[data-safeguard-status]');
  await status.locator('summary').click();
  await status.getByText('No launch or retry safeguards are configured.').waitFor();
  await status.locator('summary').click();
  data.safeguardStatus=['Fixture applied safeguard counts'];
  await status.locator('summary').click();
  await status.getByText('Fixture applied safeguard counts').waitFor();
  await status.locator('summary').click();
  await details.locator('[name=max_agents_created]').fill('20');
  await details.locator('[name=delegated_crash_retries]').fill('0');
  const provider=details.locator('[data-crash-provider=claude]');
  await provider.locator('[name=failures]').fill('3');
  await page.locator('[form=settings-form]').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent.includes('both a failure count and a window'));
  assert.equal(data.settings.limits.max_agents_created,undefined,'an invalid draft did not save');
  await provider.locator('[name=window_secs]').fill('3600');
  await saveSettings(page);
  for (const width of [375,1280]) {
    await page.setViewportSize({width,height:800});
    await details.evaluate(el=>{el.scrollIntoView({block:'start'});window.scrollBy(0,-68);});
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),'limits fit at '+width);
    if (process.env.ACOM_SAFEGUARD_SCREENSHOTS) await page.screenshot({path:path.join(process.env.ACOM_SAFEGUARD_SCREENSHOTS,'safeguards-'+width+'.png')});
  }
  assert.equal(data.settings.limits.max_agents_created,20);
  assert.equal(data.settings.limits.delegated_crash_retries,0);
  assert.deepEqual(data.settings.limits.provider_crashes,{claude:{unresolved:null,failures:3,window_secs:3600}});
}));

test('all agent and settings sections are visible on a phone without sideways scrolling',async()=>fixture(async(page,data)=>{
  data.agents=designAgents();await manualPolling(page);
  await page.setViewportSize({width:320,height:670});await reloadPage(page);
  const visibleTabs=async selector=>{
    const clipped=await page.locator(selector).evaluate(root=>{
      const r=root.getBoundingClientRect();
      return [...root.querySelectorAll('[role=tab]')].filter(tab=>{
        const b=tab.getBoundingClientRect();
        return b.left<r.left-1||b.right>r.right+1||tab.scrollWidth>tab.clientWidth+1;
      }).map(tab=>tab.innerText);
    });
    assert.deepEqual(clipped,[],selector);
  };
  await page.locator('[data-action=details]').first().click();await page.locator('#agent-field-task').waitFor();
  await visibleTabs('#agent-tabs');
  await page.locator('#agent-tabs-overview').press('End');
  assert.equal(await page.locator('#agent-tabs-configuration').getAttribute('aria-selected'),'true');
  await visibleTabs('#agent-tabs');
  await page.locator('#agent-dialog .dialog-close').click();
  await openSidebar(page);await page.locator('[data-page=settings]').click();
  await page.locator('#settings-jump-models').waitFor();await visibleTabs('#settings-jump');
  await page.locator('#settings-jump-prompts').click();
  await page.locator('[name=prompt_launch]').waitFor();await visibleTabs('#settings-jump');
}));

test('Jump to finds nested settings, honors the active draft and leaves edits alone',async()=>fixture(async(page,data)=>{
  await manualPolling(page);await reloadPage(page);
  const dialog=page.locator('#jump-dialog'),query=dialog.getByRole('combobox');
  await page.keyboard.press('Control+k');await query.waitFor();
  assert.equal(await query.evaluate(el=>el===document.activeElement),true);
  await query.fill('guidance');await query.press('Enter');
  const field=page.locator('[name=guidance_bytes]');await field.waitFor();await field.fill('3500');
  await page.keyboard.press('Control+k');
  assert.equal(await dialog.isVisible(),false,'a shortcut cannot take over an editor');
  await page.locator('#jump-open').click();await query.fill('limits');await query.press('Enter');
  assert.equal(await page.locator('#settings-jump-limits').getAttribute('aria-selected'),'true');
  await page.locator('#jump-open').click();await query.fill('prompt');await query.press('Enter');
  assert.equal(await field.inputValue(),'3500');
  await page.locator('#jump-open').click();await query.fill('project permissions');await query.press('Enter');
  await page.locator('#permission-bulk-dialog').waitFor();
  assert.equal(await dialog.isVisible(),false);
  await page.keyboard.press('Escape');
  assert.deepEqual(data.requests,[],'navigation never submits or applies a setting');
}));
