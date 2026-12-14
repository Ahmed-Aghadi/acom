// A disposable project exercises the HTTP boundary and the compiled Overview together.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { DatabaseSync } = require('node:sqlite');
const { serve } = require('./fixture-installation.cjs');
const { projectHome } = require('./fixture-workspace.cjs');
const { launchBrowser, browserName } = require('./browser.cjs');

function seed(db) {
  db.exec(`PRAGMA busy_timeout=5000; BEGIN;
    INSERT INTO agents(id,project,name,grp,task,harness,model,effort,state,launched_by,launched_at,turns)
    VALUES (1,1,'Delta','Indigo','First sample','codex','b','high','idle',0,1600000004,2),
           (2,1,'alpha',NULL,'Second sample','claude','c','high','closed',1,1600000001,9),
           (3,1,'Alpha','Amber','Third sample','codex','a','high','idle',2,1600000001,0),
           (4,1,'Echo','Indigo','Fourth sample','claude','a','high','paused',1,1600000002,2);
    INSERT INTO events(project,agent,kind,at,actor,details) VALUES
      (1,1,'agent.turn-started',1600000010,'acom','{}'),
      (1,1,'agent.state',1600000011,'acom','{"from":"idle","to":"paused"}'),
      (1,1,'agent.state',1600000012,'acom','{"from":"paused","to":"idle"}'),
      (1,1,'agent.state',1600000013,'acom','{"from":"idle","to":"closed"}'),
      (1,1,'agent.state',1600000014,'acom','{"from":"closed","to":"idle"}'),
      (1,1,'agent.turn-started',1600000015,'acom','{}'),
      (1,2,'agent.state',1600000016,'acom','{"from":"crashed","to":"working"}'),
      (1,2,'agent.turn-started',1600000016,'acom','{}'),
      (1,2,'agent.state',1600000017,'acom','{"from":"working","to":"paused"}'),
      (1,2,'agent.state',1600000018,'acom','{"from":"paused","to":"closed"}'),
      (1,4,'agent.state',1600000019,'acom','{"from":"closed","to":"done"}'),
      (1,4,'agent.state',1600000020,'acom','{"from":"done","to":"paused"}');`);
  db.exec('COMMIT');
}

const ids = page => page.items.map(agent => agent.id);

async function checkApi(api, project, other, db) {
  const agents = '/p/' + project + '/agents?';
  const read = (query, status) => api(agents + query, undefined, status);
  assert.deepEqual(ids(await read('limit=2')), [4,3]);
  assert.deepEqual(ids(await read('after=0&limit=2')), [1,2]);
  for (const [sort, asc, desc] of [
    ['id', [1,2,3,4], [4,3,2,1]],
    ['name', [2,3,1,4], [4,1,2,3]],
    ['group', [3,1,4,2], [1,4,3,2]],
    ['provider', [2,4,1,3], [1,3,2,4]],
    ['model', [3,4,1,2], [2,1,3,4]],
    ['state', [2,1,3,4], [4,1,3,2]],
    ['turns', [3,1,4,2], [2,1,4,3]],
    ['tokens', [1,2,3,4], [1,2,3,4]],
    ['launched_by', [1,2,4,3], [3,2,4,1]],
    ['launched', [2,3,4,1], [1,4,2,3]],
    ['last_turn', [1,2,3,4], [2,1,3,4]],
    ['last_paused', [1,2,4,3], [4,2,1,3]],
    ['last_resumed', [1,2,3,4], [2,1,3,4]],
    ['last_closed', [1,2,3,4], [2,1,3,4]],
    ['last_reopened', [1,4,2,3], [4,1,2,3]],
  ]) {
    for (const [direction, expected] of [['asc',asc],['desc',desc]]) {
      const query = `sort=${sort}&direction=${direction}&limit=2`;
      const first = await read(query);
      const second = await read(query + '&cursor=' + first.next_cursor);
      assert.deepEqual([...ids(first), ...ids(second)], expected, query);
      assert.equal(first.total, 4);
      assert.equal(second.next_cursor, null);
      assert.equal(second.has_more, false);
    }
  }
  assert.deepEqual(ids(await read('sort=name')), [2,3,1,4]);
  const dates = await read('sort=last_resumed');
  assert.deepEqual(dates.items.map(a=>a.last_resumed), [1600000016,1600000012,null,null]);
  assert.equal((await read('sort=last_turn')).items[1].last_turn, 1600000015);
  const query = 'sort=last_closed&search=sample&category=active&max_bytes=512';
  const first = await read(query);
  assert.deepEqual(ids(first), [1]);
  assert.ok(first.items[0].truncated);
  assert.ok(Buffer.byteLength(JSON.stringify(first)) <= 512);
  assert.equal(first.total, 2);
  assert.equal(first.counts.active, 2);
  assert.equal(first.counts.closed, 1);
  assert.equal(first.project_total, 4);
  const next = '&cursor=' + first.next_cursor;
  await read('sort=group&limit=1'); // Evict the cached order between pages.
  assert.deepEqual(ids(await read(query.replace('sample','SAMPLE') + next)), [3]);
  assert.equal((await read(query + '&since=' + first.revision)).unchanged, true);
  for (const changed of [query+'&direction=asc', query.replace('closed','turn'), query.replace('sample','Delta'), query.replace('active','all')]) {
    await read(changed+next, 409);
  }
  await api('/p/'+other+'/agents?'+query+next, undefined, 409);
  for (const invalid of ['sort=', 'sort=nonsense', 'direction=asc', 'sort=name&direction=', 'sort=name&direction=ASC',
    'sort=turns&sort=name', 'sort=id&before=2', 'sort=id&after=0', 'sort=id&through=3', 'cursor=unknown',
    'sort=id&cursor=bad', query+next+'&since='+first.revision,
    ...['0','01','2','-1','1.0','+1','18446744073709551616'].map(position =>
      query+'&cursor='+first.revision+'.'+encodeURIComponent(position))]) await read(invalid, 400);
  assert.equal((await read(query+'&since='+first.revision)).unchanged, true);
  db.exec(`INSERT INTO events(project,agent,kind,at,actor,details)
      VALUES (1,3,'agent.state',1600000021,'acom','{"from":"working","to":"closed"}')`);
  await read(query+next,409);
  assert.deepEqual(ids(await read('sort=last_closed')), [3,2,1,4]);
}

