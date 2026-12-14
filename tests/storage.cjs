// On-demand storage regressions. Uses disposable data and an empty provider PATH.
// ACOM_BINARY=/path/to/acom node --test tests/storage.cjs
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const { spawn, spawnSync } = require('node:child_process');
const { DatabaseSync } = require('node:sqlite');

const binary = process.env.ACOM_BINARY || path.resolve(__dirname, '../target/debug/acom');
const allocated = file => Number(fs.lstatSync(file, { bigint: true }).blocks * 512n);
function allocatedTree(root) {
  const seen = new Set();
  const walk = file => {
    const stat = fs.lstatSync(file, { bigint: true }), key = `${stat.dev}:${stat.ino}`;
    if (seen.has(key)) return 0;
    seen.add(key);
    return Number(stat.blocks * 512n) + (stat.isDirectory() ? fs.readdirSync(file).reduce((bytes, name) => bytes + walk(path.join(file, name)), 0) : 0);
  };
  return walk(root);
}

async function fixture(run) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'acom-storage-api-'));
  const home = path.join(root, 'data'), userHome = path.join(root, 'user');
  const projectDirs = ['one', 'two', 'empty'].map(name => path.join(root, name));
  for (const dir of [home, userHome, path.join(root, 'empty-bin'), ...projectDirs]) fs.mkdirSync(dir);
  const env = { ...process.env, HOME: userHome, ACOM_HOME: home, CODEX_HOME: path.join(root, 'codex'), CLAUDE_CONFIG_DIR: path.join(root, 'claude'), PATH: path.join(root, 'empty-bin') };
  for (const key of ['ACOM_ID', 'ACOM_URL', 'OPENAI_API_KEY', 'ANTHROPIC_API_KEY', 'CLAUDE_CODE_OAUTH_TOKEN']) delete env[key];
  const probe = net.createServer();
  await new Promise(resolve => probe.listen(0, '127.0.0.1', resolve));
  const port = probe.address().port;
  await new Promise(resolve => probe.close(resolve));
  const base = `http://127.0.0.1:${port}`;
  const child = spawn(binary, ['serve', '--port', String(port)], { cwd: root, env, stdio: ['ignore', 'ignore', 'pipe'] });
  let errors = ''; child.stderr.on('data', chunk => errors += chunk);
  const api = async (route, status = 200, body) => {
    const response = await fetch(base + route, { method: body === undefined ? 'GET' : 'POST', headers: { 'Content-Type': 'application/json' }, ...(body === undefined ? {} : { body: JSON.stringify(body) }) });
    const value = await response.json();
    assert.equal(response.status, status, `${route}: ${JSON.stringify(value)}`);
    return value;
  };
  const databases=[];
  try {
    const deadline = Date.now() + 10000;
    for (;;) {
      if (child.exitCode !== null) throw Error(`Storage fixture exited: ${errors}`);
      try { if ((await fetch(base + '/catalog')).ok) break; } catch {}
      if (Date.now() > deadline) throw Error(`Storage fixture startup timed out: ${errors}`);
      await new Promise(resolve => setTimeout(resolve, 25));
    }
    const projects = [];
    for (const project of projectDirs) projects.push(await api('/projects', 200, { path: project }));
    const projectHomes=projects.map(project=>path.join(home,'projects',project.id));
    const open = file => {
      const db = new DatabaseSync(file, { timeout: 5000 });
      databases.push(db);
      return db;
    };
    const cores = projectHomes.map(projectHome => open(path.join(projectHome, 'acom.db')));
    const shared = open(path.join(home, 'global', 'shared.db'));
    const registry = open(path.join(home, 'global', 'acom.db'));
    cores[0].prepare('INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(11,1,?,?,?,?,?,?,0,0)').run('First','Never launched','codex','gpt-6-sol','medium','closed');
    cores[1].prepare('INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(11,1,?,?,?,?,?,?,0,0)').run('Second','Never launched','claude','claude-opus-5-5','high','closed');
    const logs=projectHomes.map(projectHome=>path.join(projectHome,'logs'));
    const readTables=(db,tables)=>Object.fromEntries(tables.map(table=>[table,db.prepare(`SELECT * FROM ${table} ORDER BY rowid`).all()]));
    const snapshot=()=>({projects:cores.map(db=>readTables(db,['projects','agents','activity','events','notices','locks','messages','threads','members','marks','user_reads','user_drafts','summary_cursors','update_deliveries'])),shared:readTables(shared,['configs','config_uses']),registry:readTables(registry,['workspace_projects'])});
    const cli = (args, ok = true, overrides = {}) => {
      const result = spawnSync(binary, ['--server', base, ...args], {
        cwd: projectDirs[0], env:{...env, ...overrides}, encoding:'utf8', timeout:15000
      });
      assert.ifError(result.error);
      assert.equal(result.status === 0, ok, args.join(' ') + ' ' + result.stderr + result.stdout);
      return ok ? JSON.parse(result.stdout) : result.stderr;
    };
    await run({root,home,logs,projectHomes,projects,projectDirs,api,snapshot,cores,shared,registry,cli,base});
  } finally {
    for(const db of databases)db.close();
    if (child.exitCode === null) child.kill('SIGTERM');
    if (child.exitCode === null) await new Promise(resolve => child.once('exit', resolve));
    fs.rmSync(root, { recursive: true, force: true });
  }
}

