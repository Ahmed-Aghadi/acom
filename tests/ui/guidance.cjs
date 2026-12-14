const {
  test, assert, path, projectId, settings, fixture, reloadPage, visibleControl, openLaunch,
  saveSettings, selectText, holdRequest, manualPolling, addLaunchGrant
} = require('./helpers.cjs');

test('model/effort selections and custom defaults persist; polling preserves drafts', async () => fixture(async (page, data) => {
  await page.locator('[data-page="settings"]').click();
  const root = page.locator('[data-harness="codex"]');
  assert.match(await root.locator('[name=model]').textContent(), /GPT-5.6 Terra · gpt-5.6-terra/);
  await (await visibleControl(page,root.locator('[name=model]'))).selectOption('gpt-5.6-terra');
  await (await visibleControl(page,root.locator('.model-picker summary'))).click();
  await (await visibleControl(page,root.locator('[name=allowed_model][value="gpt-6.1-sol"]'))).uncheck();
  await (await visibleControl(page,root.locator('[name=add_model]'))).fill('gpt-next');
  await (await visibleControl(page,root.locator('[data-add-model]'))).click();
  await (await visibleControl(page,root.locator('[name=model]'))).selectOption('gpt-next');
  await (await visibleControl(page,root.locator('[name=allowed_effort][value=high]'))).uncheck();
  await page.waitForTimeout(2100);
  assert.equal(await root.locator('[name=model]').inputValue(), 'gpt-next');
  await saveSettings(page);
  assert.deepEqual(data.settings.harnesses.codex.models, ['gpt-5.6-terra', 'gpt-6-luna', 'gpt-next']);
  assert.equal(data.settings.harnesses.codex.model, 'gpt-next');
  assert.deepEqual(data.settings.harnesses.codex.efforts, ['low', 'medium']);
  assert.deepEqual(data.settings.harnesses.codex.flags, ['--dangerously-bypass-approvals-and-sandbox']);
  await (await visibleControl(page,root.locator('[name=model]'))).selectOption('__custom__');
  await (await visibleControl(page,root.locator('[name=custom_model]'))).fill('gpt-future');
  await saveSettings(page);
  assert.equal(data.settings.harnesses.codex.model, 'gpt-future');
  assert.ok(data.settings.harnesses.codex.models.includes('gpt-future'));
  await reloadPage(page);
  await page.locator('[data-page="settings"]').click();
  await root.locator('[name=model] option[value="gpt-future"]').waitFor({ state: 'attached' });
  assert.equal(await root.locator('[name=model]').inputValue(), 'gpt-future');
}));

test('launch effort choices follow the selected model capabilities', async () => fixture(async page => {
  await openLaunch(page);
  await page.locator('#launch-harness').selectOption('codex');
  await page.locator('#launch-effort').selectOption('ultra');
  await page.locator('#launch-model').selectOption('gpt-6-luna');
  assert.equal(await page.locator('#launch-effort option[value=ultra]').count(), 0);
  assert.equal(await page.locator('#launch-effort').inputValue(), 'medium');
  await page.locator('#launch-model').selectOption('__custom__');
  assert.equal(await page.locator('#launch-effort option[value=ultra]').count(), 1);
}));

test('project and model strings are text, not injected markup', async () => fixture(async (page, data) => {
  const id = 'x"><img/src=x/onerror=window.pwned=1>';
  data.settings.harnesses.codex.models.push(id);
  data.projects[0].name = '<img src=x onerror=window.pwned=1>';
  await reloadPage(page);
  await page.locator('[data-page="settings"]').click();
  const root = page.locator('[data-harness=codex]');
  await (await visibleControl(page,root.locator('.model-picker summary'))).click();
  await root.locator('[name=allowed_model]').last().waitFor();
  assert.equal(await root.locator('[name=allowed_model]').last().inputValue(), id);
  assert.equal(await page.locator('img').count(), 0);
  assert.equal(await page.evaluate(() => window.pwned), undefined);
}));

test('a project with no enabled harness cannot launch', async () => fixture(async (page, data) => {
  const custom = settings();
  for (const h of Object.values(custom.harnesses)) h.enabled = false;
  data.projects[1].config = null; data.projects[1].custom = custom;
  await openLaunch(page);
  await page.locator('#launch-project-select').selectOption(projectId(2));
  await page.waitForFunction(() => document.querySelector('#toast').textContent.includes('No harnesses are enabled'));
  assert.equal(await page.locator('#launch-form button.primary').isDisabled(), true);
  await page.locator('[data-close=launch-dialog]:not(.dialog-close)').click();
  assert.equal(data.requests.length, 0);
}));

