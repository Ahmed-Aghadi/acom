// Opt in with a separately built c02dacd and a candidate. No existing home is input.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { createHash } = require('node:crypto');
const { once } = require('node:events');
const fs = require('node:fs');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const { DatabaseSync } = require('node:sqlite');
const { setTimeout: delay } = require('node:timers/promises');
const { client, session } = require('./fixture-capture.cjs');
const { projectHome } = require('./fixture-workspace.cjs');

async function until(label, check) {
  const deadline = Date.now() + 20000;
  do {
    if (await check()) return;
    await delay(40);
  } while (Date.now() < deadline);
  assert.fail('Timed out waiting for ' + label);
}

async function serve(root, home, binary, hold, run) {
  const probe = net.createServer();
  probe.listen(0, '127.0.0.1');
  await once(probe, 'listening');
  const { port } = probe.address();
  await new Promise(resolve => probe.close(resolve));
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(binary, ['serve', '--port', String(port), ...(hold ? ['--hold'] : [])], {
    cwd: root, stdio: ['ignore', 'ignore', 'pipe'],
    env: { ACOM_HOME: home, HOME: path.join(root, 'home'), TMPDIR: root, PATH: path.join(root, 'bin'),
      CODEX_HOME: path.join(root, 'codex'), CLAUDE_CONFIG_DIR: path.join(root, 'claude') }
  });
  let errors = '';
  child.stderr.on('data', data => errors += data);
  await once(child, 'spawn');
  const exit = once(child, 'exit');
  const api = async (route, body, expected = 200, method = body === undefined ? 'GET' : 'POST') => {
    const response = await fetch(base + route, { method, signal: AbortSignal.timeout(15000),
      headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) });
    const value = await response.json();
    assert.equal(response.status, expected, `${method} ${route} got ${response.status} ${JSON.stringify(value)}`);
    return value;
  };
  try {
    await until('isolated startup', async () => {
      if (child.exitCode !== null || child.signalCode !== null) assert.fail(errors);
      try { return (await fetch(base + '/catalog', { signal: AbortSignal.timeout(1000) })).ok; }
      catch { return false; }
    });
    await run(api);
  } finally {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGTERM');
    const [code, signal] = await exit;
    assert.ok(code === 0 || signal === 'SIGTERM', errors || `Unexpected server exit ${code} ${signal}`);
  }
}

function fingerprint(home) {
  return fs.readdirSync(home, { recursive: true }).sort().map(name => {
    const file = path.join(home, name), stat = fs.lstatSync(file);
    if (stat.isDirectory()) return [name];
    assert.ok(stat.isFile(), 'only real files in the disposable installation');
    return [name, createHash('sha256').update(fs.readFileSync(file)).digest('hex')];
  });
}

function checkDatabases(home, ids) {
  const files = ['global/acom.db', 'global/shared.db', ...ids.map(id => `projects/${id}/acom.db`)];
  for (const name of files) {
    const db = new DatabaseSync(path.join(home, name), { readOnly: true });
    try { assert.equal(db.prepare('PRAGMA integrity_check').get().integrity_check, 'ok', name); }
    finally { db.close(); }
  }
}

