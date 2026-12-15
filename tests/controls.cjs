// Real CLI/server controls regressions, using disposable data and no provider turns.
const { test } = require('node:test');
const { browserName, launchBrowser } = require('./browser.cjs');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const { spawn } = require('node:child_process');
const { DatabaseSync } = require('node:sqlite');
const { scoped, projectHome } = require('./fixture-workspace.cjs');

const binary = fs.realpathSync(process.env.ACOM_BINARY || path.resolve(__dirname, '../target/debug/acom'));

async function fixture(run, {empty = false} = {}) {
  // The server adds its executable directory to PATH too.
  for (const client of ['claude', 'codex']) assert.ok(!fs.existsSync(path.join(path.dirname(binary), client)));
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'acom-controls-'));
  const home = path.join(root, 'data'), projectDir = path.join(root, 'project');
  for (const name of ['data', 'project', 'user', 'empty-bin', 'codex', 'claude']) fs.mkdirSync(path.join(root, name));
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
  const api = async body => {
    const response = await fetch(base + scoped('/controls', project.id), {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body), signal: AbortSignal.timeout(5000),
    });
    return { status: response.status, value: await response.json() };
  };
  const cli = args => new Promise((resolve, reject) => {
    const child = spawn(binary, ['control', ...args], { cwd: projectDir, env: { ...env, ACOM_ID: '1', ACOM_URL: `${base}/p/${project.id}` }, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '', stderr = '';
    child.stdout.on('data', chunk => stdout += chunk);
    child.stderr.on('data', chunk => stderr += chunk);
    const timeout = setTimeout(() => { child.kill('SIGKILL'); reject(Error('Control CLI timed out')); }, 5000);
    child.once('error', error => { clearTimeout(timeout); reject(error); });
    child.once('close', code => { clearTimeout(timeout); resolve({ code, stdout, stderr }); });
  });
  try {
    const deadline = Date.now() + 10000;
    // The port probe releases its socket before spawn. Wait for our own server
    // to confirm the bind before sending any requests to the chosen port.
    const portFile = path.join(home, 'port');
    for (;;) {
      if (server.exitCode !== null || server.signalCode !== null) throw Error(`Fixture exited: ${errors}`);
      if (fs.existsSync(portFile) && fs.readFileSync(portFile, 'utf8') === String(port)) break;
      assert.ok(Date.now() < deadline, `Fixture startup timed out: ${errors}`);
      await new Promise(resolve => setTimeout(resolve, 25));
    }
    const response = await fetch(base + '/projects', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ path: projectDir }), signal: AbortSignal.timeout(10000) });
    project = await response.json();
    assert.ok(response.ok, JSON.stringify(project));
    assert.equal(project.added, true, JSON.stringify(project));
    db = new DatabaseSync(path.join(projectHome(home, project.id), 'acom.db'));
    db.exec('PRAGMA busy_timeout=5000');
    if (!empty) db.exec(`INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
      VALUES(1,1,'Controller','Coordinate','claude','synthetic','high','working',0,0),
            (2,1,'Paused helper','Review','claude','synthetic','high','paused',1,0),
            (3,1,'Idle helper','Review','claude','synthetic','high','idle',1,0),
            (4,1,'Other agent','Review','claude','synthetic','high','idle',0,0)`);
    const grant = () => db.prepare('INSERT OR REPLACE INTO control_grants(agent,grants) VALUES(1,?)')
      .run(JSON.stringify([{ action: 'close', scope: 'project', states: ['idle', 'paused'] }]));
    const reset = async () => {
      const deadline = Date.now() + 5000;
      for (;;) {
        const targets = await Promise.all([2, 3, 4].map(async id => {
          const response = await fetch(`${base}/p/${project.id}/agents/${id}`, { signal: AbortSignal.timeout(1000) });
          assert.ok(response.ok);
          return response.json();
        }));
        if (targets.every(target => target.stopping === false)) break;
        assert.ok(Date.now() < deadline, 'Target cleanup did not finish');
        await new Promise(resolve => setTimeout(resolve, 25));
      }
      db.exec(`UPDATE agents SET
        state=CASE id WHEN 1 THEN 'working' WHEN 2 THEN 'paused' ELSE 'idle' END,
        pause_reason=CASE id WHEN 2 THEN 'user' END,
        pause_from=CASE id WHEN 2 THEN 'idle' END, paused_at=CASE id WHEN 2 THEN 1 END`);
    };
    const state = id => db.prepare('SELECT state FROM agents WHERE id=?').get(id).state;
    const snapshot = () => Object.fromEntries(['agents', 'activity', 'events', 'notices', 'control_grants'].map(table => [table, db.prepare(`SELECT * FROM ${table} ORDER BY rowid`).all()]));
    const execute = async args => {
      const result = await cli(args);
      assert.equal(result.code, 0, `${args.join(' ')}: ${result.stderr}`);
      return { ...result, value: JSON.parse(result.stdout) };
    };
    if (!empty) {
      grant();
      await reset();
    }
    await run({ api, cli, execute, db, grant, reset, state, snapshot, projectUrl: base + "/p/" + project.id });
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