test('project guidance previews stay read-only and conflicting selected-agent edits preserve the draft',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Worker',state:'idle'}];
  const group={occasions:['compact'],audience:{type:'group',name:'Team'},text:'A group instruction'};
  const selected={occasions:['compact'],audience:{type:'agents',ids:[1]},text:'Review this update'};
  let rules=[group,selected],version=1,conflict=true;
  await page.route('**/prompt-rules*',async route=>{
    if(route.request().method()==='PUT'){
      if(conflict){conflict=false;rules=[selected];version++;return route.fulfill({status:409,json:{error:'rules changed'}});}
      const body=route.request().postDataJSON();assert.equal(body.version,String(version));
      rules=body.rules;version++;return route.fulfill({json:{saved:true}});
    }
    return route.fulfill({json:{rules,version:String(version),successors:{1:[8]}}});
  });
  await page.route('**/prompt-preview?**',route=>route.fulfill({json:{builtin:'Built-in prompt',additions:[{source:'Group Team',text:'<literal instruction>'}]}}));
  await page.locator('[data-page=settings]').click();await page.locator('#settings-jump-prompts').click();
  await page.locator('#prompt-preview-open').click();
  await page.waitForFunction(()=>document.querySelector('#prompt-preview-text').textContent==='Built-in prompt');
  assert.match(await page.locator('#prompt-preview-additions').innerText(),/Group Team[\s\S]*<literal instruction>/);
  await page.keyboard.press('Escape');
  await page.locator('#prompt-rules-open').click();
  await page.locator('[data-edit-rule="1"]').waitFor();
  assert.match(await page.locator('#prompt-rule-list').innerText(),/#1 → #8 \(current\)/);
  await page.locator('[data-edit-rule="1"]').click();
  await page.locator('#prompt-rule-form [name=text]').fill('New text');
  await page.locator('#prompt-rule-form button[type=submit]').click();
  await page.waitForFunction(()=>document.querySelector('#prompt-rule-status').textContent.includes('Your draft is preserved'));
  assert.equal(await page.locator('#prompt-rule-form [name=text]').inputValue(),'New text');
  await page.locator('#prompt-rule-form button[type=submit]').click();
  await page.waitForFunction(()=>document.querySelector('#prompt-rule-form').hidden);
  assert.equal(rules.length,1);assert.equal(rules[0].text,'New text');
  await page.keyboard.press('Escape');
  await page.locator('#prompt-rules-open').click();
  await page.locator('[data-edit-rule="0"]').waitFor();
  assert.match(await page.locator('#prompt-rule-list').innerText(),/#1 → #8/);
}));

test('prompt guidance is literal and recovery settings persist independently of server settings',async()=>fixture(async(page,data)=> {
  await page.locator('[data-page=settings]').click();
  await page.locator('#settings-jump-prompts').click();
  const text='Keep {task}, {updates}, $HOME and <tag> literal.';
  await (await visibleControl(page,'[name=prompt_resume]')).fill(text);
  await (await visibleControl(page,'[name=auto_resume]')).uncheck();
  await saveSettings(page); await reloadPage(page); await page.locator('[data-page=settings]').click();
  await page.locator('#settings-jump-prompts').click();
  assert.equal(await page.locator('[name=prompt_resume]').inputValue(),text);
  assert.equal(data.settings.prompts.resume,text);
  await page.locator('[data-page=application]').click();
  await page.waitForFunction(() => !document.querySelector('[name=usage_poll_secs]').disabled);
  assert.equal(await page.locator('[name=usage_poll_secs]').inputValue(),'120');
  assert.equal(await page.locator('[name=auto_resume]').isChecked(),false);
}));

test('a previously rejected model has an explicit warning and no silent replacement',async()=>fixture(async(page,data)=> {
  data.agents=[{id:1,project:projectId(1),state:'crashed',harness:'codex',model:'gpt-6.1-sol',problem:'Model not supported with this account'}];
  await reloadPage(page); await openLaunch(page); await page.locator('#launch-harness').selectOption('codex');
  assert.equal(await page.locator('#launch-model').inputValue(),'gpt-6.1-sol');
  assert.match(await page.locator('#launch-model-warning').textContent(),/previous launch rejected/);
  await page.locator('#launch-model').selectOption('gpt-6-luna');
  assert.equal(await page.locator('#launch-model-warning').isHidden(),true);
  assert.equal(data.requests.length,0);
}));

