// Real owner watches over disposable projects. No harness processes or credentials.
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

async function fixture(run) {
  for (const client of ['claude', 'codex']) assert.ok(!fs.existsSync(path.join(path.dirname(binary), client)));
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'acom-owner-watch-'));
  for (const name of ['data', 'project', 'other', 'user', 'empty-bin', 'codex', 'claude']) fs.mkdirSync(path.join(root, name));
  const home = path.join(root, 'data'), projectDir = path.join(root, 'project');
  const env = { ...process.env, ACOM_HOME: home, HOME: path.join(root, 'user'), CODEX_HOME: path.join(root, 'codex'), CLAUDE_CONFIG_DIR: path.join(root, 'claude'), PATH: path.join(root, 'empty-bin') };
  for (const key of ['ACOM_ID', 'ACOM_URL', 'CLAUDE_CODE_OAUTH_TOKEN', 'ANTHROPIC_API_KEY', 'OPENAI_API_KEY', 'CODEX_API_KEY']) delete env[key];
  const probe = net.createServer();
  await new Promise(resolve => probe.listen(0, '127.0.0.1', resolve));
  const port = probe.address().port;
  await new Promise(resolve => probe.close(resolve));
  const base = `http://127.0.0.1:${port}`;
  const server = spawn(binary, ['serve', '--port', String(port)], { cwd: root, env, stdio: ['ignore', 'ignore', 'pipe'] });
  let errors = '', db, project;
  server.stderr.on('data', chunk => errors += chunk);
  const api = async (route, body) => {
    const response = await fetch(base + route, {
      method: body ? 'POST' : 'GET', headers: { 'Content-Type': 'application/json' },
      ...(body ? { body: JSON.stringify(body) } : {}), signal: AbortSignal.timeout(5000),
    });
    return { status: response.status, value: await response.json() };
  };
  const cli = (args, extraEnv = {}) => new Promise((resolve, reject) => {
    const child = spawn(binary, ['watch', ...args], { cwd: projectDir, env: { ...env, ACOM_URL: base, ...extraEnv }, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '', stderr = '';
    child.stdout.on('data', chunk => stdout += chunk);
    child.stderr.on('data', chunk => stderr += chunk);
    const timer = setTimeout(() => { child.kill('SIGKILL'); reject(Error('Owner watch timed out')); }, 10000);
    child.once('error', error => { clearTimeout(timer); reject(error); });
    child.once('close', code => { clearTimeout(timer); resolve({ code, stdout, stderr }); });
  });
  try {
    const deadline = Date.now() + 10000;
    for (;;) {
      if (server.exitCode !== null) throw Error(`Fixture exited: ${errors}`);
      try { if ((await fetch(base + '/catalog', { signal: AbortSignal.timeout(500) })).ok) break; } catch {}
      assert.ok(Date.now() < deadline, `Fixture startup timed out: ${errors}`);
      await new Promise(resolve => setTimeout(resolve, 25));
    }
    const created = await api('/projects', { path: projectDir });
    assert.equal(created.status, 200, JSON.stringify(created.value));
    project = created.value;
    db = new DatabaseSync(path.join(projectHome(home, project.id), 'acom.db'));
    db.exec('PRAGMA busy_timeout=5000');
    db.exec(`INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
      VALUES(1,1,'Observer','Synthetic task','claude','synthetic','high','closed',0,0),
            (2,1,'Worker','Synthetic task','claude','synthetic','high','closed',0,0)`);
    const read = async query => {
      const result = await api(`/p/${project.id}/watch?${query || ''}`);
      assert.equal(result.status, 200, JSON.stringify(result.value));
      return result.value;
    };
    const execute = async args => {
      const result = await cli(args);
      assert.equal(result.code, 0, result.stderr);
      return JSON.parse(result.stdout);
    };
    await run({ api, db, project, read, cli, execute });
  } finally {
    db?.close();
    if (server.exitCode === null) {
      const stopped = new Promise(resolve => server.once('exit', resolve));
      const kill = setTimeout(() => server.kill('SIGKILL'), 5000);
      server.kill('SIGTERM');
      await stopped;
      clearTimeout(kill);
    }
    fs.rmSync(root, { recursive: true, force: true });
  }
}

test('owner watch observes transitions, pages messages and resumes without consuming delivery state', async () => fixture(async ({ api, db, project, read, execute }) => {
  const baseline = await read();
  assert.deepEqual(baseline.events, []);
  assert.equal(baseline.project, project.id);
  assert.equal(baseline.has_more, false);
  const thread = (await api(`/p/${project.id}/threads`, { title: 'Synthetic discussion', members: ['user'] })).value.id;
  const send = text => api(`/p/${project.id}/messages`, { thread, text });
  db.exec("UPDATE agents SET state='paused' WHERE id=1; UPDATE agents SET state='closed' WHERE id=1; UPDATE agents SET status_text='Ready' WHERE id=2");
  const first = (await send('First synthetic note')).value.id;
  const second = (await send('Second synthetic note')).value.id;
  const snapshot = () => Object.fromEntries(['members', 'marks', 'notices', 'events', 'agents'].map(table => [table, db.prepare(`SELECT * FROM ${table} ORDER BY rowid`).all()]));
  const before = snapshot();
  const state = await read(`after=${baseline.cursor}&agents=1&states=paused&messages=0`);
  assert.equal(state.events.length, 1);
  assert.equal(state.events[0].details.to, 'paused', 'match the recorded transition, not current closed state');
  const custom = await read(`after=${baseline.cursor}&agents=2&status_text=1&messages=0`);
  assert.deepEqual(custom.events.map(event => event.kind), ['agent.status']);
  assert.equal(custom.events[0].details.to, 'Ready');
  const page = await execute(['--messages', '--thread', String(thread), '--after', String(baseline.cursor), '--limit', '1', '--timeout', '0s']);
  assert.equal(page.events[0].details.message, first);
  assert.equal(page.has_more, true);
  assert.equal(page.cursor, page.events[0].id);
  const next = await execute(['--messages', '--thread', String(thread), '--after', String(page.cursor), '--limit', '1', '--timeout', '0s']);
  assert.equal(next.events[0].details.message, second);
  assert.equal(next.has_more, false);
  const empty = await read(`after=${next.cursor}&messages=1&lifecycle=0&thread=${thread}`);
  assert.deepEqual(empty.events, []);
  assert.deepEqual(snapshot(), before, 'watch never changes membership, marks, notices, agents or history');
  const combined = await execute(['--agents', '1', '--states', 'paused', '--thread', String(thread), '--after', String(baseline.cursor), '--timeout', '0s']);
  assert.deepEqual(combined.events.map(event => event.kind), ['agent.state', 'message.sent', 'message.sent']);
  const replay = await execute(['--after', '0', '--timeout', '0s']);
  assert.ok(replay.events.some(event => event.kind === 'agent.created'));
  assert.ok(replay.events.some(event => event.kind === 'message.sent'));
}));

test('owner watch starts now, wakes on new messages, returns a cursor at timeout and advances unmatched events', async () => fixture(async ({ api, db, project, read, execute }) => {
  const thread = (await api(`/p/${project.id}/threads`, { title: 'Synthetic alerts', members: ['user'] })).value.id;
  const before = await read();
  db.exec("UPDATE agents SET status_text='An unmatched update' WHERE id=1");
  const empty = await read(`after=${before.cursor}&lifecycle=0&messages=1`);
  assert.deepEqual(empty.events, []);
  assert.ok(empty.cursor > before.cursor);
  const timeout = await execute(['--messages', '--timeout', '1s']);
  assert.deepEqual(timeout.events, []);
  assert.equal(timeout.timed_out, true);
  assert.equal(timeout.cursor, empty.cursor);
  const pending = execute(['--messages', '--thread', String(thread), '--timeout', '4s']);
  await new Promise(resolve => setTimeout(resolve, 1100));
  const sent = await api(`/p/${project.id}/messages`, { thread, text: 'Wake with a synthetic note' });
  assert.equal(sent.status, 200);
  const event = await pending;
  assert.equal(event.timed_out, false);
  assert.equal(event.events[0].details.message, sent.value.id);
  const fresh = await execute(['--messages', '--timeout', '0s']);
  assert.deepEqual(fresh.events, [], 'omitted cursor starts now, never repeats old messages');
}));

test('owner watch bounds large events, rejects malformed requests and isolates projects', async () => fixture(async ({ api, db, project, read, cli }) => {
  const baseline = await read();
  db.prepare("UPDATE agents SET status_text=? WHERE id=1").run('x'.repeat(12000));
  const large = await read(`after=${baseline.cursor}&status_text=1&max_bytes=512`);
  assert.equal(large.events.length, 1);
  assert.equal(large.events[0].truncated, true);
  assert.ok(Buffer.byteLength(JSON.stringify(large)) <= 512);
  assert.ok(large.cursor > baseline.cursor);
  const full = await api(`/p/${project.id}/history/${large.events[0].id}?max_bytes=16000`);
  assert.equal(full.status, 200);
  assert.equal(full.value.details.to.length, 12000);
  const update = db.prepare("UPDATE agents SET status_text=? WHERE id=1");
  for (const text of ['Small', 'y'.repeat(12000), 'Small again']) update.run(text);
  const expected = db.prepare("SELECT id FROM events WHERE id>? AND kind='agent.status' ORDER BY id").all(large.cursor).map(row => row.id);
  const observed = [];
  let cursor = large.cursor;
  for (;;) {
    const page = await read(`after=${cursor}&messages=0&status_text=1&max_bytes=512`);
    assert.ok(Buffer.byteLength(JSON.stringify(page)) <= 512);
    observed.push(...page.events.map(event => event.id));
    assert.ok(page.cursor > cursor);
    cursor = page.cursor;
    if (!page.has_more) break;
  }
  assert.deepEqual(observed, expected, 'byte-limited pages neither omit nor duplicate oversized records');
  for (const query of [
    'lifecycle=no', 'messages=true', 'status_text=true', 'states=unknown', 'states=', 'agents=0', 'agents=1,no',
    'agents=', 'agents=9999', 'after=-1', `after=${cursor + 1}`, 'limit=0', 'limit=201', 'max_bytes=511',
    'after=0&after=0', 'extra=1', 'lifecycle=0&messages=0', 'lifecycle=0&states=paused', 'messages=0&thread=1', 'viewer=1',
  ]) {
    const result = await api(`/p/${project.id}/watch?${query}`);
    assert.ok(result.status >= 400, `${query}: ${JSON.stringify(result.value)}`);
  }
  for (const args of [['--timeout', '2h'], ['--agents', 'no'], ['--states', 'no'], ['--limit', '0'], ['--after', '-1']]) {
    const result = await cli(args);
    assert.notEqual(result.code, 0, args.join(' '));
  }
  const agent = await cli(['--timeout', '0s'], { ACOM_ID: '1', ACOM_URL: `http://127.0.0.1:1/p/${project.id}` });
  assert.notEqual(agent.code, 0);
  assert.match(agent.stderr, /owner command/);
  const other = await api('/projects', { path: path.join(path.dirname(project.path), 'other') });
  assert.equal(other.status, 200);
  const isolated = await api(`/p/${other.value.id}/watch?after=0`);
  assert.equal(isolated.status, 200);
  assert.deepEqual(isolated.value.events, []);
  const wrongCursor = await api(`/p/${other.value.id}/watch?after=${large.cursor}`);
  assert.equal(wrongCursor.status, 409);
}));

test('watch bounds project discovery when the server accepts connections but never responds', async () => {
  const http = require('node:http');
  const requests = [];
  const server = http.createServer(request => requests.push(request.url));
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  const env = { ...process.env, ACOM_URL: `http://127.0.0.1:${server.address().port}` };
  delete env.ACOM_ID;
  const start = Date.now();
  try {
    const result = await new Promise((resolve, reject) => {
      const child = spawn(binary, ['watch', '--timeout', '1s'], { env, stdio: ['ignore', 'pipe', 'pipe'] });
      let stderr = '';
      child.stderr.on('data', chunk => stderr += chunk);
      const timer = setTimeout(() => { child.kill('SIGKILL'); reject(Error('Project discovery ignored the watch timeout')); }, 5000);
      child.once('error', error => { clearTimeout(timer); reject(error); });
      child.once('close', code => { clearTimeout(timer); resolve({ code, stderr }); });
    });
    assert.notEqual(result.code, 0);
    assert.ok(Date.now() - start < 4000);
    assert.match(result.stderr, /can't reach|timeout|timed out/i);
    assert.ok(requests.some(route => route.startsWith('/projects?path=')));
  } finally {
    server.closeAllConnections();
    await new Promise(resolve => server.close(resolve));
  }
});