test('delegated pause records the controller on the current agent', async () => fixture(async ({execute, db, projectUrl}) => {
  db.prepare('UPDATE control_grants SET grants=? WHERE agent=1').run(JSON.stringify([{action:'pause',scope:'project',states:['idle']}]));
  const result = await execute(['pause','--agents','3']);
  assert.equal(result.value.results[0].outcome, 'applied');
  const detail = async () => (await fetch(projectUrl + '/agents/3')).json();
  const paused = await detail();
  assert.equal(paused.paused_by, 'agent 1');
  assert.equal(paused.pause_reason, 'user');
  const page = await (await fetch(projectUrl + '/agents?pause_reason=manual')).json();
  assert.equal(page.items.find(item => item.id === 3).paused_by, 'agent 1');
  const resume = await fetch(projectUrl + '/agents/3/resume', {method:'POST',headers:{'Content-Type':'application/json'},body:'{}'});
  assert.ok(resume.ok);
  assert.equal((await detail()).paused_by, null);
}));

test('control optional flags work through the real CLI and server', async () => fixture(async ({ execute, reset, state }) => {
  for (const options of [
    [], ['--if-state', 'paused'], ['--limit', '1'], ['--through', '2'],
    ['--after', '0', '--through', '2'], ['--if-state', 'paused,idle', '--limit', '1', '--after', '0', '--through', '2'],
  ]) {
    await reset();
    const result = await execute(['close', '--agents', '2', ...options]);
    assert.deepEqual(result.value.results, [{ id: 2, outcome: 'applied' }]);
    assert.equal(state(2), 'closed');
    assert.equal(state(1), 'working', 'controller must not be stopped');
  }
}));

test('control selection and paging preserve targets, filters, and continuation hints', async () => fixture(async ({ execute, reset, state }) => {
  const first = await execute(['close', '--agents', '3,2', '--limit', '1']);
  assert.deepEqual(first.value.results, [{ id: 2, outcome: 'applied' }]);
  assert.equal(first.value.has_more, true);
  assert.equal(first.value.next_after, 2);
  assert.equal(first.value.through, 3);
  assert.match(first.stderr, /more: acom control close --agents '3,2' --limit 1 --after 2 --through 3/);
  assert.equal(state(3), 'idle');
  const next = await execute(['close', '--agents', '3,2', '--limit', '1', '--after', String(first.value.next_after), '--through', String(first.value.through)]);
  assert.deepEqual(next.value.results, [{ id: 3, outcome: 'applied' }]);
  assert.equal(next.value.has_more, false);
  assert.equal(next.stderr, '');
  assert.equal(state(3), 'closed');
  assert.equal(state(4), 'idle');

  await reset();
  const launched = await execute(['close', '--agents', 'launched', '--if-state', 'paused,idle']);
  assert.deepEqual(launched.value.results.map(item => item.id), [2, 3]);
  assert.equal(state(4), 'idle', 'launched selector excludes another launcher’s agents');
  await reset();
  const all = await execute(['close', '--agents', 'all']);
  assert.deepEqual(all.value.results, [2, 3, 4].map(id => ({ id, outcome: 'applied' })));
  assert.equal(state(1), 'working', 'all excludes the controller');
  await reset();
  const filtered = await execute(['close', '--agents', '2,3', '--if-state', 'paused']);
  assert.equal(filtered.value.results[0].outcome, 'applied');
  assert.equal(filtered.value.results[1].outcome, 'skipped');
  assert.equal(state(3), 'idle');
}));

