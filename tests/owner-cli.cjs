// Owner CLI/API parity, using disposable data and no provider credentials or turns.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const { spawn } = require('node:child_process');
const { DatabaseSync } = require('node:sqlite');
const { projectHome, attachGlobal } = require('./fixture-workspace.cjs');
const binary = fs.realpathSync(process.env.ACOM_BINARY || path.resolve(__dirname, '../target/debug/acom'));

async function fixture(run, serveArgs = []) {
  for (const client of ['claude','codex']) assert.ok(!fs.existsSync(path.join(path.dirname(binary),client)));
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'acom-owner-cli-'));
  for (const name of ['data','project','second','user','bin','codex','claude']) fs.mkdirSync(path.join(root,name));
  const home=path.join(root,'data');
  const env={...process.env,ACOM_HOME:home,HOME:path.join(root,'user'),PATH:path.join(root,'bin'),CODEX_HOME:path.join(root,'codex'),CLAUDE_CONFIG_DIR:path.join(root,'claude')};
  for (const key of ['ACOM_ID','ACOM_URL','CLAUDE_CODE_OAUTH_TOKEN','ANTHROPIC_API_KEY','OPENAI_API_KEY','CODEX_API_KEY']) delete env[key];
  const probe=net.createServer();
  await new Promise(resolve=>probe.listen(0,'127.0.0.1',resolve));
  const port=probe.address().port;
  await new Promise(resolve=>probe.close(resolve));
  const base=`http://127.0.0.1:${port}`;
  const server=spawn(binary,['serve','--port',String(port),...serveArgs],{cwd:root,env,stdio:['ignore','ignore','pipe']});
  let errors='', db;
  server.stderr.on('data',chunk=>errors+=chunk);
  const api=async(route,body,method=body===undefined?'GET':'POST')=>{
    const r=await fetch(base+route,{method,headers:{'Content-Type':'application/json'},body:body===undefined?undefined:JSON.stringify(body),signal:AbortSignal.timeout(10000)});
    return {status:r.status,value:await r.json()};
  };
  const cli=(args,{input='',extraEnv={},cwd=root}={})=>new Promise((resolve,reject)=>{
    const child=spawn(binary,['--server',base,...args],{cwd,env:{...env,...extraEnv},stdio:['pipe','pipe','pipe']});
    let stdout='',stderr='';
    child.stdout.on('data',chunk=>stdout+=chunk);child.stderr.on('data',chunk=>stderr+=chunk);
    const timeout=setTimeout(()=>{child.kill('SIGKILL');reject(Error(`CLI timed out: ${args.join(' ')}`));},15000);
    child.once('error',e=>{clearTimeout(timeout);reject(e);});
    child.once('close',code=>{clearTimeout(timeout);resolve({code,stdout,stderr});});
    child.stdin.on('error',()=>{}); child.stdin.end(input);
  });
  const ok=async(args,options)=>{
    const r=await cli(args,options);assert.equal(r.code,0,`${args.join(' ')}: ${r.stderr}`);
    try { return JSON.parse(r.stdout); } catch { throw Error(`Not one JSON response: ${r.stdout}`); }
  };
  try {
    const deadline=Date.now()+10000;
    for (;;) {
      try {if ((await api('/catalog')).status===200) break;} catch {}
      assert.equal(server.exitCode,null,errors);assert.ok(Date.now()<deadline,errors);
      await new Promise(r=>setTimeout(r,25));
    }
    const project=(await api('/projects',{path:path.join(root,'project')})).value;
    const second=(await api('/projects',{path:path.join(root,'second')})).value;
    db=new DatabaseSync(path.join(projectHome(home,project.id),'acom.db'));
    db.exec('PRAGMA busy_timeout=5000');
    db.exec(`INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at)
      VALUES(1,1,'Coordinator','Synthetic task','claude','synthetic','high','idle',0,0),
            (2,1,'Helper','Synthetic task','claude','synthetic','high','paused',1,0)`);
    const file=(name,value)=>{const p=path.join(root,name);fs.writeFileSync(p,typeof value==='string'?value:JSON.stringify(value));return p;};
    await run({api,cli,ok,file,project,second,db,base,root,env});
  } finally {
    db?.close();
    if(server.exitCode===null){server.kill('SIGTERM');await new Promise(resolve=>server.once('exit',resolve));}
    fs.rmSync(root,{recursive:true,force:true});
  }
}