test('storage reports are explicit fixed-shape reads and leave business state unchanged', async () => fixture(async ({ home, projects, api, snapshot }) => {
  const before = snapshot(), requested = Math.floor(Date.now() / 1000);
  const report = await api(`/storage?project=${projects[0].id}`);
  assert.deepEqual(Object.keys(report).sort(), ['home', 'project', 'started_at', 'completed_at', 'complete', 'limited', 'entries', 'skipped', 'bytes'].sort());
  assert.equal(report.home, home); assert.equal(report.project, projects[0].id);
  assert.equal(report.complete, true); assert.equal(report.limited, false); assert.equal(report.skipped, 0);
  assert.ok(Number.isSafeInteger(report.entries) && report.entries > 0);
  assert.ok(report.started_at >= requested && report.completed_at >= report.started_at && report.completed_at <= Date.now() / 1000);
  assert.equal(report.bytes.project_logs, 0);
  for (const value of Object.values(report.bytes)) assert.ok(Number.isSafeInteger(value) && value >= 0);
  assert.equal(report.bytes.total, categoryTotal(report.bytes));
  assert.ok(report.bytes.database > 0);
  const global = await api('/storage');
  assert.equal(global.project, null);for(const field of ['project','project_core','project_logs','project_metrics','project_native'])assert.equal(global.bytes[field],null);
  assert.deepEqual(snapshot(), before, 'measuring does not create history, acknowledge messages, change config or start agents');
}));

test('retention separates projects, counts UTF-8 bytes and preserves receipt and trash evidence', async () => fixture(async ({ home, projects, api, snapshot, cores, shared }) => {
  const event = JSON.stringify({ response: 'saved résumé' });
  const reply = JSON.stringify({ value: 'global receipt' });
  const now = Math.floor(Date.now()/1000);
  for (const [index, age] of [8,91].entries()) {
    cores[index].prepare("INSERT INTO events(project,at,kind,actor,details) VALUES(1,?,'command.receipt','user',?)").run(now-age*86400,event);
  }
  shared.prepare('INSERT INTO command_receipts(at,response) VALUES(?,?)').run(now,reply);
  const discarded = path.join(home,'trash',`${projects[1].id}-logs-${projects[0].id}`);
  fs.mkdirSync(discarded);
  const capture = path.join(discarded,'11.err');
  fs.writeFileSync(capture,'example failure');
  fs.utimesSync(capture, now, now-42*86400);
  const before = snapshot();
  const one = await api(`/storage/retention?project=${projects[0].id}`);
  assert.equal(one.complete,true);
  const byName = report => Object.fromEntries(report.scopes.map(group=>[group.scope,group]));
  const local = byName(one);
  assert.equal(local.project_receipts.count,1);
  assert.equal(local.project_receipts.buckets.d7_30.logical_bytes,Buffer.byteLength(event));
  assert.equal(local.global_receipts.status,'out_of_scope');
  assert.equal(local.trash.count,0);
  const all = await api('/storage/retention');
  assert.equal(all.project,null);
  assert.equal(all.complete,true);
  const global = byName(all);
  assert.equal(global.project_receipts.count,2);
  assert.equal(global.project_receipts.buckets.gte_90d.count,1);
  assert.equal(global.global_receipts.logical_bytes,Buffer.byteLength(reply));
  assert.equal(global.trash.types.captured_logs.total.count,2);
  assert.equal(global.trash.types.captured_logs.buckets.d30_90.allocated_bytes,allocated(capture));
  assert.doesNotMatch(JSON.stringify(all),/résumé|global receipt|example failure|11\.err/);
  assert.deepEqual(snapshot(),before);
  assert.equal(fs.readFileSync(capture,'utf8'),'example failure');
  assert.equal(shared.prepare('SELECT count(*) n FROM command_receipts WHERE response=?').get(reply).n,1);
}));

