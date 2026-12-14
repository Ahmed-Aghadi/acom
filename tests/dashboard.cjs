// Exercise the dashboard's live paging and responsive layout without project workers.
const { test, assert, fixture, manualPolling, path } = require('./ui/helpers.cjs');

test('dashboard keeps a stable visible page as counts, queries and layouts change', async () => fixture(async page => {
  await page.setViewportSize({width: 1200, height: 800});
  await page.evaluate(async () => {
    document.documentElement.dataset.sidebarCollapsed = 'true';
    document.querySelector('.page.active').classList.remove('active');
    document.querySelector('#page-dashboard').classList.add('active');
    window.entries = Array.from({length: 30}, (_, index) => ({
      id: String(index + 1), name: 'Project ' + (index + 1), path: '/example/project-' + (index + 1),
      agents: index < 29 ? 1 : 4, working: 0, idle: 1, paused: 0, crashed: 0, unread: 0, starts_held: index === 29
    }));
    window.calls = [];
    window.rev = 1;
    window.dash = window.createProjectDashboard({
      onStatus: () => {},
      api: async raw => {
        const query = new URL(raw, 'http://localhost').searchParams;
        const cursor = Number(query.get('cursor') || 0);
        const search = query.get('search') || '';
        window.calls.push(Object.fromEntries(query));
        if (window.stall) {
          window.stall = false;
          await new Promise(resolve => {window.release = resolve;});
        }
        if (window.unavailable) throw new Error('Temporary failure');
        if (cursor && window.staleCursor) {
          window.staleCursor = false;
          throw Object.assign(new Error('Registry changed'), {status: 409});
        }
        const rows = entries.filter(x => (x.name + x.path).includes(search));
        if (query.get('sort') === 'agents') rows.sort((a,b) => query.get('direction') === 'desc' ? b.agents-a.agents : a.agents-b.agents);
        const items = rows.slice(cursor, cursor + 25);
        const revision = [window.rev, cursor, search].join('/');
        if (query.get('since') === revision) return {unchanged: true, revision};
        return {items, total: rows.length, total_projects: entries.length, total_agents: entries.reduce((sum, x) => sum + x.agents, 0),
          total_working: 0, total_idle: entries.length, total_paused: 0, total_crashed: 0, total_unread: 0, has_more: cursor + items.length < rows.length, next_cursor: String(cursor + items.length), revision, startup_hold: {active: false}};
      }
    });
    await dash.refresh();
  });

  const rows = page.locator('#dashboard-rows tr');
  const totals = () => page.locator('.dashboard-table th [data-total]').allTextContents();
  const search = page.locator('#dashboard-search');
  assert.deepEqual(await totals(), ['30','33','0','30','0','0','0']);
  assert.equal(await rows.count(), 25);
  assert.equal(await rows.first().locator('.dashboard-name').getAttribute('href'), '/?project=1');
  const agents = rows.first().locator('[data-metric="agents"]');
  assert.equal(await agents.innerText(), '1');
  const destinations = ['agents-all','agents-working','agents-idle','agents-paused','agents-crashed','threads-unread'];
  assert.deepEqual(await rows.first().locator('.dashboard-metric a').evaluateAll(links=>links.map(link=>link.getAttribute('href'))),
    destinations.map(hash=>'/?project=1#'+hash));
  await page.click('#dashboard-next');
  await page.waitForFunction(() => document.querySelector('#dashboard-range').textContent.startsWith('26–30'));
  assert.equal(await rows.count(), 5);
  assert.equal(await rows.last().locator('.dashboard-hold').isVisible(), true);
  await page.evaluate(async () => {
    const row = document.querySelector('#dashboard-rows tr:last-child');
    row.querySelector('.dashboard-name').focus();
    const range = document.createRange();
    range.selectNodeContents(row.querySelector('.dashboard-path'));
    getSelection().removeAllRanges();
    getSelection().addRange(range);
    entries.at(-1).unread++;
    window.rev++;
    await dash.refresh();
  });
  assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Project 30');
  assert.equal(await page.evaluate(() => getSelection().toString()), '/example/project-30');
  assert.equal(await rows.last().locator('[data-metric="unread"] a').getAttribute('href'), '/?project=30#threads-unread');
  assert.equal(await rows.last().locator('[data-metric="working"]').isVisible(), true);
  await page.setViewportSize({width: 390, height: 844});
  for (const hash of destinations) assert.equal(await rows.last().locator(`.dashboard-metric a[href$="#${hash}"]`).isVisible(),true);
  const unreadLink = rows.last().locator('[data-metric="unread"] a');
  await unreadLink.focus();
  await page.evaluate(async () => { entries.at(-1).unread=0; delete entries.at(-1).working; window.rev++; await dash.refresh(); });
  assert.equal(await unreadLink.evaluate(link=>link===document.activeElement),true);
  assert.equal(await unreadLink.getAttribute('aria-label'),'View unread messages in Project 30 (0)');
  const unknown = rows.last().locator('[data-metric="working"] a');
  assert.equal(await unknown.locator('span').first().textContent(),'—');
  assert.equal(await unknown.getAttribute('aria-label'),'View working agents in Project 30 (count unavailable)');
  assert.equal(await rows.last().locator('[data-metric="unread"] .dashboard-metric-label').isVisible(), true);
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
  await page.evaluate(async () => { window.staleCursor = true; await dash.refresh(); });
  assert.equal(await rows.first().locator('.dashboard-name').textContent(), 'Project 1');
  await page.click('#dashboard-next');
  await page.waitForFunction(() => document.querySelector('#dashboard-range').textContent.startsWith('26–30'));
  await page.evaluate(() => { window.stall = true; window.old = dash.refresh(); });
  await page.locator('[data-project-sort=agents]').press('Enter');
  await page.evaluate(async () => { window.release(); await window.old; delete window.release; });
  assert.equal(await rows.count(),25,'changing sort clears the cursor and drops a delayed page');
  assert.equal(await rows.first().locator('.dashboard-name').textContent(),'Project 30');
  assert.deepEqual(await page.evaluate(() => window.calls.at(-1)), {limit:'25',sort:'agents',direction:'desc'});
  assert.equal(await page.locator('#dashboard-sort').inputValue(),'agents');
  assert.equal(await page.locator('#dashboard-direction').textContent(),'Highest first');
  await page.evaluate(async () => {
    const row = document.querySelector('#dashboard-rows tr:nth-child(2)');
    row.querySelector('.dashboard-name').focus();
    getSelection().selectAllChildren(row.querySelector('.dashboard-path'));
    entries[0].agents = 7;
    window.rev++;
    await dash.refresh();
  });
  assert.equal(await rows.first().locator('.dashboard-name').evaluate(node => node === document.activeElement),true);
  assert.equal(await page.evaluate(() => getSelection().toString()),'/example/project-1');
  await page.evaluate(() => { entries[0].agents = 1; window.rev++; });
  await page.click('[data-project-sort=agents]');
  assert.equal(await page.locator('th[aria-sort=ascending] button').getAttribute('data-project-sort'),'agents');
  assert.equal(await rows.first().locator('.dashboard-name').textContent(),'Project 1');
  await page.evaluate(() => { window.stall = true; void dash.refresh(); });
  await page.waitForFunction(() => !!window.release);
  await search.fill('project-30');
  await page.waitForFunction(() => document.querySelectorAll('#dashboard-rows tr').length === 1);
  await page.evaluate(() => window.release());
  assert.equal(await rows.first().locator('.dashboard-name').textContent(), 'Project 30');
  assert.equal(await page.locator('#dashboard-matches').textContent(), '1 matching project');
  assert.deepEqual(await page.evaluate(() => window.calls.at(-1)), {limit:'25',sort:'agents',direction:'asc',search:'project-30'});
  assert.equal(await rows.first().locator('[data-metric="agents"] a.quiet').count(), 0);
  assert.equal(await rows.first().locator('[data-metric="crashed"] a.quiet').count(), 1);
  assert.deepEqual(await totals(), ['30','33','0','30','0','0','0']);
  for (const width of [320,390,768,1024,1440]) {
    await page.setViewportSize({width,height:800});
    assert.ok(await page.locator('.dashboard-table thead [data-total]').evaluateAll(fields => fields.every(field => {
      const box=field.getBoundingClientRect(), header=field.closest('th').getBoundingClientRect();
      return box.width>0 && box.left>=0 && box.right<=innerWidth && box.left>=header.left-1 && box.right<=header.right+1;
    })), `column totals fit at ${width}px`);
  }
  await page.evaluate(() => { window.unavailable = true; });
  await search.fill('project-29');
  await page.locator('#dashboard-error').waitFor({timeout:3000});
  assert.equal(await rows.count(),0,'a failed search must remove unrelated project links');
  assert.equal(await page.locator('#dashboard-matches').textContent(),'');
  assert.equal(await page.locator('#dashboard-empty').isHidden(),true);
  assert.deepEqual(await totals(), ['30','33','0','30','0','0','0']);
  await page.evaluate(async () => { window.unavailable = false; await dash.refresh(); });
  assert.equal(await rows.first().locator('.dashboard-name').textContent(),'Project 29');
  assert.equal(await page.locator('#dashboard-error').isHidden(),true);
  await page.evaluate(async () => {
    window.unavailable = true;
    try { await dash.refresh(); } catch (error) { if(error.message!=='Temporary failure')throw error; }
    window.unavailable = false;
  });
  assert.equal(await rows.first().locator('.dashboard-name').textContent(),'Project 29','same-query polling failures keep previous data');
  await search.fill('no such project');
  await page.getByText('No matching projects.', {exact: true}).waitFor();
  assert.deepEqual(await totals(), ['30','33','0','30','0','0','0']);
  assert.equal(await page.locator('th [data-total=total_agents]').isVisible(),true);
  await page.evaluate(() => { window.entries = []; window.rev++; });
  await search.fill('');
  await page.getByText('No projects yet.', {exact: true}).waitFor();
  assert.deepEqual(await totals(), ['0','0','0','0','0','0','0']);
}));