test('startup hold can be released from one project or globally without resuming manual pauses', () => fixture(async ({cli,ok,api,project,second,root,db}) => {
  db.prepare("UPDATE agents SET pause_reason='user' WHERE id=2").run();
  const status = async id => (await api('/overview?project='+id)).value.startup_hold;
  assert.deepEqual(await status(project.id), {active:true, project_held:true});
  const missing = await cli(['release-hold','--current-project']);
  assert.notEqual(missing.code,0);
  assert.deepEqual(await status(second.id), {active:true, project_held:true});
  const local = await cli(['release-hold','--current-project'], {cwd:path.join(root,'project')});
  assert.equal(local.code,0,local.stderr);
  assert.ok(local.stdout.includes(`Automatic starts allowed for project ${project.id}`));
  assert.deepEqual(await status(project.id), {active:true, project_held:false});
  assert.deepEqual(await status(second.id), {active:true, project_held:true});
  assert.deepEqual(await ok(['--json','--project',project.id,'release-hold']), {active:true, project_held:false});
  assert.deepEqual(await ok(['--json','release-hold']), {active:false, project_held:false});
  assert.deepEqual(await status(second.id), {active:false, project_held:false});
  const manual = db.prepare('SELECT state,pause_reason FROM agents WHERE id=2').get();
  assert.equal(manual.state,'paused');
  assert.equal(manual.pause_reason,'user');
}, ['--hold']));