test('storage query validation rejects unknown, repeated and unavailable scope without mutations', async () => fixture(async ({ projects, api, snapshot }) => {
  const before = snapshot();
  for (const query of ['project=', 'project=0', 'project=-1', 'project=1.5', 'project=null', 'project=abc', 'project=9223372036854775808', `project=${projects[0].id}&project=${projects[0].id}`, 'limit=1', 'max_bytes=4096', 'offset=0', 'version=x', 'before=1', 'after=0', 'agent=11', 'project=%ZZ']) {
    for (const route of ['/storage', '/storage/retention']) {
      const error = await api(route + '?' + query, 400);
      assert.match(error.error, /project|query|parameter|encoding|unknown|invalid/i, query);
    }
  }
  for (const route of ['/storage', '/storage/retention']) {
    await api(route + '?project=99999999-9999-4999-8999-999999999999', 404);
  }
  assert.deepEqual(snapshot(), before);
}));

test('storage uses allocated blocks, project-local roots and independent categories without reading contents', async () => fixture(async ({ home, logs, projectHomes, projects, projectDirs, api, snapshot }) => {
  const first = path.join(logs[0], '11.activity'), readable = path.join(logs[0], '12.err'), second = path.join(logs[1], '11.err');
  const fd = fs.openSync(first, 'w');
  try { fs.ftruncateSync(fd, 32 * 1024 * 1024); fs.writeSync(fd, 'tail', 32 * 1024 * 1024 - 4); } finally { fs.closeSync(fd); }
  fs.writeFileSync(readable, 'Unreadable output is still measured by metadata.');
  fs.linkSync(readable, path.join(logs[0], '11.err'));
  fs.writeFileSync(second, Buffer.alloc(7000, 65));
  const orphan=path.join(logs[0], '999.activity');fs.writeFileSync(orphan, 'A canonical log remains project data even when its agent record is absent.');
  fs.writeFileSync(path.join(logs[0], '11.activity.backup'), 'Not an agent output extension.');
  const nested = path.join(logs[0], 'old'); fs.mkdirSync(nested);
  fs.writeFileSync(path.join(nested, '11.activity'), 'Nested logs are not canonical agent logs.');
  fs.writeFileSync(path.join(home, 'acom.db.backup'), 'Not a database sidecar.');
  const nativeRoot=path.join(projectHomes[0],'native');fs.mkdirSync(nativeRoot,{recursive:true});const native=path.join(nativeRoot,'11.db');fs.writeFileSync(native,'A synthetic archived native transcript.');
  const trash=path.join(home,'trash','retained');fs.mkdirSync(trash);fs.writeFileSync(path.join(trash,'metrics.db'),'Synthetic retained optional history.');
  fs.writeFileSync(path.join(projectDirs[0], 'not-acom-data'), Buffer.alloc(1024 * 1024, 66));
  const old = new Date('2001-01-01T00:00:00Z'); fs.utimesSync(first, old, old); fs.utimesSync(readable, old, old);
  fs.chmodSync(readable, 0);
  const atimes = [first, readable].map(file => fs.statSync(file, { bigint: true }).atimeNs);
  const firstBytes = allocated(first) + allocated(readable)+allocated(orphan), secondBytes = allocated(second), before = snapshot();
  assert.ok(allocated(first) < fs.statSync(first).size / 100, 'fixture is actually sparse');
  const one = await api(`/storage?project=${projects[0].id}`);
  assert.equal(one.complete, true); assert.equal(one.skipped, 0);
  assert.equal(one.bytes.project_logs, firstBytes, 'hardlinked outputs count once');
  assert.equal(one.bytes.all_project_logs, firstBytes + secondBytes);
  assert.equal(one.bytes.total, categoryTotal(one.bytes));
  assert.equal(one.bytes.total, allocatedTree(home), 'all files and directory blocks are included exactly once');
  const coreBytes=[path.join(home,'global'),...projectHomes].reduce((bytes,directory)=>bytes+fs.readdirSync(directory).filter(name=>/^(acom|shared)\.db(?:-(?:wal|shm|journal))?$/.test(name)).reduce((sum,name)=>sum+allocated(path.join(directory,name)),0),0);
  assert.equal(one.bytes.database,coreBytes,'per-project and shared SQLite core files/sidecars are one category');
  assert.equal(one.bytes.project_native,allocated(native));assert.ok(one.bytes.metrics>0);assert.ok(one.bytes.trash>0);
  const two = await api(`/storage?project=${projects[1].id}`), empty = await api(`/storage?project=${projects[2].id}`);
  assert.equal(two.bytes.project_logs, secondBytes); assert.equal(empty.bytes.project_logs, 0);
  assert.deepEqual([first, readable].map(file => fs.statSync(file, { bigint: true }).atimeNs), atimes, 'no log contents read');
  assert.deepEqual(snapshot(), before);
}));