test('control requires grants and a current working caller', async () => fixture(async ({ execute, cli, db, grant, state }) => {
  db.exec('DELETE FROM control_grants');
  const denied = await execute(['close', '--agents', '2']);
  assert.equal(denied.value.results[0].outcome, 'rejected');
  assert.match(denied.value.results[0].reason, /no close grant/);
  assert.equal(state(2), 'paused');
  grant();
  db.exec("UPDATE agents SET state='idle' WHERE id=1");
  const inactive = await cli(['close', '--agents', '2']);
  assert.notEqual(inactive.code, 0);
  assert.match(inactive.stderr, /working caller/);
  assert.equal(state(2), 'paused');
}));

test('bulk grants saved in Details authorize only the chosen scope', {skip: !process.env.ACOM_BROWSER_TEST}, async () => fixture(async ({execute, db, projectUrl, state}) => {
  db.exec('DELETE FROM control_grants');
  const browser = await launchBrowser();
  try {
    const page = await browser.newPage();
    const url = new URL(projectUrl);
    await page.goto(url.origin + '/?project=' + url.pathname.split('/').pop());
    await page.locator('[data-agent="1"] [data-action=details]').click();
    await page.locator('#agent-tabs').getByText('Configuration', {exact:true}).click();
    await page.locator('#agent-permissions > summary').click();
    const scope=page.locator('#permission-rules [data-scope="launched"]');
    await scope.getByLabel('All lifecycle actions and states').check();
    await scope.locator('[data-action-row=close]').getByLabel('paused',{exact:true}).uncheck();
    assert.equal(db.prepare('SELECT COUNT(*) AS n FROM control_grants').get().n, 0);
    await page.locator('#permission-save').click();
    await page.getByText('4 saved grants.', {exact:true}).waitFor();
    const {grants} = await (await fetch(projectUrl + '/agents/1/permissions')).json();
    assert.deepEqual(grants.map(rule=>rule.action).sort(), ['close','pause','reopen','resume']);
    assert.ok(grants.every(rule=>rule.scope==='launched'));
    assert.deepEqual(grants.find(rule=>rule.action==='close').states,['crashed','done','idle','working']);
    const result = await execute(['close','--agents','2,3,4']);
    assert.deepEqual(result.value.results.map(row=>row.outcome), ['rejected','applied','rejected']);
    assert.equal(state(2),'paused');
    assert.equal(state(3), 'closed');
    assert.equal(state(4), 'idle');
  } finally {
    await browser.close();
  }
}));