test('model errors offer an explicit alternative launch while retaining the original agent',async()=>fixture(async(page,data)=> {
  data.agents=[{id:1,project:projectId(1),name:'Unavailable',state:'crashed',harness:'codex',model:'gpt-6.1-sol',task:'Original task',problem:'Model not supported with this account'}];
  await reloadPage(page);
  await openLaunch(page);await addLaunchGrant(page);
  await page.locator('[data-close=launch-dialog]:not(.dialog-close)').click();
  assert.equal(await page.locator('[data-action=resume]').textContent(),'Retry same model');
  await page.locator('[data-action=another-model]').click();
  await page.waitForFunction(() => document.querySelector('#launch-form [name=task]').value === 'Original task');
  assert.equal(await page.locator('#launch-permission-rules [data-permission-state]:checked').count(),0,'another task must not reuse a prior permission draft');
  assert.equal(await page.locator('#launch-form [name=task]').inputValue(),'Original task');
  assert.equal(await page.locator('#launch-harness').inputValue(),'codex');
  await page.locator('#launch-model').selectOption('gpt-6-luna');
  await page.locator('#launch-form button.primary').click();
  await page.waitForFunction(()=>!document.querySelector('#launch-dialog').open);
  assert.equal(data.requests.at(-1).body.model,'gpt-6-luna');
  assert.equal(data.agents[0].model,'gpt-6.1-sol');
}));

test('generic crashed turns offer same-model retry and explicit alternative without changing paused controls', async () => fixture(async (page, data) => {
  data.agents = [
    {id:1,project:projectId(1),name:'Failed turn',state:'crashed',harness:'codex',model:'gpt-6.1-sol',effort:'high',task:'Continue the original task',problem:'Stream failed: cyber-risk error'},
    {id:2,project:projectId(1),name:'Quota pause',state:'paused',pause_reason:'limit',harness:'codex',model:'gpt-6.1-sol',effort:'high'},
    {id:3,project:projectId(1),name:'Manual pause',state:'paused',pause_reason:'user',harness:'claude',model:'claude-opus-5-5',effort:'medium'},
  ];
  await reloadPage(page);
  const crash = page.locator('[data-agent="1"]');
  assert.equal(await crash.locator('[data-action=resume]').textContent(), 'Retry same model');
  assert.equal(await crash.locator('[data-action=another-model]').textContent(), 'Launch another model…');
  assert.equal(await page.locator('[data-agent="2"] [data-action=resume]').textContent(), 'Resume');
  assert.equal(await page.locator('[data-agent="3"] [data-action=resume]').textContent(), 'Resume');
  await crash.locator('[data-action=another-model]').click();
  await page.waitForFunction(() => document.querySelector('#launch-form [name=task]').value === 'Continue the original task');
  assert.equal(await page.locator('#launch-harness').inputValue(), 'codex');
  assert.equal(await page.locator('#launch-form [name=task]').inputValue(), 'Continue the original task');
  assert.equal(data.requests.length, 0, 'opening an alternative does not relaunch or rewrite the original');
  await page.locator('[data-close=launch-dialog]:not(.dialog-close)').click();
  await crash.locator('[data-action=resume]').click();
  await page.waitForFunction(() => document.querySelector('[data-agent="1"] .pill').textContent === 'working');
  assert.deepEqual(data.requests.at(-1), {url:'/agents/1/resume',method:'POST',body:{}});
  assert.equal(data.agents[0].model, 'gpt-6.1-sol');
}));

