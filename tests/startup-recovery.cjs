// Every damaging case runs against a private, throwaway installation with no providers.
const {test} = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const {spawnSync} = require('node:child_process');
const {DatabaseSync} = require('node:sqlite');
const {serve} = require('./fixture-installation.cjs');
const binary = process.env.ACOM_BINARY || path.resolve(__dirname, '../target/debug/acom');
function fixture(t) {
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'acom-startup-'));
  t.after(()=>fs.rmSync(root,{recursive:true,force:true}));
  for(const n of ['bin','home','one','two','three','codex','claude','data'])fs.mkdirSync(path.join(root,n));
  const data=path.join(root,'data');
  const start = (run, opts) => serve(root,data,binary,true,run,opts);
  const file = (...parts) => path.join(data,...parts);
  const registry = file('global','acom.db'), shared = file('global','shared.db');
  function doctor(args=[], status=0, extra={}) {
    const child=spawnSync(binary,['--json','doctor',...args],{cwd:root,encoding:'utf8',timeout:20000,
      env:{ACOM_HOME:data,HOME:path.join(root,'home'),TMPDIR:root,PATH:path.join(root,'bin'),...extra}});
    assert.equal(child.status,status,child.stderr+child.stdout);
    return JSON.parse(child.stdout||child.stderr);
  }
  const add=async(api,n)=>{
    const {id}=await api('/projects',{path:path.join(root,n)});
    const thread=await api('/p/'+id+'/threads',{title:'thread-'+n,members:[]});
    await api('/p/'+id+'/messages',{thread:thread.id,text:'saved-'+n});
    return id;
  };
  return {start,root,file,registry,shared,add,doctor};
}
function db(file,run) {
  const handle=new DatabaseSync(file,{timeout:5000});
  try{return run(handle)}finally{handle.close()}
}

test('a missing registry cannot silently create an empty workspace and a verified rebuild holds starts',async t=>{
  const {start,registry,shared,file,doctor,add}=fixture(t);
  let one,two,identity,records;
  await start(async api=>{one=await add(api,'one');two=await add(api,'two');});
  identity=db(registry,d=>d.prepare('SELECT instance_id FROM workspace_identity').get().instance_id);
  const rows=()=>db(registry,d=>d.prepare('SELECT * FROM workspace_projects ORDER BY id').all());
  records=rows();
  fs.renameSync(registry,registry+'.original');
  await assert.rejects(start(async()=>assert.fail('opened an empty installation')),/global\/acom.db.*doctor/s);
  assert.equal(fs.existsSync(registry),false);
  const report=doctor([],1);
  assert.equal(report.ok,false);
  assert.equal(report.registry_recovery.available,true);
  assert.equal(fs.existsSync(registry),false);
  assert.equal(report.issues.some(r=>r.path==='global/acom.db'),true);
  const restored=doctor(['--restore-registry']);
  assert.equal(restored.restored,true);
  assert.equal(restored.projects,2);
  assert.equal(restored.starts_held,true);
  assert.deepEqual(rows(),records);
  assert.equal(db(registry,d=>d.prepare('SELECT instance_id FROM workspace_identity').get().instance_id),identity);
  const saved=fs.readFileSync(registry);
  assert.match(doctor(['--restore-registry'],1).error,/already exists/);
  assert.deepEqual(fs.readFileSync(registry),saved);
  // Start without --hold. Rebuilding the index must impose a persistent startup hold itself.
  const root=path.dirname(file());
  await serve(root,file(),binary,false,async api=>{
    assert.equal((await api('/dashboard')).total,2);
    for(const id of [one,two]){
      const overview=await api('/overview?project='+id);
      assert.equal(overview.startup_hold.project_held,true);
      const saved=db(file('projects',id,'acom.db'),d=>d.prepare('SELECT text FROM messages').get().text);
      assert.equal(saved,'saved-'+(id===one?'one':'two'));
    }
    assert.ok(fs.existsSync(shared));
  });
});

