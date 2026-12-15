// Thread audience policies and membership controls; no model providers.
// cargo build && node --test tests/thread-access.cjs
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const { DatabaseSync } = require('node:sqlite');
const { spawn, spawnSync } = require('node:child_process');
const binary = process.env.ACOM_BINARY || path.resolve(__dirname, '../target/debug/acom');
const { scoped, projectHome, attachGlobal } = require('./fixture-workspace.cjs');

async function isolated(run) {
  for (const client of ['codex', 'claude']) {
    assert.equal(fs.existsSync(path.join(path.dirname(fs.realpathSync(binary)), client)), false,
      `${client} must not shadow the empty fixture PATH`);
  }
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'acom-thread-access-'));
  const home = path.join(root, 'state'), bin = path.join(root, 'bin'), projectDir = path.join(root, 'project');
  for (const dir of [home, bin, projectDir]) fs.mkdirSync(dir);
  const env = { ...process.env, ACOM_HOME: home, CODEX_HOME: path.join(root, 'codex'),
    CLAUDE_CONFIG_DIR: path.join(root, 'no-credentials'), PATH: bin };
  for (const key of ['ACOM_ID', 'ACOM_URL', 'CLAUDE_CODE_OAUTH_TOKEN', 'OPENAI_API_KEY']) delete env[key];
  let server, url, project;
  const stop = async () => {
    if (!server || server.exitCode !== null || server.signalCode !== null) return;
    const exited = new Promise(resolve => server.once('exit', resolve));
    const timeout = setTimeout(() => server.kill('SIGKILL'), 10000);
    server.kill('SIGTERM');
    try { await exited; } finally { clearTimeout(timeout); }
  };
  const start = async () => {
    const probe = net.createServer();
    await new Promise(resolve => probe.listen(0, '127.0.0.1', resolve));
    const port = probe.address().port;
    await new Promise(resolve => probe.close(resolve));
    url = `http://127.0.0.1:${port}`;
    server = spawn(binary, ['serve', '--port', String(port)], { cwd: projectDir, env,
      stdio: ['ignore', 'ignore', 'pipe'] });
    let errors = '';
    server.stderr.on('data', chunk => errors += chunk);
    for (let attempt = 0; attempt < 200; attempt++) {
      if (server.exitCode !== null || server.signalCode !== null) throw Error(`Server exited: ${errors}`);
      try { if ((await fetch(url + '/overview')).ok) return; } catch {}
      await new Promise(resolve => setTimeout(resolve, 25));
    }
    throw Error(`Server startup timed out: ${errors}`);
  };
  const request = async (method, route, body) => {
    const response = await fetch(url + scoped(route,project?.id,body), { method, headers: { 'Content-Type': 'application/json' },
      ...(body === undefined ? {} : { body: JSON.stringify(body) }) });
    return { status: response.status, value: await response.json() };
  };
  const api = async (method, route, body, status = 200) => {
    const result = await request(method, route, body);
    assert.equal(result.status, status, `${method} ${route}: ${JSON.stringify(result.value).slice(0, 1000)}`);
    return result.value;
  };
  const denied = async (method, route, body) => {
    const result = await request(method, route, body);
    assert.ok([400, 403, 404, 409].includes(result.status),
      `${method} ${route} must deny access: ${JSON.stringify(result.value).slice(0, 1000)}`);
    assert.equal(typeof result.value.error, 'string');
    return result.value;
  };
  const db = (action, selected=project.id) => {
    const connection = new DatabaseSync(path.join(projectHome(home,selected), 'acom.db'));attachGlobal(connection,home);
    try { connection.exec('PRAGMA busy_timeout=5000'); return action(connection); }
    finally { connection.close(); }
  };
  const cli = (args, agent) => spawnSync(binary, args, { cwd: projectDir, encoding: 'utf8',
    timeout: 15000, env: { ...env, ACOM_URL: `${url}/p/${project.id}`, ...(agent === undefined ? {} : { ACOM_ID: String(agent) }) } });
  try {
    await start();
    project = await api('POST', '/projects', { path: projectDir });
    db(connection => {
      const insert = connection.prepare("INSERT INTO agents(id,project,name,grp,task,harness,model,effort,state,launched_by,launched_at) VALUES(?,?,?,'team','closed access fixture','codex','gpt-6-sol','medium','closed',0,0)");
      for (let id = 1; id <= 4; id++) insert.run(id, 1, `fixture ${id}`);
      const later = Math.floor(Date.now() / 1000) + 3600;
      for (const provider of ['claude', 'codex']) connection.prepare('UPDATE usage_checks SET next_check=? WHERE provider=?').run(later, provider);
    });
    const create = (extra = {}) => api('POST', '/threads', {
      project: project.id, title: 'audience fixture', members: ['1'], include_user: true, ...extra,
    });
    const runCli = (args,agent) => spawn(binary,args,{
      cwd:projectDir, timeout:10000,
      env:{...env,ACOM_URL:`${url}/p/${project.id}`,ACOM_ID:String(agent)}
    });
    await run({ api, request, denied, db, cli, runCli, create, project, home:projectHome(home,project.id), root, start, stop });
  } finally {
    await stop();
    fs.rmSync(root, { recursive: true, force: true });
  }
}