test('Claude windows display and save independent canonical thresholds', async () => fixture(async (page, data) => {
  data.settings.limits.usage.claude_five_hour = {soft:50,hard:90};
  data.settings.limits.usage.claude_seven_day = {soft:60,hard:90};
  data.usage = [{provider:'claude',win:'five_hour',used_pct:60,resets_at:Date.now()/1000+3600},{provider:'claude',win:'seven_day',used_pct:95,resets_at:Date.now()/1000+86400}];
  await reloadPage(page);
  assert.match(await page.locator('[data-window=five_hour] .meter-label').textContent(), /5-hour.*60%/);
  assert.match(await page.locator('[data-window=seven_day] .meter-label').textContent(), /Weekly.*95%/);
  assert.equal(await page.locator('[data-window=five_hour] .fill.warn').count(), 1);
  assert.equal(await page.locator('[data-window=seven_day] .fill.hard').count(), 1);
  assert.match(await page.locator('[data-window=five_hour] .meta').textContent(), /resets/);
  await page.locator('[data-page=settings]').click();
  const five = page.locator('[data-limit="usage.claude_five_hour"]');
  const weekly = page.locator('[data-limit="usage.claude_seven_day"]');
  assert.equal(await five.locator('[name=hard]').inputValue(), '90');
  assert.equal(await weekly.locator('[name=hard]').inputValue(), '90');
  await (await visibleControl(page,five.locator('[name=soft]'))).fill('20'); await (await visibleControl(page,five.locator('[name=hard]'))).fill('80');
  await (await visibleControl(page,weekly.locator('[name=soft]'))).fill('75'); await (await visibleControl(page,weekly.locator('[name=hard]'))).fill('85');
  await saveSettings(page);
  assert.deepEqual(data.settings.limits.usage.claude_five_hour, {soft:20,hard:80});
  assert.deepEqual(data.settings.limits.usage.claude_seven_day, {soft:75,hard:85});
  assert.equal(data.settings.limits.usage.claude, undefined);
  await reloadPage(page); await page.locator('[data-page=settings]').click();
  assert.equal(await weekly.locator('[name=hard]').inputValue(), '85');
  data.usage = [data.usage[0]];
  await page.evaluate(() => refresh());
  assert.match(await page.locator('[data-window=seven_day] .meter-label').textContent(), /unknown/);
  await page.setViewportSize({width:375,height:800});
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
}));

test('retry model choices exclude the source and update when source or provider changes', async () => fixture(async (page, data) => {
  await page.locator('[data-page=settings]').click();
  await (await visibleControl(page,'#add-retry-rule')).click();
  const rule = page.locator('[data-retry-rule]').first();
  const source = rule.locator('[name=retry_source]'), model = rule.locator('[name=retry_model]');
  assert.equal(await source.inputValue(), 'claude-sonnet-5-5');
  assert.equal(await model.locator('option[value="claude-sonnet-5-5"]').count(), 0);
  assert.equal(await model.inputValue(), 'claude-opus-5-5');
  await (await visibleControl(page,source)).selectOption('claude-opus-5-5');
  assert.equal(await model.locator('option[value="claude-opus-5-5"]').count(), 0);
  assert.equal(await model.inputValue(), 'claude-sonnet-5-5');
  await (await visibleControl(page,rule.locator('[name=retry_harness]'))).selectOption('codex');
  await (await visibleControl(page,model)).selectOption('gpt-6-luna');
  await (await visibleControl(page,source)).selectOption('gpt-6-luna');
  assert.equal(await model.locator('option[value="gpt-6-luna"]').count(), 0);
  assert.notEqual(await model.inputValue(), 'gpt-6-luna');
  await (await visibleControl(page,source)).selectOption('claude-opus-5-5');
  assert.equal(await model.locator('option[value="gpt-6-luna"]').count(), 1);
  await (await visibleControl(page,model)).selectOption('gpt-6-luna');
  await page.evaluate(() => refresh());
  assert.equal(await model.inputValue(), 'gpt-6-luna');
  await saveSettings(page);
  assert.deepEqual(data.settings.crash_retries, {'claude-opus-5-5':{harness:'codex',model:'gpt-6-luna',same_model_retries:0}});
}));