test('startup checks recover after an abrupt exit and the offline doctor never takes over a running installation',async t=>{
  const {start,file,doctor,add}=fixture(t);
  let id;
  await start(async api=>{
    id=await add(api,'one');
    assert.match(doctor([],1).error,/running|in use/);
    assert.match(doctor(['--restore-registry'],1).error,/running|in use/);
    await assert.rejects(start(async()=>assert.fail('second server started')),/already running/);
    assert.equal((await api('/dashboard')).total,1);
  },{simulateCrash:true});
  const before=fs.readFileSync(file('serve.lock'));
  assert.ok(before.length);
  assert.equal(doctor().unclean_shutdown,true);
  assert.deepEqual(fs.readFileSync(file('serve.lock')),before);
  await start(async api=>{
    const {items}=await api('/issues');
    const item=items.find(i=>i.code==='server.unclean');
    assert.ok(item,JSON.stringify(items));
    assert.equal(item.occurrences,1);
    assert.equal((await api('/dashboard')).items[0].id,id);
  });
  assert.equal(doctor(['--deep']).unclean_shutdown,false);
  await start(async api=>{
    const {items}=await api('/issues');
    assert.equal(items.find(i=>i.code==='server.unclean').occurrences,1);
  });
});

test('broken projects and missing shared data identify the file and leave healthy projects alone',async t=>{
  const {start,registry,shared,file,doctor,add}=fixture(t);
  let one,two;
  await start(async api=>{one=await add(api,'one');two=await add(api,'two');});
  const bad=file('projects',two,'acom.db');
  fs.renameSync(bad,bad+'.saved');
  fs.writeFileSync(bad,'not a database');
  await assert.rejects(start(async()=>assert.fail('served a damaged project')),new RegExp(two+'.*doctor','s'));
  const report=doctor([],1);
  assert.ok(report.issues.some(r=>r.path==='projects/'+two+'/acom.db'));
  assert.deepEqual(report.export_candidates,[one]);
  assert.equal(fs.readFileSync(bad,'utf8'),'not a database');
  assert.equal(db(file('projects',one,'acom.db'),d=>d.prepare('SELECT text FROM messages').get().text),'saved-one');
  fs.renameSync(bad+'.saved',bad);
  fs.renameSync(shared,shared+'.saved');
  await assert.rejects(start(async()=>assert.fail('recreated shared state')),/global\/shared.db.*doctor/s);
  assert.equal(fs.existsSync(shared),false);
  assert.ok(fs.existsSync(registry));
  assert.equal(doctor([],1).export_candidates,undefined);
});

test('offline recovery refuses an ambiguous project set, pending journals and agent identity',async t=>{
  const {start,file,registry,doctor,add}=fixture(t);
  let id;
  await start(async api=>{id=await add(api,'one')});
  assert.match(doctor([],1,{ACOM_ID:'7'}).error,/user/);
  fs.renameSync(registry,registry+'.saved');
  const other=file('projects','11111111-1111-4111-8111-111111111111');
  fs.mkdirSync(other);
  fs.copyFileSync(file('projects',id,'acom.db'),path.join(other,'acom.db'));
  assert.equal(doctor([],1).registry_recovery.available,false);
  assert.match(doctor(['--restore-registry'],1).error,/project/i);
  fs.renameSync(other,file('trash','unregistered'));
  fs.writeFileSync(registry+'-journal','do not replace');
  assert.match(doctor(['--restore-registry'],1).error,/journal/i);
  assert.equal(fs.existsSync(registry),false);
  fs.unlinkSync(registry+'-journal');
  const core=file('projects',id,'acom.db');
  db(core,d=>d.exec("UPDATE projects SET name='unexpected'"));
  assert.match(doctor(['--restore-registry'],1).error,/identity|match/i);
  assert.equal(fs.existsSync(registry),false);
});


test('a healthy project can be rescued and imported when another core blocks startup', async t=>{
  const {root,start,file,registry,shared,doctor,add}=fixture(t);
  let a,b;
  await start(async api=>{a=await add(api,'one'); b=await add(api,'two');});
  const core=file('projects',a,'acom.db');
  const broken=file('projects',b,'acom.db');
  fs.writeFileSync(broken,'broken');
  await assert.rejects(start(async()=>assert.fail('served a damaged project')),new RegExp(b+'.*doctor','s'));
  const archive=path.join(root,'rescue.tar.zst');
  const rescue=(id,output)=>['--export-project',id,'--output',output];
  const sources=()=>[registry,shared,core,broken,file('serve.lock')].map(f=>fs.readFileSync(f));
  const before=sources();
  assert.match(doctor(rescue(a,file('export.tar')),1).error,/outside/);
  assert.match(doctor(rescue(b,archive),1).error,/database|schema/);
  assert.equal(fs.existsSync(archive),false);
  const receipt=doctor(rescue(a,archive));
  assert.equal(receipt.project,a);
  assert.equal(receipt.files,2);
  assert.ok(receipt.warnings.some(w=>w.includes('native')));
  const bytes=fs.readFileSync(archive);
  assert.match(doctor(rescue(a,archive),1).error,/exists/);
  assert.deepEqual(fs.readFileSync(archive),bytes);
  assert.deepEqual(sources(),before);
  const target=path.join(root,'rescued');
  await serve(root,target,binary,true,async api=>{
    const {project,version,metrics}=await api('/projects/inspect-archive',{source:archive});
    assert.equal(project,a);
    assert.equal(metrics,false);
    await api('/projects/import',{source:archive,version,path:path.join(root,'three')});
    assert.equal((await api('/dashboard')).total,1);
    assert.equal(db(path.join(target,'projects',a,'acom.db'),d=>d.prepare('SELECT text FROM messages').get().text),'saved-one');
  });
  const restored=spawnSync(binary,['--json','doctor'],{encoding:'utf8',env:{ACOM_HOME:target,HOME:path.join(root,'home'),PATH:''}});
  assert.equal(restored.status,0,restored.stderr+restored.stdout);
  assert.equal(JSON.parse(restored.stdout).checked.projects,1);
  assert.deepEqual(sources(),before);
});