test('owner prompt-rule commands isolate projects, reject stale edits and preview the selected audience',()=>fixture(async({ok,cli,file,project,second})=>{
  const settings=(id,...args)=>['--project',id,'settings',...args];
  const empty=await ok(settings(project.id,'prompt-rules'));
  assert.equal(empty.rule_count,0);
  assert.equal(empty.rule_limit,128);
  const rules=[{occasions:['wake'],audience:{type:'agents',ids:[1]},text:'Pick up the saved checklist.'}];
  const saved=file('rules.json',rules);
  await ok(settings(project.id,'set-prompt-rules','--file',saved,'--version',empty.version));
  const retained=await ok(settings(project.id,'prompt-rules'));
  assert.equal(retained.rule_count,1);
  assert.equal(retained.agent_states['1'], 'idle');
  assert.deepEqual((await ok(settings(second.id,'prompt-rules'))).rules,[]);
  // A synthetic agent without a session receives the full first-turn briefing.
  const preview=id=>ok(settings(project.id,'prompt-preview','wake','--agent',id,'--max-bytes','65536'));
  const first=await preview('1');
  assert.match(first.builtin,/## Your task/);
  assert.equal(first.additions[0].text,rules[0].text);
  assert.deepEqual((await preview('2')).additions,[]);
  const stale=await cli(settings(project.id,'set-prompt-rules','--file',saved,'--version',empty.version));
  assert.notEqual(stale.code,0); assert.match(stale.stderr,/changed/i);
}));

test('owner configuration, permissions, scoped controls and structured output cross the real server boundary',()=>fixture(async({ok,cli,api,file,project,second,db})=>{
  const scoped=args=>['--project',project.id,...args];
  const settings=await ok(scoped(['settings','read']));
  assert.ok(settings.harnesses);
  const config=await ok(['config','create','Sample','--file',file('settings.json',settings)]);
  assert.equal(typeof config.id,'string');
  await ok(scoped(['settings','apply',config.id]));
  await ok(['config','rename',config.id,'Renamed']);
  assert.equal((await ok(['--json','config',config.id])).name,'Renamed');
  await ok(['config','update',config.id,'--file','-'],{input:JSON.stringify(settings)});
  const inUse=await cli(['--json','config','delete',config.id]);
  assert.notEqual(inUse.code,0);assert.match(JSON.parse(inUse.stderr).error,/used by/);
  await ok(scoped(['settings','custom','--file',file('custom.json',settings)]));
  await ok(['config','delete',config.id]);
  await ok(scoped(['settings','apply','default']));
  for(const args of [['config','rename','default','Different'],['config','update','default','--file','-'],['config','delete','default']]) {
    const r=await cli(['--json',...args],{input:JSON.stringify(settings)});assert.notEqual(r.code,0);assert.ok(JSON.parse(r.stderr).error);
  }
  const global=await ok(['global-settings','read']);
  await ok(['global-settings','set','--file','-'],{input:JSON.stringify(global)});
  const badJson=await cli(['--json','global-settings','set','--file','-'],{input:'{"usage_poll_secs":120,"usage_poll_secs":15,"metrics_sample_secs":5}'});
  assert.notEqual(badJson.code,0);assert.match(JSON.parse(badJson.stderr).error,/duplicate/);
  assert.deepEqual(await ok(['global-settings','read']),global);
  const permissions=await ok(scoped(['--json','permissions','1']));
  const grants=[{action:'close',scope:'launched',states:['idle','paused']}];
  const saved=await ok(scoped(['permissions','set','1','--version',permissions.version,'--file','-']),{input:JSON.stringify(grants)});
  assert.deepEqual(saved.grants,grants);
  const stale=await cli(scoped(['--json','permissions','revoke','1','--version',permissions.version]));
  assert.notEqual(stale.code,0);assert.match(JSON.parse(stale.stderr).error,/changed/);
  await ok(scoped(['permissions','revoke','1','--version',saved.version]));
  assert.deepEqual((await ok(scoped(['--json','permissions','1']))).grants,[]);
  for (const args of [['agents'],['agent','1'],['projects'],['configs'],['limits'],['threads'],['locks'],['activity'],['history'],['subscriptions','--agent','1']]) {
    const result=await ok(scoped(['--json',...args]));assert.equal(typeof result,'object');
  }
  const pause=await ok(scoped(['--json','pause-all']));
  assert.ok(pause.results.every(row=>row.project===project.id));
  assert.equal(db.prepare('SELECT state FROM agents WHERE id=1').get().state,'paused');
  const thread=await ok(scoped(['--json','thread','new','--title','Sample thread','--members','1']));
  const sent=await ok(scoped(['--json','send','--thread',String(thread.id),'Sample text']));
  assert.ok(sent.id>0);
  assert.match(sent.not_woken.find(entry=>entry.agent===1).reason,/paused/);
  assert.equal((await ok(scoped(['--json','read',String(sent.id)]))).text,'Sample text');
  const read=await ok(scoped(['--json','thread','read',String(thread.id)]));
  assert.equal(read.messages.items[0].id,sent.id);
  const search=await ok(scoped(['--json','messages','--id',String(sent.id)]));assert.equal(search.items[0].id,sent.id);
  const empty=await ok(['--project',second.id,'--json','agents']);assert.equal(empty.total,0);
  const rootReceipt=await cli(['--json','receipt','999999','--global']);assert.notEqual(rootReceipt.code,0);assert.doesNotMatch(rootReceipt.stderr,/isn't in an acom project/);
}));

test('keep-paused holds one agent through recovery and preserves queued work',()=>fixture(async({ok,api,project,second,db,env})=>{
  const scoped=args=>['--project',project.id,...args];
  const route=id=>`/p/${project.id}/agents/${id}/keep-paused`;
  const settings=await ok(scoped(['settings','read']));
  settings.auto_resume=false;
  const configure=()=>api(`/projects/${project.id}/config`,{custom:settings},'PUT');
  assert.equal((await configure()).status,200);
  attachGlobal(db,env.ACOM_HOME);
  db.exec(`UPDATE agents SET state='paused',pause_reason='limit',pause_from='idle',paused_at=123;
    INSERT INTO agent_continuations(agent_id,text) VALUES(1,'Continue after review');
    INSERT INTO agent_quota_blocks VALUES(1,'claude','limit');`);
  assert.equal((await api(route(1),{agent:2})).status,400);
  assert.equal((await api(`/p/${second.id}/agents/1/keep-paused`,{})).status,404);
  db.exec("CREATE TRIGGER reject_hold_log BEFORE INSERT ON activity WHEN NEW.what LIKE 'kept agent%' BEGIN SELECT RAISE(ABORT,'hold audit failed'); END;");
  assert.equal((await api(route(1),{})).status,500);
  assert.deepEqual({...db.prepare('SELECT pause_reason,paused_by FROM agents WHERE id=1').get()},{pause_reason:'limit',paused_by:null});
  db.exec('DROP TRIGGER reject_hold_log');
  const result=await ok(scoped(['--json','keep-paused','1']));
  assert.deepEqual(result,{id:1,state:'paused',pause_reason:'user'});
  assert.deepEqual({...db.prepare('SELECT state,pause_reason,pause_from,paused_at,paused_by FROM agents WHERE id=1').get()},
    {state:'paused',pause_reason:'user',pause_from:'idle',paused_at:123,paused_by:'user'});
  assert.equal(db.prepare('SELECT win FROM agent_quota_blocks WHERE agent_id=1').get().win,'limit');
  assert.equal((await api(route(1),{})).status,409);
  assert.equal(db.prepare("SELECT count(*) n FROM events WHERE agent=1 AND kind='agent.pause-held' AND actor='user'").get().n,1);
  db.exec("INSERT OR REPLACE INTO global.usage(provider,win,used_pct,at) VALUES('claude','five_hour',5,unixepoch())");
  settings.auto_resume=true;
  assert.equal((await configure()).status,200);
  const state=id=>db.prepare('SELECT state FROM agents WHERE id=?').get(id).state;
  const deadline=Date.now()+10000;
  while(state(2)==='paused' && Date.now()<deadline) await new Promise(r=>setTimeout(r,50));
  assert.equal(state(2),'idle');
  assert.equal((await api(route(2),{})).status,409);
  assert.equal(state(1),'paused');
  assert.equal(db.prepare('SELECT text FROM agent_continuations WHERE agent_id=1').get().text,'Continue after review');
  await ok(scoped(['--json','resume','1']));
  assert.equal(state(1),'idle');
  assert.match(db.prepare('SELECT blocked FROM agent_continuations WHERE agent_id=1').get().blocked,/no longer allowed/);
}));

test('new owner workflows reject invalid inputs without changing state, maintenance previews do not delete',()=>fixture(async({ok,cli,api,file,project,db})=>{
  const scoped=args=>['--project',project.id,...args];
  const initial=db.prepare('SELECT count(*) AS n FROM agents').get().n;
  const invalid=await cli(scoped(['--json','launch','--task','Synthetic task','--grants-file','-']),{input:JSON.stringify([{action:'delete',scope:'project',states:['idle']}])});
  assert.notEqual(invalid.code,0);assert.equal(db.prepare('SELECT count(*) AS n FROM agents').get().n,initial);
  const duplicate=await cli(scoped(['--json','launch','--task','Synthetic task','--grants-file','-']),{input:'[{"action":"close","action":"pause","scope":"project","states":["idle"]}]'});
  assert.notEqual(duplicate.code,0);assert.match(JSON.parse(duplicate.stderr).error,/duplicate/);
  const noTask=await cli(scoped(['launch','--grants-file','-']),{input:'[]'});assert.notEqual(noTask.code,0);assert.match(noTask.stderr,/--task/);
  const grants=[{action:'close',scope:'launched',states:['idle']},{action:'lock-enable',scope:'project'}];
  // Missing provider binary intentionally fails startup, leaving the committed identity/grants visible.
  const launch=await cli(scoped(['--json','launch','--task','Synthetic task','--grants-file','-']),{input:JSON.stringify(grants)});
  assert.notEqual(launch.code,0);
  const launched=db.prepare('SELECT id,state FROM agents ORDER BY id DESC LIMIT 1').get();
  assert.ok(launched.id>2,launch.stderr);assert.equal(launched.state,'crashed');
  assert.deepEqual((await ok(scoped(['--json','permissions',String(launched.id)]))).grants,grants);
  const disk=await ok(scoped(['storage','read']));assert.ok(disk.bytes);
  const allDisk=await ok(['storage','read','--all-projects']);assert.ok(allDisk.bytes);
  await ok(scoped(['--json','pause-all']));
  const cleanupDeadline=Date.now()+10000;
  for (;;) {
    const agents=await Promise.all([1,2,launched.id].map(async id=>(await api(`/p/${project.id}/agents/${id}`)).value));
    if(agents.every(agent=>agent.stopping===false))break;
    assert.ok(Date.now()<cleanupDeadline,'paused workers did not finish cleanup');
    await new Promise(resolve=>setTimeout(resolve,25));
  }
  await ok(scoped(['storage','cleanup','logs']));
  const selection={series:[{entity:'agent:1',metric:'total_tokens',kind:'counter'}],from:0,to:2000000000};
  const selectionFile=file('selection.json',selection);
  await ok(scoped(['metrics','maintain','clear','--selection-file',selectionFile]));
  await ok(scoped(['metrics','maintain','downsample','--selection-file',selectionFile,'--resolution-secs','60']));
  await ok(scoped(['metrics','series']));
  await ok(scoped(['metrics','summary']));
  await ok(scoped(['metrics','samples','--entity','all','--metric','total_tokens']));
  await ok(['metrics','--global','series']);
  const invalidMetric=await cli(scoped(['--json','metrics','samples','--entity','all','--metric','made_up']));
  assert.notEqual(invalidMetric.code,0);assert.match(JSON.parse(invalidMetric.stderr).error,/unknown metric/);
  const wrongScope=await cli(scoped(['storage','read','--all-projects']));assert.notEqual(wrongScope.code,0);
  const unauthorized=await cli(['global-settings','set','--file','-'],{input:'{}',extraEnv:{ACOM_ID:'1'}});
  assert.notEqual(unauthorized.code,0);
}));

test('the manual’s preference and grant examples work in a project, and stale edits leave settings intact',()=>fixture(async({ok,cli,root,db})=>{
  const cwd=path.join(root,'project');
  const read=(...args)=>ok(['preferences','2',...args],{cwd});
  const previous=await read();
  const guidance={occasions:['wake'],text:'Check the handoff.'};
  const initial=await read('--set',JSON.stringify({guidance}),'--if-version',previous.version);
  const {usage}=await ok(['--json','usage','preferences']);
  const patch=usage.match(/acom preferences 2 --set '([^']+)' --if-version VERSION/)[1];
  const saved=await read('--set',patch,'--if-version',initial.version);
  assert.equal(saved.agent,2);
  assert.deepEqual(saved.effective_wake.value,{tags:['review']});
  assert.deepEqual(saved.guidance.value,guidance);
  const clear='{"wake":null}';
  const stale=await cli(['preferences','2','--set',clear,'--if-version',initial.version],{cwd});
  assert.notEqual(stale.code,0);
  assert.match(stale.stderr,/preferences changed/);
  assert.deepEqual(await read(),saved);
  const cleared=await read('--set',clear,'--if-version',saved.version);
  assert.equal(cleared.wake,undefined);
  assert.deepEqual(cleared.guidance.value,guidance);

  const grants=await ok(['--json','usage','grants']);
  const json=grants.usage.match(/```json\n([\s\S]+?)\n```/)[1];
  assert.deepEqual(JSON.parse(json),[{action:'pause',scope:'launched',states:['working']}]);
  fs.writeFileSync(path.join(cwd,'grants.json'),json);
  // Exercise the real file and validation path without starting a provider.
  const queued=await ok(['--json','launch','--name','Lead','--task','Coordinate the review',
    '--grants-file','grants.json','--not-before',String(Math.floor(Date.now()/1000)+3600)],{cwd});
  assert.ok(queued.schedule>0);
  assert.equal(db.prepare('SELECT count(*) AS n FROM agents').get().n,2);
}));

test('offline topics match the Markdown sections and find text outside the titles', t => {
  const {spawnSync} = require('node:child_process');
  const root = fs.mkdtempSync(path.join(os.tmpdir(),'acom-manual-'));
  t.after(()=>fs.rmSync(root,{recursive:true,force:true}));
  const env = {HOME:root, ACOM_HOME:path.join(root,'absent'), ACOM_URL:'http://127.0.0.1:1', PATH:''};
  const cli = (...args) => spawnSync(binary,['usage',...args],{env,cwd:root,encoding:'utf8',timeout:5000});
  const read = (...args) => {
    const result=cli(...args);
    assert.equal(result.status,0,result.stderr);
    return result.stdout;
  };
  const source=fs.readFileSync(path.join(__dirname,'../docs/usage.md'),'utf8');
  const tokens=require('../src/vendor/markdown-it-15.0.3.min.js')().parse(source,{});
  const sections=tokens.flatMap((token,i)=>{
    if(token.type!=='heading_open' || !['h2','h3'].includes(token.tag))return [];
    const title=tokens[i+1].content;
    return [{title,id:title.toLowerCase().replaceAll(',','').replaceAll(' ','-'),line:token.map[0]}];
  });
  const {topics}=JSON.parse(read('--list','--json'));
  assert.deepEqual(topics,sections.map(({title,id})=>({title,id})));
  const lines=source.split('\n');
  for(const [i,{id,line}] of sections.entries()) {
    const expected=lines.slice(line,sections[i+1]?.line).join('\n').trimEnd()+'\n';
    assert.equal(read(id),expected,id);
  }
  assert.match(read('--list'),/start-here/);
  assert.match(read('start'),/^## Start here\n/);
  assert.equal(JSON.parse(read('--json','THREADS')).usage,read('threads-and-messages'));
  assert.match(read('--list','restore-registry'),/check-an-installation-after-a-crash/);
  assert.doesNotMatch(read('--list','restore-registry'),/finding-agents/);
  assert.match(read('--list','--','--if-version'),/agent-preferences/);
  assert.deepEqual(JSON.parse(read('--list','zzunmatchedtopic','--json')),{topics:[]});
  for (const input of ['','  ','zzunmatchedtopic','recovery']) {
    const result=cli('--json',input);
    assert.notEqual(result.status,0);
    assert.equal(result.stdout,'');
    const {error}=JSON.parse(result.stderr);
    assert.match(error,/usage --list/);
    if(input==='recovery')assert.match(error,/crash-recovery/);
  }
  assert.deepEqual(fs.readdirSync(root),[]);
});

test('user guide, API reference and command help work offline without creating state',()=>{
  const {spawnSync}=require('node:child_process');
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'acom-owner-offline-'));
  const env={...process.env,ACOM_HOME:path.join(root,'absent'),PATH:''};
  delete env.ACOM_ID;delete env.ACOM_URL;
  try {
    const guide=spawnSync(binary,['guide'],{env,encoding:'utf8',timeout:5000});
    assert.equal(guide.status,0,guide.stderr);
    assert.equal(guide.stdout,fs.readFileSync(path.join(__dirname,'../src/guide.md'),'utf8'));
    assert.match(guide.stdout,/Never call its HTTP API directly or run user commands/);
    assert.match(guide.stdout,/report the gap rather than bypassing the CLI/);
    const expected=fs.readFileSync(path.join(__dirname,'../docs/usage.md'),'utf8');
    for(const agent of [false,true]) {
      const guideEnv=agent?{...env,ACOM_ID:'7',ACOM_URL:'http://127.0.0.1:1/p/11111111-1111-4111-8111-111111111111'}:env;
      const usage=spawnSync(binary,['usage'],{env:guideEnv,encoding:'utf8',timeout:5000});
      assert.equal(usage.status,0,usage.stderr);
      assert.equal(usage.stdout,expected);
      const json=spawnSync(binary,['--json','usage'],{env:guideEnv,encoding:'utf8',timeout:5000});
      assert.equal(json.status,0,json.stderr);
      assert.deepEqual(JSON.parse(json.stdout),{usage:expected});
    }
    const api=spawnSync(binary,['--json','api'],{env,encoding:'utf8'});
    assert.equal(api.status,0,api.stderr);
    assert.match(JSON.parse(api.stdout).api,/GET \/watch/);
    for (const route of ['/metrics/projects','/metrics/maintenance','/metrics/reset','/assets/ui-navigation.js','POST /release-hold','GET /help','GET /assets/user-guide.md']) {
      assert.ok(JSON.parse(api.stdout).api.includes(route), `Missing API route: ${route}`);
    }
    assert.match(JSON.parse(api.stdout).api,/user\/developer reference/);
    assert.match(JSON.parse(api.stdout).api,/Agents must use acom CLI commands only, never direct HTTP calls or user commands/);
    for(const args of [['--help'],['usage','--help'],['watch','--help'],['settings','--help'],['config','--help'],['permissions','set','--help'],['preferences','--help'],['metrics','samples','--help'],['project','export','--help'],['launch','--help']]) {
      const help=spawnSync(binary,args,{env,encoding:'utf8'});
      assert.equal(help.status,0,help.stderr);assert.ok(help.stdout.length>0);
      if(args.length===1) {
        assert.match(help.stdout,/Agents must use acom CLI commands only, never direct HTTP calls or user commands/);
        for(const option of ['--restore-registry','--export-project','--message-tag','--context-above','--tag','--preferences']) {
          assert.ok(help.stdout.includes(option), 'Missing from help: '+option);
        }
        assert.doesNotMatch(help.stdout,/Owner controls may require delegated permission when used by agents/);
      }
      if(args[1]==='export') assert.match(help.stdout,/\.tar\.zst/);
      if(args[0]==='preferences') {
        assert.match(help.stdout,/AGENT_ID/);
        assert.match(help.stdout,/--set <JSON>/);
        assert.match(help.stdout,/--if-version <VERSION>/);
        assert.match(help.stdout,/acom usage preferences/);
      }
      if(args[0]==='launch') {
        assert.match(help.stdout,/stdin/);
        assert.match(help.stdout,/acom usage grants/);
      }
    }
    for (const args of [['serve','--hold'],['release-hold']]) {
      const denied=spawnSync(binary,args,{env:{...env,ACOM_ID:'7'},encoding:'utf8',timeout:5000});
      assert.notEqual(denied.status,0);
      assert.match(denied.stderr,/command is for the user/);
    }
    const invalid=spawnSync(binary,['--json','settings','made-up'],{env,encoding:'utf8'});
    assert.equal(invalid.status,2);assert.ok(JSON.parse(invalid.stderr).error);
    assert.equal(fs.existsSync(env.ACOM_HOME),false);
  } finally {fs.rmSync(root,{recursive:true,force:true});}
});