test('storage does not traverse symlinked log files, directories or external provider histories', async () => fixture(async ({ root, logs, projects, api }) => {
  const outside = path.join(root, 'native-history'); fs.mkdirSync(outside);
  const native = path.join(outside, 'conversation.jsonl'); fs.writeFileSync(native, Buffer.alloc(4 * 1024 * 1024, 65));
  const old = new Date('2001-01-01T00:00:00Z'); fs.utimesSync(outside, old, old); fs.utimesSync(native, old, old);
  fs.symlinkSync(native, path.join(logs[0], '11.activity'));
  fs.symlinkSync(outside, path.join(logs[0], 'native'));
  const atimes = [outside, native].map(file => fs.statSync(file, { bigint: true }).atimeNs);
  const report = await api(`/storage?project=${projects[0].id}`);
  assert.equal(report.bytes.project_logs, allocated(path.join(logs[0], '11.activity')));
  assert.equal(report.bytes.all_project_logs, report.bytes.project_logs, 'only the link itself, not its target, can be charged');
  assert.ok(report.bytes.total < allocated(native), 'external history is not charged to acom');
  assert.deepEqual([outside, native].map(file => fs.statSync(file, { bigint: true }).atimeNs), atimes, 'external trees and files are not opened');
}));

function categoryTotal(bytes){return ['all_project_logs','database','metrics','native','trash','other'].reduce((sum,key)=>sum+bytes[key],0);}

const {randomUUID} = require('node:crypto');
const manage = '/storage/manage';
const confirm = (body,preview) => ({...body,confirm:true,preview_token:preview.preview_token});