test('project sort controls persist dates, show disk scan times and never trigger scans', async () => fixture(async (page, data) => {
  Object.assign(data.projects[0], {last_resumed:1700000000, disk:1572864, disk_as_of:1701000000});
  Object.assign(data.projects[1], {last_resumed:null, disk:null, disk_as_of:null});
  await manualPolling(page);
  await page.evaluate(() => localStorage.setItem('acom:dashboard-sort', '{"sort":"typo","direction":"asc"}'));
  const requests = [];
  page.on('request', request => requests.push(new URL(request.url())));
  const rows = page.locator('#dashboard-rows tr');
  const detail = rows.locator('.dashboard-sort-value');
  const sort = page.locator('#dashboard-sort');
  const direction = page.locator('#dashboard-direction');
  await page.goto(new URL('/',page.url()).href);
  await rows.first().waitFor();
  assert.equal(await sort.inputValue(),'name');
  assert.equal(await direction.textContent(),'A–Z');
  await page.locator('[data-project-sort=name]').click();
  assert.equal(await direction.textContent(),'Z–A');
  await sort.selectOption('last_resumed');
  assert.equal(await direction.textContent(),'Newest first');
  assert.match(await detail.first().textContent(),/Latest agent resume.*2023/);
  assert.equal(await detail.last().textContent(),'Latest agent resume · —');
  assert.equal(await page.locator('.dashboard-table [aria-sort]').count(),0);
  await direction.click();
  await rows.first().waitFor();
  await page.reload();
  await rows.first().waitFor();
  assert.equal(await direction.textContent(),'Oldest first');
  assert.equal(await sort.inputValue(),'last_resumed');
  assert.deepEqual(Object.fromEntries(requests.filter(url => url.pathname==='/dashboard').at(-1).searchParams),
    {limit:'25',sort:'last_resumed',direction:'asc'});

  for (const field of ['last_resumed','disk']) {
    await sort.selectOption(field);
    await rows.first().waitFor();
    for (const width of [1440, 640, 390, 320]) {
      await page.setViewportSize({width,height:850});
      if (width <= 800) await page.waitForFunction(() => document.documentElement.dataset.sidebarCollapsed === 'true');
      assert.ok(await page.locator('.dashboard-order').evaluate(group =>
        group.scrollWidth <= group.clientWidth+1 && group.getBoundingClientRect().right <= innerWidth),
      `sort controls fit at ${width}px`);
      if (process.env.ACOM_UI_SCREENSHOT_DIR) {
        await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,`directory-${field}-${width}.png`),fullPage:true});
      }
    }
  }
  assert.match(await detail.first().textContent(),/1.5 MiB · Scanned .*2023/);
  assert.equal(await detail.last().textContent(),'Disk usage unknown');
  await page.evaluate(() => dashboard.refresh());
  assert.ok(requests.every(url => !['/storage','/storage/details','/storage/retention'].includes(url.pathname)));
  await page.locator('#dashboard-storage').click();
  await page.locator('#page-storage.active').waitFor();
  assert.ok(requests.every(url => url.pathname !== '/storage/details'));
}));