test('thread access and removal remain consistent across API, CLI and restart', async t => {
  await isolated(async f => {
    const { api, denied, db, cli, create, project } = f;
    const metadata = (id, agent) => api('GET', `/threads/${id}/metadata?agent=${agent}`);
    const members = (id, ids, agent = 0, remove = false) => api('POST',
      `/threads/${id}/members${remove ? '/remove' : ''}`, { agent, members: ids.map(String) });
    const send = (id, text, agent = 0) => api('POST', '/messages', { agent, thread: id, text });
    const list = (viewer, member) => api('GET', `/threads?project=${project.id}&viewer=${viewer}${member == null ? '' : `&agent=${member}`}`);
    const events = id => db(connection => connection.prepare('SELECT id,kind,agent FROM events WHERE thread=? ORDER BY id').all(id));
    const state = (agent, next) => db(connection => connection.prepare('UPDATE agents SET state=? WHERE id=?').run(next, agent));

    await t.test('default threads stay public/open and policy booleans are strict', async () => {
      const open = await create();
      assert.equal((await metadata(open.id, 2)).private, false);
      assert.equal((await metadata(open.id, 2)).joinable, true);
      const restricted = await create({ private: true, joinable: true });
      assert.equal((await metadata(restricted.id, 1)).private, true);
      assert.equal((await metadata(restricted.id, 1)).joinable, false);
      const before = db(connection => connection.prepare('SELECT count(*) n FROM threads').get().n);
      for (const field of ['private', 'joinable', 'include_user']) for (const value of [null, 0, 1, 'true', [], {}]) {
        await api('POST', '/threads', { project: project.id, title: 'invalid policy', [field]: value }, 400);
      }
      for (const agent of [null, '1', 1.5, true, -1, []]) {
        await api('POST', '/threads', { project: project.id, title: 'invalid actor', agent }, 400);
        await api('POST', `/threads/${restricted.id}/members`, { agent, members: ['2'] }, 400);
      }
      assert.deepEqual((await metadata(restricted.id, 0)).members, [0, 1]);
      assert.equal(db(connection => connection.prepare('SELECT count(*) n FROM threads').get().n), before);
      for (const flags of [{ private: true }, { joinable: false }]) {
        await denied('POST', '/threads', { project: project.id, title: 'invalid live audience', watch: ['closed'], ...flags });
      }
      for (const route of [`/threads?viewer=-1`, `/history?viewer=-1`, `/history/1?viewer=-1`]) {
        await api('GET', route, undefined, 400);
      }
    });

    await t.test('private outsiders cannot list or read messages, including record chunks', async () => {
      const secret = 'PRIVATE CONTENT MUST NOT LEAK';
      const thread = await create({ title: 'private hidden title', private: true });
      const message = await send(thread.id, secret + ' x'.repeat(2000));
      assert.ok((await list(1)).items.some(item => item.id === thread.id));
      for (const member of [undefined, 0, 1]) assert.ok(!(await list(2, member)).items.some(item => item.id === thread.id));
      for (const route of [`/threads/${thread.id}`, `/threads/${thread.id}/metadata`,
        `/threads/${thread.id}/messages`, `/messages/${message.id}`]) {
        for (const chunk of ['', '&offset=0&max_bytes=512', '&offset=10&max_bytes=512']) {
          const response = await denied('GET', `${route}?agent=2${chunk}`);
          assert.ok(!JSON.stringify(response).includes(secret));
        }
      }
      const preview = await api('GET', `/messages/${message.id}?agent=1&max_bytes=512`);
      assert.equal(preview.truncated, true);
      assert.equal(preview.next_offset, 0);
      const chunk = await api('GET', `/messages/${message.id}?agent=1&max_bytes=512&offset=0&version=${preview.version}`);
      assert.equal(typeof chunk.chunk, 'string');
      assert.equal((await api('GET', `/messages/${message.id}?agent=0`)).text.startsWith(secret), true);
    });

    await t.test('thread change pages retain order, bounds and access checks',async()=>{
      const thread=await create({private:true});
      for(let i=0;i<4;i++){
        await members(thread.id,[2]);
        await members(thread.id,[2],0,true);
      }
      const route=`/threads/${thread.id}/events?agent=1&limit=3&max_bytes=512`;
      const expected=(await metadata(thread.id,1)).events.map(event=>event.id);
      let page=await api('GET',route),seen=page.items;
      assert.ok(page.has_more);
      while(page.has_more){page=await api('GET',route+'&before='+seen[0].id);seen=[...page.items,...seen];}
      assert.deepEqual(seen.map(event=>event.id),expected);
      page=await api('GET',route+'&after='+seen.at(-3).id);
      assert.deepEqual(page.items.map(event=>event.id),expected.slice(-2));
      assert.ok(page.items.every(event=>typeof event.summary==='string'));
      await denied('GET',`/threads/${thread.id}/events?agent=3`);
      await api('GET',route+'&before=1&after=1',undefined,400);
    });

    await t.test('public closed threads remain readable without silently joining on send', async () => {
      const thread = await create({ joinable: false });
      const message = await send(thread.id, 'readable public message');
      assert.ok((await list(2)).items.some(item => item.id === thread.id));
      assert.equal((await api('GET', `/messages/${message.id}?agent=2`)).text, 'readable public message');
      await metadata(thread.id, 2);
      const before = events(thread.id);
      await denied('POST', '/messages', { agent: 2, thread: thread.id, text: 'must not self-join' });
      await denied('POST', `/threads/${thread.id}/members`, { agent: 2, members: ['2'] });
      assert.deepEqual(events(thread.id), before);
      assert.deepEqual((await metadata(thread.id, 0)).members, [0, 1]);
      await send(thread.id, 'current member can post', 1);
    });

    await t.test('noncreator agents cannot add restricted members or remove other agents', async () => {
      for (const flags of [{ private: true }, { joinable: false }]) {
        const thread = await create(flags);
        await denied('POST', `/threads/${thread.id}/members`, { agent: 1, members: ['2'] });
        await denied('POST', `/threads/${thread.id}/members/remove`, { agent: 1, members: ['0'] });
        await denied('POST', `/threads/${thread.id}/members/remove`, { agent: 2, members: ['1'] });
        assert.deepEqual((await metadata(thread.id, 0)).members, [0, 1]);
        await members(thread.id, [2]);
        assert.deepEqual((await metadata(thread.id, 2)).members, [0, 1, 2]);
        await members(thread.id, [2], 0, true);
        assert.deepEqual((await metadata(thread.id, 0)).members, [0, 1]);
        await denied('POST', '/messages', { agent: 2, thread: thread.id, text: 'removed cannot post' });
      }
      const open = await create();
      await denied('POST', `/threads/${open.id}/members/remove`, { agent: 1, members: ['0'] });
      await members(open.id, [1], 1, true);
      assert.deepEqual((await metadata(open.id, 0)).members, [0]);
    });

    await t.test('creators add restricted members immediately without an acceptance step', async () => {
      for (const flags of [{ private: true }, { joinable: false }]) {
        const thread = await api('POST', '/threads', { agent: 2, title: 'creator-managed audience', members: ['1'], ...flags });
        assert.equal((await metadata(thread.id, 2)).created_by, 2);
        const previous = await send(thread.id, 'before new member', 2);
        await denied('POST', `/threads/${thread.id}/members`, { agent: 1, members: ['3'] });
        await denied('POST', `/threads/${thread.id}/members`, { agent: 3, members: ['3'] });
        assert.deepEqual((await metadata(thread.id, 0)).members, [1, 2]);
        assert.deepEqual(await members(thread.id, [3], 2), { members: [3] });
        assert.deepEqual((await metadata(thread.id, 3)).members, [1, 2, 3], 'addition is already committed when the command returns');
        assert.equal((await api('GET', `/messages/${previous.id}?agent=3`)).outside_membership, true);
        assert.equal((await api('GET', '/agents/3?agent=3')).state, 'closed', 'adding a member does not launch an acceptance turn');
        const after = await send(thread.id, 'new member can immediately post', 3);
        assert.equal((await api('GET', `/messages/${after.id}?agent=3`)).outside_membership, false);
        const history = events(thread.id);
        await members(thread.id, [3], 2);
        assert.deepEqual(events(thread.id), history, 'repeating the addition creates no extra membership event');
        await members(thread.id, [1], 2, true);
        assert.deepEqual((await metadata(thread.id, 0)).members, [2, 3]);
      }
    });

    await t.test('a private owner can rejoin after leaving without bypassing private read access', async () => {
      const thread = await api('POST', '/threads', { agent: 2, title: 'removed creator', private: true, members: ['1'] });
      const message = await send(thread.id, 'private creator context', 2);
      await members(thread.id, [2], 0, true);
      const before = events(thread.id);
      for (const route of [`/threads/${thread.id}?agent=2`, `/threads/${thread.id}/metadata?agent=2`,
        `/messages/${message.id}?agent=2&offset=0&max_bytes=512`]) await denied('GET', route);
      await denied('POST', '/messages', { agent: 2, thread: thread.id, text: 'ownership is not posting membership' });
      await denied('POST', `/threads/${thread.id}/members`, { agent: 1, members: ['2'] });
      assert.deepEqual(events(thread.id), before);
      assert.deepEqual((await metadata(thread.id, 0)).members, [1]);
      await members(thread.id, [3], 2);
      assert.deepEqual((await metadata(thread.id, 3)).members, [1, 3], 'ownership allows adding without automatically joining');
      await denied('GET', `/messages/${message.id}?agent=2`);
      await members(thread.id, [2], 2);
      assert.deepEqual((await metadata(thread.id, 3)).members, [1, 2, 3]);
      assert.equal((await metadata(thread.id, 2)).owner, 2);
      assert.equal((await api('GET', `/messages/${message.id}?agent=2`)).text, 'private creator context');
    });

    await t.test('ownership transfer is exclusive, immediate and independent of membership', async () => {
      for (const flags of [{ private: true }, { joinable: false }]) {
        const thread = await api('POST', '/threads', { agent: 2, title: 'exclusive ownership', members: ['1'], ...flags });
        const message = await send(thread.id, 'private transfer message must not enter notices', 2);
        const before = await metadata(thread.id, 0);
        const beforeList = await list(0);
        const beforeOverview = await api('GET', `/overview?project=${project.id}`);
        const noticeCursor = db(connection => connection.prepare('SELECT coalesce(max(id),0) id FROM notices').get().id);
        assert.deepEqual(await api('POST', `/threads/${thread.id}/owner`, { agent: 2, owner: 3 }), { owner: 3 });
        const after = await metadata(thread.id, 0);
        assert.equal(after.owner, 3);
        assert.equal(after.created_by, 2, 'creator history does not change when ownership changes');
        assert.deepEqual(after.members, before.members, 'transferring to a nonmember does not add anyone');
        assert.deepEqual(after.events.find(event => event.kind === 'thread.owner-changed').details, { from: 2, to: 3 });
        const refreshed = await api('GET', `/threads?project=${project.id}&viewer=0&since=${beforeList.revision}`);
        assert.notEqual(refreshed.unchanged, true);
        assert.equal(refreshed.items.find(item => item.id === thread.id).owner, 3);
        assert.notEqual((await api('GET', `/overview?project=${project.id}&since=${beforeOverview.revision}`)).unchanged, true);
        const notices = db(connection => connection.prepare('SELECT agent_id,text FROM notices WHERE id>? ORDER BY id').all(noticeCursor));
        assert.ok(notices.some(notice => notice.agent_id === 2 && new RegExp(`\\b${thread.id}\\b`).test(notice.text)));
        assert.ok(notices.some(notice => notice.agent_id === 3 && new RegExp(`\\b${thread.id}\\b`).test(notice.text)));
        assert.ok(notices.every(notice => !notice.text.includes('private transfer message must not enter notices')));
        const noOpEvents = events(thread.id);
        await api('POST', `/threads/${thread.id}/owner`, { agent: 3, owner: 3 });
        assert.deepEqual(events(thread.id), noOpEvents);
        assert.deepEqual(db(connection => connection.prepare('SELECT agent_id,text FROM notices WHERE id>? ORDER BY id').all(noticeCursor)), notices,
          'repeating the current owner must not create duplicate notices');
        await denied('POST', `/threads/${thread.id}/members`, { agent: 2, members: ['4'] });
        await denied('POST', `/threads/${thread.id}/owner`, { agent: 2, owner: 4 });
        await denied('POST', `/threads/${thread.id}/owner`, { agent: 1, owner: 4 });
        assert.equal((await metadata(thread.id, 0)).owner, 3);
        if (flags.private) await denied('GET', `/messages/${message.id}?agent=3`);
        await denied('POST', '/messages', { agent: 3, thread: thread.id, text: 'new owner is not automatically a member' });
        await members(thread.id, [4], 3);
        assert.deepEqual((await metadata(thread.id, 4)).members, [1, 2, 4]);
        await members(thread.id, [1], 3, true);
        assert.deepEqual(await api('POST', `/threads/${thread.id}/owner`, { agent: 3, owner: 4 }), { owner: 4 });
        await denied('POST', `/threads/${thread.id}/members`, { agent: 3, members: ['3'] });
        await members(thread.id, [3], 4);
        assert.deepEqual((await metadata(thread.id, 3)).members, [2, 3, 4]);
        assert.equal((await metadata(thread.id, 3)).owner, 4);
        await api('POST', `/threads/${thread.id}/owner`, { agent: 0, owner: 2 });
        assert.equal((await metadata(thread.id, 0)).owner, 2, 'the user always retains management authority');
      }
    });

    await t.test('ownership targets must be agents in the same project and invalid requests change nothing', async () => {
      const thread = await api('POST', '/threads', { agent: 2, title: 'validated ownership', private: true, members: ['1'] });
      const foreignPath = path.join(f.root, 'foreign-project');
      fs.mkdirSync(foreignPath);
      const foreign = await api('POST', '/projects', { path: foreignPath });
      db(connection => connection.prepare("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(7,1,'foreign owner fixture','closed fixture','codex','gpt-6-sol','medium','closed',0,0)").run(),foreign.id);
      const before = await metadata(thread.id, 0), beforeEvents = events(thread.id);
      for (const owner of [0, -1, 1.5, '3', null, true, [], {}]) {
        await api('POST', `/threads/${thread.id}/owner`, { agent: 2, owner }, 400);
      }
      await api('POST', `/threads/${thread.id}/owner`, { agent: 2 }, 400);
      await api('POST', `/threads/${thread.id}/owner`, { agent: 2, owner: 7 }, 404);
      await api('POST', `/threads/${thread.id}/owner`, { agent: 2, owner: 99999 }, 404);
      state(4, 'replaced');
      try { await api('POST', `/threads/${thread.id}/owner`, { agent: 2, owner: 4 }, 409); }
      finally { state(4, 'closed'); }
      for (const agent of [null, '2', 2.5, true, -1, []]) {
        await api('POST', `/threads/${thread.id}/owner`, { agent, owner: 3 }, 400);
      }
      assert.equal((await metadata(thread.id, 0)).owner, before.owner);
      assert.deepEqual((await metadata(thread.id, 0)).members, before.members);
      assert.deepEqual(events(thread.id), beforeEvents);
      for (const targetState of ['paused', 'closed', 'crashed']) {
        state(3, targetState);
        try {
          await api('POST', `/threads/${thread.id}/owner`, { agent: 2, owner: 3 });
          assert.equal((await metadata(thread.id, 0)).owner, 3);
          await api('POST', `/threads/${thread.id}/owner`, { agent: 0, owner: 2 });
        } finally { state(3, 'closed'); }
      }
      const humanCreated = await create({ private: true });
      assert.equal((await metadata(humanCreated.id, 0)).owner, 0);
      await api('POST', `/threads/${humanCreated.id}/owner`, { owner: 3 });
      assert.equal((await metadata(humanCreated.id, 0)).owner, 3);
      assert.equal((await metadata(humanCreated.id, 0)).created_by, 0);
    });

    await t.test('concurrent ownership transfers have one winner and bounded previews preserve ownership', async () => {
      const thread = await api('POST', '/threads', { agent: 2, title: 'one ownership winner', private: true, members: ['1'] });
      const before = await metadata(thread.id, 0);
      const results = await Promise.all([3, 4].map(owner => f.request('POST', `/threads/${thread.id}/owner`, { agent: 2, owner })));
      assert.deepEqual(results.map(result => result.status).sort(), [200, 403]);
      const winner = results.find(result => result.status === 200).value.owner;
      assert.ok([3, 4].includes(winner));
      const after = await metadata(thread.id, 0);
      assert.equal(after.owner, winner);
      assert.deepEqual(after.members, before.members);
      const changes = after.events.filter(event => event.kind === 'thread.owner-changed');
      assert.equal(changes.length, 1);
      assert.deepEqual(changes[0].details, { from: 2, to: winner });

      const large = await api('POST', '/threads', { agent: 2, title: 'ownership preview ' + 'x'.repeat(1000), private: true, members: ['1'] });
      await api('POST', `/threads/${large.id}/owner`, { agent: 2, owner: 3 });
      const page = await api('GET', `/threads?project=${project.id}&viewer=0&sort=newest&limit=1&max_bytes=512`);
      assert.equal(page.items[0].id, large.id);
      assert.equal(page.items[0].truncated, true);
      assert.equal(page.items[0].owner, 3);
      assert.equal(page.items[0].created_by, 2);
      assert.ok(Buffer.byteLength(JSON.stringify(page)) <= 512);
    });

    await t.test('ownership, membership and notices roll back together on a failed transfer', async () => {
      const thread = await api('POST', '/threads', { agent: 2, title: 'atomic ownership', private: true, members: ['1'] });
      const before = await metadata(thread.id, 0), beforeEvents = events(thread.id);
      const notices = () => db(connection => connection.prepare('SELECT id,agent_id,text FROM notices ORDER BY id').all());
      const beforeNotices = notices();
      db(connection => connection.exec("CREATE TRIGGER injected_owner_notice_failure BEFORE INSERT ON notices WHEN NEW.agent_id=3 BEGIN SELECT RAISE(ABORT,'atomic ownership fixture'); END;"));
      try {
        await api('POST', `/threads/${thread.id}/owner`, { agent: 2, owner: 3 }, 500);
        assert.equal((await metadata(thread.id, 0)).owner, before.owner);
        assert.deepEqual((await metadata(thread.id, 0)).members, before.members);
        assert.deepEqual(events(thread.id), beforeEvents);
        assert.deepEqual(notices(), beforeNotices);
      } finally { db(connection => connection.exec('DROP TRIGGER injected_owner_notice_failure')); }
      await members(thread.id, [3], 2);
      assert.ok((await metadata(thread.id, 3)).members.includes(3), 'a failed transfer must leave the original owner authorized');
    });

    await t.test('transferred ownership survives restart but live owners still obey filters', async () => {
      const privateThread = await api('POST', '/threads', { agent: 2, title: 'persistent ownership', private: true, members: ['1'] });
      await api('POST', `/threads/${privateThread.id}/owner`, { agent: 2, owner: 3 });
      await f.stop(); await f.start();
      const after = await metadata(privateThread.id, 0);
      assert.equal(after.owner, 3);
      assert.equal(after.created_by, 2);
      assert.deepEqual(after.members, [1, 2]);
      await denied('GET', `/threads/${privateThread.id}/metadata?agent=3`);
      await denied('POST', `/threads/${privateThread.id}/members`, { agent: 2, members: ['4'] });
      await members(privateThread.id, [3], 3);
      const live = await api('POST', '/threads', { agent: 2, title: 'live owner filters', watch: ['closed', 'group:team'] });
      const group = value => db(connection => connection.prepare('UPDATE agents SET grp=? WHERE id=3').run(value));
      await members(live.id, [3], 0, true);
      await api('POST', `/threads/${live.id}/owner`, { agent: 2, owner: 3 });
      try {
        group('other');
        await denied('POST', `/threads/${live.id}/members`, { agent: 3, members: ['3'] });
        assert.ok(!(await metadata(live.id, 0)).members.includes(3));
        await denied('POST', `/threads/${live.id}/members`, { agent: 2, members: ['4'] });
        group('team');
        assert.ok(!(await metadata(live.id, 0)).members.includes(3), 'ownership alone does not clear a live exclusion');
        await members(live.id, [3], 3);
        assert.ok((await metadata(live.id, 3)).members.includes(3));
      } finally { group('team'); }
    });

    await t.test('public readers never join through headers or record chunks; a departed creator can still add', async () => {
      const thread = await api('POST', '/threads', { agent: 2, title: 'read without joining', joinable: false, members: ['1'] });
      const message = await send(thread.id, 'large public record ' + 'x'.repeat(3000), 2);
      const before = events(thread.id);
      const cursors = () => db(connection => connection.prepare('SELECT agent_id,last_notified FROM members WHERE thread_id=? ORDER BY agent_id').all(thread.id));
      const beforeCursors = cursors();
      assert.ok((await list(4)).items.some(item => item.id === thread.id));
      for (const route of [`/threads/${thread.id}`, `/threads/${thread.id}/metadata`,
        `/threads/${thread.id}/messages`, `/messages/${message.id}`]) {
        const preview = await api('GET', `${route}?agent=4&max_bytes=512`);
        if (preview.truncated && preview.next_offset === 0) {
          const chunk = await api('GET', `${route}?agent=4&max_bytes=512&offset=0&version=${preview.version}`);
          assert.equal(typeof chunk.chunk, 'string');
        }
      }
      assert.deepEqual((await metadata(thread.id, 0)).members, [1, 2]);
      assert.deepEqual(events(thread.id), before, 'reading metadata or chunks cannot produce membership events');
      assert.deepEqual(cursors(), beforeCursors, 'public reads cannot acknowledge members’ waiting messages');
      await denied('POST', '/messages', { agent: 4, thread: thread.id, text: 'read access does not grant posting' });
      await members(thread.id, [2], 0, true);
      await members(thread.id, [3], 2);
      assert.deepEqual((await metadata(thread.id, 0)).members, [1, 3], 'public creator management does not automatically rejoin the creator');
      await denied('POST', '/messages', { agent: 2, thread: thread.id, text: 'creator role is not posting membership' });
    });

    await t.test('live creators restore matching exclusions but cannot override filters', async () => {
      const live = await api('POST', '/threads', { agent: 2, title: 'creator live audience', watch: ['closed', 'group:team'] });
      const group = (agent, value) => db(connection => connection.prepare('UPDATE agents SET grp=? WHERE id=?').run(value, agent));
      await members(live.id, [3], 0, true);
      await denied('POST', `/threads/${live.id}/members`, { agent: 1, members: ['3'] });
      assert.ok(!(await metadata(live.id, 0)).members.includes(3));
      await members(live.id, [3], 2);
      assert.ok((await metadata(live.id, 3)).members.includes(3));
      await members(live.id, [3], 0, true);
      try {
        group(3, 'other');
        const before = events(live.id);
        await denied('POST', `/threads/${live.id}/members`, { agent: 2, members: ['4', '3'] });
        assert.deepEqual(events(live.id), before, 'invalid matching must not partially add or clear exclusions');
        group(3, 'team');
        assert.ok(!(await metadata(live.id, 0)).members.includes(3));
        state(2, 'paused');
        assert.ok(!(await metadata(live.id, 0)).members.includes(2));
        await members(live.id, [3], 2);
        assert.ok((await metadata(live.id, 0)).members.includes(3), 'a public creator may manage matching members without joining');
      } finally { group(3, 'team'); state(2, 'closed'); }
    });

    await t.test('the local user can manage private threads without joining', async () => {
      const thread = await create({ private: true, include_user: false });
      assert.deepEqual((await metadata(thread.id, 0)).members, [1]);
      assert.ok((await list(0)).items.some(item => item.id === thread.id));
      await members(thread.id, [2]);
      await api('POST', `/threads/${thread.id}/user`, { joined: true });
      await api('POST', `/threads/${thread.id}/user`, { joined: false });
      assert.deepEqual((await metadata(thread.id, 0)).members, [1, 2]);
      await denied('POST', `/threads/${thread.id}/user`, { agent: 2, joined: true });
    });

    await t.test('removal revokes old private inbox access but preserves marks and membership gaps', async () => {
      const thread = await create({ private: true });
      const inside = await send(thread.id, 'member message');
      await api('POST', '/marks', { agent: 1, ids: [inside.id], mark: 'handled' });
      assert.ok((await api('GET', '/inbox/1?mark=handled')).items.some(item => item.id === inside.id));
      const snapshot = await api('GET', '/inbox/1?mark=handled');
      await members(thread.id, [1], 0, true);
      const after = await api('GET', `/inbox/1?mark=handled&since=${snapshot.revision}`);
      assert.notEqual(after.unchanged, true);
      assert.ok(!after.items.some(item => item.id === inside.id));
      for (const route of [`/messages/${inside.id}?agent=1`, `/threads/${thread.id}?agent=1`]) await denied('GET', route);
      await denied('POST', '/marks', { agent: 1, ids: [inside.id], mark: 'in-progress' });
      const outside = await send(thread.id, 'outside membership message');
      await members(thread.id, [1]);
      const later = await send(thread.id, 'member again');
      assert.equal((await api('GET', `/messages/${inside.id}?agent=1`)).mark, 'handled');
      assert.equal((await api('GET', `/messages/${inside.id}?agent=1`)).outside_membership, false);
      assert.equal((await api('GET', `/messages/${outside.id}?agent=1`)).outside_membership, true);
      assert.equal((await api('GET', `/messages/${later.id}?agent=1`)).outside_membership, false);
    });

    await t.test('private history and receipts cannot be bypassed through another agent filter', async () => {
      const thread = await create({ title: 'private event title', private: true });
      await send(thread.id, 'private event message');
      const receipt = db(connection => Number(connection.prepare("INSERT INTO events(project,at,kind,actor,agent,thread,details) VALUES(?,0,'command.receipt','user',0,?,?)")
        .run(1, thread.id, JSON.stringify({ response: { members: [0, 1], private_note: 'private receipt marker' } })).lastInsertRowid));
      for (const route of [`/history?project=${project.id}&viewer=2`,
        `/history?project=${project.id}&viewer=2&agent=1`, `/history?project=${project.id}&viewer=2&agent=0`]) {
        const history = await api('GET', route);
        assert.ok(history.events.every(event => event.thread !== thread.id));
        assert.ok(!JSON.stringify(history).includes('private event title'));
      }
      await denied('GET', `/history?project=${project.id}&viewer=2&thread=${thread.id}`);
      for (const event of events(thread.id)) {
        await denied('GET', `/history/${event.id}?project=${project.id}&viewer=2`);
        await api('GET', `/history/${event.id}?project=${project.id}&viewer=1`);
      }
      await denied('GET', `/receipts/${receipt}?agent=2`);
      await denied('GET', `/receipts/${receipt}?agent=2&offset=0&max_bytes=512`);
      assert.equal((await api('GET', `/receipts/${receipt}?agent=1`)).details.response.private_note, 'private receipt marker');
      const peer = await api('GET', '/agents/1?agent=2');
      assert.ok(!peer.threads.some(item => item.id === thread.id));
      assert.equal(peer.activity_command, null);
      assert.equal(peer.conversation_history, null);
      assert.ok((await api('GET', '/agents/1?agent=1')).threads.some(item => item.id === thread.id));
      assert.ok((await api('GET', '/agents/1?agent=0')).threads.some(item => item.id === thread.id));
    });

    await t.test('activity reads check identity even when the journal is empty', async () => {
      await denied('GET', '/agents/1/log?agent=2');
      await denied('GET', '/agents/1/log/1?agent=2');
      assert.deepEqual((await api('GET', '/agents/1/log?agent=1')).items, []);
      assert.deepEqual((await api('GET', '/agents/1/log?agent=0')).items, []);
    });

    await t.test('live removals persist through state/group changes and restart; owner restores only matching agents', async () => {
      const live = await create({ members: [], watch: ['closed', 'group:team'] });
      assert.deepEqual((await metadata(live.id, 0)).members, [0, 1, 2, 3, 4]);
      await members(live.id, [1], 0, true);
      await members(live.id, [1], 0, true);
      assert.equal(events(live.id).filter(event => event.kind === 'thread.left' && event.agent === 1).length, 1);
      state(1, 'paused'); state(1, 'closed');
      db(connection => { connection.prepare('UPDATE agents SET grp=? WHERE id=1').run('elsewhere'); connection.prepare('UPDATE agents SET grp=? WHERE id=1').run('team'); });
      assert.ok(!(await metadata(live.id, 0)).members.includes(1));
      await members(live.id, [2], 2, true);
      state(2, 'paused'); state(2, 'closed');
      assert.ok(!(await metadata(live.id, 0)).members.includes(2));
      state(1, 'paused');
      const before = events(live.id);
      await denied('POST', `/threads/${live.id}/members`, { agent: 0, members: ['1', '2'] });
      assert.deepEqual(events(live.id), before, 'a mixed invalid restore must not partially add a matching member');
      assert.ok(!(await metadata(live.id, 0)).members.includes(2));
      state(1, 'closed');
      await f.stop(); await f.start();
      assert.ok(!(await metadata(live.id, 0)).members.includes(1));
      assert.ok(!(await metadata(live.id, 0)).members.includes(2));
      state(1, 'paused'); state(1, 'closed');
      assert.ok(!(await metadata(live.id, 0)).members.includes(1));
      await members(live.id, [1, 2]);
      await members(live.id, [1, 2]);
      assert.deepEqual((await metadata(live.id, 0)).members, [0, 1, 2, 3, 4]);
      assert.equal(events(live.id).filter(event => event.kind === 'thread.joined' && event.agent === 1).length, 2);
      state(1, 'paused'); state(1, 'closed');
      assert.ok((await metadata(live.id, 0)).members.includes(1));
      db(connection => connection.prepare("INSERT INTO agents(id,project,name,grp,task,harness,model,effort,state,launched_by,launched_at) VALUES(5,1,'new fixture','team','closed fixture','codex','gpt-6-sol','medium','closed',0,0)").run());
      assert.ok((await metadata(live.id, 0)).members.includes(5), 'ordinary new matching agents still join live threads');
    });

    await t.test('failed removal rolls back exclusion, intervals and history together', async () => {
      const live = await create({ members: [], watch: ['closed'] });
      const before = events(live.id);
      db(connection => connection.exec(`CREATE TRIGGER injected_remove_failure BEFORE DELETE ON members WHEN OLD.thread_id=${live.id} AND OLD.agent_id=1 BEGIN SELECT RAISE(ABORT,'atomic removal fixture'); END;`));
      try {
        await api('POST', `/threads/${live.id}/members/remove`, { agent: 0, members: ['1'] }, 500);
        assert.deepEqual(events(live.id), before);
        assert.ok((await metadata(live.id, 0)).members.includes(1));
      } finally { db(connection => connection.exec('DROP TRIGGER injected_remove_failure')); }
      state(1, 'paused'); state(1, 'closed');
      assert.ok((await metadata(live.id, 0)).members.includes(1), 'failed exclusion must not survive rollback');
    });

    await t.test('restart refreshes persisted live triggers and keeps threads without a policy public', async () => {
      const old = await create();
      const live = await create({ members: [], watch: ['closed'] });
      await members(live.id, [1], 0, true);
      await f.stop();
      db(connection => {
        connection.prepare('DELETE FROM thread_access WHERE thread_id=?').run(old.id);
        // Simulate the previous audience trigger, which did not know exclusions.
        connection.exec(`DROP TRIGGER agent_audience;
          CREATE TRIGGER agent_audience AFTER UPDATE OF state ON agents BEGIN
            INSERT OR IGNORE INTO members(thread_id,agent_id,last_notified)
              SELECT t.id,NEW.id,0 FROM threads t JOIN thread_filters f ON f.thread_id=t.id
              WHERE t.project=NEW.project AND EXISTS(SELECT 1 FROM json_each(f.states) WHERE value=NEW.state);
          END;`);
      });
      await f.start();
      assert.equal((await metadata(old.id, 2)).private, false);
      assert.equal((await metadata(old.id, 2)).joinable, true);
      await members(old.id, [2], 2);
      await send(old.id, 'joined public thread', 2);
      state(1, 'paused'); state(1, 'closed');
      assert.ok(!(await metadata(live.id, 0)).members.includes(1), 'saved legacy trigger must not bypass exclusions after restart');
    });

    await t.test('open fixed threads retain ordinary self-joining and selector invitations', async () => {
      const thread = await create();
      const before = events(thread.id);
      const rejection = await api('POST', '/messages', {agent:2,thread:thread.id,text:'before joining'}, 403);
      assert.match(rejection.error, new RegExp('acom thread add ' + thread.id + ' 2'));
      assert.deepEqual(events(thread.id), before);
      await members(thread.id,[2],2);
      await send(thread.id, 'open thread after joining', 2);
      assert.ok((await metadata(thread.id, 0)).members.includes(2));
      await api('POST', `/threads/${thread.id}/members`, { agent: 1, members: ['group:team'] });
      assert.ok((await metadata(thread.id, 0)).members.includes(3));
      const byAgent = await api('POST', '/threads', { agent: 2, title: 'agent private creator', private: true, members: ['1'] });
      assert.deepEqual((await metadata(byAgent.id, 2)).members, [1, 2]);
    });

    await t.test('thread owners moderate access and posting while the user controls publication', async () => {
      const th = await api('POST','/threads',{agent:2,title:'moderation',members:['1'],include_user:true});
      const go = (action, body, status=200) => api('POST',`/threads/${th.id}/${action}`, body, status);
      const before = await list(0);
      assert.equal((await metadata(th.id,0)).closed,false);
      await go('close',{agent:1},403);
      assert.equal(cli(['thread','close',String(th.id)],2).status,0);
      assert.equal((await metadata(th.id,0)).closed,true);
      const updated=await api('GET',`/threads?project=${project.id}&viewer=0&since=${before.revision}`);
      assert.equal(updated.items.find(t=>t.id===th.id).closed,true);
      const closedEvents = events(th.id);
      await go('close',{agent:2});
      for (const agent of [0,1,2]) await api('POST','/messages',{agent,thread:th.id,text:'closed'},409);
      assert.deepEqual(events(th.id),closedEvents,'closing twice and failed sends leave history untouched');
      await go('members/remove',{agent:2,members:['user','1']},403);
      assert.deepEqual((await metadata(th.id,0)).members,[0,1,2]);
      await go('access',{agent:1,access:'public-no-join'},403);
      await go('access',{agent:0,access:'typo'},400);
      await go('access',{agent:2,access:'public-no-join'});
      assert.equal((await metadata(th.id,3)).joinable,false);
      assert.equal(cli(['thread','access',String(th.id),'private'],2).status,0);
      await denied('GET',`/threads/${th.id}/metadata?agent=3`);
      await go('access',{agent:0,access:'public-no-join',if_access:'public-open'},409);
      await go('access',{agent:0,access:'public-open',if_access:'typo'},400);
      assert.equal((await metadata(th.id,0)).private,true);
      await go('access',{agent:2,access:'public-open'},403);
      await go('access',{agent:2,access:'public-no-join'},403);
      await f.stop(); await f.start();
      assert.equal((await metadata(th.id,2)).closed,true);
      assert.equal(cli(['thread','reopen',String(th.id)],2).status,0);
      assert.equal((await metadata(th.id,1)).private,true);
      await send(th.id,'after reopen',1);
      await go('access',{access:'public-open'});
      assert.equal((await metadata(th.id,3)).joinable,true);
      const live=await create({members:[],watch:['closed']});
      await api('POST',`/threads/${live.id}/access`,{access:'private'},409);
      await members(live.id,[1],1,true);
      state(1,'paused'); state(1,'closed');
      assert.ok(!(await metadata(live.id,0)).members.includes(1));
      await api('POST','/messages',{agent:1,thread:live.id,text:'opted out'},403);
    });

    await t.test('close serializes with simultaneous sends and rolls back on history failure', async () => {
      const th = await create();
      db(conn=>conn.exec("CREATE TRIGGER refuse_closure BEFORE INSERT ON events WHEN NEW.kind='thread.closed' BEGIN SELECT RAISE(ABORT,'fixture'); END"));
      try {
        await api('POST', `/threads/${th.id}/close`, {}, 500);
        assert.equal((await metadata(th.id, 0)).closed, false);
      } finally { db(conn=>conn.exec('DROP TRIGGER refuse_closure')); }
      const requests = await Promise.all([
        f.request('POST','/messages',{thread:th.id,agent:1,text:'first'}),
        f.request('POST',`/threads/${th.id}/close`,{}),
        f.request('POST','/messages',{thread:th.id,text:'last'}),
      ]);
      assert.equal(requests[1].status, 200);
      const history=events(th.id), closed=history.find(e=>e.kind==='thread.closed');
      const sent=history.filter(e=>e.kind==='message.sent');
      assert.equal(sent.length, [requests[0],requests[2]].filter(r=>r.status===200).length);
      assert.ok([requests[0],requests[2]].every(r=>[200,409].includes(r.status)));
      assert.ok(sent.every(e=>e.id<closed.id));
    });

    await t.test('coordination counts do not advertise inaccessible private messages', async () => {
      db(connection => connection.prepare("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(6,1,'count fixture','closed fixture','codex','gpt-6-sol','medium','closed',0,0)").run());
      const thread = await create({ private: true, members: ['6'] });
      await send(thread.id, 'revoked pending private message');
      await members(thread.id, [6], 0, true);
      assert.deepEqual((await api('GET', '/inbox/6')).items, []);
      // A database-only working fixture permits the notification endpoint; no
      // native process or provider launch is involved.
      state(6, 'working');
      try {
        const hook = await api('POST', '/hook/6', {});
        assert.doesNotMatch(hook.text, /\bpending \d/);
        assert.doesNotMatch(hook.text, /revoked pending private message/);
      } finally { state(6, 'closed'); }
    });

    await t.test('CLI private flags and caller context preserve server access rules', async () => {
      const created = cli(['thread', 'new', '--title', 'CLI private marker', '--members', '1', '--private']);
      assert.equal(created.status, 0, created.stderr);
      const id = Number(created.stdout.match(/thread (\d+)/)?.[1]);
      assert.ok(id > 0, created.stdout);
      const sent = cli(['send', '--thread', String(id), 'CLI secret body']);
      assert.equal(sent.status, 0, sent.stderr);
      for (const args of [['thread', 'read', String(id)], ['thread', 'details', String(id)],
        ['send', '--thread', String(id), 'cannot self-join'], ['thread', 'add', String(id), '2']]) {
        const result = cli(args, 2);
        assert.equal(result.status, 1, `${args.join(' ')}: ${result.stdout} ${result.stderr}`);
        assert.doesNotMatch(result.stdout, /CLI secret body/);
      }
      const listing = cli(['threads'], 2);
      assert.equal(listing.status, 0, listing.stderr);
      assert.doesNotMatch(listing.stdout, /CLI private marker/);
      const noJoin = cli(['thread', 'new', '--title', 'CLI public invite-only', '--members', '1', '--no-join']);
      assert.equal(noJoin.status, 0, noJoin.stderr);
      const publicId = Number(noJoin.stdout.match(/thread (\d+)/)?.[1]);
      assert.ok(publicId > 0, noJoin.stdout);
      assert.equal(cli(['thread', 'read', String(publicId)], 2).status, 0);
      assert.equal(cli(['send', '--thread', String(publicId), 'not invited'], 2).status, 1);
      for (const args of [['history', '--all-agents'], ['history', '--agent', '0']]) {
        const result = cli(args, 2);
        assert.equal(result.status, 0, result.stderr);
        assert.doesNotMatch(result.stdout, /CLI private marker/);
      }
      const removed = cli(['thread', 'remove', String(id), '1']);
      assert.equal(removed.status, 0, removed.stderr);
      assert.equal(cli(['thread', 'read', String(id)], 1).status, 1);
      const selfRemove = cli(['thread', 'remove', String(id), '0'], 2);
      assert.equal(selfRemove.status, 1);
    });

    await t.test('CLI transfers ownership without adding the target and lets the new private owner rejoin', async () => {
      const created = cli(['thread', 'new', '--title', 'CLI transferable owner', '--members', '1', '--private'], 2);
      assert.equal(created.status, 0, created.stderr);
      const id = Number(created.stdout.match(/thread (\d+)/)?.[1]);
      assert.ok(id > 0, created.stdout);
      const transfer = cli(['thread', 'transfer-owner', String(id), '3'], 2);
      assert.equal(transfer.status, 0, transfer.stderr);
      assert.equal((await metadata(id, 0)).owner, 3);
      assert.deepEqual((await metadata(id, 0)).members, [1, 2]);
      assert.equal(cli(['thread', 'details', String(id)], 3).status, 1, 'ownership does not make a private read succeed');
      assert.equal(cli(['thread', 'add', String(id), '4'], 2).status, 1, 'previous creator cannot retain owner management');
      assert.equal(cli(['thread', 'transfer-owner', String(id), '4'], 2).status, 1);
      assert.notEqual(cli(['thread', 'transfer-owner', String(id), '0'], 3).status, 0);
      const rejoin = cli(['thread', 'add', String(id), '3'], 3);
      assert.equal(rejoin.status, 0, rejoin.stderr);
      assert.deepEqual((await metadata(id, 3)).members, [1, 2, 3]);
      const humanTransfer = cli(['thread', 'transfer-owner', String(id), '4']);
      assert.equal(humanTransfer.status, 0, humanTransfer.stderr);
      assert.equal((await metadata(id, 0)).owner, 4);
      assert.deepEqual((await metadata(id, 0)).members, [1, 2, 3]);
    });
  });
});

