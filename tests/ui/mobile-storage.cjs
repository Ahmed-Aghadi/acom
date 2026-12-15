const {test,assert,fixture,openSidebar,path,projectId,reloadPage} = require('./helpers.cjs');

async function capture(page,name) {
  if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`mobile-storage-${name}.png`),fullPage:true});
}

async function size(page,selector) {
  return page.locator(selector).first().evaluate(node=>({height:node.getBoundingClientRect().height,width:node.getBoundingClientRect().width}));
}

test('storage and archive controls remain touch sized without horizontal clipping',async()=>fixture(async page=>{
  for(const width of [320,375,390]) {
    await page.setViewportSize({width,height:640});
    await openSidebar(page);
    await page.locator('[data-page=storage]').click();
    await page.locator('#page-storage.active').waitFor();
    for(const selector of ['#space-views button','#space-scan','#storage-calculate','#retention-check']) {
      assert.ok((await size(page,selector)).height>=44,`${selector} at ${width}`);
    }
    await page.locator('.project-data > details > summary').click();
    for(const selector of ['.project-data summary','.project-data button','.project-data input:not([type=checkbox])']) {
      assert.ok((await size(page,selector)).height>=44,`${selector} at ${width}`);
    }
    await capture(page,`archive-${width}`);
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true,`document overflow at ${width}`);
    assert.equal(await page.locator('#page-storage').evaluate(node=>node.scrollWidth<=node.clientWidth+1),true,`storage overflow at ${width}`);
  }
  await page.setViewportSize({width:1280,height:800});
  await capture(page,'archive-desktop');
}));

test('issue filters and tabs stay touch sized at narrow widths',async()=>fixture(async page=>{
  for(const width of [320,375,390]) {
    await page.setViewportSize({width,height:560});
    await openSidebar(page);
    await page.locator('[data-page=issues]').click();
    await page.locator('#page-issues.active .acom-issues').waitFor();
    for(const selector of ['.acom-issues .is-tabs button:visible','.acom-issues .is-filters button:visible','.acom-issues .is-filters input:visible','.acom-issues .is-filters select:visible']) {
      assert.ok((await size(page,selector)).height>=44,`${selector} at ${width}`);
    }
    await capture(page,`issues-${width}`);
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true,`document overflow at ${width}`);
  }
  await page.setViewportSize({width:1280,height:800});
  await capture(page,'issues-desktop');
}));

test('populated issue list and detail fit a short phone viewport',async()=>fixture(async page=>{
  const row={id:1,version:1,first_at:1700000000,last_at:1700000400,occurrences:2,
    acknowledged_at:null,resolved_at:null,project:projectId(1),agent:7,turn:3,session:'example',
    code:'native.rewrite',title:'Backup changed after capture',severity:'warning',
    message:'A native backup changed after capture.',action:'Inspect the retained revisions before recovery.',
    details:{revision:3,previous:1,changes:2,first_difference:11,kind:'rewrite'}};
  await page.route('**/issues?*',route=>route.fulfill({json:{items:[row],counts:{open:1,acknowledged:0,resolved:0,all:1},
    has_more:false,next_before:null,total:1,through:1,revision:'mobile-issue'}}));
  for(const width of [320,390,1280]) {
    await page.setViewportSize({width,height:560});
    if(width===320){await openSidebar(page);await page.locator('[data-page=issues]').click();}
    await page.locator('[data-issue-id="1"]').waitFor();
    await capture(page,`issue-list-${width}`);
    await page.locator('[data-issue-id="1"]').click();
    await page.locator('.acom-issues .is-detail').waitFor();
    if(width<711) {
      assert.equal(await page.locator('.acom-issues .is-tabs').isVisible(),false);
      assert.equal(await page.locator('.acom-issues .is-filters').isVisible(),false);
    }
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true,`issue detail overflow at ${width}`);
    await capture(page,`issue-detail-${width}`);
    if(width!==1280)await page.getByRole('button',{name:'Back to issues'}).click();
  }
}));

test('usage history and accounting controls are usable on a short phone',async()=>fixture(async page=>{
  for(const width of [320,390]) {
    await page.setViewportSize({width,height:560});
    await page.locator('[data-dock-page=usage]').click();
    await page.locator('#page-usage.active').waitFor();
    assert.ok((await size(page,'#cost-open')).height>=44);
    await page.locator('#cost-open').click();
    await page.locator('#cost-dialog[open]').waitFor();
    await page.locator('#cost-filters > summary').click();
    await page.locator('#cost-notes > summary').click();
    for(const selector of ['#cost-dialog #cost-filter button','#cost-dialog #cost-filter select','#cost-dialog #cost-filter input','#cost-dialog #cost-note-form button','#cost-dialog #cost-note-form textarea']) {
      assert.ok((await size(page,selector)).height>=44,`${selector} at ${width}`);
    }
    assert.equal(await page.locator('#cost-dialog').evaluate(node=>node.scrollWidth<=node.clientWidth+1),true);
    await capture(page,`cost-${width}`);
    await page.keyboard.press('Escape');
  }
}));

test('native backup actions fit agent details on a short phone',async()=>fixture(async(page,data)=>{
  data.agents=[{id:1,name:'Worker',state:'idle',harness:'codex',project:projectId(1)}];
  data.backups=[{id:1,session:'session-one',provider:'codex',files:1,bytes:150,captured_at:1720000010,status:'captured'}];
  await page.setViewportSize({width:320,height:560});
  await reloadPage(page);
  await page.locator('[data-action=details]').click();
  await page.locator('#agent-tabs-configuration').click();
  await page.locator('#agent-backups > summary').click();
  await page.locator('#backup-items [data-copy-target]').waitFor();
  for(const selector of ['#backups-refresh','#backup-items button','#agent-backups > summary']) {
    assert.ok((await size(page,selector)).height>=44,selector);
  }
  assert.equal(await page.locator('#agent-dialog').evaluate(node=>node.scrollWidth<=node.clientWidth+1),true);
  await page.locator('#backups-refresh').scrollIntoViewIfNeeded();
  await capture(page,'backups-320');
}));