test('the issues directory is owner-only, validates scope and keeps empty reads cheap',()=>fixture(async({api,cli,ok,project,base})=>{
  const help=await cli(['--help']);
  assert.equal(help.code,0);
  assert.match(help.stdout,/\bissues list\b/);
  assert.match(help.stdout,/\bissues acknowledge\b.*--version/);
  const all=await ok(['issues','list']);
  assert.deepEqual(all.items,[]);
  assert.deepEqual(all.counts,{open:0,acknowledged:0,resolved:0,all:0});
  assert.deepEqual((await api('/issues/summary')).value,all.counts);
  assert.deepEqual(await ok(['--project',project.id,'issues','list','--agent-id','1','--state','all']), (await api('/issues?project='+project.id+'&agent_id=1&state=all')).value);
  const poll=await api('/issues?since='+all.revision);
  assert.equal(poll.value.unchanged,true);
  assert.equal((await api('/issues?state=resolved&revision='+all.revision)).status,409);
  for(const suffix of ['?state=invalid','?agent_id=1','?project=000','?agent_id=0&project='+project.id,'?limit=0','?state=open&state=open','?via=1','/summary?unknown=1']){
    assert.equal((await api('/issues'+suffix)).status,400,suffix);
  }
  for(const body of [{},{version:0},{version:null},{version:'1'},{version:1,agent:1}]){
    assert.equal((await api('/issues/1/acknowledge',body)).status,400);
  }
  assert.equal((await api('/issues/1/acknowledge',{version:1})).status,404);
  assert.notEqual((await cli(['issues','list'],{extraEnv:{ACOM_ID:'1',ACOM_URL:base+'/p/'+project.id}})).code,0);
  assert.deepEqual(await ok(['issues','list']),all);
}));

test('missing provider on a direct wake preserves the sent message and records a visible startup failure',()=>fixture(async({ok,project,db})=>{
  const scoped=(...args)=>ok(['--project',project.id,'--json',...args]);
  const thread=await scoped('thread','new','--title','Wake attempt','--members','1');
  const sent=await scoped('send','--thread',String(thread.id),'Saved despite a failed start');
  assert.match(sent.not_woken.find(entry=>entry.agent===1).reason,/message saved/i);
  assert.equal(db.prepare('SELECT state FROM agents WHERE id=1').get().state,'crashed');
  assert.equal((await scoped('read',String(sent.id))).text,'Saved despite a failed start');
  const issues=await scoped('issues','list','--agent-id','1');
  assert.ok(issues.items.some(item=>item.code==='agent.start'&&item.details.phase==='message'));
}));