test('mark reports an already handled outgoing message without claiming incoming work', async () => {
  await isolated(async ({ api, create, cli }) => {
    const thread = (await create()).id;
    const send = async (agent, text) => (await api('POST', '/messages', { agent, thread, text })).id;
    const question = await send(1, 'Which colour?');
    const answer = await send(0, 'Teal');
    const result = cli(['mark', String(question), 'handled'], 1);
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, new RegExp(`message #${question}.*handled.*0 changed`));
    assert.match(result.stdout, /you sent.*acom inbox/i);
    assert.equal((await api('GET', '/inbox/1')).items[0].id, answer);
    const selection = { agent: 1, ids: [question, answer, answer], mark: 'handled' };
    assert.deepEqual(await api('POST', '/marks', selection), { count: 2, changed: 1, own: 1, mark: 'handled' });
    assert.deepEqual(await api('POST', '/marks', selection), { count: 2, changed: 0, own: 1, mark: 'handled' });
    assert.equal((await api('GET', '/inbox/1')).items.length, 0);
  });
});

test('a failed mark batch leaves earlier message marks intact', async () => {
  await isolated(async ({ api, create, db, request }) => {
    const thread = (await create()).id;
    const send = async text => (await api('POST', '/messages', { agent: 0, thread, text })).id;
    const ids = [await send('one'), await send('two')];
    db(c => c.exec(`CREATE TRIGGER reject_last_mark BEFORE INSERT ON marks WHEN NEW.message_id=${ids[1]}
      BEGIN SELECT RAISE(ABORT, 'failed write'); END`));
    const result = await request('POST', '/marks', { agent: 1, ids, mark: 'handled' });
    assert.match(result.value.error, /failed write/);
    assert.deepEqual((await api('GET', '/inbox/1')).items.map(m => m.id), ids);
  });
});