test('diagnostics distinguish optional damage, refuse invalid actions and never invent a registry from a different installation',async t=>{
  const {start,file,registry,shared,doctor,add}=fixture(t);
  let id;
  await start(async api=>{id=await add(api,'one')});
  fs.unlinkSync(file('serve.lock'));
  const metrics=file('projects',id,'metrics.db');
  fs.writeFileSync(metrics,'broken metrics');
  assert.equal(doctor().ok,true);
  const report=doctor(['--deep']);
  assert.ok(report.issues.some(r=>r.path.endsWith('metrics.db')&&r.severity==='warning'));
  assert.equal(fs.readFileSync(metrics,'utf8'),'broken metrics');
  for(const args of [['--deep','--restore-registry'],['--export-project',id],['--output','bad'],['--export-project','bad','--output','bad']]){
    assert.ok(doctor(args,2).error);
  }
  for(const args of [['--project',id],['--server','http://127.0.0.1:1']]){
    assert.match(doctor(args,1).error,/ACOM_HOME/);
  }
  assert.equal(fs.existsSync(file('serve.lock')),false);
  db(shared,d=>d.exec("UPDATE registry_identity SET instance_id='22222222-2222-4222-8222-222222222222'"));
  assert.ok(doctor([],1).issues.some(r=>r.kind==='recovery_index_mismatch'));
  await assert.rejects(start(async()=>assert.fail('started with mixed databases')),/installation|disagree/);
  fs.renameSync(registry,registry+'.original');
  assert.equal(doctor([],1).registry_recovery.available,false);
  assert.ok(doctor(['--restore-registry'],1).error);
  assert.equal(fs.existsSync(registry),false);
});

test('the first clean start builds recovery metadata for a previous installation without guessing before that start', async t=>{
  const {start,file,registry,shared,doctor,add}=fixture(t);
  let id;
  await start(async api=>{id=await add(api,'one')});
  db(shared,d=>d.exec('DROP TABLE registry_projects; DROP TABLE registry_identity'));
  fs.renameSync(registry,registry+'.saved');
  assert.equal(doctor([],1).registry_recovery.available,false);
  assert.match(doctor(['--restore-registry'],1).error,/index|backup/);
  fs.renameSync(registry+'.saved',registry);
  await start(async api=>{assert.equal((await api('/dashboard')).items[0].id,id)});
  assert.equal(doctor().ok,true);
  fs.renameSync(registry,registry+'.saved');
  assert.equal(doctor([],1).registry_recovery.available,true);
  assert.equal(doctor(['--restore-registry']).projects,1);
  assert.ok(fs.existsSync(file('projects',id,'acom.db')));
});

