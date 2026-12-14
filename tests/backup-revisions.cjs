// Revision API and owner CLI checks with disposable storage and no provider process.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const { spawn } = require('node:child_process');
const { DatabaseSync } = require('node:sqlite');
const { projectHome } = require('./fixture-workspace.cjs');

const binary = fs.realpathSync(process.env.ACOM_BINARY || path.resolve(__dirname, '../target/debug/acom'));
const session = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
const client = `#!${process.execPath}
const fs = require('node:fs'), path = require('node:path');
if (process.argv[2] === 'app-server') process.exit(0);
let prompt = '';
process.stdin.on('data', chunk => prompt += chunk);
process.stdin.on('end', () => {
  const marker = path.join(process.env.ACOM_HOME, 'capture-count');
  const turn = fs.existsSync(marker) ? Number(fs.readFileSync(marker, 'utf8')) + 1 : 1;
  fs.writeFileSync(marker, String(turn));
  const session = '${session}';
  const dir = path.join(process.env.CODEX_HOME, 'sessions', '2026', '01', '01');
  fs.mkdirSync(dir, { recursive: true });
  const history = path.join(dir, 'rollout-' + session + '.jsonl');
  const content = turn === 1 ? 'alpha' : 'omega';
  fs.writeFileSync(history, JSON.stringify({ type: 'session_meta', payload: { id: session } }) + '\\n' +
    JSON.stringify({ type: 'event_msg', payload: { type: 'agent_message', message: content } }) + '\\n');
  console.log(JSON.stringify({ type: 'thread.started', thread_id: session }));
  console.log(JSON.stringify({ type: 'turn.completed' }));
});
`;