test('message receipts distinguish summary delivery, complete fetch and independent marks', async () => {
  await isolated(async ({ api, denied, db, create, cli }) => {
    const thread = (await create({ members: ['1', '2'] })).id;
    const post = async text => (await api('POST', '/messages', { agent: 0, thread, text })).id;
    const detail = async id => (await api('GET', `/messages/${id}/receipts?after=0`)).items;
    const recorded = async (id, agent, field) => {
      // The delivery response reaches the client before the server can commit its receipt.
      const deadline = Date.now() + 5000;
      for (;;) {
        const row = (await detail(id)).find(row => row.id === agent);
        if (row?.[field] > 0) return row;
        assert.ok(Date.now() < deadline, `missing ${field} for message ${id}, agent ${agent}`);
        await new Promise(resolve => setTimeout(resolve, 20));
      }
    };
    const bulk = ids => api('GET', `/threads/${thread}/message-receipts?ids=${ids.join(',')}`);
    const first = await post('one');
    const large = await post('second '.repeat(700));
    assert.deepEqual((await detail(first)).map(a => [a.id, a.mark, a.notified_at, a.fetched_at]),
      [[1, 'new', null, null], [2, 'new', null, null]]);
    db(c=>c.prepare("UPDATE agents SET name=? WHERE id=2").run("Ω".repeat(2000)));
    const compact = (await api('GET',`/messages/${first}/receipts?limit=1&max_bytes=512`)).items[0];
    assert.equal(compact.id,2);
    assert.ok(compact.name.endsWith('…'));
    assert.equal(compact.fetched_at,null);
    assert.equal(compact.mark,'new');
    const initial = await bulk([first, large]);
    assert.deepEqual(initial.items[0].receipts, { total: 2, notified: 0, fetched: 0, both: 0 });
    await api('GET', `/messages/${first}?agent=0`);
    await api('GET', `/messages/search?viewer=1&text=one`);
    await api('GET', `/threads/${thread}/messages/context?agent=1&message=${first}`);
    assert.equal((await detail(first))[0].fetched_at, null);
    assert.equal(cli(['read', String(first)], 1).status, 0);
    await api('POST', '/marks', { agent: 1, ids: [first], mark: 'handled' });
    const fetched = await recorded(first, 1, 'fetched_at');
    assert.equal(fetched.mark, 'handled');
    assert.equal(fetched.notified_at, null);
    await api('POST', `/threads/${thread}/members`, { agent: 0, members: ['3'] });
    await api('GET', `/messages/${first}?agent=3`);
    assert.equal((await detail(first)).length, 2);
    db(c => c.exec("UPDATE agents SET state='working' WHERE id=2"));
    const wait = await api('POST', '/wait/2', { timeout: 1 });
    assert.ok(wait.delivery_id > 0);
    assert.equal((await detail(first))[1].notified_at, null);
    await api('POST', '/wait/2/ack', { delivery_id: wait.delivery_id });
    await api('POST', '/wait/2/ack', { delivery_id: wait.delivery_id });
    assert.deepEqual((await bulk([first])).items[0].receipts, { total: 2, notified: 1, fetched: 1, both: 0 });
    const route = `/messages/${large}?agent=2&max_bytes=512`;
    const stub = await api('GET', route);
    await api('GET', `${route}&offset=${stub.total_bytes - 1}&version=${stub.version}`);
    assert.equal((await detail(large))[1].fetched_at, null);
    let offset = 0;
    while (offset < stub.total_bytes) {
      const chunk = await api('GET', `${route}&offset=${offset}&version=${stub.version}`);
      offset = chunk.next_offset;
    }
    await recorded(large, 2, 'fetched_at');
    const same = await bulk([first, large]);
    assert.equal((await api('GET', `/threads/${thread}/message-receipts?ids=${first},${large}&since=${same.revision}`)).unchanged, true);
    assert.equal((await api('GET', `/messages/${first}/receipts?limit=1`)).has_more, true);
    // Saving a mark, previews, and incomplete nested records must not produce fetch evidence.
    const preview = await api('GET', '/inbox/1?limit=1&max_bytes=512');
    assert.equal(preview.items[0].truncated, true);
    assert.equal((await detail(large))[0].fetched_at, null);
    db(c=>c.prepare('UPDATE threads SET title=? WHERE id=?').run('large metadata '.repeat(60),thread));
    const small = await post('nested thread record');
    const nestedRoute = `/threads/${thread}?agent=1&after=${large}&limit=1&max_bytes=650`;
    const nested = await api('GET', nestedRoute);
    assert.equal(nested.truncated,true);
    assert.equal((await detail(small))[0].fetched_at,null);
    let next = 0;
    while (next < nested.total_bytes) {
      const piece = await api('GET', `${nestedRoute}&offset=${next}&version=${nested.version}`);
      next = piece.next_offset;
    }
    await recorded(small, 1, 'fetched_at');
    assert.equal((await detail(large))[0].fetched_at, null);
    const hook = await api('POST','/hook/2',{});
    assert.match(hook.text,/1 new message/);
    await recorded(small, 2, 'notified_at');
    assert.equal((await detail(small))[1].fetched_at,null);
    const own = (await api('POST','/messages',{agent:1,thread,text:'recipient-only counts'})).id;
    assert.deepEqual((await detail(own)).map(a=>a.id),[2,3]);
    await denied('GET', `/messages/${first}/receipts?agent=1`);
    await denied('GET', `/threads/${thread}/message-receipts?ids=${first}&agent=1`);
    await api('POST', `/threads/${thread}/members/remove`, { agent: 0, members: ['2'] });
    assert.equal((await detail(first))[1].id, 2);
    assert.equal((await detail(first))[0].fetched_at, fetched.fetched_at);
  });
});