test('rehearse c02dacd upgrade on a copy, export, fresh import and rollback to the frozen pair',
  { skip: !process.env.ACOM_PREVIOUS_BINARY }, async t => {
    const previous = fs.realpathSync(process.env.ACOM_PREVIOUS_BINARY);
    const candidate = fs.realpathSync(process.env.ACOM_BINARY || path.resolve(__dirname, '../target/debug/acom'));
    fs.accessSync(previous, fs.constants.X_OK);
    fs.accessSync(candidate, fs.constants.X_OK);
    assert.notEqual(previous, candidate);
    const root = fs.mkdtempSync(path.join(os.tmpdir(), 'acom-rehearsal-'));
    t.after(() => fs.rmSync(root, { recursive: true, force: true }));
    for (const name of ['home', 'codex', 'claude', 'bin', 'first', 'second', 'restored']) {
      fs.mkdirSync(path.join(root, name));
    }
    fs.writeFileSync(path.join(root, 'bin', 'codex'), client, { mode: 0o700 });
    const frozen = path.join(root, 'original'), trial = path.join(root, 'candidate');
    const legacyArchive = path.join(root, 'before.tar'), archive = path.join(root, 'after.tar');
    const projects = [];
    let agent;
    const prefix = () => `/p/${projects[0].id}/agents/${agent}`;
    const turns = home => Number(fs.readFileSync(path.join(projectHome(home, projects[0].id), 'capture-count')));
    const recover = async (api, name, revision) => {
      const { transcript } = await api(prefix() + '/backups/recover', {
        session, destination: path.join(root, name), ...(revision === undefined ? {} : { revision })
      });
      return fs.readFileSync(transcript, 'utf8');
    };
    const checkProject = async (api, record) => {
      const base = `/p/${record.id}/threads/${record.thread}`;
      const view = await api(base);
      assert.deepEqual(view.messages.items.map(m => [m.id, m.text]), [[record.message, record.text]]);
      assert.equal((await api(base + '/draft')).text, record.draft);
    };
    let originalText, updatedText, firstRevision;
    await serve(root, frozen, previous, false, async api => {
      for (const name of ['first', 'second']) {
        const { id } = await api('/projects', { path: path.join(root, name) });
        const p = '/p/' + id;
        if (!projects.length) {
          ({ id: agent } = await api(p + '/agents', { harness: 'codex', model: 'gpt-6-sol', task: 'Synthetic capture' }));
          await until('old client to finish', async () => (await api(p + '/agents/' + agent)).state === 'idle');
          await api(p + '/agents/' + agent + '/close', {});
        }
        const members = projects.length ? [] : [String(agent)];
        const { id: thread } = await api(p + '/threads', { title: 'Release rehearsal', members });
        const text = name + ' — saved before upgrade', draft = name + ' unsent draft';
        const { id: message } = await api(p + '/messages', { thread, text });
        await api(`${p}/threads/${thread}/draft`, { text: draft, version: 'empty' }, 200, 'PUT');
        projects.push({ id, thread, text, draft, message });
      }
      assert.equal(projects[0].thread, projects[1].thread, 'different projects reuse local IDs');
      originalText = await recover(api, 'before-recovery');
      assert.match(originalText, /alpha/);
      await api(`/projects/${projects[0].id}/export`, { destination: legacyArchive, logs: true, native: true });
      assert.equal((await api('/projects/inspect-archive', { source: legacyArchive })).project, projects[0].id);
    });

    const original = fingerprint(frozen), ids = projects.map(p => p.id);
    assert.equal(turns(frozen), 1);
    fs.cpSync(frozen, trial, { recursive: true });
    assert.deepEqual(fingerprint(trial), original);
    await serve(root, trial, candidate, true, async api => {
      for (const p of projects) {
        assert.equal((await api('/overview?project=' + p.id)).startup_hold.project_held, true);
        await checkProject(api, p);
      }
      const error = await api('/projects/inspect-archive', { source: legacyArchive }, 400);
      assert.match(JSON.stringify(error), /schema differs/);
      assert.equal(await recover(api, 'legacy-recovery'), originalText);
      await api(prefix() + '/reopen', {}, 409);
      assert.equal((await api(prefix())).state, 'closed');
      assert.equal(turns(trial), 1);
      await api('/release-hold', { project: ids[0] });
      assert.equal((await api('/overview?project=' + ids[1])).startup_hold.project_held, true);
      await api(prefix() + '/reopen', {});
      await until('same-session rewrite', async () => {
        const a = await api(prefix());
        return a.state === 'idle' && a.turns === 2 && a.session === session;
      });
      await api(prefix() + '/close', {});
      const revisions = await api(`${prefix()}/backups/${session}/revisions`);
      assert.equal(revisions.items.length, 2, 'old transcript survived the first rewrite');
      firstRevision = revisions.items[0].revision;
      assert.equal(await recover(api, 'prior-revision', firstRevision), originalText);
      updatedText = await recover(api, 'latest');
      assert.match(updatedText, /omega/);
      assert.equal(turns(trial), 2);
      await api(`/projects/${ids[0]}/export`, { destination: archive, logs: true, native: true });
    });
    checkDatabases(trial, ids);
    await serve(root, path.join(root, 'fresh'), candidate, true, async api => {
      const { version, project } = await api('/projects/inspect-archive', { source: archive });
      assert.equal(project, ids[0]);
      await api('/projects/import', { source: archive, version, path: path.join(root, 'restored') });
      await checkProject(api, projects[0]);
      assert.equal(await recover(api, 'import-old', firstRevision), originalText);
      assert.equal(await recover(api, 'import-new'), updatedText);
    });

    // Roll back only to the matched binary and a stopped pre-upgrade image.
    const rollback = path.join(root, 'rollback');
    fs.cpSync(frozen, rollback, { recursive: true });
    assert.deepEqual(fingerprint(rollback), original);
    await serve(root, rollback, previous, true, async api => {
      for (const p of projects) await checkProject(api, p);
      assert.equal(await recover(api, 'rolled-back'), originalText);
      assert.equal((await api('/projects/inspect-archive', { source: legacyArchive })).project, ids[0]);
      assert.equal(turns(rollback), 1);
    });
    checkDatabases(rollback, ids);
    assert.deepEqual(fingerprint(frozen), original, 'frozen pre-upgrade files are byte-identical');
  });