async function checkBrowser(home, project, empty, db) {
  const { holdRequest, manualPolling } = require('./ui/helpers.cjs');
  const base = 'http://127.0.0.1:' + fs.readFileSync(path.join(home,'port'), 'utf8');
  const browser = await launchBrowser();
  try {
    const page = await browser.newPage({viewport:{width:1440,height:960}, colorScheme:'light'});
    page.setDefaultTimeout(10000);
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await manualPolling(page);
    const sort = page.locator('#agent-sort'), direction = page.locator('#agent-direction');
    const rows = page.locator('#agents [data-agent]');
    const rowIds = () => rows.evaluateAll(nodes=>nodes.map(node=>Number(node.dataset.agent)));
    const ready = () => page.waitForFunction(() => !agentSearchTimer && !refreshPending && !allAgentPages &&
      state.pages.agentBrowser?.revision && !state.pages.agentBrowser.pending &&
      state.pages.agentBrowser.scope === collectionPath('agentBrowser'));
    async function reviewLayout(name) {
      for (const [width, theme] of [[1440,'light'], [390,'dark'], [320,'light']]) {
        await page.setViewportSize({width, height:900});
        await page.emulateMedia({colorScheme:theme});
        await page.waitForFunction(([theme,collapsed]) => document.documentElement.dataset.theme === theme &&
          document.documentElement.dataset.sidebarCollapsed === String(collapsed), [theme, width<800]);
        await page.locator('.roster').evaluate(node=>node.scrollIntoView({block:'start'}));
        assert.ok(await page.locator('.agent-toolbar').evaluate(node=>node.scrollWidth <= node.clientWidth+1));
        if (process.env.ACOM_SCREENSHOT_DIR) {
          const target = path.join(process.env.ACOM_SCREENSHOT_DIR,`agent-sort-${browserName}-${name}-${width}.png`);
          fs.mkdirSync(path.dirname(target), {recursive:true});
          await page.screenshot({path:target, animations:'disabled'});
        }
      }
      await page.setViewportSize({width:1440,height:960});
    }
    await page.goto(base+'/?project='+empty);
    await ready();
    assert.equal(await rows.count(), 0);
    assert.equal(await direction.textContent(), 'Highest first');
    await reviewLayout('empty');
    await page.goto(base+'/?project='+project);
    await ready();
    assert.deepEqual(await rowIds(), [4,1,3,2], 'default groups retain newest IDs first');
    await page.locator('#agent-compare').check();
    assert.equal(await page.locator('[data-agent-group]').count(), 0);
    assert.deepEqual(await rowIds(), [4,3,2,1]);
    await direction.click(); await ready();
    assert.deepEqual(await rowIds(), [1,2,3,4]);
    await page.locator('#agent-compare').uncheck();
    assert.deepEqual(await rowIds(), [1,4,2,3], 'the same order applies inside each group');
    await page.locator('#agent-compare').check();
    await sort.selectOption('name'); await ready();
    assert.equal(await direction.textContent(), 'A–Z');
    assert.deepEqual(await rowIds(), [2,3,1,4]);
    assert.deepEqual(await page.evaluate(()=>state.agents.map(agent=>agent.id)), [4,3,2,1]);
    await direction.click(); await ready();
    assert.equal(await direction.textContent(), 'Z–A');
    await page.reload(); await ready();
    assert.equal(await sort.inputValue(), 'name');
    assert.ok(await page.locator('#agent-compare').isChecked());
    assert.deepEqual(await rowIds(), [4,1,2,3]);

    const old = await holdRequest(page, url=>url.pathname==='/agents' && url.searchParams.get('sort')==='turns', 'GET');
    try {
      await sort.selectOption('turns'); await old.started;
      await sort.selectOption('last_reopened'); await ready();
      const late = page.waitForResponse(response=>new URL(response.url()).searchParams.get('sort')==='turns');
      old.release(); await (await late).finished();
    } finally { old.release(); await old.remove(); }
    assert.equal(await direction.textContent(), 'Newest first');
    assert.deepEqual(await rowIds(), [4,1,2,3]);
    assert.match(await rows.first().textContent(), /Group · Indigo.*Last reopened · .*2020/);
    assert.match(await rows.last().textContent(), /Last reopened · —/);
    await direction.click(); await ready();
    assert.deepEqual(await rowIds(), [1,4,2,3]);
    assert.equal(await direction.textContent(), 'Oldest first');
    await reviewLayout('sorted');

    db.exec(`WITH RECURSIVE n(i) AS (SELECT 5 UNION ALL SELECT i+1 FROM n WHERE i<64)
       INSERT INTO agents(id,project,name,grp,task,harness,model,effort,state,launched_by,launched_at,turns)
       SELECT i,1,'Worker '||i,'Team '||i%3,'Batch','codex','test','high','idle',0,1600000000+i,100-i FROM n`);
    await page.locator('#agent-search').fill('task:Batch'); await ready();
    await page.locator('[data-agent-filter=active]').click(); await ready();
    await sort.selectOption('turns'); await ready();
    const count = await rows.count();
    assert.ok(count>0 && count<60);
    assert.equal((await rowIds())[0], 5);
    await page.locator('[data-more=agentBrowser]').click(); await ready();
    assert.ok(await rows.count()>count);
    const batch = await holdRequest(page, url=>url.pathname==='/agents' && url.searchParams.has('cursor'), 'GET');
    try {
      await page.locator('#load-all-agents').click(); await batch.started;
      await direction.click(); await ready();
      assert.equal((await rowIds())[0], 64);
      batch.release();
    } finally { batch.release(); await batch.remove(); }
    await page.locator('#load-all-agents').click(); await ready();
    assert.deepEqual(await rowIds(), Array.from({length:60},(_,i)=>64-i));
    await direction.focus();
    db.exec('UPDATE agents SET turns=0 WHERE id=5');
    await page.evaluate(()=>refresh()); await ready();
    assert.deepEqual(await rowIds(), [5,...Array.from({length:59},(_,i)=>64-i)]);
    assert.ok(await direction.evaluate(node=>node===document.activeElement));
    assert.deepEqual(errors, []);
  } finally { await browser.close(); }
}

test('Overview sorts filtered agents across pages and historical changes', async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'acom-agent-sort-'));
  const home = path.join(root, 'data');
  const binary = fs.realpathSync(process.env.ACOM_BINARY || path.resolve(__dirname, '../target/debug/acom'));
  for (const client of ['codex','claude']) assert.ok(!fs.existsSync(path.join(path.dirname(binary), client)));
  for (const dir of ['home','bin','codex','claude','data','one','two']) fs.mkdirSync(path.join(root, dir));
  try {
    await serve(root, home, binary, false, async api => {
      const {id} = await api('/projects', {path:path.join(root,'one')});
      const other = await api('/projects', {path:path.join(root,'two')});
      const db = new DatabaseSync(path.join(projectHome(home,id),'acom.db'), {timeout:5000});
      try {
        seed(db);
        await checkApi(api,id,other.id,db);
        if (process.env.ACOM_BROWSER_TEST === '1') await checkBrowser(home,id,other.id,db);
      } finally { db.close(); }
    });
  } finally { fs.rmSync(root, {recursive:true, force:true}); }
});