test('retry rules support custom IDs and reject duplicate source models without writes', async () => fixture(async (page, data) => {
  await page.locator('[data-page=settings]').click();
  await (await visibleControl(page,'#add-retry-rule')).click();
  const rule = page.locator('[data-retry-rule]').first();
  await (await visibleControl(page,rule.locator('[name=retry_source]'))).selectOption('__custom__');
  await (await visibleControl(page,rule.locator('[name=retry_custom_source]'))).fill('future-source');
  await (await visibleControl(page,rule.locator('[name=retry_model]'))).selectOption('__custom__');
  await (await visibleControl(page,rule.locator('[name=retry_custom_model]'))).fill('future-target');
  const beforeGrant = data.requests.length;
  await page.locator('[form=settings-form]').click();
  const modelsTab=await page.locator('#settings-jump-models').innerText();
  await page.waitForFunction(label=>document.querySelector('#toast').textContent.includes('allow its model in '+label),modelsTab,{timeout:4000});
  assert.equal(data.requests.length, beforeGrant, 'a retry cannot implicitly allow its target');
  const harness = page.locator('[data-harness=claude]');
  await (await visibleControl(page,harness.locator('.model-picker summary'))).click();
  await (await visibleControl(page,harness.locator('[name=add_model]'))).fill('future-target');
  await (await visibleControl(page,harness.locator('[data-add-model]'))).click();
  await saveSettings(page);
  assert.equal(data.settings.crash_retries['future-source'].model, 'future-target');
  await reloadPage(page); await page.locator('[data-page=settings]').click();
  assert.equal(await rule.locator('[name=retry_source]').inputValue(), 'future-source');
  assert.equal(await rule.locator('[name=retry_model]').inputValue(), 'future-target');
  await (await visibleControl(page,'#add-retry-rule')).click();
  const second = page.locator('[data-retry-rule]').last();
  await (await visibleControl(page,second.locator('[name=retry_source]'))).selectOption('__custom__');
  await (await visibleControl(page,second.locator('[name=retry_custom_source]'))).fill('future-source');
  const writes = data.requests.length;
  await page.locator('[form=settings-form]').click();
  await page.waitForFunction(() => document.querySelector('#toast').textContent.includes('Only one retry rule'));
  assert.equal(data.requests.length, writes);
}));

test('agent details preserve model drafts while polling and save provider-fixed next-turn changes', async () => fixture(async (page, data) => {
  data.agents = [{id:1,project:projectId(1),name:'Worker',state:'working',harness:'codex',model:'gpt-6.1-sol',effort:'ultra'}];
  await reloadPage(page); await page.locator('[data-action=details]').click();
  const config = page.locator('#agent-config');
  await (await visibleControl(page,config.locator('#save-agent-config'))).waitFor();
  assert.match(await config.textContent(), /current turn is not interrupted/);
  await (await visibleControl(page,config.locator('[name=agent_model]'))).selectOption('gpt-6-luna');
  assert.equal(await config.locator('[name=agent_effort] option[value=ultra]').count(), 0);
  await (await visibleControl(page,config.locator('[name=agent_effort]'))).selectOption('max');
  await page.evaluate(() => refresh());
  assert.equal(await config.locator('[name=agent_model]').inputValue(), 'gpt-6-luna');
  await (await visibleControl(page,config.locator('#save-agent-config'))).click();
  await page.waitForFunction(() => document.querySelector('#toast').textContent === 'Model and effort saved');
  assert.deepEqual(data.requests.at(-1), {url:'/agent-config',method:'POST',body:{id:1,if_config:{model:'gpt-6.1-sol',effort:'ultra'},model:'gpt-6-luna',effort:'max'}});
  assert.equal(data.agents[0].state, 'working');
  assert.equal(data.agents[0].harness, 'codex');
  assert.equal(await config.locator('select option[value="claude-sonnet-5-5"]').count(), 0);
  await (await visibleControl(page,config.locator('[name=agent_model]'))).selectOption('__custom__');
  const writes = data.requests.length;
  await page.locator('#agent-dialog [data-close=agent-dialog]').click();
  assert.equal(await page.locator('#agent-dialog').isVisible(), false);
  assert.equal(data.requests.length, writes, 'close ignores an empty custom-model draft');
}));

test('configure errors outside the specific HTTP409 prior-crash warning never prompt or retry', async () => fixture(async (page, data) => {
  data.agents = [{id:1,project:projectId(1),name:'Worker',state:'working',harness:'codex',model:'gpt-6.1-sol',effort:'medium'}];
  await reloadPage(page); await page.locator('[data-action=details]').click();
  const config = page.locator('#agent-config');
  await (await visibleControl(page,config.locator('#save-agent-config'))).waitFor();
  await config.locator('[name=agent_effort]').selectOption('high');
  let confirmations = 0;
  page.on('dialog', dialog => { confirmations++; dialog.dismiss(); });
  for (const error of [{status:409,message:'Usage limit: confirm after reset'}, {status:500,message:'Previous crashes for gpt-6-luna: unavailable history'}]) {
    data.agentConfigError = error;
    const count = data.requests.length;
    await (await visibleControl(page,config.locator('#save-agent-config'))).click();
    await page.waitForFunction(message => document.querySelector('#toast').textContent === message, error.message);
    assert.equal(data.requests.length, count + 1);
    assert.equal(Object.hasOwn(data.requests.at(-1).body,'ack_crashes'), false);
  }
  assert.equal(confirmations, 0);
}));