test('abrupt process death during the live write of a compaction recovers committed data and removes only verified scratch', {
  skip:process.env.ACOM_CRASH_TEST!=='1' && 'Opt in with ACOM_CRASH_TEST=1 and at least 1 GiB of temporary space'
}, async t=>{
  const {createHash}=require('node:crypto');
  const {setTimeout:delay}=require('node:timers/promises');
  const {start,file,registry,shared,doctor,add}=fixture(t);
  let id,other,core,expected,journalBytes;
  const digest=handle=>{
    const hash=createHash('sha256');
    let rows=0;
    for(const row of handle.prepare('SELECT id,value FROM payload ORDER BY id').iterate()){
      hash.update(String(row.id)).update(row.value);
      rows++;
    }
    assert.equal(rows,2048);
    return hash.digest('hex');
  };
  const route='/storage/compactions';
  await start(async api=>{
    id=await add(api,'one');
    other=await add(api,'two');
    core=file('projects',id,'acom.db');
    expected=db(core,d=>{
      d.exec('CREATE TABLE payload(id INTEGER PRIMARY KEY,value BLOB); WITH RECURSIVE ids(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM ids WHERE x<3072) INSERT INTO payload SELECT x,randomblob(65536) FROM ids; DELETE FROM payload WHERE id%3=0');
      return digest(d);
    });
    const projects=[id];
    const {preview_token}=await api(route,{projects});
    const {job}=await api(route,{projects,preview_token,confirm:true});
    const deadline=Date.now()+120000;
    while(Date.now()<deadline){
      const status=(await api(route+'/'+job.id)).job;
      assert.equal(status.state,'running',JSON.stringify(status));
      if(status.items[0].phase==='applying'){
        journalBytes=fs.statSync(core+'-journal',{throwIfNoEntry:false})?.size;
        if(journalBytes>=16*1024*1024)return;
        await delay(1);
      }else await delay(40);
    }
    assert.fail('did not catch the compaction in the live transaction');
  },{simulateCrash:true});
  t.diagnostic('Interrupted with a '+journalBytes+' byte rollback journal');
  const journal=fs.statSync(core+'-journal');
  assert.ok(doctor([],1).issues.some(i=>i.kind==='restart_recovery_required'));
  assert.equal(fs.statSync(core+'-journal').size,journal.size);
  const stages=()=>fs.readdirSync(path.dirname(core)).filter(n=>n.startsWith('.compact-'));
  assert.equal(stages().length,1);
  await start(async api=>{
    assert.equal((await api('/dashboard')).total,2);
    assert.equal((await api(route)).job,null);
    const {items}=await api('/issues');
    for(const code of ['server.unclean','storage.compaction_recovered'])assert.ok(items.some(i=>i.code===code),JSON.stringify(items));
    assert.deepEqual(stages(),[]);
  });
  assert.equal(db(core,digest),expected);
  for(const f of [registry,shared,core,file('projects',other,'acom.db')]){
    assert.equal(db(f,d=>d.prepare('PRAGMA integrity_check').get().integrity_check),'ok');
  }
  assert.equal(doctor(['--deep']).ok,true);
});

test('empty databases are never initialized in place and unregistered UUIDs are preserved and reported',async t=>{
  const {start,file,registry,shared,doctor,add}=fixture(t);
  let id;
  await start(async api=>{id=await add(api,'one')});
  const core=file('projects',id,'acom.db');
  for(const place of [registry,shared,core]){
    fs.renameSync(place,place+'.original');
    fs.writeFileSync(place,'');
    await assert.rejects(start(async()=>assert.fail('served an empty database')),/empty.*doctor/s);
    assert.equal(fs.statSync(place).size,0);
    const report=doctor([],1);
    assert.ok(report.issues.some(r=>r.path===path.relative(file(),place)&&r.kind==='unsafe_database'));
    assert.match(doctor(['--restore-registry'],1).error,/exists/);
    fs.renameSync(place+'.original',place);
  }
  const orphan=file('projects','11111111-1111-4111-8111-111111111111');
  fs.mkdirSync(orphan);
  const saved=fs.readFileSync(core);
  fs.writeFileSync(path.join(orphan,'acom.db'),saved);
  await start(async api=>{
    assert.equal((await api('/dashboard')).total,1);
    const issue=(await api('/issues')).items.find(i=>i.code==='registry.unregistered');
    assert.equal(issue.details.unregistered_projects,1);
  });
  assert.deepEqual(fs.readFileSync(path.join(orphan,'acom.db')),saved);
  assert.ok(doctor([],1).issues.some(i=>i.kind==='unregistered_project'));
  fs.renameSync(orphan,file('trash','reviewed'));
  await start(async api=>{
    assert.ok(!(await api('/issues')).items.some(i=>i.code==='registry.unregistered'));
  });
});