test('largest-first inventory pages are consistent across updates, match CLI scopes and exclude stored content',async()=>fixture(async({api,cli,logs,projects,cores,snapshot})=>{
  fs.writeFileSync(path.join(logs[1],'11.err'),'only-in-log'.repeat(60000));
  fs.writeFileSync(path.join(logs[0],'11.activity'),'only-in-activity'.repeat(10000));
  const before=snapshot(), first = cli(['storage','details','--all-projects','--limit','1']);
  assert.equal(first.view,'projects');
  assert.equal(first.total,3);
  assert.equal(first.items[0].project,projects[1].id);
  assert.equal(first.next_offset,1);
  fs.writeFileSync(path.join(logs[0],'11.err'),'only-in-log'.repeat(200000));
  const second = cli(['storage','details','--all-projects','--offset','1','--version',first.version]);
  assert.equal(second.total,3);
  const rows = [...first.items,...second.items];
  assert.equal(new Set(rows.map(row=>row.project)).size,3);
  assert.equal(second.has_more,false);assert.equal(second.next_offset,null);
  assert.ok(rows.every((row,i)=>!i || rows[i-1].bytes>=row.bytes));
  for(const row of rows) {
    assert.equal(row.bytes,row.logs_bytes+row.native_bytes+row.core_bytes+row.metrics_bytes+row.other_bytes);
  }
  const params=`offset=1&version=${first.version}`;
  await api(`/storage/details?view=agents&${params}`,409);
  await api(`/storage/details?project=${projects[0].id}&${params}`,409);
  const fresh=await api('/storage/details');
  assert.equal(fresh.items[0].project,projects[0].id);
  const agents=cli(['storage','details','--view','agents']);
  assert.equal(agents.project,projects[0].id);
  assert.deepEqual(agents.items.map(row=>[row.agent,row.name]),[[11,'First']]);
  assert.equal(agents.items[0].activity_bytes,allocated(path.join(logs[0],'11.activity')));
  assert.equal(agents.items[0].stderr_bytes,allocated(path.join(logs[0],'11.err')));
  const core=await api(`/storage/details?view=core&project=${projects[0].id}&limit=100`);
  let size = 0, names = [];
  for(let page=core;;){
    assert.equal(page.complete,true);
    for (const row of page.items) {
      assert.equal(row.project,projects[0].id);
      assert.equal(row.database,'core');
      size+=row.bytes;names.push(row.name);
    }
    if(!page.has_more) break;
    page=await api(`/storage/details?view=core&project=${projects[0].id}&limit=100&offset=${page.next_offset}&version=${core.version}`);
  }
  assert.ok(names.includes('messages') && names.includes('update_deliveries'));
  assert.equal(size,cores[0].prepare('PRAGMA page_size').get().page_size*cores[0].prepare('PRAGMA page_count').get().page_count);
  assert.doesNotMatch(JSON.stringify([rows,agents,core]),/only-in-log|only-in-activity|Never launched/);
  assert.deepEqual(snapshot(),before);
}));

test('invalid storage selectors and confirmation bodies are rejected without moving files',async()=>fixture(async({projects,api,cli,logs,snapshot})=>{
  const project=projects[0].id, file=path.join(logs[0],'11.err'), body={action:'logs',project,agent:11};
  fs.writeFileSync(file,'preserve this');
  const before=snapshot();
  for (const fields of ['view=','project=','view=other','view=agents&category=logs','view=agents&older_than_days=0',
    'view=cleanup&older_than_days=-1','view=cleanup&older_than_days=36501','view=cleanup&category=other',
    'view=cleanup&older_than_days=7&category=compact','offset=-1&version=x','offset=1','version=x','limit=0','limit=101',
    'limit=3&limit=4','agent=11','version=x&offset=0']) await api('/storage/details?'+fields,400);
  await api('/storage/details?project='+randomUUID(),404);
  for (const change of [{action:'remove'}, {project:null}, {agent:-1}, {agent:11.1}, {batch:'x'}, {confirm:true}, {confirm:1},
    {confirm:null},{preview_token:'x'},{confirm:false,preview_token:'x'},{confirm:true,preview_token:null},{permanent:true},{path:file}]) {
    await api(manage,400,{...body,...change});
  }
  await api(manage,400,{action:'trash',category:'logs',batch:randomUUID()});
  await api(manage,400,{action:'trash',category:'metrics',project:null,batch:randomUUID()});
  await api(manage,400,{action:'trash',category:'project',project,batch:'../elsewhere'});
  await api(manage,400,{action:'compact',project,agent:11});
  await api(manage+'?project='+project,400,body);
  await api('/p/'+project+manage,400,body);
  await api(manage,403,{...body,via:11,via_project:project});
  await api(manage,409,{...body,confirm:true,preview_token:'guessed'});
  for (const args of [['details','--category','logs'],['purge-trash','logs',randomUUID(),'--global'],['compact','--confirm']]) {
    cli(['storage',...args],false);
  }
  cli(['--project',project,'storage','details','--all-projects'],false);
  cli(['storage','details'],false,{ACOM_ID:'11'});
  assert.deepEqual(snapshot(),before);
  assert.equal(fs.readFileSync(file,'utf8'),'preserve this');
}));