test('lock run protects a foreground command and cannot steal another lease', async () => {
  await isolated(async ({cli, db, project, api, root}) => {
    db(c=>c.exec("UPDATE agents SET state='working'"));
    const output=path.join(root,'proof');
    const run=(cmd,...flags)=>cli(['lock','run','job',...flags,'--','/bin/sh','-c',cmd,'sh',output],1);
    await api('POST','/locks',{project:project.id,name:'job',about:'fixture'});
    assert.equal(cli(['lock','acquire','job'],1).status,0);
    assert.notEqual(run('touch "$1"').status,0);
    assert.equal(cli(['lock','release','job'],1).status,0);
    assert.equal(cli(['lock','acquire','job'],2).status,0);
    assert.notEqual(run('echo wrong > "$1"','--wait','1s').status,0);
    assert.equal(fs.existsSync(output),false);
    assert.equal(cli(['lock','release','job'],2).status,0);
    const result=run('echo ok > "$1"; echo output; exit 17');
    assert.equal(result.status,17,result.stderr);
    assert.equal(result.stdout,'output\n');
    assert.equal(fs.readFileSync(output,'utf8'),'ok\n');
    assert.equal(cli(['lock','acquire','job'],2).status,0);
    assert.equal(cli(['lock','release','job'],2).status,0);
    assert.notEqual(cli(['lock','run','job','--','/nonexistent-command'],1).status,0);
    assert.equal(cli(['lock','acquire','job'],2).status,0);
  });
});

test('command cancellation and failed renewal stop foreground tools before release',async()=>{
  await isolated(async({api,project,root,db,runCli,cli})=>{
    db(c=>c.exec("UPDATE agents SET state='working'"));
    const name='job';
    await api('POST','/locks',{project:project.id,name,about:'fixture'});
    for(const reason of ['cancel','disabled']){
      const proof=path.join(root,reason);
      const supervisor=runCli(['lock','run',name,'--ttl','5s','--','/bin/sh','-c',
        '/bin/sleep 15 & echo $! > "$1"; wait','sh',proof],1);
      const result=new Promise(resolve=>supervisor.once('exit',resolve));
      try{
        for(let i=0;i<200&&!fs.statSync(proof,{throwIfNoEntry:false})?.size;i++)await new Promise(resolve=>setTimeout(resolve,10));
        const pid=Number(fs.readFileSync(proof,'utf8'));
        assert.ok(pid>0 && fs.existsSync('/proc/'+pid));
        if(reason==='cancel')supervisor.kill('SIGTERM');
        else await api('POST','/locks/disable',{project:project.id,name});
        const status=await result;
        assert.ok(status>0,'the command must report interruption');
        assert.equal(fs.existsSync('/proc/'+pid),false,'no surviving child');
        if(reason==='disabled')await api('POST','/locks/enable',{project:project.id,name});
        assert.equal(cli(['lock','acquire',name],2).status,0);
        assert.equal(cli(['lock','release',name],2).status,0);
      }finally{
        if(supervisor.exitCode===null&&supervisor.signalCode===null)supervisor.kill('SIGTERM');
        await result;
      }
    }
  });
});

test('supervised leases reject stale renewal, release and manual takeover',async()=>{
  await isolated(async({api,denied,db,project,cli})=>{
    db(c=>c.exec("UPDATE agents SET state='working'"));
    for(const global of [false,true]){
      const name='guarded';
      const base={agent:1,name,global};
      await api('POST','/locks',{project:project.id,name,about:'test',...(global?{global,projects:'all'}:{})});
      const acquire=extra=>api('POST','/locks/acquire',{...base,...extra});
      const first=await acquire({run:true});
      assert.ok(first.run_id);
      await denied('POST','/locks/acquire',base);
      await denied('POST','/locks/release',base);
      await denied('POST','/locks/free',{project:project.id,global,name});
      await api('POST','/locks/release',{...base,run_id:first.run_id});
      const current=await acquire({run:true});
      await denied('POST','/locks/acquire',{...base,renew:first.run_id});
      await denied('POST','/locks/release',{...base,run_id:first.run_id});
      assert.equal((await acquire({renew:current.run_id})).run_id,current.run_id);
      await api('POST','/locks/release',{...base,run_id:current.run_id});
      if(global){
        const result=cli(['lock','run',name,'--global','--ttl','5s','--','/bin/sleep','6'],1);
        assert.equal(result.status,0,result.stderr);
      }
    }
  });
});

test('optional message tags are searchable only in visible threads', async () => {
  await isolated(async ({cli, api, denied, create}) => {
    const {id:thread} = await create({private:true});
    const run = (args,agent=1) => {
      const p = cli(['--json',...args],agent);
      assert.equal(p.status,0,p.stderr);
      return JSON.parse(p.stdout);
    };
    const {id} = run(['send','--thread',String(thread),'--tag','release.2','--tag','QA','note']);
    assert.deepEqual(run(['messages','--tag','QA']).items[0].tags,['QA','release.2']);
    assert.equal(run(['messages','--tag','QA','--search','note']).items[0].id,id);
    assert.equal(run(['messages','--tag','qa']).total,0);
    assert.equal(run(['messages','--tag','QA'],2).total,0);
    assert.equal(run(['tags'],2).total,0);
    assert.equal(run(['tags']).total,2);
    for(const tags of [[],[''],['one','one'],['two words'],[null],['a'.repeat(49)],Array.from({length:9},(_,i)=>String(i))])
      await denied('POST','/messages',{thread,text:'invalid',tags});
    assert.equal((await api('GET','/messages/search?text=invalid')).total,0);
  });
});

test('send --reopen requires a named member and current authorization before saving', async () => {
  await isolated(async ({cli, create, denied, db}) => {
    const {id:thread} = await create({members:['1','2']});
    const send = {thread, text:'follow up', reopen:2};
    for (const body of [{...send,reopen:3},{...send,agent:1},{...send,reopen:0}])
      await denied('POST','/messages',body);
    assert.equal(db(c=>c.prepare('SELECT count(*) n FROM messages').get().n),0);
    db(c=>c.exec("UPDATE agents SET state='working' WHERE id=2"));
    const result=cli(['send','--thread',String(thread),'--reopen','2','extra work']);
    assert.equal(result.status,0,result.stderr);
    assert.equal(db(c=>c.prepare('SELECT count(*) n FROM reopen_requests WHERE agent=2').get().n),1);
    db(c=>c.exec("UPDATE agents SET state='paused' WHERE id=2"));
    await denied('POST','/messages',send);
    assert.equal(db(c=>c.prepare('SELECT count(*) n FROM reopen_requests').get().n),0);
  });
});

test('quiet peer messages preserve waits and inbox, user messages and matching tags still deliver', async () => {
  await isolated(async ({cli, api, denied, db, create}) => {
    const {id:thread}=await create({members:['1','2']});
    const run=(args,agent)=>{
      const p=cli(['--json',...args],agent);
      assert.equal(p.status,0,p.stderr);return JSON.parse(p.stdout);
    };
    db(c=>c.exec("UPDATE agents SET state='working' WHERE id IN(1,2)"));
    const v=run(['wake-rule','--group','team']).version;
    run(['wake-rule','--group','team','--if-version',v,'--set','{"tags":["action"]}']);
    assert.equal(run(['preferences'],1).effective_wake.source,'Group team');
    await denied('POST','/wake-rule',{version:v,group:'team',rule:{}});
    const wait=()=>run(['wait','--idle','--timeout','10m'],1);
    const active=()=>db(c=>c.prepare("SELECT count(*) n FROM subscriptions WHERE agent=1 AND mode='once' AND state='active'").get().n);
    wait();
    for(let n=0;n<100;n++){
      const result=await api('POST','/messages',{agent:2,thread,text:'progress '+n});
      assert.match(result.not_woken.find(x=>x.agent===1).reason,/quiet/);
    }
    assert.equal(active(),1);
    assert.equal((await api('GET','/messages/1/receipts')).items[0].quiet_source,'Group team');
    assert.equal(db(c=>c.prepare('SELECT count(*) n FROM message_receipts').get().n),0);
    await api('POST','/messages',{agent:2,thread,text:'decision',tags:['action']});
    assert.equal(active(),0);
    assert.equal(run(['inbox'],1).total,101);
    assert.equal(db(c=>c.prepare("SELECT count(*) n FROM marks WHERE agent_id=1 AND mark='handled'").get().n),0);
    db(c=>c.exec("UPDATE members SET last_notified=101 WHERE agent_id=1"));
    wait();
    await api('POST','/messages',{thread,text:'from owner'});
    assert.equal(active(),0);
  });
});

