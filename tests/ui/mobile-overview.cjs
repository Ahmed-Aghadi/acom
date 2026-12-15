const {test, assert, path, fixture, projectId, reloadPage, manualPolling, designAgents} = require('./helpers.cjs');

function touchTargets(page, selector) {
  return page.locator(selector).evaluateAll(nodes => nodes.filter(node => node.checkVisibility() && !node.disabled).map(node => {
    const rect = node.getBoundingClientRect();
    return {name: node.getAttribute('aria-label') || node.textContent.trim().slice(0, 32), width: rect.width, height: rect.height};
  }));
}

test('phone project directory and agent details keep primary controls touchable', async () => fixture(async (page, data) => {
  data.agents = designAgents();
  data.locks = [{id:1,project:projectId(1),name:'review-lock',about:'Coordinate review',holder:1,holder_name:'Boundary review',acquired_at:1720000000,expires_at:1920000000}];
  data.activity = [{id:1,project:projectId(1),at:1720000000,actor:'Agent #1',what:'started review'}];
  data['global-locks'] = [{id:1,name:'shared-review',about:'Shared review',holder:null,max_ttl:900}];
  await manualPolling(page);
  for (const [width,height] of [[320,568],[390,700],[1280,800]]) {
    await page.setViewportSize({width,height});
    await reloadPage(page);
    await page.goto(new URL('/', page.url()).href);
    await page.locator('#dashboard-rows tr').first().waitFor();
    if (width < 800) {
      const controls = await touchTargets(page, '#dashboard-sort, #dashboard-direction, .dashboard-metric a');
      assert.ok(controls.every(target => target.height >= 40 && target.width >= 40), `directory targets at ${width}px: ${JSON.stringify(controls)}`);
    }
    if (process.env.ACOM_UI_SCREENSHOT_DIR) await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`mobile-directory-${width}.png`),fullPage:true});
    await page.goto(new URL(`/?project=${projectId(1)}`,page.url()).href);
    await page.locator('[data-agent="1"]').waitFor();
    if (width < 800) {
      const controls = await touchTargets(page, '#agent-sort, #agent-direction, #agent-filters > summary, .agent-buttons button, #global-lock-panel button');
      assert.ok(controls.every(target => target.height >= 40), `overview targets at ${width}px: ${JSON.stringify(controls)}`);
    }
    if (process.env.ACOM_UI_SCREENSHOT_DIR) await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`mobile-overview-${width}.png`),fullPage:true});
    await page.locator('[data-action=details][data-id="1"]').click();
    await page.locator('#agent-tabs-overview').waitFor();
    if (width < 800) {
      const tabs = await touchTargets(page, '#agent-tabs button');
      assert.ok(tabs.every(target => target.height >= 40), `detail tabs at ${width}px: ${JSON.stringify(tabs)}`);
      assert.equal(await page.locator('#agent-details').evaluate(node=>node.scrollWidth <= node.clientWidth + 1),true);
    }
    if (process.env.ACOM_UI_SCREENSHOT_DIR) await page.locator('#agent-dialog').screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`mobile-details-${width}.png`)});
    await page.locator('#agent-tabs-activity').click();
    if (process.env.ACOM_UI_SCREENSHOT_DIR) await page.locator('#agent-dialog').screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`mobile-activity-${width}.png`)});
    await page.locator('#agent-dialog .dialog-close').click();
  }
}));

test('empty project summaries remain readable on phones', async () => fixture(async (page) => {
  await manualPolling(page);
  await page.locator('#agent-count').waitFor();
  for (const width of [320,390,1280]) {
    await page.setViewportSize({width,height:568});
    assert.equal(await page.locator('#page-overview').evaluate(node=>node.scrollWidth <= node.clientWidth + 1),true);
    if (process.env.ACOM_UI_SCREENSHOT_DIR) await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`mobile-empty-overview-${width}.png`),fullPage:true});
  }
}));

test('phone filters and populated agent sections fit without horizontal scrolling', async () => fixture(async (page, data) => {
  data.agents = designAgents();
  data.agentLogs[1] = ['A longer captured tool result that should wrap within the detail pane '.repeat(5)];
  data.subscriptions = [{id:1,agent:1,mode:'persistent',state:'active',created_at:1720000000,watch:{agents:'all',states:['crashed']}}];
  data.history = [{id:1,agent:1,at:1720000000,kind:'agent.state',details:{from:'idle',to:'working'}}];
  await manualPolling(page);
  for (const width of [320,390]) {
    await page.setViewportSize({width,height:568});
    await reloadPage(page);
    await page.locator('#agent-filters > summary').click();
    await page.locator('#agent-filter-builder [data-add-filter-condition]').first().click();
    assert.equal(await page.locator('#page-overview').evaluate(node=>node.scrollWidth <= node.clientWidth + 1),true);
    if (process.env.ACOM_UI_SCREENSHOT_DIR) await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`mobile-filters-${width}.png`),fullPage:true});
    await page.locator('[data-action=details][data-id="1"]').click();
    for (const tab of ['activity','usage','coordination','configuration']) {
      await page.locator(`#agent-tabs-${tab}`).click();
      if (tab === 'coordination') await page.locator('#agent-subscriptions > summary').click();
      assert.equal(await page.locator('#agent-details').evaluate(node=>node.scrollWidth <= node.clientWidth + 1),true,`${tab} at ${width}px`);
      if (process.env.ACOM_UI_SCREENSHOT_DIR) await page.locator('#agent-dialog').screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`mobile-${tab}-${width}.png`)});
    }
    await page.locator('#agent-dialog .dialog-close').click();
  }
}));