test('old-log review selects one agent, rejects a stale selection and leaves a recoverable batch for a separate purge',async()=>fixture(async({api,cli,logs,home,projects,cores,projectHomes})=>{
  const project=projects[0].id, args=['storage','move-logs','11'], body={action:'logs',project,agent:11};
  const now=Math.floor(Date.now()/1000), old=now-35*86400;
  const err=path.join(logs[0],'11.err'),activity=path.join(logs[0],'11.activity');
  fs.mkdirSync(path.join(projectHomes[0],'native'),{recursive:true});
  for(const file of [err,activity,path.join(logs[0],'99.err'),path.join(logs[1],'11.err'),path.join(projectHomes[0],'native','11.db')]){
    fs.writeFileSync(file,'fixture capture');fs.utimesSync(file,old,old);
  }
  const select=['storage','details','--view','cleanup','--category','logs','--older-than-days','30'];
  const detail=cli(select);
  assert.equal(detail.total,1);
  assert.deepEqual([detail.items[0].agent,detail.items[0].files,detail.items[0].estimated_bytes],[11,2,0]);
  const preview=cli(args);
  assert.equal(preview.preview,true);assert.equal(preview.estimated_bytes,0);assert.equal(preview.expires_in,300);
  await api(manage,409,confirm({...body,project:projects[1].id},preview));
  fs.writeFileSync(err,'fixture changed');
  assert.equal(cli(select).total,0,'one recent file protects a mixed-age group from the age filter');
  await api(manage,409,confirm(body,preview));
  assert.equal(fs.readFileSync(err,'utf8'),'fixture changed');
  const fresh=await api(manage,200,body);
  const moved=cli([...args,'--confirm','--preview-token',fresh.preview_token]);
  assert.equal(moved.applied,true);assert.equal(moved.files,2);
  assert.equal(moved.recoverable_at,path.join(home,'trash',project+'-logs-'+moved.batch));
  assert.equal(fs.readFileSync(path.join(moved.recoverable_at,'11.err'),'utf8'),'fixture changed');
  assert.deepEqual(fs.readdirSync(logs[0]),['99.err']);
  assert.equal(fs.readFileSync(path.join(logs[1],'11.err'),'utf8'),'fixture capture');
  assert.equal(fs.readFileSync(path.join(projectHomes[0],'native','11.db'),'utf8'),'fixture capture');
  await api(manage,409,confirm(body,fresh));
  const trash=cli(['storage','details','--view','cleanup','--category','trash']);
  assert.equal(trash.items[0].batch,moved.batch);
  assert.equal(trash.items[0].bytes,allocatedTree(moved.recoverable_at));
  assert.equal(trash.items[0].estimated_bytes,trash.items[0].bytes);
  const purge=['storage','purge-trash','logs',moved.batch], review=cli(purge);
  assert.deepEqual(review.largest_files.map(file=>file.name).sort(),['11.activity','11.err']);
  assert.ok(fs.existsSync(moved.recoverable_at));
  fs.appendFileSync(path.join(moved.recoverable_at,'11.err'),'extra');
  cli([...purge,'--confirm','--preview-token',review.preview_token],false);
  assert.ok(fs.existsSync(moved.recoverable_at));
  const purged=cli([...purge,'--confirm','--preview-token',cli(purge).preview_token]);
  assert.equal(purged.applied,true);assert.equal(fs.existsSync(moved.recoverable_at),false);
  assert.equal(cores[0].prepare('SELECT name FROM agents WHERE id=11').get().name,'First');
}));