test('details show queued cross-provider replacements and link the explicit successor', async () => fixture(async (page, data) => {
  data.agents = [
    {id:1,project:projectId(1),name:'Predecessor',state:'working',harness:'codex',model:'gpt-6.1-sol',effort:'high',replacement_request:{harness:'claude',model:'claude-sonnet-5-5',blocked:null}},
    {id:2,project:projectId(1),name:'Old recovery target',state:'closed',harness:'claude',model:'claude-haiku-5-5',effort:'medium'},
    {id:3,project:projectId(1),name:'Successor',state:'working',harness:'claude',model:'claude-sonnet-5-5',effort:'high'},
  ];
  await reloadPage(page); await page.locator('[data-agent="1"] [data-action=details]').click();
  const details = page.locator('#agent-details');
  await details.locator('dt[data-key=replacement_request]').waitFor();
  assert.match(await details.textContent(), /pending replacement.*claude \/ claude-sonnet-5-5.*current turn exits/s);
  data.agents[0].state = 'done';
  data.agents[0].replacement_request.blocked = 'Hard <target> limit';
  await page.evaluate(() => refresh());
  assert.match(await details.textContent(), /Waiting: Hard <target> limit/);
  assert.equal(await details.locator('target').count(), 0);
  data.agents[0].state = 'replaced';
  data.agents[0].replacement_request = null;
  data.agents[0].replacement = 3;
  data.agents[0].retry = {source:'gpt-6.1-sol',handled:1,replacement:2,blocked:null};
  await page.evaluate(() => refresh());
  assert.equal(await details.locator('dt[data-key=replacement_request]').count(), 0);
  assert.equal(await page.locator('#save-agent-config').count(), 0);
  assert.equal(await details.locator('[data-action=details]').textContent(), 'Replacement agent #3');
  await details.locator('[data-action=details]').click();
  await page.waitForFunction(() => document.querySelector('#agent-details').textContent.includes('Successor'));
  assert.equal(await page.locator('#save-agent-config').count(), 1);
  assert.equal(data.requests.length, 0);
}));

test('a stale launch failure cannot prompt or force a request from a reopened dialog', async () => fixture(async (page, data) => {
  data.hardLimit = true;
  const pending = await holdRequest(page, '**/agents');
  let confirmations = 0;
  page.on('dialog', dialog => { confirmations++; dialog.accept(); });
  await openLaunch(page); await (await visibleControl(page,'#launch-form [name=task]')).fill('Original task');
  await page.locator('#launch-form button.primary').click(); await pending.started;
  await page.locator('[data-close=launch-dialog]:not(.dialog-close)').click(); await openLaunch(page);
  await (await visibleControl(page,'#launch-form [name=task]')).fill('New task');
  pending.release(); await pending.remove();
  await page.waitForFunction(() => document.querySelector('#toast').textContent.includes('hard limit reached'));
  assert.equal(confirmations, 0);
  assert.equal(data.requests.filter(r => r.url === '/agents').length, 1);
  assert.equal(await page.locator('#launch-form [name=task]').inputValue(), 'New task');
  assert.equal(await page.locator('#launch-dialog').isVisible(), true);
}));

test('keyboard usage switching clears selected content from the previous provider',async()=>fixture(async(page,data)=>{
  await manualPolling(page);await reloadPage(page);await page.locator('[data-usage=claude]').first().click();
  await selectText(page,'#usage-details');await page.keyboard.press('Escape');
  await page.locator('[data-usage=codex]').focus();await page.keyboard.press('Enter');
  assert.equal(await page.locator('#usage-details [data-check-usage]').getAttribute('data-check-usage'),'codex');
  assert.match(await page.locator('#usage-details > p').first().textContent(),/^codex ·/);
  await page.evaluate(()=>getSelection().removeAllRanges());await page.evaluate(()=>new Promise(requestAnimationFrame));
  assert.equal(await page.locator('#usage-details [data-check-usage]').getAttribute('data-check-usage'),'codex');
  assert.equal(data.requests.length,0,'switching usage views must not schedule a usage check');
}));