test('separate initial and ongoing preference grants, atomic edits, owner precedence and stale versions', async ()=>{
  await isolated(async ({api,db,denied,cli})=>{
    db(c=>c.exec("UPDATE agents SET state='working' WHERE id=1; UPDATE agents SET launched_by=1 WHERE id=2;"));
    const path='/agents/2/preferences';
    const grant=async(actions)=>{
      const {version}=await api('GET','/agents/1/permissions');
      return api('PUT','/agents/1/permissions',{version,grants:actions.map(action=>({action,scope:'launched',states:[action.startsWith('initial')?'idle':'closed']}))});
    };
    await grant(['initial-guidance','initial-wake']);
    await denied('GET',path+'?viewer=1');
    await grant(['edit-guidance']);
    const {version}=await api('GET',path+'?viewer=1');
    const guidance={occasions:['launch','compact'],text:'Use the handoff.'};
    await denied('POST',path,{agent:1,version,preferences:{guidance,wake:{tags:['urgent']}}});
    assert.equal((await api('GET',path)).guidance,undefined);
    const res=cli(['--json','preferences','2','--set',JSON.stringify({guidance}),'--if-version',version],1);
    assert.equal(res.status,0,res.stderr);
    assert.equal(JSON.parse(res.stdout).guidance.author,1);
    await denied('POST',path,{agent:1,version,preferences:{guidance:null}});
    const owner=await api('GET',path);
    await api('POST',path,{version:owner.version,preferences:{guidance:{...guidance,text:'Owner instruction'}}});
    await denied('GET',path+'?viewer=1');
    await denied('GET','/agents/3/preferences?viewer=1');
    const preview=await api('GET','/prompt-preview?id=2&occasion=compact');
    assert.match(preview.additions.at(-1).text,/Owner instruction/);
  });
});

test('editing prompt guidance alone preserves a pending idle wait', async()=>{
  await isolated(async({db,api,cli,project})=>{
    db(c=>c.exec("UPDATE agents SET state='working' WHERE id=1"));
    const wait=cli(['wait','--idle','--timeout','10m'],1);
    assert.equal(wait.status,0,wait.stderr);
    const config=(await api('GET','/configs/default')).settings;
    const save=()=>api('PUT','/projects/'+project.id+'/config',{custom:config});
    const notices=()=>db(c=>c.prepare('SELECT text FROM notices WHERE agent_id=1 AND shown=0').all());
    config.prompts.compact='Remember to check the final output.';
    await save();
    assert.deepEqual(notices(),[]);
    assert.equal((await api('GET','/agents/1')).subscriptions.active,1);
    config.limits.active.hard=12;
    await save();
    assert.match(notices()[0].text,/changed the limits or rules/);
  });
});

test('one-shot tag filtering keeps peer updates pending and user messages eligible',async()=>{
  await isolated(async({api,cli,db,create,denied})=>{
    const {id:thread}=await create({members:['1','2']});
    db(c=>c.exec("UPDATE agents SET state='working' WHERE id=1"));
    const wait=cli(['wait','--idle','--message-tag','decision','--timeout','3m'],1);
    assert.equal(wait.status,0,wait.stderr);
    const status=()=>db(c=>c.prepare("SELECT state FROM subscriptions WHERE agent=1").get().state);
    await api('POST','/messages',{agent:2,thread,text:'note'});
    assert.equal(status(),'active');
    await api('POST','/messages',{thread,text:'direct'});
    assert.equal(status(),'resolved');
    await denied('POST','/subscriptions',{agent:1,message_tag:'test'});
  });
});

test('permission previews bind recipients, scopes and notification mode, live sources follow groups',async()=>{
  await isolated(async({api,denied,db,cli,root})=>{
    const grants=[{action:'reopen',scope:'project',states:['closed']}];
    const rule={recipients:{type:'group',name:'team'},exclude:[2],grants};
    const preview=change=>api('POST','/permission-rules/preview',{change});
    const apply=async change=>api('POST','/permission-rules',{change,version:(await preview(change)).version});
    const permission=id=>api('GET','/agents/'+id+'/permissions');
    const change={operation:'add',rule};
    const p=await preview(change);
    assert.deepEqual(p.items.map(x=>x.id),[1,3,4]);
    await denied('POST','/permission-rules',{change,notify:true,version:p.version});
    db(c=>c.exec("UPDATE agents SET grp='other' WHERE id=3"));
    await denied('POST','/permission-rules',{change,version:p.version});
    assert.deepEqual((await permission(1)).grants,[]);
    const file=path.join(root,'grants.json');fs.writeFileSync(file,JSON.stringify(change));
    const run=(...args)=>{
      const p=cli(['--json','permission-rules',...args]);
      assert.equal(p.status,0,p.stderr);return JSON.parse(p.stdout);
    };
    const {version}=run('--file',file);
    assert.equal(run('--file',file,'--apply',version).changed,2);
    assert.deepEqual((await permission(1)).grants,grants);
    const live=await apply({operation:'live',rule});
    assert.equal(run().items[0].id,live.source);
    assert.equal(db(c=>c.prepare("SELECT json_extract(details,'$.source') source FROM events WHERE kind='agent.permission-rule' ORDER BY id DESC LIMIT 1").get().source),live.source);
    db(c=>c.exec("UPDATE agents SET grp='team',state='working' WHERE id=3"));
    assert.equal((await permission(3)).sources[0].id,live.source);
    assert.deepEqual((await permission(3)).grants,[]);
    assert.equal((await permission(2)).sources,undefined);
    db(c=>c.exec("UPDATE agents SET grp='other' WHERE id=3"));
    assert.equal((await permission(3)).sources,undefined);
    assert.equal((await permission(1)).sources.length,1);
    await apply({operation:'remove',id:live.source});
    assert.equal((await permission(1)).sources,undefined);
    assert.deepEqual((await permission(1)).grants,grants);
    assert.equal(db(c=>c.prepare("SELECT count(*) n FROM notices WHERE delivery<>'next'").get().n),0);
    const global=await apply({operation:'live',rule:{recipients:{type:'all'},grants}});
    db(c=>c.exec("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(5,1,'New','test','codex','gpt-6-sol','low','closed',0,0)"));
    assert.equal((await permission(5)).sources[0].id,global.source);
    assert.deepEqual((await permission(5)).grants,[]);
    await denied('POST','/permission-rules/preview',{change:{operation:'live',rule:{recipients:{type:'selected',ids:[1]},grants}}});
    assert.equal((await apply({operation:'revoke',rule})).changed,2);
    assert.equal((await permission(1)).effective.length,1);
  });
});

test('bulk permission preview benchmark', {skip: process.env.ACOM_PERMISSION_BENCH !== '1'}, async()=>{
  await isolated(async({api,denied,db,start,stop})=>{
    const sizes=[100,1000,3000];
    const grant={action:'reopen',scope:'project',states:['closed']};
    const change={operation:'add',rule:{recipients:{type:'group',name:'bench'},grants:[grant]}};
    const measure=async(label,work)=>{
      const start=process.hrtime.bigint();
      const value=await work();
      console.log(JSON.stringify({benchmark:'bulk-permission',label,ms:Number(process.hrtime.bigint()-start)/1e6}));
      return value;
    };
    let previous=4;
    for(const size of sizes){
      db(c=>{
        c.exec('BEGIN');
        try{
          const insert=c.prepare("INSERT INTO agents(id,project,name,grp,task,harness,model,effort,state,launched_by,launched_at) VALUES(?,1,?,'bench','synthetic fixture','codex','gpt-6-sol','medium','closed',0,0)");
          for(let id=previous+1;id<=size;id++)insert.run(id,`fixture ${id}`);
          c.exec('COMMIT');
        }catch(error){c.exec('ROLLBACK');throw error;}
      });
      previous=size;
      const preview=()=>api('POST','/permission-rules/preview',{change,limit:20});
      const first=await measure(`${size} first preview`,preview);
      assert.equal(first.recipients,size-4);
      for(let i=0;i<3;i++){
        const repeat=await measure(`${size} repeat ${i+1}`,preview);
        assert.equal(repeat.version,first.version);
      }
      if(size===1000){
        db(c=>c.exec("UPDATE agents SET grp='other' WHERE id=500"));
        const changed=await measure(`${size} group churn`,preview);
        assert.notEqual(changed.version,first.version);
        await denied('POST','/permission-rules',{change,version:first.version});
        db(c=>c.exec("UPDATE agents SET grp='bench' WHERE id=500"));
        await stop();
        await measure(`${size} restart`,start);
        const restarted=await measure(`${size} post restart preview`,preview);
        assert.equal(restarted.version,first.version);
      }
    }
    const selected={operation:'add',rule:{recipients:{type:'selected',ids:Array.from({length:100},(_,index)=>2901+index)},grants:[grant]}};
    for(let i=0;i<3;i++){
      const result=await measure(`3000 selected 100 repeat ${i+1}`,()=>api('POST','/permission-rules/preview',{change:selected}));
      assert.equal(result.recipients,100);
    }
    const before=await api('POST','/permission-rules/preview',{change});
    const applied=await measure('3000 apply',()=>api('POST','/permission-rules',{change,version:before.version}));
    assert.equal(applied.changed,2996);
  });
});

test('bulk permission preview is read only, excludes replacement descendants and rejects stale grants',async()=>{
  await isolated(async({api,denied,db})=>{
    db(c=>c.exec("INSERT INTO agents(id,project,name,grp,task,harness,model,effort,state,launched_by,launched_at) VALUES(5,1,'descendant','team','synthetic','codex','gpt-6-sol','medium','closed',0,0); INSERT INTO control_lineage(agent,ancestor) VALUES(5,2)"));
    const grant={action:'reopen',scope:'project',states:['closed']};
    const change={operation:'add',rule:{recipients:{type:'all'},exclude:[2],grants:[grant]}};
    const counts=()=>db(c=>Object.fromEntries(['events','notices','control_grants','permission_rules'].map(table=>[table,c.prepare(`SELECT count(*) n FROM ${table}`).get().n])));
    const before=counts();
    const first=await api('POST','/permission-rules/preview',{change,limit:1});
    assert.deepEqual(first.items.map(row=>row.id),[1]);
    assert.equal(first.next_after,1);
    const page=await api('POST','/permission-rules/preview',{change,after:1,limit:20});
    assert.deepEqual(page.items.map(row=>row.id),[3,4]);
    assert.equal(page.version,first.version);
    assert.equal(page.recipients,3);
    assert.deepEqual(counts(),before);
    const other={action:'close',scope:'project',states:['working']};
    db(c=>c.prepare('INSERT INTO control_grants(agent,grants) VALUES(3,?)').run(JSON.stringify([other])));
    const changed=counts();
    await denied('POST','/permission-rules',{change,version:first.version});
    assert.deepEqual(counts(),changed);
    assert.deepEqual((await api('GET','/agents/3/permissions')).grants,[other]);
    const fresh=await api('POST','/permission-rules/preview',{change});
    assert.notEqual(fresh.version,first.version);
    const selected=await api('POST','/permission-rules/preview',{change:{operation:'add',rule:{recipients:{type:'selected',ids:[3]},grants:[grant]}}});
    assert.deepEqual(selected.items.map(row=>row.id),[3]);
    assert.deepEqual(selected.items[0].direct,[other]);
    assert.deepEqual(selected.items[0].after,[other,grant]);
    assert.deepEqual(counts(),changed);
  });
});

