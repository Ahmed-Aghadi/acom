const {test,assert,fs,path,fixture,openLaunch,openSidebar,visibleControl,projectId,manualPolling,reloadPage} = require('./helpers.cjs');

for(const width of [320,390,1280])test(`mobile forms keep usable fields at ${width}px`,async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,project:projectId(1),name:'Coordinator',state:'idle'}];
  await manualPolling(page);await page.setViewportSize({width,height:width<600?568:900});await reloadPage(page);
  const snap=async name=>{if(process.env.ACOM_UI_SCREENSHOT_DIR){fs.mkdirSync(process.env.ACOM_UI_SCREENSHOT_DIR,{recursive:true});await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`mobile-forms-${name}-${width}.png`)})}};
  const check=async(selector,min=width<600?200:0)=>{
    const rows=await page.locator(selector).evaluateAll((nodes,min)=>nodes.filter(node=>node.checkVisibility()).map(node=>({text:node.textContent.slice(0,45),width:node.getBoundingClientRect().width,fit:node.getBoundingClientRect().left>=0&&node.getBoundingClientRect().right<=innerWidth+1&&(innerWidth>=600||node.scrollWidth<=node.clientWidth+1),min})),min);
    assert.ok(rows.length,`visible ${selector}`);
    for(const row of rows){assert.ok(row.fit,`${selector}: ${row.text} overflows`);assert.ok(row.width>=row.min,`${selector}: ${row.text} is only ${row.width}px wide`);}
  };
  await openSidebar(page);await page.locator('[data-page=settings]').click();
  await check('#settings-form .config-selection .form-grid > label, #settings-models .form-grid > label:not(.wide)');
  await snap('settings');
  await openLaunch(page);
  await check('#launch-form > .form-grid > label:not(.wide)');
  await (await visibleControl(page,'#launch-permissions > summary')).click();
  await page.locator('#launch-permission-rules [data-scope=launched]').evaluate(node=>node.open=true);
  await check('#launch-permission-rules .permission-action');
  await snap('launch');
  await page.locator('#launch-form > .dialog-actions [data-close=launch-dialog]').click();
  await page.route('**/agents/1/preferences*',route=>route.fulfill({json:{version:'v1',agent:1,guidance:null}}));
  await (await visibleControl(page,'[data-id="1"][data-action=details]')).click();
  await (await visibleControl(page,'#agent-preferences-open')).click();
  await page.locator('#preferences-form [name=mode]').selectOption('filter');
  await check('#wake-fields > label');
  await snap('preferences');
  await page.locator('#preferences-close').click();
}));

for(const width of [320,390])test(`bulk and guidance editors remain usable at ${width}px`,async()=>fixture(async(page)=>{
  await manualPolling(page);await page.setViewportSize({width,height:568});await reloadPage(page);
  await openSidebar(page);await page.locator('[data-page=settings]').click();
  await (await visibleControl(page,'#permission-bulk-open')).click();
  const bulk=page.locator('#permission-bulk-dialog');
  assert.equal(await bulk.isVisible(),true);
  assert.equal(await page.locator('#bulk-fields > .form-grid').evaluate(node=>getComputedStyle(node).gridTemplateColumns.split(' ').length),1);
  assert.equal(await bulk.evaluate(node=>node.getBoundingClientRect().bottom<=innerHeight&&node.scrollWidth<=node.clientWidth+1),true);
  if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`mobile-forms-bulk-${width}.png`)});
  await page.locator('#permission-bulk-dialog .dialog-close').click();
  await page.route('**/prompt-rules*',route=>route.fulfill({json:{rules:[],version:'1',successors:{}}}));
  await (await visibleControl(page,'#prompt-rules-open')).click();
  await page.locator('#prompt-rule-new').click();
  const rules=page.locator('#prompt-rules-dialog');
  assert.equal(await rules.evaluate(node=>node.getBoundingClientRect().bottom<=innerHeight&&node.scrollWidth<=node.clientWidth+1),true);
  assert.equal(await page.locator('#prompt-rule-form .form-grid').first().evaluate(node=>getComputedStyle(node).gridTemplateColumns.split(' ').length),1);
  if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`mobile-forms-guidance-${width}.png`)});
}));

for(const width of [320,390,1280])test(`settings sections stay bounded at ${width}px`,async()=>fixture(async(page)=>{
  await manualPolling(page);await page.setViewportSize({width,height:width<600?568:900});await reloadPage(page);
  await openSidebar(page);await page.locator('[data-page=settings]').click();
  for(const name of ['models','limits','behavior','recovery','prompts']) {
    await page.locator(`#settings-jump-${name}`).focus();await page.keyboard.press('Enter');
    const section=page.locator(`#settings-${name}`);
    assert.equal(await section.evaluate(node=>node.scrollWidth<=node.clientWidth+1),true,`${name} section overflows at ${width}px`);
    if(width<600)await page.waitForFunction(name=>document.querySelector(`#settings-${name}`).getBoundingClientRect().top<=240,name);
    if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`mobile-forms-settings-${name}-${width}.png`)});
  }
}));