test('peer wake rules and multi-occasion agent preferences stay scoped to the open editor',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Coordinator',state:'idle'}];
  await manualPolling(page);await reloadPage(page);
  const saves=[];
  await page.route('**/agents/1/preferences*',route=>{
    if(route.request().method()==='POST')saves.push(route.request().postDataJSON());
    return route.fulfill({json:{version:'v1',agent:1,guidance:{author:2,value:{text:'Take notes',occasions:['compact']}}}});
  });
  await page.locator('[data-id="1"][data-action=details]').click();
  await (await visibleControl(page,'#agent-preferences-open')).click();
  const form=page.locator('#preferences-form');
  await form.locator('[name=mode]').selectOption('filter');
  await form.locator('[name=tags]').fill('build, review');
  await form.locator('[data-always]').check();
  for(const width of [1280,375]){
    await page.setViewportSize({width,height:840});
    if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'preferences-'+width+'.png')});
    assert.ok(await form.evaluate(n=>n.scrollWidth<=n.clientWidth+1));
  }
  await form.locator('button[type=submit]').click();
  await page.locator('#preferences-dialog').waitFor({state:'hidden'});
  assert.deepEqual(saves[0].preferences.wake,{tags:['build','review']});
  assert.deepEqual(saves[0].preferences.guidance.occasions.sort(),['compact','launch','resume','wake']);
  assert.equal(saves[0].notify,false);
}));

test('model notes page back with keyboard and retain the chosen agent context on phone',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Fictional worker',state:'idle',harness:'codex',model:'gpt-6.1-sol',effort:'medium'}];
  let failNext=false,staleNext=false,revision=0;
  await page.route('**/model-notes**',route=>{
    const second=new URL(route.request().url()).searchParams.has('before');
    if(second&&failNext){failNext=false;return route.fulfill({status:503,json:{error:'Notes temporarily unavailable'}});}
    if(second&&staleNext){staleNext=false;revision++;return route.fulfill({status:409,json:{error:'collection changed; restart paging without a cursor'}});}
    return route.fulfill({json:{items:[{id:second?1:2,provider:'codex',model:second?'fiction-b':'fiction-a',weight:1,effective:0,at:100,note:'Fictional observation'}],total:2,has_more:!second,next_before:second?null:2,through:2,revision:'rev'+revision}});
  });
  await reloadPage(page);await page.setViewportSize({width:375,height:780});
  await page.locator('[data-action=details]').click();await page.locator('#agent-tabs-usage').click();await page.locator('#agent-cost-open').click();
  assert.equal(await page.locator('#cost-filter [name=agent]').inputValue(),'1');
  assert.equal(await page.locator('#cost-filter [name=by]').inputValue(),'turn');
  await page.locator('#cost-notes summary').click();
  const notes=page.locator('#cost-revisions'),next=page.locator('#note-next'),prev=page.locator('#note-prev');
  await notes.getByText(/fiction-a/).waitFor();
  await next.focus();await next.press('Enter');await notes.getByText(/fiction-b/).waitFor();
  assert.equal(await prev.isVisible(),true);
  await prev.focus();await prev.press('Enter');await notes.getByText(/fiction-a/).waitFor();
  failNext=true;await next.click();await page.locator('#note-status').filter({hasText:'Notes temporarily unavailable'}).waitFor();
  assert.match(await notes.innerText(),/fiction-a/);assert.equal(await next.isVisible(),true);
  staleNext=true;await next.click();await page.locator('#note-status').filter({hasText:'Report changed'}).waitFor();
  assert.match(await notes.innerText(),/fiction-a/);assert.equal(await prev.isHidden(),true);
  assert.equal(await page.locator('#cost-filter [name=agent]').inputValue(),'1');
  assert.ok(await page.locator('#cost-dialog').evaluate(node=>node.scrollWidth<=node.clientWidth+2));
}));

