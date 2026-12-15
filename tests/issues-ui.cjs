const { test } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { launchBrowser } = require('./browser.cjs');

async function capture(page, name) {
  if (process.env.ACOM_UI_SCREENSHOT_DIR) {
    await page.screenshot({ path: path.join(process.env.ACOM_UI_SCREENSHOT_DIR, name + '.png'), fullPage: true });
  }
}

const project = n => `10000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const issue = (id, extra = {}) => ({
  id, version: 1, first_at: 1700000000, last_at: 1700000400, occurrences: 2,
  acknowledged_at: null, resolved_at: null, project: project(1), agent: 7, turn: 3,
  session: 'example', code: 'native.rewrite', title: `Backup changed ${id}`,
  severity: 'warning', message: 'A backup changed after capture.',
  action: 'Inspect the history before recovery.',
  details: { revision: 3, previous: 1, changes: 2, first_difference: 11, kind: 'rewrite' },
  ...extra,
});

async function pageFixture(t, items = [issue(3), issue(2), issue(1)]) {
  const browser = await launchBrowser();
  t.after(() => browser.close());
  const page = await browser.newPage({ viewport: { width: 1200, height: 800 } });
  await page.setContent('<!doctype html><html data-theme="light"><head><style>:root{--bg:#f7f8f8;--panel:#fff;--surface:#eff2f2;--ink:#172328;--secondary:#3f5055;--muted:#55666c;--line:#dce3e4;--accent:#00675e;--accent-soft:#dcf3ed;--primary:#006e61;--on-primary:#fff;--warn:#89500b;--danger:#b32c41;--success:#126b4a;--info:#3c56a4;--shadow:0 1px 2px #122c3010;--overlay-shadow:0 12px 48px #07181f26} :root[data-theme=dark]{--bg:#101213;--panel:#191c1e;--surface:#23282b;--ink:#f0f5f6;--secondary:#c5cfd1;--muted:#a1afb4;--line:#30383b;--accent:#76dfc8;--accent-soft:#183b35;--primary:#73dfc1;--on-primary:#062f29;--warn:#f1be74;--danger:#ff959c;--success:#78dfaa;--info:#abbdff;--shadow:none;--overlay-shadow:0 16px 56px #0006}body{margin:0;background:var(--bg);color:var(--ink);font:14px system-ui}*{box-sizing:border-box}button,input,select{font:inherit}#host{padding:24px;max-width:1300px;margin:auto}</style></head><body><main id="host"></main></body></html>');
  for (const script of ['ui-navigation.js','issues.js']) {
    await page.addScriptTag({ path: path.join(__dirname, '../src',script) });
  }
  await page.evaluate(({ items, p1, p2 }) => {
    window.fixture = { items, calls: [], changes: 0, inspections: [], projects: [{ id: p1, name: 'Alpha' }, { id: p2, name: 'A very long project name that should wrap safely within its control instead of widening the entire screen' }], active: true, fail: null };
    const counts = () => ({ open: window.fixture.items.filter(x => !x.acknowledged_at && !x.resolved_at).length, acknowledged: window.fixture.items.filter(x => x.acknowledged_at && !x.resolved_at).length, resolved: window.fixture.items.filter(x => x.resolved_at).length, all: window.fixture.items.length });
    const request = async (url, options = {}) => {
      window.fixture.calls.push({ url, options });
      if (!options.global) throw new Error('Issues calls must be installation scoped');
      if (window.fixture.fail) throw Object.assign(new Error(window.fixture.fail.message), { status: window.fixture.fail.status });
      if (options.method === 'POST') {
        const match = url.match(/^\/issues\/(\d+)\/(acknowledge|reopen)$/);
        if (!match) throw new Error('unexpected mutation');
        const row = window.fixture.items.find(x => x.id === Number(match[1]));
        if (row.version !== JSON.parse(options.body).version) throw Object.assign(new Error('changed'), { status: 409 });
        row.version++;
        row.acknowledged_at = match[2] === 'acknowledge' ? 1700000500 : null;
        return structuredClone(row);
      }
      const u = new URL(url, 'http://example.test');
      if (u.pathname === '/issues/summary') return counts();
      if (u.pathname !== '/issues') throw new Error('unexpected request');
      const state = u.searchParams.get('state') || 'open';
      const rows = window.fixture.items.filter(x => (!u.searchParams.has('project') || x.project === u.searchParams.get('project')) && (!u.searchParams.has('agent_id') || String(x.agent) === u.searchParams.get('agent_id')) && (state === 'all' || (x.resolved_at ? 'resolved' : x.acknowledged_at ? 'acknowledged' : 'open') === state)).sort((a, b) => b.id - a.id);
      const revision = `rev-${state}-${u.searchParams.get('project') || ''}-${u.searchParams.get('agent_id') || ''}-${rows.map(x => x.version).join('.')}`;
      if (u.searchParams.get('revision') && u.searchParams.get('revision') !== revision) throw Object.assign(new Error('collection changed'), { status: 409 });
      if (u.searchParams.get('since') === revision) return { unchanged: true, revision };
      const visible = rows.filter(x => !u.searchParams.has('through') || x.id <= Number(u.searchParams.get('through')));
      const candidates = visible.filter(x => !u.searchParams.has('before') || x.id < Number(u.searchParams.get('before')));
      const page = candidates.slice(0, 2);
      const response = { items: structuredClone(page), counts: counts(), has_more: candidates.length > page.length, next_before: page.at(-1)?.id || null, total: visible.length, through: Number(u.searchParams.get('through')) || rows[0]?.id || 0, revision };
      if (window.fixture.holdNext) {
        window.fixture.holdNext = false;
        await new Promise(resolve => { window.fixture.release = resolve; });
      }
      return response;
    };
    window.screen = window.acomIssues.mount(document.querySelector('#host'), { request, inspect: item => window.fixture.inspections.push(item.id), projects: () => window.fixture.projects, current: () => window.fixture.active, onChange: () => window.fixture.changes++ });
  }, { items, p1: project(1), p2: project(2) });
  return page;
}

test('filters, details, safe text and accessible controls survive refresh', async t => {
  const page = await pageFixture(t, [issue(3, { title: '<img src=x onerror=alert(1)>', severity: 'error' }), issue(2), issue(1)]);
  await page.getByRole('heading', { name: 'Issues' }).waitFor();
  await page.getByRole('button', { name: /<img src=x onerror=alert\(1\)>/i }).click();
  assert.match(await page.locator('#host').innerText(), /First Difference/);
  assert.equal(await page.locator('#host img').count(), 0);
  await page.getByRole('button', { name: 'Inspect revision #3' }).click();
  assert.deepEqual(await page.evaluate(() => window.fixture.inspections), [3]);
  const agent = page.getByRole('textbox', { name: /agent/i });
  await agent.fill('7');
  await page.evaluate(() => window.screen.refresh());
  assert.equal(await agent.inputValue(), '7');
  await page.getByRole('button', { name: /apply filters/i }).click();
  assert.equal((await page.evaluate(() => window.fixture.calls)).some(x => x.url.includes('agent_id=7')),false);
  assert.match(await page.locator('.is-filter-error').innerText(),/project/i);
  await page.getByRole('combobox', {name:'Project'}).selectOption(project(1));
  assert.ok((await page.evaluate(() => window.fixture.calls)).some(x => x.url.includes('agent_id=7') && x.url.includes('project=')));
  await capture(page, 'issues-desktop-light');
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; });
  await capture(page, 'issues-desktop-dark');
});

test('closing issue details restores the full filtered list without changing the issue', async t => {
  const page = await pageFixture(t);
  const list = page.locator('.is-list'), detail = page.locator('.is-detail');
  assert.ok(await detail.isHidden());
  const projectFilter = page.getByRole('combobox', { name: 'Project' });
  await projectFilter.selectOption(project(1));
  await page.getByRole('button', { name: 'Load older issues' }).click();
  const row = page.locator('[data-issue-id="1"]');
  await row.click();
  const close = page.getByRole('button', { name: 'Close issue details' });
  assert.ok(await close.isVisible());
  assert.ok(await detail.isVisible());
  const splitWidth = (await list.boundingBox()).width;
  const before = await page.evaluate(() => window.fixture.calls.length);
  await close.click();
  assert.ok(await detail.isHidden());
  assert.ok((await list.boundingBox()).width > splitWidth);
  assert.equal(await page.locator('.is-row').count(), 3);
  assert.equal(await page.locator('.is-row[aria-current=true]').count(), 0);
  assert.equal(await projectFilter.inputValue(), project(1));
  assert.ok(await row.evaluate(el => el === document.activeElement));
  assert.equal(await page.evaluate(() => window.fixture.calls.length), before);
  await capture(page, 'issues-dismissed');

  await row.press('Enter');
  assert.ok(await detail.isVisible());
  assert.ok(await close.evaluate(el => el === document.activeElement));
  await capture(page, 'issues-selected');
  const agent = page.getByRole('textbox', { name: 'Agent ID' });
  await agent.fill('7');
  await agent.press('Escape');
  assert.ok(await detail.isVisible(), 'Escape in a filter belongs to the filter');
  await page.locator('[data-issue-id="3"]').click();
  await page.evaluate(() => {
    window.fixture.holdNext = true;
    window.fixture.items[0].version++;
    window.fixture.items[0].title = 'Updated while open';
    window.screen.refresh();
  });
  await page.waitForFunction(() => typeof window.fixture.release === 'function');
  await page.keyboard.press('Escape');
  assert.ok(await detail.isHidden());
  await page.evaluate(() => window.fixture.release());
  await page.getByText('Updated while open').waitFor();
  assert.ok(await detail.isHidden(), 'a refresh must not reopen a dismissed pane');
  assert.equal(await page.evaluate(() => document.activeElement.dataset.issueId), '3');
  assert.equal(await agent.inputValue(), '7');
  assert.ok(await page.evaluate(() => window.fixture.calls.every(call => !call.options.method)));
});

test('usage incidents distinguish providers, failed checks and acknowledgement', async t => {
  const usage = (id, provider, occurrences) => issue(id, {
    project: null, agent: null, turn: null, session: null, code: 'usage.check',
    title: 'Usage check failed', message: 'Account readings may be stale and automatic resume may be delayed.',
    action: 'Check the provider’s usage status and next scheduled check.',
    occurrences, details: { provider, last_success: 1699999999 },
  });
  const page = await pageFixture(t, [usage(21, 'claude', 5), usage(20, 'codex', 1)]);
  const row = page.locator('[data-issue-id="21"]'), detail = page.locator('.is-detail');
  assert.match(await row.innerText(), /Claude.*5 failed checks/s);
  assert.match(await page.locator('[data-issue-id="20"]').innerText(), /Codex.*1 failed check\b/s);
  await row.click();
  assert.match(await detail.innerText(), /Occurrences\s+5 failed checks/);
  assert.match(await detail.innerText(), /A successful check resolves this issue/);
  assert.match(await detail.innerText(), /without resolving it/);
  await capture(page, 'usage-issue');
  await detail.getByRole('button', { name: 'Acknowledge' }).click();
  await page.locator('.is-tabs [data-state=acknowledged]').click();
  await row.click();
  assert.match(await detail.innerText(), /Reopen returns this issue to Open/);
  assert.match(await detail.innerText(), /5 failed checks/);
});

test('pagination, stale continuation, acknowledge and reopen use versions', async t => {
  const page = await pageFixture(t);
  await page.getByRole('button', { name: /load older/i }).click();
  assert.equal(await page.getByRole('button', { name: /backup changed/i }).count(), 3);
  const calls = await page.evaluate(() => window.fixture.calls);
  assert.ok(calls.some(x => x.url.includes('before=2') && x.url.includes('revision=') && x.url.includes('through=')));
  await page.getByRole('button', { name: /backup changed 3/i }).click();
  await page.getByRole('button', { name: 'Acknowledge', exact: true }).click();
  await page.waitForFunction(() => document.querySelectorAll('.is-row').length === 2);
  await page.getByRole('button', { name: /^acknowledged/i }).click();
  await page.getByRole('button', { name: /backup changed 3/i }).click();
  await page.getByRole('button', { name: /^reopen/i }).click();
  await page.waitForFunction(() => document.querySelectorAll('.is-row').length === 0);
  assert.ok(await page.evaluate(() => window.fixture.changes >= 3));
  const posts = (await page.evaluate(() => window.fixture.calls)).filter(x => x.options.method === 'POST');
  assert.deepEqual(posts.map(x => JSON.parse(x.options.body)), [{ version: 1 }, { version: 2 }]);
});

test('narrow dark layout, missing project, read-only failure, hidden refresh', async t => {
  const page = await pageFixture(t, [issue(1, { project: project(2), resolved_at: 1700000600 })]);
  await page.setViewportSize({ width: 375, height: 780 });
  await page.evaluate(() => { document.documentElement.dataset.theme = 'dark'; window.fixture.projects = []; });
  await page.getByRole('button', { name: /^resolved/i }).click();
  await page.getByRole('button', { name: /backup changed 1/i }).click();
  assert.equal(await page.getByRole('button', { name: 'Acknowledge', exact: true }).count(), 0);
  assert.ok((await page.evaluate(() => document.documentElement.scrollWidth)) <= 375);
  await capture(page, 'issues-narrow-dark');
  await page.evaluate(() => { document.documentElement.dataset.theme = 'light'; });
  await capture(page, 'issues-narrow-light');
  await page.evaluate(() => { window.fixture.fail = { status: 403, message: 'Read only' }; });
  await page.getByRole('button', { name: /refresh/i }).click();
  assert.match(await page.locator('#host').innerText(), /Read only/);
  await page.evaluate(() => { window.fixture.active = false; document.querySelector('#host').hidden = true; });
  const before = await page.evaluate(() => window.fixture.calls.length);
  await page.evaluate(() => window.screen.refresh());
  assert.equal(await page.evaluate(() => window.fixture.calls.length), before);
});

test('stale filter response is ignored and a changed continuation restarts', async t => {
  const page = await pageFixture(t);
  await page.evaluate(() => { window.fixture.holdNext = true; });
  await page.locator('.is-tabs [data-state="all"]').click();
  await page.waitForFunction(() => typeof window.fixture.release === 'function');
  await page.locator('.is-tabs [data-state="resolved"]').click();
  await page.evaluate(() => window.fixture.release());
  assert.equal(await page.locator('.is-list-head strong').innerText(), 'Resolved issues');
  assert.equal(await page.locator('.is-row').count(), 0);
  await page.setViewportSize({ width: 375, height: 780 });
  await capture(page, 'issues-narrow-empty');
  await page.locator('.is-tabs [data-state="open"]').click();
  await page.evaluate(() => { window.fixture.items[0].version++; });
  await page.getByRole('button', { name: /load older/i }).click();
  await page.waitForFunction(() => document.querySelectorAll('.is-row').length === 3 && window.fixture.calls.filter(x => x.url.startsWith('/issues?')).length >= 5);
  assert.deepEqual(await page.locator('.is-row').evaluateAll(rows => rows.map(row => row.dataset.issueId)), ['3','2','1']);
  assert.equal(await page.locator('.is-list-head strong').innerText(), 'Open issues');
});

test('changing project choices keeps the active filter and new labels', async t => {
  const page = await pageFixture(t, [issue(1)]);
  await page.getByRole('combobox', { name: 'Project' }).selectOption(project(1));
  await page.evaluate(() => { window.fixture.projects = [{ id: '10000000-0000-4000-8000-000000000002', name: 'Renamed project' }]; window.screen.refresh(); });
  assert.equal(await page.getByRole('combobox', { name: 'Project' }).inputValue(), project(1));
  assert.match(await page.getByRole('combobox', { name: 'Project' }).innerText(), /Unavailable project/);
  await page.getByRole('combobox', { name: 'Project' }).selectOption(project(2));
  assert.ok((await page.evaluate(() => window.fixture.calls)).some(x => x.url.includes(`project=${project(2)}`)));
});

test('live refresh preserves selected text and failed action stays reviewable', async t => {
  const page = await pageFixture(t);
  await page.getByRole('button', { name: /backup changed 3/i }).click();
  await page.evaluate(() => {
    const text = document.querySelector('.is-detail p').firstChild;
    const range = document.createRange(); range.selectNodeContents(text);
    const selection = window.getSelection(); selection.removeAllRanges(); selection.addRange(range);
    window.fixture.items[0].version++;
    window.fixture.items[0].message = 'Updated impact summary.';
  });
  await page.evaluate(() => window.screen.refresh());
  assert.match(await page.locator('.is-detail').innerText(), /A backup changed after capture/);
  await page.evaluate(() => window.getSelection().removeAllRanges());
  await page.waitForFunction(() => document.querySelector('.is-detail').textContent.includes('Updated impact summary.'));
  await page.evaluate(() => { window.fixture.fail = { status: 403, message: 'Read only' }; });
  await page.getByRole('button', { name: 'Acknowledge', exact: true }).click();
  assert.match(await page.locator('.is-notice').innerText(), /Could not acknowledge issue: Read only/);
  assert.equal(await page.getByRole('button', { name: /backup changed 3/i }).count(), 1);
});

test('a phone shows scoped incident evidence immediately and returns focus to its place in the queue',async t=>{
  const page=await pageFixture(t,[issue(1,{details:{stage:'metadata',expected_bytes:100,observed_bytes:80,identity_changed:false,output:'private text'}})]);
  await page.setViewportSize({width:320,height:720});
  const row=page.locator('[data-issue-id="1"]');
  assert.match(await row.innerText(),/Alpha.*#7/);
  await row.click();
  assert.equal(await row.isVisible(),false);
  assert.ok(await page.locator('.is-close').isHidden());
  assert.equal(await page.locator('.is-filters').isVisible(),false);
  assert.equal(await page.locator('.is-tabs').isVisible(),false);
  assert.ok(await page.locator('.is-detail-actions').evaluate(el=>el.getBoundingClientRect().bottom <= innerHeight-64));
  const text=await page.locator('.is-detail').innerText();
  assert.match(text,/Expected Bytes\s+100/);
  assert.match(text,/Identity Changed\s+false/);
  assert.doesNotMatch(text,/private text/);
  await page.getByRole('button',{name:'Back to issues'}).click();
  assert.equal(await page.locator('.is-filters').isVisible(),true);
  assert.equal(await row.evaluate(node=>node===document.activeElement),true);
  await row.press('Enter');
  await page.keyboard.press('Escape');
  assert.ok(await page.locator('.is-detail').isHidden());
  assert.ok(await row.evaluate(node=>node===document.activeElement));
});

test('installation recovery shows the checks completed without exposing unrelated details',async t=>{
  const page=await pageFixture(t,[issue(1,{
    project:null,agent:null,turn:null,session:null,occurrences:1,code:'server.unclean',
    title:'Previous startup or shutdown was interrupted',
    message:'SQLite checks passed for the registry, shared settings and registered project databases. Interrupted turns remain paused.',
    action:'Check project files and recent activity before resuming agents. For a fuller check, stop the server and run acom doctor --deep.',
    details:{projects_checked:4,databases_checked:6,raw:'private data'}
  })]);
  await page.locator('[data-issue-id="1"]').click();
  const detail=page.locator('.is-detail');
  assert.match(await detail.innerText(),/Projects Checked\s+4\s+Databases Checked\s+6/);
  assert.match(await detail.innerText(),/acom doctor --deep/);
  assert.doesNotMatch(await detail.innerText(),/private data|Session|Turn|Acknowledged|Resolved/);
  for(const width of [1200,360]){
    await page.setViewportSize({width,height:820});
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await capture(page, 'recovery-'+width);
  }
  await page.setViewportSize({width:1200,height:820});
  await page.getByRole('button',{name:/^Resolved/i}).click();
  await page.getByText('No resolved issues').waitFor();
  assert.equal(await detail.isVisible(),false);
  await capture(page, 'recovery-empty');
  await page.getByRole('button',{name:/^Open/i}).click();
  await page.locator('[data-issue-id="1"]').click();
  assert.equal(await detail.isVisible(),true);
});

test('polling keeps an older issue and its open detail while rebuilding changed pages', async t => {
  const page = await pageFixture(t, [issue(4), issue(3), issue(2), issue(1)]);
  await page.getByRole('button', { name: 'Load older issues' }).click();
  await page.locator('[data-issue-id="2"]').click();
  await page.evaluate(() => {
    window.fixture.items[0].version++;
    window.fixture.items[0].title = 'New title at the top';
    window.fixture.items[2].version++;
    window.fixture.items[2].message = 'Updated detail on page two';
    window.screen.refresh();
  });
  await page.getByText('New title at the top').waitFor();
  assert.equal(await page.locator('.is-row').count(), 4);
  assert.match(await page.locator('.is-detail').innerText(), /Updated detail on page two/);
  assert.equal(await page.locator('[aria-current=true]').getAttribute('data-issue-id'), '2');
  assert.ok(await page.evaluate(() => window.fixture.calls.every(call => !call.options.method)));
});

test('an issue action on page two keeps its place in All after a conflict and a confirmed change', async t => {
  const page = await pageFixture(t, [issue(4), issue(3), issue(2), issue(1)]);
  await page.locator('.is-tabs [data-state=all]').click();
  await page.getByRole('button', { name: 'Load older issues' }).click();
  await page.locator('[data-issue-id="1"]').click();
  await page.evaluate(() => {
    const row = window.fixture.items.at(-1);
    row.version++;
    row.message = 'Updated before acknowledgement';
  });
  const detail = page.locator('.is-detail');
  const acknowledge = detail.getByRole('button', { name:'Acknowledge', exact:true });
  const versions = () => page.evaluate(() => window.fixture.calls.filter(x => x.options.method === 'POST').map(x => JSON.parse(x.options.body).version));
  await acknowledge.click();
  assert.deepEqual(await versions(), [1]);
  assert.equal(await page.locator('.is-row').count(), 4);
  assert.match(await detail.innerText(), /Updated before acknowledgement/);
  await acknowledge.click();
  assert.deepEqual(await versions(), [1, 2]);
  assert.equal(await page.locator('.is-row').count(), 4);
  assert.equal(await page.locator('[aria-current=true]').getAttribute('data-issue-id'), '1');
  assert.ok(await detail.getByRole('button', { name:'Reopen', exact:true }).isVisible());
});

test('the Issues screen appends on downward scroll, preserving focus and leaving filters in place', async t => {
  const page = await pageFixture(t, Array.from({length:6}, (_, i) => issue(6 - i)));
  await page.setViewportSize({ width:375, height:540 });
  const field = page.getByRole('textbox', {name:'Agent ID'});
  await field.fill('12');
  assert.equal(await page.locator('.is-row').count(), 2);
  await page.evaluate(() => window.scrollTo(0, document.documentElement.scrollHeight));
  await page.locator('[data-issue-id="3"]').waitFor({timeout:3500});
  assert.equal(await page.locator('.is-row').count(), 4);
  assert.equal(await field.inputValue(), '12');
  assert.ok(await field.evaluate(el => el === document.activeElement));
  assert.equal(await page.evaluate(() => window.fixture.calls.filter(call => call.url.includes('before=')).length), 1);
});