async function fixture(run, fakeClient = false) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'acom-backup-revisions-'));
  for (const name of ['data', 'project', 'home', 'bin', 'codex', 'claude']) fs.mkdirSync(path.join(root, name));
  if (fakeClient) fs.writeFileSync(path.join(root, 'bin', 'codex'), client, { mode: 0o700 });
  const home = path.join(root, 'data');
  const env = { ...process.env, HOME: path.join(root, 'home'), ACOM_HOME: home,
    CODEX_HOME: path.join(root, 'codex'), CLAUDE_CONFIG_DIR: path.join(root, 'claude'), PATH: path.join(root, 'bin') };
  for (const key of ['ACOM_ID', 'ACOM_URL', 'OPENAI_API_KEY', 'ANTHROPIC_API_KEY', 'CLAUDE_CODE_OAUTH_TOKEN']) delete env[key];
  const probe = net.createServer();
  await new Promise(resolve => probe.listen(0, '127.0.0.1', resolve));
  const port = probe.address().port;
  await new Promise(resolve => probe.close(resolve));
  const base = `http://127.0.0.1:${port}`;
  const server = spawn(binary, ['serve', '--port', String(port)], { cwd: root, env, stdio: ['ignore', 'ignore', 'pipe'] });
  let stderr = '';
  server.stderr.on('data', chunk => stderr += chunk);
  const request = async (route, body) => {
    const response = await fetch(base + route, { method: body === undefined ? 'GET' : 'POST',
      headers: { 'Content-Type': 'application/json' }, body: body === undefined ? undefined : JSON.stringify(body) });
    return { status: response.status, value: await response.json() };
  };
  const cli = args => new Promise((resolve, reject) => {
    const child = spawn(binary, ['--server', base, ...args], { cwd: root, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '', err = '';
    child.stdout.on('data', chunk => out += chunk);
    child.stderr.on('data', chunk => err += chunk);
    child.once('error', reject);
    child.once('exit', code => resolve({ code, out, err }));
  });
  let db;
  try {
    const deadline = Date.now() + 10000;
    for (;;) {
      if (server.exitCode !== null) throw Error(`server exited: ${stderr}`);
      try { if ((await request('/catalog')).status === 200) break; } catch {}
      if (Date.now() > deadline) throw Error(`server startup timed out: ${stderr}`);
      await new Promise(resolve => setTimeout(resolve, 25));
    }
    const project = (await request('/projects', { path: path.join(root, 'project') })).value;
    db = new DatabaseSync(path.join(projectHome(home, project.id), 'acom.db'));
    db.exec('PRAGMA busy_timeout=5000');
    db.exec("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(1,1,'Fixture','Synthetic','codex','synthetic','medium','closed',0,0)");
    await run({ request, cli, project, db, root, home, url:base });
  } finally {
    db?.close();
    if (server.exitCode === null) {
      const exited = new Promise(resolve => server.once('exit', resolve));
      server.kill('SIGTERM'); await exited;
    }
    fs.rmSync(root, { recursive: true, force: true });
  }
}

test('backup revision routes reject malformed parameters before storage access', () => fixture(async ({ request, project, db, root }) => {
  const prefix = `/p/${project.id}/agents/1/backups/example`;
  const before = db.prepare('SELECT COUNT(*) AS count FROM activity').get().count;
  for (const route of [
    `${prefix}/revisions?after=-1`, `${prefix}/revisions?limit=0`, `${prefix}/revisions?max_bytes=1`,
    `${prefix}/changes?after=-1`, `${prefix}/compare?revision=0&path=a`,
    `${prefix}/compare?revision=1&path=a&before=4097`, `${prefix}/compare?revision=1&path=a&after=4097`,
    `${prefix}/compare?revision=1&path=a&unknown=1`,
  ]) {
    const result = await request(route);
    assert.equal(result.status, 400, `${route}: ${JSON.stringify(result.value)}`);
  }
  const invalid = await request(`/p/${project.id}/agents/1/backups/recover`, { session: 'example', destination: path.join(root, 'output'), revision: -1 });
  assert.equal(invalid.status, 400);
  const prune = await request(`${prefix}/prune`, { through: 1, confirm: true });
  assert.equal(prune.status, 400, 'confirm requires a current preview token');
  const unavailable = await request(`${prefix}/revisions`);
  assert.equal(unavailable.status, 404, 'a missing session is unavailable, not an empty history');
  assert.equal(db.prepare('SELECT COUNT(*) AS count FROM activity').get().count, before);
}));

test('owner CLI exposes bounded revision and guarded prune syntax', () => fixture(async ({ cli, project }) => {
  const base = ['--project', project.id, 'storage'];
  const all = await cli(['storage','retention','--all-projects']);
  assert.equal(all.code,0,all.err);
  const inventory = JSON.parse(all.out);
  assert.equal(inventory.project,null);
  assert.equal(inventory.scopes.find(group=>group.scope==='global_receipts').status,'complete');
  const ambiguous = await cli([...base,'retention','--all-projects']);
  assert.notEqual(ambiguous.code,0);
  assert.match(ambiguous.err,/conflicts with --project/);
  for (const command of [
    ['revisions', '1', 'example', '--limit', '1'],
    ['changes', '1', 'example', '--limit', '1'],
    ['compare', '1', 'example', '1', 'path', '--before', '8', '--after', '8'],
    ['prune', '1', 'example', '1'],
  ]) {
    const result = await cli([...base, ...command]);
    assert.notEqual(result.code, 2, `${command.join(' ')}: CLI parser rejected revision command: ${result.err}`);
  }
  const unsafe = await cli([...base, 'prune', '1', 'example', '1', '--confirm']);
  assert.notEqual(unsafe.code, 0, 'confirmation requires an explicit latest revision from preview');
}));

async function reviewCapturedChange(base, project, issue) {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
  const browser = await chromium.launch({ headless: true, executablePath: process.env.PLAYWRIGHT_CHROMIUM || undefined });
  try {
    const page = await browser.newPage({viewport:{width:1400,height:950}, colorScheme:'light'});
    page.setDefaultTimeout(10000);
    const errors = [], compares = [];
    page.on('pageerror', error => errors.push(error.message));
    page.on('request', request => { if (request.url().includes('/compare?')) compares.push(request.url()); });
    const capture = async name => {
      if (process.env.ACOM_SCREENSHOT_DIR) {
        fs.mkdirSync(process.env.ACOM_SCREENSHOT_DIR,{recursive:true});
        await page.screenshot({path:path.join(process.env.ACOM_SCREENSHOT_DIR, name+'.png'),animations:'disabled'});
      }
    };
    await page.goto(base);
    await page.locator('[data-page=storage]').click();
    await page.locator('#retention-check').click();
    const history = page.locator('[data-retention=native_history]');
    await history.locator('> summary').click();
    assert.match(await history.innerText(), /1 revision\b/);
    assert.doesNotMatch(await history.innerText(), /alpha|omega|rollout-/);
    await page.goto(base);
    await page.locator('#dashboard-issues').click();
    await page.locator('[data-issue-id="'+issue.id+'"]').click();
    const detail = page.locator('#page-issues .is-detail');
    await detail.getByText('native.rewrite',{exact:true}).waitFor();
    assert.doesNotMatch(await detail.innerText(), /alpha|omega/);
    await capture('issues-desktop');
    await page.setViewportSize({width:390,height:844});
    await capture('issues-phone');
    await detail.getByRole('button',{name:`Inspect revision #${issue.details.revision}`}).click();
    const panel = page.locator('#agent-backups');
    const compare = panel.getByRole('button',{name:/Compare revision/});
    await compare.waitFor();
    assert.equal(new URL(page.url()).searchParams.get('project'),project);
    assert.deepEqual(compares, [], 'reviewing an issue does not retrieve a transcript excerpt');
    await panel.getByText(/bytes of compressed history/).waitFor();
    await compare.click();
    const evidence = panel.locator('.abh-compare');
    await evidence.waitFor();
    assert.match(await evidence.innerText(), /alpha[\s\S]*omega/);
    assert.equal(compares.length, 1);
    assert.ok(await panel.evaluate(element => element.scrollWidth <= element.clientWidth + 1));
    await evidence.scrollIntoViewIfNeeded();
    await capture('comparison-phone');
    await page.setViewportSize({width:1400,height:950});
    await evidence.scrollIntoViewIfNeeded();
    await capture('comparison-desktop');
    const previous = issue.details.previous;
    await panel.locator('[data-key="rev-'+previous+'"]').click();
    assert.ok((await panel.locator('[data-recovery-command]').innerText()).includes('--revision '+previous));
    await panel.getByRole('button',{name:/Preview cleanup/}).click();
    const cleanup = panel.locator('.abh-cleanup');
    await cleanup.getByLabel('Type DELETE to confirm').waitFor();
    assert.match(await cleanup.innerText(), /bytes of compressed data/);
    assert.ok(await cleanup.getByRole('button',{name:'Delete older revisions'}).isDisabled());
    assert.deepEqual(errors,[]);
  } finally {
    await browser.close();
  }
}

test('a synthetic resumed session retains, compares, recovers and explicitly prunes a rewrite', () => fixture(async ({ request, cli, project, root, url }) => {
  const scope = `/p/${project.id}`;
  const api = (route, body) => request(scope + route, body);
  const waitFor = async (check, label) => {
    const deadline = Date.now() + 20000;
    for (;;) {
      const value = await check();
      if (value) return value;
      if (Date.now() > deadline) throw Error(`timed out: ${label}`);
      await new Promise(resolve => setTimeout(resolve, 25));
    }
  };
  const launch = await api('/agents', { harness: 'codex', model: 'gpt-6-sol', task: 'Synthetic backup revision capture' });
  assert.equal(launch.status, 200, JSON.stringify(launch.value));
  const agent = launch.value.id;
  const base = `/agents/${agent}/backups`;
  await waitFor(async () => (await api(`/agents/${agent}`)).value.state === 'idle', 'first turn idle');
  const firstPage = await waitFor(async () => {
    const response = await api(`${base}/${session}/revisions`);
    return response.status === 200 && response.value.items.length === 1 ? response.value : null;
  }, 'first captured revision');
  const first = firstPage.items[0].revision;
  const retainedHistory = async () => {
    const result = await request('/storage/retention?project=' + project.id);
    assert.equal(result.status, 200, JSON.stringify(result.value));
    const history = result.value.scopes.find(entry => entry.scope === 'native_history');
    assert.equal(history.status, 'complete');
    return history;
  };
  assert.equal((await retainedHistory()).count, 0, 'current data alone is not superseded history');
  const thread = await api('/threads', { title: 'Synthetic wake', members: [String(agent)] });
  assert.equal(thread.status, 200, JSON.stringify(thread.value));
  const message = await api('/messages', { thread: thread.value.id, text: 'Second synthetic turn' });
  assert.equal(message.status, 200, JSON.stringify(message.value));
  const revisions = await waitFor(async () => {
    const response = await api(`${base}/${session}/revisions`);
    return response.status === 200 && response.value.items.length === 2 ? response.value : null;
  }, 'rewrite revision');
  const latest = revisions.latest_revision;
  assert.ok(latest > first);
  assert.equal(revisions.items.length, 2, 'no automatic pruning');
  const issue = await waitFor(async () => {
    const result = await request('/issues?project=' + project.id + '&agent_id=' + agent);
    return result.value.items.find(item => item.code === 'native.rewrite');
  }, 'rewrite alert');
  assert.equal(issue.session, session);
  assert.equal(issue.details.previous, first);
  assert.equal(issue.details.revision, latest);
  assert.equal(issue.turn, 2);
  assert.equal(issue.occurrences, 1);
  assert.doesNotMatch(JSON.stringify(issue), /alpha|omega|rollout-/);
  if (process.env.ACOM_BROWSER_TEST === '1') await reviewCapturedChange(url, project.id, issue);
  const issues = ['--project', project.id, 'issues'];
  const inspect = await cli([...issues, 'read', String(issue.id)]);
  assert.equal(inspect.code, 0, inspect.err);
  assert.deepEqual(JSON.parse(inspect.out), issue);
  const wrongProject = '00000000-0000-4000-8000-000000000001';
  const action = '/issues/' + issue.id + '/acknowledge';
  assert.equal((await request(action, { project: wrongProject, version: issue.version })).status, 404);
  const reviewed = await cli([...issues, 'acknowledge', String(issue.id), '--version', String(issue.version)]);
  assert.equal(reviewed.code, 0, reviewed.err);
  assert.ok(JSON.parse(reviewed.out).acknowledged_at);
  assert.equal((await request(action, { version: issue.version })).status, 409);
  const cliBase = ['--project', project.id, 'storage'];
  const inventory = await cli([...cliBase, 'retention']);
  assert.equal(inventory.code, 0, inventory.err);
  const older = JSON.parse(inventory.out).scopes.find(row => row.scope === 'native_history');
  assert.equal(older.count, 1);
  assert.ok(older.logical_bytes > 0 && older.unique_payload_bytes > 0);
  assert.deepEqual(older, await retainedHistory());
  assert.doesNotMatch(inventory.out, /alpha|omega|rollout-/);
  const listed = await cli([...cliBase, 'revisions', String(agent), session, '--limit', '1']);
  assert.equal(listed.code, 0, listed.err);
  const page = JSON.parse(listed.out);
  assert.equal(page.items.length, 1);
  assert.equal(page.has_more, true);
  const continued = await api(`${base}/${session}/revisions?after=${page.next_after}&limit=1`);
  assert.equal(continued.status, 200, JSON.stringify(continued.value));
  assert.deepEqual([...page.items, ...continued.value.items].map(item => item.revision), revisions.items.map(item => item.revision));
  const changes = await cli([...cliBase, 'changes', String(agent), session]);
  assert.equal(changes.code, 0, changes.err);
  const rewrite = JSON.parse(changes.out).items.find(item => item.before_revision === first && item.revision === latest);
  assert.ok(rewrite, changes.out);
  assert.equal(issue.details.change_id, rewrite.id);
  assert.equal(rewrite.comparable,true);
  const comparison = await api(`${base}/${session}/compare?revision=${latest}&path=${encodeURIComponent(rewrite.path)}&before=8&after=8`);
  assert.equal(comparison.status, 200, JSON.stringify(comparison.value));
  assert.equal(comparison.value.before_revision, first);
  assert.equal(comparison.value.revision, latest);
  assert.ok(comparison.value.before_hex.includes(Buffer.from('alpha').toString('hex')));
  assert.ok(comparison.value.after_hex.includes(Buffer.from('omega').toString('hex')));
  const compareCli = await cli([...cliBase, 'compare', String(agent), session, String(latest), rewrite.path, '--before', '8', '--after', '8']);
  assert.equal(compareCli.code, 0, compareCli.err);
  assert.equal(JSON.parse(compareCli.out).before_revision, first);
  const output = path.join(root, 'old-revision');
  const recovered = await cli([...cliBase, 'recover', String(agent), session, output, '--revision', String(first)]);
  assert.equal(recovered.code, 0, recovered.err);
  const recoveredJson = JSON.parse(recovered.out);
  assert.match(fs.readFileSync(recoveredJson.transcript, 'utf8'), /alpha/);
  assert.doesNotMatch(fs.readFileSync(recoveredJson.transcript, 'utf8'), /omega/);
  const current = await cli([...cliBase, 'recover', String(agent), session, path.join(root, 'latest-revision')]);
  assert.equal(current.code, 0, current.err);
  assert.match(fs.readFileSync(JSON.parse(current.out).transcript, 'utf8'), /omega/);
  const preview = await api(`${base}/${session}/prune`, { through: first });
  assert.equal(preview.status, 200, JSON.stringify(preview.value));
  assert.ok(preview.value.preview_token);
  const stale = await api(`${base}/${session}/prune`, { through: first, confirm: true, preview_token: `${preview.value.preview_token}-stale` });
  assert.notEqual(stale.status, 200, 'changed preview token rejects prune');
  assert.equal((await api(`${base}/${session}/revisions`)).value.items.length, 2);
  const removed = await cli([...cliBase, 'prune', String(agent), session, String(first), '--confirm', '--preview-token', preview.value.preview_token]);
  assert.equal(removed.code, 0, removed.err);
  const after = await api(`${base}/${session}/revisions`);
  assert.deepEqual(after.value.items.map(item => item.revision), [latest]);
  const prunedHistory = await retainedHistory();
  assert.equal(prunedHistory.count, 0);
  assert.equal(prunedHistory.unique_payload_bytes, 0);
  const changeHistory = await api(`${base}/${session}/changes`);
  assert.equal(changeHistory.value.items.find(row => row.id === rewrite.id).comparable, false);
  const deletedOutput = path.join(root, 'deleted-revision');
  const unavailable = await api(`${base}/recover`, { session, destination: deletedOutput, revision: first });
  assert.notEqual(unavailable.status, 200, 'removed revisions cannot be recovered');
  assert.equal(fs.existsSync(deletedOutput), false);
  const retained = await request('/issues/' + issue.id);
  assert.equal(retained.value.details.previous, first, 'review history survives explicit removal of the older bytes');
}, true));