test('wide settings expose both provider defaults together and preserve model choices on small screens',async()=>fixture(async(page,data)=>{
  await manualPolling(page);await page.setViewportSize({width:1600,height:900});await reloadPage(page);
  await page.locator('[data-page=settings]').click();
  await page.locator('#settings-models [data-harness=codex]').waitFor();
  const defaults=page.locator('#settings-models [data-harness] select[name=model]');
  const bounds=await defaults.evaluateAll(nodes=>nodes.map(node=>node.getBoundingClientRect().toJSON()));
  assert.equal(bounds.length,2);
  assert.equal(bounds[0].top,bounds[1].top);
  assert.ok(bounds[0].bottom<900&&bounds[0].right<bounds[1].left);
  const values=await defaults.evaluateAll(nodes=>nodes.map(node=>node.value));
  await page.setViewportSize({width:360,height:730});
  assert.ok(await page.locator('#settings-models').evaluate(el=>el.scrollWidth<=el.clientWidth));
  assert.deepEqual(await defaults.evaluateAll(nodes=>nodes.map(node=>node.value)),values);
}));

test('per-agent guidance policy can change and clear each byte limit without changing project prompts',async()=>fixture(async(page,data)=>{
  const before={...data.settings.prompts};
  await page.locator('[data-page=settings]').click();
  await page.locator('#settings-jump-prompts').click();
  const total=page.locator('[name=guidance_bytes]'),compact=page.locator('[name=compact_bytes]');
  assert.equal(await total.inputValue(),'2000');assert.equal(await compact.inputValue(),'1000');
  await total.fill('0');assert.ok(await total.evaluate(input=>!input.checkValidity()));
  await total.fill('8192');await compact.fill('');
  await saveSettings(page);await reloadPage(page);
  assert.deepEqual(data.settings.preference_limits,{guidance_bytes:8192,compact_bytes:null});
  await page.locator('[data-page=settings]').click();await page.locator('#settings-jump-prompts').click();
  assert.equal(await total.inputValue(),'8192');assert.equal(await compact.inputValue(),'');
  await total.fill('');await compact.fill('3500');await saveSettings(page);
  assert.deepEqual(data.settings.preference_limits,{guidance_bytes:null,compact_bytes:3500});
  for(const [key,value] of Object.entries(before))assert.equal(data.settings.prompts[key],value);
}));

test('retained guidance preview shows slots, dormant lineage and removes one reviewed rule',async()=>fixture(async page=>{
  const selected={occasions:['launch'],audience:{type:'agents',ids:[1]},text:'A saved <private> instruction'};
  const group={occasions:['wake'],audience:{type:'group',name:'review'},text:'Keep group guidance'};
  let rules=[selected,group],version=1;
  await page.route('**/prompt-rules*',route=>{
    if(route.request().method()==='PUT'){
      const body=route.request().postDataJSON();
      assert.equal(body.version,String(version));
      assert.deepEqual(body.rules,[group]);
      rules=body.rules;version++;
      return route.fulfill({json:{saved:true}});
    }
    return route.fulfill({json:{rules,version:String(version),successors:{1:[8]},agent_states:{1:'replaced',8:'closed'},rule_count:rules.length,rule_limit:128}});
  });
  await page.locator('[data-page=settings]').click();
  await page.locator('#settings-jump-prompts').click();
  await page.locator('#prompt-rules-open').click();
  await page.locator('[data-delete-rule="0"]').waitFor();
  assert.match(await page.locator('#prompt-rule-count').innerText(),/2 of 128/);
  assert.match(await page.locator('#prompt-rule-list').innerText(),/#1 \(replaced\) → #8 \(closed\)/);
  await page.locator('.prompt-rule-entry').first().locator('summary').click();
  assert.match(await page.locator('.prompt-rule-entry').first().innerText(),/including permanent replacements/);
  assert.equal(await page.locator('.prompt-rule-entry').first().locator('pre').innerText(),'A saved <private> instruction');
  for(const width of [1280,390]){
    await page.setViewportSize({width,height:800});
    if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`retained-guidance-${width}.png`)});
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
  }
  let confirmation='';
  page.once('dialog',dialog=>{confirmation=dialog.message();dialog.accept();});
  await page.locator('[data-delete-rule="0"]').click();
  await page.waitForFunction(()=>document.querySelector('#prompt-rule-count')?.textContent.includes('1 of 128'));
  assert.match(confirmation,/permanent replacements/);
  assert.equal(rules.length,1);
  assert.match(await page.locator('#prompt-rule-list').innerText(),/Group review/);
}));