for (const empty of [true,false]) test('project permissions for all agents in '+(empty?'an empty':'a populated')+' project',
  {skip: !process.env.ACOM_BROWSER_TEST}, async () => fixture(async ({projectUrl,db}) => {
    const browser=await launchBrowser();
    try {
      if(!empty)db.exec("UPDATE agents SET state='closed' WHERE id=4");
      const page=await browser.newPage(),url=new URL(projectUrl);
      page.setDefaultTimeout(10000);
      await page.goto(url.origin+'/?project='+url.pathname.split('/').pop());
      await page.locator('[data-page=settings]').click();
      await page.locator('#settings-jump-behavior').click();
      const form=page.locator('#bulk-form'),save=form.locator('#bulk-save');
      const preview=async()=>{
        const [response]=await Promise.all([
          page.waitForResponse(r=>r.url()===projectUrl+'/permission-rules/preview'),
          form.locator('#bulk-preview').click()
        ]);
        assert.ok(response.ok());
        return response.json();
      };
      const grants=()=>db.prepare('SELECT grants FROM control_grants ORDER BY agent').all().map(row=>JSON.parse(row.grants));
      const rules=()=>db.prepare('SELECT rule FROM permission_rules').all().map(row=>JSON.parse(row.rule));
      const before=grants();
      await page.locator('#permission-bulk-open').click();
      await form.locator('[name=audience]').selectOption('all');
      const labels=['Edit its own guidance','Edit its own wake preferences'];
      for(const name of labels){
        await form.getByRole('checkbox',{name,exact:true}).check();
      }
      const direct=await preview();
      assert.equal(direct.recipients,empty?0:4);
      assert.equal(direct.changed,empty?0:4);
      if(empty){
        await form.locator('#bulk-status').filter({hasText:'Include future matching agents'}).waitFor();
        assert.ok(await save.isVisible());
        assert.ok(await save.isDisabled());
        await form.locator('[name=future]').check();
        const live=await preview();
        assert.equal(live.recipients,0);
        assert.equal(live.changed,0);
        await form.locator('#bulk-status').filter({hasText:'future agents'}).waitFor();
        for(const label of labels)assert.ok((await form.locator('#bulk-preview-rows').innerText()).includes(label));
      }
      await form.locator('#bulk-save:enabled').waitFor();
      assert.deepEqual(grants(),before);
      assert.deepEqual(rules(),[]);
      await save.click();await form.waitFor({state:'hidden'});
      const expected=['self-guidance','self-wake'].map(action=>({action,scope:'self',states:['working']}));
      if(empty){
        assert.deepEqual(grants(),[]);
        assert.equal(rules().length,1);
        assert.equal(rules()[0].recipients.type,'all');
        assert.deepEqual(rules()[0].grants,expected);
        assert.match(await page.locator('#toast').textContent(),/Live rule #1 saved/);
        await page.locator('#permission-bulk-open').click();
        await form.locator('#live-rules > summary').click();
        await form.locator('[data-remove-rule="1"]').click();
        await form.locator('#bulk-save:enabled').waitFor();
        assert.match(await form.locator('#bulk-status').textContent(),/Remove live rule #1/);
        // Adding the first agent invalidates the empty removal preview.
        db.exec(`INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
          VALUES(1,1,'New agent','Test','claude','synthetic','high','working',0,0)`);
        await save.click();
        await form.locator('#bulk-status').filter({hasText:/preview again/i}).waitFor();
        assert.ok(await save.isDisabled());
        assert.equal(rules().length,1);
        const permissions=await (await fetch(projectUrl+'/agents/1/permissions')).json();
        assert.deepEqual(permissions.grants,[]);
        assert.deepEqual(permissions.effective,expected);
        assert.equal(permissions.sources[0].id,1);
        assert.equal((await preview()).recipients,1);
        await save.click();await form.waitFor({state:'hidden'});
        assert.deepEqual(rules(),[]);
        assert.match(await page.locator('#toast').textContent(),/Live rule #1 removed/);
      }else{
        assert.deepEqual(rules(),[]);
        assert.deepEqual(grants(),[[...before[0],...expected],expected,expected,expected]);
      }
    } finally {await browser.close();}
  },{empty}));

test('project lock grants in Launch and Details handle empty, paged and saved selections', {skip: !process.env.ACOM_BROWSER_TEST}, async () => fixture(async ({projectUrl}) => {
  const browser = await launchBrowser();
  try {
    const page=await browser.newPage({viewport:{width:1280,height:850}});
    const project=new URL(projectUrl), special='Bench "A" <test>';
    await page.goto(project.origin+'/?project='+project.pathname.split('/').pop());
    const screenshots=process.env.ACOM_SCREENSHOT_DIR;
    async function inspect(panel,state) {
      for (const width of [1280,375]) {
        await page.setViewportSize({width,height:850});
        await panel.scrollIntoViewIfNeeded();
        assert.ok(await panel.evaluate(el=>el.scrollWidth<=el.clientWidth+1));
        if (screenshots) {
          fs.mkdirSync(screenshots,{recursive:true});
          await panel.screenshot({path:path.join(screenshots,`lock-grants-${state}-${width}.png`)});
        }
      }
      await page.setViewportSize({width:1280,height:850});
    }
    const launch=page.locator('#launch-permissions'), picker=launch.locator('[data-lock-grants]');
    await page.locator('[data-open="launch-dialog"]').click();
    await launch.locator(':scope > summary').click();
    await picker.locator('summary').click();
    await picker.getByText('No project locks yet.').waitFor();
    await picker.getByLabel('Enable · All current and future project locks').check();
    await launch.getByText('· 1 grant',{exact:true}).waitFor();
    await inspect(picker,'empty');
    await page.locator('#launch-dialog [data-close=launch-dialog]').first().click();

    const create=async name=>{
      const response=await fetch(projectUrl+'/locks',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({name,about:'Test resource'})});
      assert.ok(response.ok,await response.text());
    };
    await create(special);
    await create('Test device');
    await page.locator('[data-agent="1"] [data-action=details]').click();
    await page.locator('#agent-tabs').getByText('Configuration',{exact:true}).click();
    await page.locator('#agent-permissions > summary').click();
    const detail=page.locator('#permission-rules [data-lock-grants]');
    const toggle=detail.locator('summary'), save=page.locator('#permission-save');
    await toggle.click();
    await detail.getByLabel('Disable · '+special).check();
    await detail.getByLabel('Enable · All current and future project locks').check();
    assert.ok(await detail.getByLabel('Enable · '+special).isDisabled());
    await inspect(detail,'selected');
    await save.click();
    await page.getByText('3 saved grants.',{exact:true}).waitFor();
    assert.ok(await detail.getByLabel('Disable · '+special).isChecked());
    const grants=async()=>(await (await fetch(projectUrl+'/agents/1/permissions')).json()).grants;
    assert.deepEqual((await grants()).filter(g=>g.action.startsWith('lock-')).sort((a,b)=>a.action.localeCompare(b.action)),[
      {action:'lock-disable',scope:'selected',locks:[special]},{action:'lock-enable',scope:'project'},
    ]);
    await toggle.click();
    for(let i=1;i<=41;i++)await create('Fixture lock '+i);
    await toggle.click();
    const more=detail.getByRole('button',{name:'Load more locks'});
    await more.waitFor();
    await create('New during paging');
    await more.click();
    await detail.getByLabel('Disable · New during paging').waitFor();
    await more.click();
    await detail.getByLabel('Disable · Test device').check();
    assert.equal(await detail.getByLabel('Disable · '+special).count(),1);
    assert.equal(await detail.getByRole('checkbox').count(),2*(44+1));
    await detail.getByLabel('Enable · All current and future project locks').uncheck();
    const [response]=await Promise.all([page.waitForResponse(r=>r.url()===projectUrl+'/agents/1/permissions'&&r.request().method()==='PUT'),save.click()]);
    assert.equal(response.status(),200,await response.text());
    assert.equal((await response.json()).grants.length,2);
    await page.getByText('2 saved grants.',{exact:true}).waitFor();
    assert.deepEqual((await grants()).filter(g=>g.action.startsWith('lock-')),[{action:'lock-disable',scope:'selected',locks:[special,'Test device']}]);

    const longName='Resource '+ 'x'.repeat(16100);
    await toggle.click();await create(longName);await toggle.click();
    await detail.getByRole('button',{name:/^Load lock #\d+$/}).click();
    const large=detail.locator('[data-lock-action=lock-disable][data-lock-key^="Resource"]');
    await large.check();
    const [compact]=await Promise.all([page.waitForResponse(r=>r.request().method()==='PUT'&&r.url().endsWith('/permissions')),save.click()]);
    assert.equal((await compact.json()).result_truncated,true);
    await page.getByText('2 saved grants.',{exact:true}).waitFor();
    assert.ok(await large.isChecked(),'a sampled receipt must preserve the complete selection');
    assert.equal(await large.getAttribute('data-lock-key'),encodeURIComponent(longName));
  } finally {await browser.close();}
}));

test('controls reject explicit nulls and malformed fields before business mutations', async () => fixture(async ({ api, snapshot, state }) => {
  const base = { agent: 1, action: 'close', agents: [2] };
  const invalid = [
    { after: null }, { through: null }, { if_states: null }, { limit: null },
    { if_states: [] }, { if_states: ['unknown'] }, { if_states: [1] }, { if_states: 'paused' },
    { after: '0' }, { after: -1 }, { after: 1 }, { through: '2' }, { after: 3, through: 2 },
    { limit: 0 }, { limit: 201 }, { limit: '1' }, { agents: [] }, { agents: [0] },
    { agents: 'unknown' }, { extra: true },
  ];
  for (const fields of invalid) {
    const before = snapshot();
    const result = await api({ ...base, ...fields });
    assert.equal(result.status, 400, JSON.stringify(fields));
    assert.ok(result.value.error, JSON.stringify(result));
    assert.deepEqual(snapshot(), before, `invalid request mutated state: ${JSON.stringify(fields)}`);
  }
  assert.equal(state(2), 'paused');
  const accepted = await api({ ...base, if_states: ['paused'], limit: 1, after: 0, through: 2 });
  assert.equal(accepted.status, 200);
  assert.deepEqual(accepted.value.results, [{ id: 2, outcome: 'applied' }]);
  assert.equal(state(2), 'closed');
}));

test('safeguards apply at the CLI and server even with concurrent creation or a close and reopen', async () =>
  fixture(async ({execute, db, projectUrl}) => {
    const project=new URL(projectUrl), root=project.origin;
    const http=(url,method,body)=>fetch(url,{method,headers:{'Content-Type':'application/json'},body:JSON.stringify(body)});
    const settings=(await (await fetch(root+'/configs/default')).json()).settings;
    const configUrl=root+'/projects/'+project.pathname.split('/').at(-1)+'/config';
    const save=()=>http(configUrl,'PUT',{custom:settings});

    settings.limits.max_agents_created=5;
    settings.limits.delegated_crash_retries=1;
    settings.limits.provider_crashes={claude:{failures:2}};
    assert.equal((await save()).status,400,'a count without a window cannot be armed');
    settings.limits.provider_crashes={claude:{unresolved:1}};
    assert.equal((await save()).status,200);
    // No provider executables exist in this fixture. One request may create a
    // worker whose startup fails. The other must see the committed lifetime cap.
    const launches=await Promise.all([1,2].map(()=>http(projectUrl+'/agents','POST',{harness:'claude',task:'Synthetic task',force:true})));
    const results=await Promise.all(launches.map(r=>r.json()));
    assert.equal(db.prepare('SELECT count(*) n FROM agents').get().n,5);
    assert.equal(results.filter(r=>/creation budget reached/i.test(r.error)).length,1);
    const detail=await (await fetch(projectUrl+'/limits')).json();
    assert.match(detail.text,/5\/5 used/);
    assert.match(detail.text,/1\/1 unresolved workers/);
    settings.limits.max_agents_created=6;
    assert.equal((await save()).status,200);
    const blocked=await http(projectUrl+'/agents','POST',{harness:'claude',task:'Synthetic task'});
    assert.equal(blocked.status,409);assert.match((await blocked.json()).error,/claude crash hold/);
    const probe=await http(projectUrl+'/agents','POST',{harness:'claude',task:'Owner probe',force:true});
    assert.match((await probe.json()).error,/can't start claude/,'forced owner probe reached the unavailable test provider');
    assert.equal(db.prepare("SELECT count(*) n FROM events WHERE agent=6 AND kind='agent.launch-confirmed'").get().n,1);


    delete settings.limits.provider_crashes;
    assert.equal((await save()).status,200);
    db.prepare('UPDATE control_grants SET grants=? WHERE agent=1').run(JSON.stringify([
      {action:'close',scope:'project',states:['crashed']},
      {action:'reopen',scope:'project',states:['closed']},
      {action:'resume',scope:'project',states:['crashed']},
    ]));
    const failed=await execute(['resume','--agents','5']);
    assert.equal(failed.value.results[0].outcome,'error','unavailable provider makes an accepted attempt fail');
    assert.equal((await execute(['close','--agents','5'])).value.results[0].outcome,'applied');
    const skipped=(await execute(['reopen','--agents','5'])).value.results[0];
    assert.equal(skipped.outcome,'skipped');assert.match(skipped.reason,/used 1\/1/);
    assert.equal(db.prepare('SELECT state FROM agents WHERE id=5').get().state,'closed');
  }));

test('the owner can reuse a grant file, review a stale cascade and preserve one grant', {skip: !process.env.ACOM_BROWSER_TEST}, async()=>fixture(async({projectUrl,db})=>{
  db.exec('DELETE FROM control_grants');
  const browser = await launchBrowser();
  try {
    const page=await browser.newPage({viewport:{width:1250,height:840}});
    const url=new URL(projectUrl),errors=[];
    const capture=async key=>{
      if(!process.env.ACOM_SCREENSHOT_DIR)return;
      fs.mkdirSync(process.env.ACOM_SCREENSHOT_DIR,{recursive:true});
      await page.screenshot({path:path.join(process.env.ACOM_SCREENSHOT_DIR,key+'.png'),animations:'disabled'});
    };
    page.setDefaultTimeout(7000);
    page.on('pageerror',error=>errors.push(error.message));
    await page.goto(url.origin+'/?project='+url.pathname.split('/').pop());
    const self={action:'self-wake',scope:'self',states:['working']};
    const grants=async id=>(await (await fetch(projectUrl+'/agents/'+id+'/permissions')).json());
    const issue=async id=>{
      const r=await fetch(projectUrl+'/agents/'+id+'/permissions/issue',{method:'POST',headers:{'content-type':'application/json'},body:JSON.stringify({agent:1,grants:[self]})});
      const result=await r.json();assert.ok(r.ok,JSON.stringify(result));return result.issued[0].id;
    };
    await page.locator('[data-agent="1"] [data-action=details]').click();
    await page.locator('#agent-tabs-configuration').click();
    const panel=page.locator('#agent-permissions');
    await panel.locator(':scope > summary').click();
    await panel.getByText('Advanced permissions',{exact:true}).click();
    await panel.getByLabel('Permission to delegate').selectOption({label:'Edit its own wake preferences · New authority'});
    await panel.getByRole('button',{name:'Allow delegation',exact:true}).click();
    assert.equal(await panel.getByRole('checkbox',{name:'Edit its own wake preferences',exact:true}).isChecked(),false);
    await panel.getByLabel('Unlimited depth').check();
    await capture('editor-grants');
    await page.locator('#permission-save').click();
    await panel.getByText('1 saved grant.',{exact:true}).waitFor();
    const expected=[{action:'delegate',grant:self,depth:'unlimited'}];
    assert.deepEqual((await grants(1)).grants,expected);
    await panel.getByText('Permission presets',{exact:true}).click();
    await panel.getByLabel('Preset name').fill('Review helpers');
    const downloading=page.waitForEvent('download');
    await panel.getByRole('button',{name:'Download preset'}).click();
    const download=await downloading;
    // WebKit normalizes spaces in the suggested filename on Linux.
    assert.equal(download.suggestedFilename(),browserName==='webkit' ? 'Review_helpers.json' : 'Review helpers.json');
    const file=await download.path();
    assert.deepEqual(JSON.parse(fs.readFileSync(file,'utf8')),expected);
    const keep=await issue(2);
    await page.locator('#permission-revoke').click();
    const review=page.locator('#permission-review');
    await panel.getByRole('button',{name:'Review changes'}).click();
    await review.locator('[data-keep="'+keep+'"]').waitFor();
    assert.equal((await grants(2)).delegation.received.length,1);
    await capture('review-grants');
    const other=await issue(3);
    await review.getByRole('button',{name:'Apply changes'}).click();
    await panel.locator('#permission-status').filter({hasText:/changed/i}).waitFor();
    assert.deepEqual((await grants(1)).grants,expected);
    await page.locator('#permission-reset').click();
    await panel.getByText('1 saved grant.',{exact:true}).waitFor();
    await page.setViewportSize({width:360,height:750});
    await page.locator('#permission-revoke').click();
    await panel.getByRole('button',{name:'Review changes'}).click();
    await review.locator('[data-keep="'+keep+'"]').check();
    await review.locator('[data-keep="'+other+'"]').waitFor();
    await review.getByText('Kept as a direct grant',{exact:true}).waitFor();
    await capture('review-grants-phone');
    assert.ok(await review.evaluate(node=>node.scrollWidth<=node.clientWidth+1));
    await review.getByRole('button',{name:'Apply changes'}).click();
    await panel.getByText('No delegated permissions.',{exact:true}).waitFor();
    assert.deepEqual((await grants(1)).grants,[]);
    assert.deepEqual((await grants(2)).grants,[self]);
    assert.deepEqual((await grants(3)).grants,[]);
    assert.equal(db.prepare('SELECT count(*) AS n FROM permission_delegations').get().n,0);
    await page.locator('#agent-dialog .dialog-close').click();
    await page.locator('[data-open="launch-dialog"]').click();
    const launch=page.locator('#launch-permissions');
    await launch.locator(':scope > summary').click();
    await launch.getByText('Permission presets',{exact:true}).click();
    const input=launch.locator('input[type=file]');
    await input.setInputFiles({name:'bad.json',mimeType:'application/json',buffer:Buffer.from('[{"action":"invent"}]')});
    await launch.getByText(/invalid grants/i).waitFor();
    await launch.getByText('· none',{exact:true}).waitFor();
    await input.setInputFiles({name:'example.json',mimeType:'application/json',buffer:fs.readFileSync(file)});
    await launch.getByRole('button',{name:'Use these grants'}).click();
    await launch.getByText('· 1 grant',{exact:true}).waitFor();
    assert.equal(await launch.getByLabel('Unlimited depth').isChecked(),true);
    assert.equal(db.prepare('SELECT count(*) n FROM agents').get().n,4);
    assert.deepEqual(errors,[]);
  } finally {await browser.close();}
}));