test('cost reporting filters by turn identity and dated notes never change measured usage',async()=>{
  await isolated(async({db,api,denied,cli})=>{
    db(c=>c.exec("INSERT INTO turn_costs(agent,turn,launcher,started,ended,grp,provider,model,effort,cause,quality,total_tokens) VALUES(1,1,0,1,2,'Group A','codex','test','medium','launch','final',500000),(1,2,0,10,20,'Group B','codex','test','high','wake','unknown',NULL)"));
    const run=(args,id)=>{const p=cli(['--json',...args],id);assert.equal(p.status,0,p.stderr);return JSON.parse(p.stdout);};
    const notes=['model-note','--provider','codex','--model','test','--weight','2','--note','Trial'];
    assert.notEqual(cli(notes,1).status,0);
    run(notes);
    assert.equal(run(['model-notes'],1).items[0].note,'Trial');
    const totals=run(['cost','--by','agent'],1).items[0];
    assert.equal(totals.weighted_millions,1);
    assert.equal(totals.measured,1);
    assert.equal(totals.turns,2);
    assert.equal(run(['cost','--group','Group A','--by','turn','--model','test','--agent','1'],1).items[0].weight_revision,1);
    assert.equal((await api('GET','/cost?from=5')).items[0].total_tokens,null);
    await denied('GET','/cost?by=bad');
    await denied('GET','/cost?from=8&to=1');
    await denied('POST','/model-notes',{entry:{model:'test',provider:'codex',weight:-1,effective:0,note:''}});
    const a=run(['cost','--by','turn','--limit','1'],1);
    assert.equal(a.has_more,true);
    assert.equal(run(['cost','--by','turn','--before',String(a.next_before),'--revision',a.revision,'--through',String(a.through)],1).items[0].turn,1);
  });
});

test('queued launches survive restart, respect identity and start at most once after a fresh reset',async()=>{
  await isolated(async({db,api,denied,cli,project,stop,start})=>{
    const run=(args,id)=>{const p=cli(['--json',...args],id);assert.equal(p.status,0,p.stderr);return JSON.parse(p.stdout);};
    const future=Math.floor(Date.now()/1000)+3600;
    const opts={project:project.id,task:'fixture only',not_before:future};
    await denied('POST','/agents',{...opts,force:true});
    await denied('POST','/agents',{...opts,task:' '});
    await denied('POST','/agents',{...opts,not_before:1});
    await denied('POST','/agents',{...opts,at_reset:'five_hour'});
    db(c=>c.exec("UPDATE agents SET state='working' WHERE id<3"));
    const first=run(['launch','--task','example','--not-before',String(future)],1);
    assert.equal(first.state,'queued');
    assert.equal(run(['launches'],2).total,0);
    assert.notEqual(cli(['cancel-launch','1'],2).status,0);
    assert.equal(run(['cancel-launch',String(first.schedule)],1).state,'canceled');
    const second=await api('POST','/agents',opts);
    assert.equal(second.state,'queued');
    await stop();await start();
    assert.equal(run(['launches']).items[0].state,'queued');
    assert.equal(run(['cancel-launch',String(second.schedule)]).state,'canceled');
    db(c=>c.exec("INSERT OR REPLACE INTO global.usage VALUES('claude','five_hour',100,unixepoch()-10,unixepoch()-100)"));
    const third=run(['launch','--task','example','--harness','claude','--at-reset','five-hour']);
    assert.equal(third.window,'five_hour');
    const latest=()=>run(['launches']).items[0];
    const until=async check=>{for(let i=0;i<60;i++){if(check())return;await new Promise(r=>setTimeout(r,200));}assert.fail(JSON.stringify(latest()));};
    await until(()=>latest().reason?.includes('fresh'));
    db(c=>c.exec("UPDATE global.usage_checks SET error=NULL,next_check=unixepoch()+3600;UPDATE global.usage SET used_pct=3,at=unixepoch(),resets_at=unixepoch()+3600;UPDATE scheduled_launches SET created=unixepoch()-10,checked=0"));
    await until(()=>latest().state==='failed');
    assert.equal(latest().assigned,5); // Empty fixture PATH forces an explicit startup failure.
    await stop();await start();
    assert.equal(db(c=>c.prepare('SELECT count(*) n FROM agents').get().n),5);
  });
});

test('persistent context subscriptions use the peer snapshot and reject ambiguous filters',async()=>{
  await isolated(async({db,denied,cli})=>{
    db(c=>c.exec("UPDATE agents SET state='working' WHERE id<=2; INSERT INTO context_observations(agent_id,value,observed_at) VALUES(2,'101',unixepoch())"));
    const p=cli(['--json','subscribe','--agents','2','--context-above','100'],1);
    assert.equal(p.status,0,p.stderr);
    assert.equal(JSON.parse(p.stdout).watch.context_above,100);
    for(const invalid of [{context_above:0},{states:['done']},{after:0},{timeout:10},{agents:[1]}])
      await denied('POST','/subscriptions',{agent:1,agents:[2],context_above:100,...invalid});
    assert.equal(db(c=>c.prepare('SELECT count(*) n FROM subscriptions').get().n),1);
    assert.equal(db(c=>c.prepare('SELECT count(*) n FROM subscription_updates').get().n),1);
  });
});

test('scheduled initial guidance is reauthorized when the launcher has gone idle',async()=>{
  await isolated(async({db,api})=>{
    const schedule=async()=>{
      db(c=>c.exec("UPDATE agents SET state='working' WHERE id=1"));
      const job=await api('POST','/agents',{agent:1,task:'fixture',not_before:Math.floor(Date.now()/1000)+3600,
        preferences:{guidance:{occasions:['launch'],text:'Synthetic note'}}});
      db(c=>c.exec("UPDATE agents SET state='idle' WHERE id=1"));
      return job.schedule;
    };
    const grant=async enabled=>{
      const {version}=await api('GET','/agents/1/permissions');
      await api('PUT','/agents/1/permissions',{version,grants:enabled?[{action:'initial-guidance',scope:'launched',states:['idle']}]:[]});
    };
    const trigger=async id=>{
      db(c=>c.prepare('UPDATE scheduled_launches SET due=unixepoch() WHERE id=?').run(id));
      for(let i=0;i<60;i++){
        const row=db(c=>c.prepare('SELECT * FROM scheduled_launches WHERE id=?').get(id));
        if(row.state==='failed')return row; // Fixture PATH deliberately lacks clients.
        await new Promise(resolve=>setTimeout(resolve,150));
      }
      assert.fail('scheduled launch was never resolved');
    };
    await grant(true);
    const first=await schedule();
    await grant(false);
    assert.equal((await trigger(first)).assigned,null);
    await grant(true);
    const second=await trigger(await schedule());
    assert.equal(second.assigned,5,second.reason);
    assert.equal((await api('GET','/agents/5/preferences')).guidance.author,1);
  });
});

const selfGrant = kind => ({action:'self-'+kind,scope:'self',states:['working']});
const delegation = (grant,depth=1) => ({action:'delegate',grant,depth});

test('live grants prompt matching new agents to check permissions once', async () => isolated(async ({ api, cli, db, denied, root, home }) => {
  fs.writeFileSync(path.join(root, 'bin', 'codex'), `#!/bin/sh
[ "$1" = app-server ] && exit 0
/bin/cat > "$ACOM_HOME/prompt-$ACOM_ID"
echo '{"type":"turn.completed"}'
`, { mode: 0o700 });
  const live = async (recipients, grant) => {
    const change = { operation: 'live', rule: { recipients, grants: [grant] } };
    const { version } = await api('POST', '/permission-rules/preview', { change });
    await api('POST', '/permission-rules', { change, version });
  };
  const task = { task: 'Review', harness: 'codex' };
  const launch = async (extra, expected) => {
    const { id } = await api('POST', '/agents', { ...task, ...extra });
    const deadline = Date.now() + 10000;
    while ((await api('GET', '/agents/' + id)).state === 'working') {
      assert.ok(Date.now() < deadline, 'fixture did not finish');
      await new Promise(resolve => setTimeout(resolve, 30));
    }
    const prompt = fs.readFileSync(path.join(home, 'prompt-' + id), 'utf8');
    assert.ok(prompt.includes('{"wake":{"tags":["review"]}}'));
    const notices = db(c => c.prepare("SELECT text,shown FROM notices WHERE agent_id=? AND text LIKE '%acom permissions%'").all(id));
    assert.equal(notices.length, expected);
    for (const notice of notices) {
      assert.equal(notice.shown, 1);
      assert.ok(prompt.includes(notice.text));
    }
    return id;
  };
  await live({ type: 'group', name: 'Review' }, selfGrant('guidance'));
  const noticeCount = () => db(c => c.prepare('SELECT count(*) AS n FROM notices').get().n);
  const before = noticeCount();
  await denied('POST', '/agents', { ...task, group: 'Review', preferences: { guidance: { text: '' } } });
  await api('POST', '/agents', { ...task, group: 'Review', not_before: Math.floor(Date.now() / 1000) + 3600 });
  assert.equal(noticeCount(), before, 'rejected and previewed launches must not leave notices');
  await launch({ group: 'Other' }, 0);
  db(c => c.exec("UPDATE agents SET state='working' WHERE id=1"));
  const id = await launch({ agent: 1, group: 'Review' }, 1);
  const result = cli(['--json', 'permissions'], id);
  assert.equal(result.status, 0, result.stderr);
  const { grants, effective } = JSON.parse(result.stdout);
  assert.deepEqual(grants, []);
  assert.deepEqual(effective, [selfGrant('guidance')]);
  await live({ type: 'all' }, selfGrant('wake'));
  await launch({ group: 'Review', grants: [] }, 1);
  await launch({ grants: [selfGrant('guidance')] }, 1);
  const { version } = await api('GET', '/agents/1/permissions');
  await api('PUT', '/agents/1/permissions', { version, grants: [delegation(selfGrant('guidance'))] });
  await launch({ agent: 1, grants: [selfGrant('guidance')] }, 1);
}));

test('self preference grants are independent, versioned, field-limited and subordinate to the owner',async()=>isolated(async({api,db,denied,cli,project,stop,start})=>{
  db(c=>c.exec("UPDATE agents SET state='working' WHERE id=1"));
  const path='/agents/1/preferences', permissions='/agents/1/permissions';
  const current=()=>api('GET',path+'?viewer=1');
  const save=async preferences=>api('POST',path,{agent:1,version:(await current()).version,preferences});
  const refuse=async preferences=>denied('POST',path,{agent:1,version:(await current()).version,preferences});
  const grant=async grants=>api('PUT',permissions,{grants,version:(await api('GET',permissions)).version});
  const guidance={text:'Inspect changes',occasions:['wake']};
  await refuse({guidance});
  const original=await api('GET',permissions);
  for(const invalid of [
    ['self-wake','self',null,['working']],
    {...selfGrant('wake'),scope:'project'},
    {...selfGrant('wake'),agents:null},
    {...selfGrant('wake'),limits:null},
    {...selfGrant('guidance'),states:['idle']},
    {...selfGrant('guidance'),limits:{occasions:null}},
    {...selfGrant('wake'),limits:{tags:['x','x']}},
  ]){
    await denied('PUT',permissions,{version:original.version,grants:[invalid]});
    assert.deepEqual(await api('GET',permissions),original);
  }
  await grant([{...selfGrant('guidance'),limits:{occasions:['wake'],templates:[guidance.text]}}]);
  await refuse({guidance:{...guidance,text:'Different'}});
  await refuse({guidance:{...guidance,occasions:['resume']}});
  await refuse({guidance,wake:{tags:['urgent']}});
  assert.equal((await current()).guidance,undefined,'a denied second field rolls back both');
  const {version}=await current();
  const saved=cli(['--json','preferences','--set',JSON.stringify({guidance}),'--if-version',version],1);
  assert.equal(saved.status,0,saved.stderr);
  assert.equal(JSON.parse(saved.stdout).guidance.author,1);
  assert.notEqual(cli(['--json','preferences','--set',JSON.stringify({guidance}),'--if-version',version],1).status,0);
  await refuse({guidance:null});
  await grant([{...selfGrant('wake'),limits:{fields:['tags','untagged'],tags:['urgent']}}]);
  await refuse({guidance});
  await refuse({wake:{tags:['other']}});
  await refuse({wake:{tags:['urgent'],senders:[2]}});
  await save({wake:{tags:['urgent']}});
  const group=await api('GET','/wake-rule?group=team');
  await api('POST','/wake-rule',{group:'team',version:group.version,rule:{tags:['owner']}});
  await refuse({wake:{tags:['urgent']}});
  await grant([selfGrant('guidance'),selfGrant('wake')]);
  const owner=await api('GET',path);
  await api('POST',path,{version:owner.version,preferences:{guidance:{...guidance,text:'Owner instructions'}}});
  await refuse({guidance:null});
  await refuse({guidance});
  await stop();await start();
  assert.deepEqual((await current()).effective_wake.value.tags,['owner']);
  assert.equal((await current()).guidance.author,0);
  await refuse({guidance});
}));