test('metric trash can be reviewed by exact scope, including a shared batch ID',async()=>fixture(async({cli,api,projectHomes,home,projects})=>{
  const batch=randomUUID();
  const folders=[path.join(home,'global'),...projectHomes].map(parent=>path.join(parent,'history-trash',batch));
  for(const folder of folders){
    fs.mkdirSync(folder,{recursive:true});
    fs.writeFileSync(path.join(folder,'metrics.db'),'old samples');
  }
  const action=['storage','purge-trash','metrics',batch];
  const project=cli(action),global=cli([...action,'--global']);
  assert.equal(project.project,projects[0].id);assert.equal(global.project,null);
  await api(manage,409,confirm({action:'trash',category:'metrics',batch},project));
  cli([...action,'--global','--confirm','--preview-token',global.preview_token]);
  assert.deepEqual(folders.map(name=>fs.existsSync(name)),[false,true,true,true]);
  cli([...action,'--confirm','--preview-token',project.preview_token]);
  assert.deepEqual(folders.map(name=>fs.existsSync(name)),[false,false,true,true]);
}));

test('compaction through the owner CLI preserves public identities, core records and shared databases',async()=>fixture(async({api,cli,cores,projects,projectHomes,snapshot})=>{
  const db=cores[0], project=projects[0].id;
  db.exec(`INSERT INTO locks(project,name,about,created_at) VALUES(1,'keep1','x',2),(1,'gap','x',2),(1,'keep2','x',2);
    DELETE FROM locks WHERE name='gap';
    INSERT INTO threads(id,project,title,created_by,created_at) VALUES(19,1,'Synthetic test',0,100);
    INSERT INTO messages(id,thread_id,sender,text,at) VALUES(27,19,0,'Keep this message',100);
    INSERT INTO user_drafts VALUES(19,'Keep this draft','fixture',100);
    INSERT INTO events(project,at,kind,actor,details) VALUES(1,100,'command.receipt','user','{"fixture":true}');
    INSERT INTO update_deliveries(agent_id,text) VALUES(11,'Keep this pending delivery');
    CREATE TABLE fixture(id INTEGER PRIMARY KEY, body BLOB);
    INSERT INTO fixture VALUES(1,zeroblob(4194304)),(3,zeroblob(512));
    DELETE FROM fixture WHERE id=1;`);
  const before=snapshot(), locks=()=>db.prepare('SELECT rowid,name FROM locks ORDER BY rowid').all(), ids=locks();
  const available=cli(['storage','details','--view','cleanup','--category','compact']);
  assert.ok(available.items[0].bytes>=4*1024*1024-4096);
  const preview=cli(['storage','compact']);
  assert.equal(preview.estimated_bytes,available.items[0].bytes);
  assert.ok(preview.minimum_temporary_bytes>preview.bytes);
  await api(manage,409,confirm({action:'compact',project:projects[1].id},preview));
  const result=cli(['storage','compact','--confirm','--preview-token',preview.preview_token]);
  assert.equal(result.applied,true);assert.ok(result.reclaimed_physical_bytes>0);
  assert.equal(db.prepare('PRAGMA integrity_check').get().integrity_check,'ok');
  assert.equal(db.prepare('PRAGMA freelist_count').get().freelist_count,0);
  assert.equal(db.prepare('SELECT length(body) AS n FROM fixture WHERE id=3').get().n,512);
  assert.deepEqual(ids,locks());assert.deepEqual(snapshot(),before);
  assert.deepEqual(fs.readdirSync(projectHomes[0]).filter(name=>name.startsWith('.compact-')),[]);
  await api(manage,409,confirm({action:'compact',project},preview));
}));