test('a stale recovery index and a mismatched recording origin are caught before project reconciliation',async t=>{
  const {start,shared,registry,file,doctor,add}=fixture(t);
  let id;
  await start(async api=>{id=await add(api,'one')});
  db(shared,d=>d.exec('UPDATE registry_identity SET revision=revision+1'));
  await assert.rejects(start(async()=>assert.fail('used a stale index')),/disagree.*doctor/s);
  assert.ok(doctor([],1).issues.some(i=>i.kind==='recovery_index_mismatch'));
  db(shared,d=>d.exec('UPDATE registry_identity SET revision=revision-1'));
  const core=file('projects',id,'acom.db');
  db(core,d=>d.exec("UPDATE recording_origins SET source_instance='99999999-9999-4999-8999-999999999999'"));
  const before=fs.readFileSync(core);
  await assert.rejects(start(async()=>assert.fail('replaced the origin')),/identity.*doctor/s);
  assert.ok(doctor([],1).issues.some(i=>i.kind==='project_identity_mismatch'));
  assert.deepEqual(fs.readFileSync(core),before);
  fs.renameSync(registry,registry+'.original');
  assert.equal(doctor([],1).registry_recovery.available,false);
  assert.match(doctor(['--restore-registry'],1).error,/identity/);
  assert.equal(fs.existsSync(registry),false);
});

test('registry recovery tracks removal and failed registration without resurrecting projects',async t=>{
  const {root,start,registry,shared,doctor,add}=fixture(t);
  let kept;
  await start(async api=>{
    kept=await add(api,'one');
    const removed=await add(api,'two');
    await api('/projects/'+removed+'/remove',{});
    db(shared,d=>d.exec("CREATE TRIGGER refuse_index BEFORE INSERT ON registry_projects BEGIN SELECT RAISE(ABORT,'recovery index write failed'); END"));
    await api('/projects',{path:path.join(root,'three')},500);
    db(shared,d=>d.exec('DROP TRIGGER refuse_index'));
    assert.equal((await api('/dashboard')).total,1);
  });
  const version=db(registry,d=>d.prepare('SELECT value FROM workspace_revision').get().value);
  assert.equal(version,3);
  assert.equal(db(shared,d=>d.prepare('SELECT revision FROM registry_identity').get().revision),version);
  assert.equal(doctor().ok,true);
  fs.renameSync(registry,registry+'.original');
  const help=spawnSync(binary,['doctor'],{encoding:'utf8',timeout:20000,env:{ACOM_HOME:path.dirname(path.dirname(registry)),HOME:path.join(root,'home'),PATH:''}});
  assert.equal(help.status,1);
  assert.match(help.stdout,/global\/acom.db.*acom doctor --restore-registry/s);
  assert.equal(doctor(['--restore-registry']).projects,1);
  assert.equal(db(registry,d=>d.prepare('SELECT value FROM workspace_revision').get().value),version);
  assert.deepEqual(db(registry,d=>d.prepare('SELECT id FROM workspace_projects').all().map(r=>r.id)),[kept]);
  assert.equal(doctor().ok,true);
});

test('startup catches internal page damage after an interruption even when the registry and schema still read',async t=>{
  const {start,file,doctor,add}=fixture(t);
  let id;
  await start(async api=>{id=await add(api,'one')},{simulateCrash:true});
  const core=file('projects',id,'acom.db');
  const healthy=fs.readFileSync(core);
  assert.equal(doctor().unclean_shutdown,true);
  // Simulate an unreadable data page separately from killing the process.
  // Leave the header and schema intact to exercise SQLite's actual quick check.
  const {page,size}=db(core,d=>({
    page:d.prepare("SELECT rootpage FROM sqlite_schema WHERE type='table' AND name='messages'").get().rootpage,
    size:d.prepare('PRAGMA page_size').get().page_size,
  }));
  assert.ok(page>1 && page*size<=healthy.length);
  const damaged=Buffer.from(healthy);
  damaged.fill(0,(page-1)*size,page*size);
  fs.writeFileSync(core,damaged);
  assert.ok(db(core,d=>d.prepare('SELECT count(*) AS n FROM sqlite_schema').get().n)>0);
  await assert.rejects(start(async()=>assert.fail('served a project with internal damage')),new RegExp(id+'.*doctor','s'));
  assert.ok(doctor(['--deep'],1).issues.some(i=>i.kind==='integrity_failed'&&i.path==='projects/'+id+'/acom.db'));
  assert.deepEqual(fs.readFileSync(core),damaged);
  fs.writeFileSync(core,healthy);
  await start(async api=>{
    assert.equal((await api('/dashboard')).total,1);
    assert.equal(db(core,d=>d.prepare('SELECT text FROM messages').get().text),'saved-one');
  });
  assert.equal(doctor().unclean_shutdown,false);
});