test('owner can change or remove per-agent UTF-8 byte caps independently',async()=>isolated(async({api,project,denied})=>{
  const config=(await api('GET','/configs/default')).settings;
  assert.deepEqual(config.preference_limits,{guidance_bytes:2000,compact_bytes:1000});
  const pref='/agents/1/preferences',route='/projects/'+project.id+'/config';
  const update=async (text,occasion,valid=true)=>{
    const payload={version:(await api('GET',pref)).version,preferences:{guidance:{text,occasions:[occasion]}}};
    return valid?api('POST',pref,payload):denied('POST',pref,payload);
  };
  await update('x'.repeat(1001),'compact',false);
  const limits=async preference_limits=>api('PUT',route,{custom:{...config,preference_limits}});
  for(const invalid of [null,[],[800,null],{compact_bytes:10485761},{guidance_bytes:0},{compact_bytes:'100'},{guidance_bytes:-1},{unknown:null}]){
    await denied('PUT',route,{custom:{...config,preference_limits:invalid}});
  }
  await limits({guidance_bytes:6,compact_bytes:null});
  await update('☃☃','wake');
  await update('☃☃a','wake',false);
  const older=(await api('GET',pref)).version;
  await limits({guidance_bytes:null,compact_bytes:7});
  const revised=await api('GET',pref);
  assert.deepEqual(revised.preference_limits,{guidance_bytes:null,compact_bytes:7});
  assert.notEqual(revised.version,older);
  await update('☃'.repeat(900),'resume');
  await update('☃☃aa','compact',false);
  await update('☃☃a','compact');
  await limits({guidance_bytes:null,compact_bytes:null});
  await update('x'.repeat(2200),'compact');
  assert.equal((await api('GET',pref)).guidance.value.text.length,2200);
}));

test('delegation is independent from use and can be narrowed, traced and revoked across restarts',async()=>isolated(async({api,db,denied,cli,root,start,stop})=>{
  const grant=selfGrant('guidance'),authority=delegation(grant,2);
  db(c=>c.exec("UPDATE agents SET state='working'; UPDATE agents SET launched_by=id-1 WHERE id IN (2,3)"));
  const permissions=id=>api('GET','/agents/'+id+'/permissions');
  const direct=async(id,grants)=>api('PUT','/agents/'+id+'/permissions',{version:(await permissions(id)).version,grants});
  const issue=(agent,id,grants)=>api('POST','/agents/'+id+'/permissions/issue',{agent,grants});
  const invalid=(agent,id,grants)=>denied('POST','/agents/'+id+'/permissions/issue',{agent,grants});
  const edit=async id=>({agent:id,version:(await api('GET','/agents/'+id+'/preferences?viewer='+id)).version,preferences:{guidance:{text:'Check results',occasions:['wake']}}});
  await direct(1,[authority]);
  await denied('POST','/agents/1/preferences',await edit(1));
  await invalid(1,4,[grant]);
  await invalid(1,2,[authority]);
  await invalid(1,2,[grant,selfGrant('wake')]);
  assert.equal((await permissions(2)).effective?.length||0,0);
  const file=path.join(root,'synthetic-grants.json');
  fs.writeFileSync(file,JSON.stringify([delegation({...grant,agents:null})]));
  const refused=cli(['--json','permissions','issue','2','--file',file],1);
  assert.notEqual(refused.status,0,'an explicitly null target list is invalid inside a delegated grant');
  assert.equal((await permissions(2)).delegation,undefined);
  fs.writeFileSync(file,JSON.stringify([delegation(grant)]));
  const assigned=cli(['--json','permissions','issue','2','--file',file],1);
  assert.equal(assigned.status,0,assigned.stderr);
  await invalid(2,3,[delegation(grant)]);
  const narrowed={...grant,limits:{occasions:['wake']}};
  await issue(2,3,[narrowed]);
  const source=(await permissions(3)).delegation.received[0];
  assert.equal(source.issuer,2);
  assert.deepEqual(source.grant,narrowed);
  await api('POST','/agents/3/preferences',await edit(3));
  await stop();await start();
  db(c=>c.exec("UPDATE agents SET state='working'"));
  assert.equal((await permissions(3)).delegation.received[0].id,source.id);
  const path1='/agents/1/permissions', version=(await permissions(1)).version;
  await denied('PUT',path1,{version,grants:[]});
  const preview=await api('POST',path1+'/preview',{version,grants:[]});
  assert.deepEqual(preview.affected.map(x=>x.recipient).sort(),[2,3]);
  const keep=[source.id];
  const reviewed=await api('POST',path1+'/preview',{version,grants:[],keep});
  await denied('PUT',path1,{version:preview.version,grants:[],keep});
  await api('PUT',path1,{version:reviewed.version,grants:[],keep});
  assert.deepEqual((await permissions(3)).grants,[narrowed]);
  assert.equal((await permissions(2)).effective?.length||0,0);
  await invalid(2,3,[grant]);
  await api('POST','/agents/3/preferences',await edit(3));
}));

test('agent launch grants roll back together, are rechecked on schedule and support reviewed CLI edits',async()=>isolated(async({api,db,denied,cli,root})=>{
  const caller='/agents/1/permissions', grant=selfGrant('guidance');
  const current=()=>api('GET',caller);
  const assign=async grants=>api('PUT',caller,{version:(await current()).version,grants});
  const count=()=>db(c=>c.prepare('SELECT count(*) n FROM agents').get().n);
  const expectCli=(args,who)=>{
    const result=cli(['--json',...args],who);
    assert.equal(result.status,0,result.stderr);
    return JSON.parse(result.stdout);
  };
  db(c=>c.exec("UPDATE agents SET state='working' WHERE id=1"));
  const file=path.join(root,'helper.json');
  fs.writeFileSync(file,JSON.stringify([grant]));
  const launch=['launch','--task','fixture','--grants-file',file];
  assert.notEqual(cli(launch,1).status,0);
  assert.equal(count(),4);
  await assign([delegation(grant)]);
  const rejects=async extra=>denied('POST','/agents',{agent:1,task:'fixture',grants:[grant],...extra});
  await rejects({grants:[grant,selfGrant('wake')]});
  await rejects({preferences:{guidance:{text:'No such grant',occasions:['wake']}}});
  assert.equal(count(),4);
  assert.equal((await current()).delegation.issued.length,0);
  const rule={recipients:{type:'all'},grants:[delegation(grant)]};
  for(const operation of ['add','live']){
    await denied('POST','/permission-rules/preview',{change:{operation,rule}});
  }
  await denied('POST','/permission-rules/preview',{change:{operation:'replace',rule:{...rule,grants:[grant]}}});
  const schedule=()=>expectCli([...launch,'--not-before',String(Math.floor(Date.now()/1000)+3600)],1).schedule;
  const trigger=async id=>{
    db(c=>c.prepare('UPDATE scheduled_launches SET due=unixepoch() WHERE id=?').run(id));
    for(let attempt=0;attempt<80;attempt++){
      const row=db(c=>c.prepare('SELECT * FROM scheduled_launches WHERE id=?').get(id));
      if(row.state==='failed')return row; // Actual worker startup fails in the deliberately empty PATH.
      await new Promise(resolve=>setTimeout(resolve,120));
    }
    assert.fail('schedule deadline missed');
  };
  const pending=schedule();
  assert.equal(count(),4);
  assert.deepEqual((await current()).delegation.issued,[]);
  await assign([]);
  assert.equal((await trigger(pending)).assigned,null);
  assert.equal(count(),4);
  await assign([delegation(grant)]);
  const due=schedule();
  db(c=>c.exec("UPDATE agents SET state='idle' WHERE id=1"));
  const started=await trigger(due);
  assert.equal(started.assigned,5,started.reason);
  const [first]=(await current()).delegation.issued;
  assert.equal(first.recipient,5);
  db(c=>c.exec("UPDATE agents SET state='working' WHERE id=1"));
  const withdraw=['permissions','withdraw',String(first.id)];
  assert.notEqual(cli(withdraw,2).status,0);
  assert.deepEqual(expectCli(withdraw,1).withdrawn,[first.id]);
  assert.equal((await current()).delegation.issued.length,0);
  assert.notEqual(cli(launch,1).status,0,'fixture cannot start a real provider');
  assert.equal(count(),6);
  const [second]=(await current()).delegation.issued;
  assert.equal(second.recipient,6);
  const version=(await current()).version;
  const preview=['permissions','preview','1','--if-version',version,'--keep',String(second.id)];
  assert.notEqual(cli(preview,1).status,0,'only the owner can preserve grants');
  const check=expectCli(preview);
  assert.equal(check.affected[0].kept,true);
  const revoke=['permissions','revoke','1','--version',check.version,'--keep',String(second.id)];
  assert.notEqual(cli([...revoke,'--notify']).status,0);
  assert.deepEqual(expectCli(revoke).grants,[]);
  assert.deepEqual((await api('GET','/agents/6/permissions')).grants,[grant]);
}));

test('permission presets only validate, using this project and the prospective recipient',async()=>isolated(async({api,denied,db})=>{
  const route='/permission-rules/validate';
  const snapshot=()=>db(c=>['control_grants','permission_delegations','events','notices'].map(table=>c.prepare('SELECT COUNT(*) n FROM '+table).get().n));
  const before=snapshot();
  const target={action:'pause',scope:'selected',states:['idle'],agents:[1]};
  const proposed=[target,delegation(selfGrant('wake'),'unlimited')];
  const preset=JSON.stringify(proposed);
  const accepts=async body=>{
    const {grants}=await api('POST',route,body);
    assert.deepEqual(grants.find(g=>g.action==='pause'),target);
    assert.deepEqual(grants.find(g=>g.action==='delegate'),proposed[1]);
  };
  await accepts({preset});await accepts({preset,recipient:2});
  for(const body of [{preset,recipient:1},{preset,recipient:50},{preset:'[{"action":"pause","action":"close","scope":"project","states":["idle"]}]'},{preset:'[{"action":"lock-enable","scope":"selected","locks":["no such lock"]}]'},{preset:'{}'},{preset:'[]',recipient:null}]){
    await denied('POST',route,body);
  }
  assert.deepEqual(snapshot(),before);
}));

test('a compressed project snapshot restores permission sources and policy without reviving a worker',async()=>isolated(async({api,project,db,root})=>{
  db(c=>c.exec("UPDATE agents SET state='working'; UPDATE agents SET launched_by=1 WHERE id=2"));
  const route='/agents/1/permissions', grant={...selfGrant('guidance'),limits:{occasions:['wake'],max_bytes:5000}};
  const settings=(await api('GET','/configs/default')).settings;
  const policy={guidance_bytes:null,compact_bytes:3500};
  await api('PUT','/projects/'+project.id+'/config',{custom:{...settings,preference_limits:policy}});
  await api('PUT',route,{version:(await api('GET',route)).version,grants:[delegation(grant,'unlimited')]});
  const [issued]=(await api('POST','/agents/2/permissions/issue',{agent:1,grants:[grant]})).issued;
  const pref='/agents/2/preferences', guidance={text:'Comparison text. '.repeat(150),occasions:['wake']};
  await api('POST',pref,{agent:2,version:(await api('GET',pref+'?viewer=2')).version,preferences:{guidance}});
  const source=path.join(root,'synthetic.tar.zst');
  await api('POST','/projects/'+project.id+'/export',{destination:source});
  const original=await api('GET',route);
  await isolated(async destination=>{
    const folder=path.join(destination.root,'restored');
    fs.mkdirSync(folder);
    const inspected=await destination.api('POST','/projects/inspect-archive',{source});
    assert.equal(inspected.project,project.id);
    const imported=await destination.api('POST','/projects/import',{source,path:folder,version:inspected.version});
    assert.equal(imported.workers_started,0);
    const pathFor=route=>'/p/'+project.id+route;
    const restored=await destination.api('GET',pathFor(route));
    assert.deepEqual(restored.delegation.issued,[issued]);
    assert.notEqual(restored.version,original.version,'edit versions stay in their original installation');
    const result=await destination.api('GET',pathFor(pref));
    assert.deepEqual(result.preference_limits,policy);
    assert.deepEqual(result.guidance,{author:2,value:guidance});
    assert.equal((await destination.api('GET',pathFor('/agents/2'))).state,'paused');
    await destination.denied('PUT',pathFor(route),{grants:[],version:original.version});
    const plan=await destination.api('POST',pathFor(route+'/preview'),{grants:[],version:restored.version});
    assert.equal(plan.affected[0].id,issued.id);
    await destination.api('PUT',pathFor(route),{grants:[],version:plan.version});
    assert.equal((await destination.api('GET',pathFor('/agents/2/permissions'))).delegation,undefined);
  });
  assert.deepEqual(await api('GET',route),original,'editing the restored copy leaves the source untouched');
}));