test('reviewing one removed project names its contents and leaves the source directory and other projects alone',async()=>fixture(async({api,cli,projects,projectDirs,projectHomes,home})=>{
  const project=projects[2].id, source=path.join(projectDirs[2],'source.txt');
  fs.writeFileSync(source,'outside the data directory');
  await api(`/projects/${project}/remove`,200,{});
  assert.equal(fs.existsSync(projectHomes[2]),false);
  const items=cli(['storage','details','--all-projects','--view','cleanup','--category','trash']).items;
  const removed=items.find(row=>row.project===project);
  assert.equal(removed.category,'project');assert.equal(removed.blocked,null);
  const folder=path.join(home,'trash',project+'-'+removed.batch);
  const purge=['--project',project,'storage','purge-trash','project',removed.batch];
  const preview=cli(purge);
  assert.ok(preview.largest_files.some(file=>file.name==='acom.db'));
  assert.equal(preview.estimated_bytes,allocatedTree(folder));
  assert.ok(fs.existsSync(folder));
  const result=cli([...purge,'--confirm','--preview-token',preview.preview_token]);
  assert.equal(result.complete,true);
  assert.equal(fs.existsSync(folder),false);
  assert.equal(fs.readFileSync(source,'utf8'),'outside the data directory');
  assert.ok(fs.existsSync(path.join(projectHomes[0],'acom.db')));
}));

test('real storage UI previews current log and trash targets and displays the actual compaction savings', {
  skip:process.env.ACOM_BROWSER_TEST!=='1'
},async()=>fixture(async({base,logs,home,projects,cores})=>{
  const {chromium}=require(process.env.PLAYWRIGHT_MODULE || 'playwright');
  const browser=await chromium.launch({headless:true,executablePath:process.env.PLAYWRIGHT_CHROMIUM || undefined});
  try {
    const log=path.join(logs[0],'11.err'), old=Math.floor(Date.now()/1000)-45*86400;
    fs.writeFileSync(log,'fixture error output\n'.repeat(1300));fs.utimesSync(log,old,old);
    cores[0].exec('CREATE TABLE staging(id INTEGER PRIMARY KEY,data BLOB); INSERT INTO staging VALUES(1,zeroblob(1048576)); DELETE FROM staging;');
    const page=await browser.newPage({viewport:{width:1440,height:1000}});
    page.setDefaultTimeout(12000);
    const errors=[];page.on('pageerror',e=>errors.push(e.message));
    await page.goto(`${base}/?project=${projects[0].id}`);
    await page.locator('#live-text').filter({hasText:'live'}).waitFor();
    await page.locator('[data-page=storage]').click();
    await page.locator('[data-space-view=cleanup]').click();
    const visit=async category=>{
      await page.locator('#space-category').selectOption(category);
      await page.locator('#space-scan').click();
      await page.locator('[data-space-link=review]').click();
      await page.locator('#space-review-status').filter({hasText:'Review expires'}).waitFor();
    };
    await visit('logs');
    assert.ok(fs.existsSync(log));
    await page.locator('#space-apply').click();
    await page.locator('#space-status').filter({hasText:'Logs moved to trash'}).waitFor();
    assert.equal(fs.existsSync(log),false);
    assert.equal(fs.readdirSync(path.join(home,'trash')).length,1);
    await visit('trash');
    await page.locator('.space-sample summary').click();
    assert.match(await page.locator('.space-sample').innerText(),/11\.err/);
    assert.equal(await page.locator('#space-apply').isDisabled(),true);
    await page.locator('#space-ack input').check();
    await page.locator('#space-apply').click();
    await page.locator('#space-status').filter({hasText:'permanently deleted'}).waitFor();
    assert.equal(fs.readdirSync(path.join(home,'trash')).length,0);
    await visit('compact');
    assert.match(await page.locator('#space-impact').innerText(),/Free space required/);
    await page.locator('#space-apply').click();
    await page.locator('#space-status').filter({hasText:'freed on disk'}).waitFor();
    assert.equal(cores[0].prepare('PRAGMA freelist_count').get().freelist_count,0);
    assert.deepEqual(errors,[]);
  } finally { await browser.close(); }
}));
