// API, CLI and process regressions; the fake harness never calls a model provider.
// cargo build && node --test tests/server.cjs
// ACOM_BROWSER_TEST=1 node --test tests/server.cjs also drives the real page.
// ACOM_FOLLOWUP_TEST_ONLY=1 runs the continuation/replacement subset.
// ACOM_WAIT_RESTART_TEST_ONLY=1 runs foreground wait/graceful restart coverage.
// ACOM_CORE_TEST_ONLY=1 skips the separately runnable lifecycle subsets.
const { test } = require('node:test');
const { launchBrowser, clipboardPermissions } = require('./browser.cjs');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const http = require('node:http');
const { DatabaseSync } = require('node:sqlite');
const { spawn, spawnSync } = require('node:child_process');
const binary = process.env.ACOM_BINARY || path.resolve(__dirname, '../target/debug/acom');
const {scoped,projectHome,attachGlobal}=require('./fixture-workspace.cjs');
const startupDiagnostic={type:'item.completed',item:{id:'item_0',type:'error',message:'`--dangerously-bypass-hook-trust` is enabled. Enabled hooks may run without review for this invocation.'}};
const resumeWarning="Commands may be partial. Unsaved work may be lost. Don't wait for old tools or monitors. Check outputs and external jobs before retrying. Previous locks released. Reacquire required locks before protected work.";
function assertResumeWarning(prompt,guidance) {
  assert.equal(prompt.split(resumeWarning).length-1,1,'the mandatory interruption warning is delivered exactly once');
  assert.match(prompt,/\[acom\] Previous turn interrupted[^\n]*\. Resumed at \d\d:\d\d(?: after an error)?\./);
  if(!guidance) {assert.doesNotMatch(prompt,/## Guidance\n\n(?:\s*##|$)/);return;}
  const heading=`## Guidance\n\n${guidance}`;
  const warningAt=prompt.indexOf(resumeWarning), guidanceAt=prompt.indexOf(heading,warningAt);
  assert.ok(guidanceAt>warningAt,'mandatory warning comes before custom Guidance');
}

// These lifecycle tests inspect complete fixture state. Follow the bounded API
// explicitly; raw envelope and byte-budget assertions live in pagination.cjs.
async function fixtureRead(base, method, route, body, status=200, project, retries=3) {
  const requested = new URL(project ? scoped(route,project,body) : route, base);
  const localPath=requested.pathname.replace(/^\/p\/[^/]+/,'');
  const localProject=/^\/p\/([^/]+)/.exec(requested.pathname)?.[1] ?? project;
  const read = async (url, method='GET', body, status=200) => {
    const response = await fetch(url, {method, headers:{'Content-Type':'application/json'}, ...(body === undefined || body === null ? {} : {body:JSON.stringify(body)})});
    const value = await response.json();
    if (retries && method==='GET' && status===200 && url!==requested && url.searchParams.has('revision')
        && response.status===409 && value.error==='collection changed; restart paging without a cursor') return null;
    assert.equal(response.status, status, `${method} ${url}: ${JSON.stringify(value)}`);
    return value;
  };
  let value = await read(requested, method, body, status);
  if (method !== 'GET' || status !== 200 || /^\/agents\/\d+\/log$/.test(localPath)) return value;
  const fullRecord = async (url, value) => {
    if (!value.truncated || value.next_offset !== 0) return value;
    let offset=0, serialized='';
    for (let count=0; count<10000; count++) {
      const next = new URL(url);
      next.searchParams.set('offset', offset);
      next.searchParams.set('version', value.version);
      next.searchParams.set('max_bytes', 65536);
      const chunk = await read(next);
      serialized += chunk.chunk;
      if (!chunk.has_more) return JSON.parse(serialized);
      assert.ok(chunk.next_offset > offset, 'record chunks must advance');
      offset = chunk.next_offset;
    }
    throw Error('record traversal did not terminate');
  };
  value = await fullRecord(requested, value);
  if (Array.isArray(value.items)) {
    const items = [...value.items];
    let page=value;
    while (page.has_more) {
      const next = new URL(requested);
      if(page.next_cursor!=null)next.searchParams.set('cursor',page.next_cursor);
      else {
        const direction = page.next_after == null ? 'before' : 'after';
        next.searchParams.delete(direction === 'before' ? 'after' : 'before');
        next.searchParams.set(direction, page[`next_${direction}`]);
        next.searchParams.set('through', value.through);
      }
      next.searchParams.set('revision', value.revision);
      page = await read(next);
      // Activity or a tick can invalidate a directory between two reads.
      // Discard the entire partial snapshot, including its high-water mark.
      if (page===null) return fixtureRead(base,method,route,body,status,project,retries-1);
      assert.ok(page.items.length > 0, 'collection pages must advance');
      items.push(...page.items);
    }
    const collection=localPath.split('/')[1];
    for (let index=0; index<items.length; index++) {
      if (!items[index].truncated) continue;
      const detailPath=collection === 'inbox' ? `/messages/${items[index].id}` : `/${collection}/${items[index].id}`;
      const detail = new URL(localProject ? scoped(detailPath,localProject) : detailPath, base);
      const agent=requested.searchParams.get('agent') || (collection === 'inbox' ? localPath.split('/')[2] : null);
      if (agent !== null) detail.searchParams.set('agent',agent);
      items[index]=await fullRecord(detail,await read(detail));
    }
    return items.sort((a,b)=>typeof a.id==='string' ? a.id.localeCompare(b.id) : a.id-b.id);
  }
  if (/^\/threads\/\d+$/.test(localPath) && value.messages?.items) {
    const next = new URL(requested);
    next.searchParams.delete('before'); next.searchParams.set('after',0);
    next.searchParams.set('limit',200); next.searchParams.set('max_bytes',65536);
    let page=(await read(next)).messages;
    const messages=[...page.items], through=page.through;
    while (page.has_more) {
      next.searchParams.set('after',page.next_after); next.searchParams.set('through',through);
      page=(await read(next)).messages;
      assert.ok(page.items.length > 0, 'message pages must advance');
      messages.push(...page.items);
    }
    for (let index=0; index<messages.length; index++) {
      if (!messages[index].truncated) continue;
      const detail = new URL(scoped(`/messages/${messages[index].id}`,localProject),base);
      if (requested.searchParams.has('agent')) detail.searchParams.set('agent',requested.searchParams.get('agent'));
      messages[index]=await fullRecord(detail,await read(detail));
    }
    value.messages=messages;
  }
  if (requested.pathname === '/overview' && !value.unchanged) {
    const project=value.project?.id;
    const scope=project == null ? '' : `?project=${project}`;
    const [projects,agents,threads,locks,configs,settings]=await Promise.all([
      fixtureRead(base,'GET','/projects'), project ? fixtureRead(base,'GET','/agents'+scope,undefined,200,project) : [],
      project ? fixtureRead(base,'GET','/threads'+scope,undefined,200,project) : [], project ? fixtureRead(base,'GET','/locks'+scope,undefined,200,project) : [],
      fixtureRead(base,'GET','/configs'), project ? fixtureRead(base,'GET','/settings'+scope,undefined,200,project) : (await fixtureRead(base,'GET','/configs/default')).settings,
    ]);
    Object.assign(value,{projects,agents,threads,locks,configs,settings});
  }
  return value;
}

async function until(check, label, timeout = 10000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const result = await check();
    if (result) return result;
    await new Promise(resolve => setTimeout(resolve, 25));
  }
  throw new Error(`Timed out: ${label}`);
}

async function freePort() {
  const probe=net.createServer();
  await new Promise(resolve=>probe.listen(0,'127.0.0.1',resolve));
  const port=probe.address().port;
  await new Promise(resolve=>probe.close(resolve));
  return port;
}

test('fixture collection reads discard stale pages and bound retries to the documented conflict',async t=>{
  let calls=0;
  const expired=()=>Response.json({error:'collection changed; restart paging without a cursor'},{status:409});
  const first=()=>Response.json({items:[{id:++calls}],revision:String(calls),through:calls,next_before:calls,has_more:true});
  const fetchMock=t.mock.method(globalThis,'fetch',async url=>{
    if(!url.searchParams.has('revision'))return first();
    if(calls===1)return expired();
    assert.equal(url.searchParams.get('through'),'2');
    assert.equal(url.searchParams.get('revision'),'2');
    return Response.json({items:[{id:1}],has_more:false});
  });
  const read=()=>fixtureRead('http://fixture.invalid','GET','/agents');
  assert.deepEqual(await read(),[{id:1},{id:2}]);
  calls=0;
  fetchMock.mock.mockImplementation(async url=>url.searchParams.has('revision')?expired():first());
  await assert.rejects(read,/collection changed/);
  assert.equal(calls,4);
  calls=0;
  fetchMock.mock.mockImplementation(async url=>url.searchParams.has('revision')?Response.json({error:'different conflict'},{status:409}):first());
  await assert.rejects(read,/different conflict/);
  assert.equal(calls,1);
});

test('CLI rejects port zero before creating server state', () => {
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'acom-invalid-port-'));
  const home=path.join(root,'state');
  const env={...process.env,ACOM_HOME:home,CODEX_HOME:path.join(root,'codex'),CLAUDE_CONFIG_DIR:path.join(root,'claude'),PATH:''};
  delete env.CLAUDE_CODE_OAUTH_TOKEN; delete env.ACOM_ID; delete env.ACOM_URL;
  try {
    const result=spawnSync(binary,['serve','--port','0'],{env,encoding:'utf8',timeout:1000});
    assert.equal(result.error,undefined,'invalid input must fail without starting a server');
    assert.notEqual(result.status,0);
    assert.match(result.stderr,/invalid value.*0/);
    assert.equal(fs.existsSync(home),false);
  } finally {fs.rmSync(root,{recursive:true,force:true});}
});

test('CLI paths and agent details use caller context; negative API actors cannot write', async t => {
  const executableDir=path.dirname(fs.realpathSync(binary));
  for(const client of ['codex','claude']) assert.equal(fs.existsSync(path.join(executableDir,client)),false,`${client} must not shadow the empty fixture PATH`);
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'acom-caller-context-'));
  const home=path.join(root,'state'), serverCwd=path.join(root,'server'), clientCwd=path.join(root,'client');
  const emptyBin=path.join(root,'empty-bin');
  for(const dir of [home,serverCwd,clientCwd,emptyBin,path.join(serverCwd,'child'),path.join(clientCwd,'child')]) fs.mkdirSync(dir,{recursive:true});
  const env={...process.env,ACOM_HOME:home,CODEX_HOME:path.join(root,'codex'),CLAUDE_CONFIG_DIR:path.join(root,'no-credentials'),PATH:emptyBin};
  for(const key of ['ACOM_ID','ACOM_URL','CLAUDE_CODE_OAUTH_TOKEN','ANTHROPIC_API_KEY','OPENAI_API_KEY']) delete env[key];
  const url=`http://127.0.0.1:${await freePort()}`;
  const server=spawn(binary,['serve','--port',new URL(url).port],{cwd:serverCwd,env,stdio:['ignore','ignore','pipe']});
  let errors=''; server.stderr.on('data',chunk=>errors+=chunk);
  let selectedProject;
  const api=(method,route,body,status=200)=>fixtureRead(url,method,route,body,status,selectedProject);
  const cli=(args,extra={})=>spawnSync(binary,args,{cwd:clientCwd,env:{...env,...extra},encoding:'utf8'});
  try {
    await until(async()=>{
      if(server.exitCode!==null) throw Error(`Server exited: ${errors}`);
      try{return (await fetch(url+'/overview')).ok;}catch{return false;}
    },'caller-context server startup');
    const added=cli(['project','add','child']);
    assert.equal(added.status,0,added.stderr);
    const projects=await api('GET','/projects');
    assert.equal(projects.length,1);
    assert.equal(projects[0].path,path.join(clientCwd,'child'),'relative paths belong to the CLI caller, even when the server has the same child name');
    const a=await api('POST','/projects',{path:clientCwd}), b=await api('POST','/projects',{path:serverCwd});
    selectedProject=a.id;
    const db=new DatabaseSync(path.join(projectHome(home,a.id),'acom.db'));attachGlobal(db,home);
    try {
      const insert=db.prepare('INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(?,?,?,?,?,?,?,?,?,?)');
      insert.run(1,1,'local agent','local task','codex','gpt-6-sol','medium','closed',0,0);
      insert.run(3,1,'local peer','peer task','codex','gpt-6-sol','medium','closed',0,0);
    } finally {db.close();}
    const foreignDb=new DatabaseSync(path.join(projectHome(home,b.id),'acom.db'));attachGlobal(foreignDb,home);
    try{foreignDb.prepare("INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(2,1,'foreign agent','foreign private task','codex','gpt-6-sol','medium','closed',0,0)").run();}finally{foreignDb.close();}
    const actor={ACOM_ID:'1',ACOM_URL:`${url}/p/${a.id}`};
    const local=cli(['agent','1'],actor);
    assert.equal(local.status,0,local.stderr); assert.match(local.stdout,/local task/);
    const peer=cli(['agent','3'],actor);
    assert.equal(peer.status,0,peer.stderr); assert.match(peer.stdout,/peer task/);
    const foreign=cli(['agent','2'],actor);
    assert.equal(foreign.status,1); assert.match(foreign.stderr,/no agent 2/);
    assert.doesNotMatch(foreign.stdout,/foreign private task/);
    assert.notEqual(cli(['agent','2']).status,0,'an owner local ID must not fall back to another project');
    const user=cli(['agent','2'],{ACOM_URL:`${url}/p/${b.id}`});
    assert.equal(user.status,0,user.stderr); assert.match(user.stdout,/foreign private task/);
    assert.equal((await api('GET','/agents/1?agent=1')).id,1);
    assert.equal((await api('GET','/agents/3?agent=1')).id,3);
    await api('GET','/agents/2?agent=1',null,404);
    await api('GET','/agents/2?agent=99999',null,404);
    assert.equal((await api('GET',`/p/${b.id}/agents/2?agent=0`)).id,2);
    for (const duration of ['9223372036854775807s','18446744073709551615s']) {
      const excessiveWait=cli(['lock','acquire','unused','--wait',duration],actor);
      assert.notEqual(excessiveWait.status,0);
      assert.match(excessiveWait.stderr,/lock wait is too long/);
    }
    for (const wait of [null,-1,0.5,'5',{}]) {
      const error=await api('POST','/locks/acquire',{agent:1,name:'unused',wait},400);
      assert.match(error.error,/lock wait must be a nonnegative whole number/);
    }
    assert.equal((await api('GET','/agents/1')).state,'closed','invalid waits leave the server and agent unchanged');
    const thread=await api('POST','/threads',{project:a.id,title:'Invalid actor must not join'});
    const before=await api('GET',`/threads/${thread.id}`);
    for (const identity of ['', 'not-an-id', '0', '-7', '1.5', '9223372036854775808']) {
      for (const args of [['agent','2'], ['send','--thread',String(thread.id),'must not be sent as user']]) {
        const invalid=cli(args,{ACOM_ID:identity});
        assert.notEqual(invalid.status,0,`invalid ACOM_ID ${JSON.stringify(identity)} must not become the user`);
        assert.match(invalid.stderr,/ACOM_ID.*positive.*integer/);
        assert.doesNotMatch(invalid.stdout,/foreign private task|sent #/);
      }
    }
    assert.deepEqual(await api('GET',`/threads/${thread.id}`),before,'invalid CLI identities cannot post as the user');
    await api('POST','/messages',{agent:-7,thread:thread.id,text:'ghost author'},400);
    assert.deepEqual(await api('GET',`/threads/${thread.id}`),before,'invalid sender cannot create messages, membership events or unread counts');
    await api('POST','/threads',{agent:-7,project:a.id,title:'ghost creator'},400);
    await api('POST','/agents',{agent:-7,project:a.id,harness:'codex',task:'No process may start'},400);
    await api('POST','/agent-config',{agent:-7,id:1,effort:'high'},400);
    await api('POST','/projects',{via:-7,path:clientCwd},400);
    await api('GET','/agents/2?agent=-7',null,400);
    assert.equal((await api('GET','/agents')).length,2);
    assert.equal((await api('GET','/threads')).length,1);
    assert.equal((await api('GET','/agents/1')).effort,'medium');
    await t.test('preview leaves output logs in place and confirmed cleanup reports the recoverable batch',async()=>{
      const logs=path.join(projectHome(home,a.id),'logs'),log=path.join(logs,'3.err');
      fs.mkdirSync(logs,{recursive:true});fs.writeFileSync(log,'fixture log',{flag:'wx'});
      const cleanup=(confirm,permanent=false)=>api('POST',`/projects/${a.id}/cleanup`,{category:'logs',confirm,permanent});
      assert.ok((await cleanup(false)).files>=1);assert.equal(fs.readFileSync(log,'utf8'),'fixture log');
      const moved=await cleanup(true);const batch=moved.recoverable_at;
      assert.equal(path.dirname(batch),path.join(home,'trash'));
      assert.ok(path.basename(batch).startsWith(`${a.id}-logs-`),'the batch identifies the owning project and captured category');
      assert.equal(fs.existsSync(log),false);
      const retained=path.join(batch,'3.err');assert.equal(fs.readFileSync(retained,'utf8'),'fixture log');
      fs.copyFileSync(retained,log,fs.constants.COPYFILE_EXCL);
      assert.equal((await cleanup(true,true)).deleted,true);
      assert.equal(fs.existsSync(log),false);
      assert.equal(fs.readFileSync(retained,'utf8'),'fixture log','a new permanent cleanup preserves earlier trash batches');
    });
    await t.test('conditional settings writes reject stale or malformed snapshots before making changes',async()=>{
      const intervals=await api('GET','/global-settings'), next={...intervals,usage_poll_secs:45};
      await api('PUT','/global-settings',{settings:next,if_settings:intervals});
      await api('PUT','/global-settings',{settings:{...intervals,metrics_sample_secs:15},if_settings:intervals},409);
      for(const invalid of [null,{}, {...next,unknown:1}, {...next,usage_poll_secs:0}])
        await api('PUT','/global-settings',{settings:intervals,if_settings:invalid},400);
      assert.deepEqual(await api('GET','/global-settings'),next);
      await api('PUT','/global-settings',{settings:intervals,if_settings:next});

      const saved={model:'gpt-6-sol',effort:'medium'}, newer={...saved,effort:'high'};
      await api('POST','/agent-config',{id:1,...newer,if_config:saved});
      await api('POST','/agent-config',{id:1,...saved,if_config:saved},409);
      for(const invalid of [null, {model:saved.model}, {...newer,unknown:true}, {...newer,effort:' '}])
        await api('POST','/agent-config',{id:1,...saved,if_config:invalid},400);
      assert.equal((await api('GET','/agents/1')).effort,'high');
      await api('POST','/agent-config',{id:1,...saved,if_config:newer});
    });
    await t.test('server validates request boundaries before business-state changes',async()=>{
      await api('POST',`/threads/${thread.id}/members`,{members:['1']});
      assert.ok((await api('POST',`/threads/${thread.id}/members`,{members:[3]})).members.includes(3),'numeric member IDs remain valid selectors');
      const message=await api('POST','/messages',{thread:thread.id,text:'Keep this message unhandled'});
      const snapshot=()=>{
        const connection=new DatabaseSync(path.join(projectHome(home,a.id),'acom.db'));attachGlobal(connection,home);
        try {
          connection.exec('PRAGMA busy_timeout=5000');
          return Object.fromEntries([
            'projects','configs','agents','threads','thread_access','thread_owners','members',
            'member_intervals','messages','marks','locks','notices','events','activity',
            'summary_cursors','update_deliveries','wait_watch_cursors','subscriptions',
          ].map(table=>[table,connection.prepare(`SELECT * FROM ${table} ORDER BY rowid`).all()]));
        } finally {connection.close();}
      };
      const settings=(await api('GET','/configs/default')).settings;
      const malformedSettings=[
        value=>{value.typo=true;},
        value=>{value.prompts.resuem='typo';},
        value=>{value.harnesses.codex.typo=true;},
        value=>{value.limits.active.typo=1;},
        value=>{value.limits.typo={soft:null,hard:null};},
        value=>{value.harnesses.codex.models.push('');},
        value=>{value.harnesses.codex.efforts.push('bad effort');},
      ].map(change=>{const value=structuredClone(settings);change(value);return value;});
      const cases=[
        ['POST','/threads',{project:a.id,title:'must not exist',member:['1']}],
        ['POST','/threads',{project:a.id,title:'must not exist',members:[true]}],
        ['POST','/threads',{project:a.id,title:'must not exist',members:{agent:1}}],
        ['POST','/threads',{project:a.id,title:'must not exist',watch:'idle',members:['1']}],
        ['POST',`/threads/${thread.id}/members`,{members:['3'],agent:'1'}],
        ['POST','/messages',{agent:null,thread:thread.id,text:'must not send'}],
        ['POST','/messages',{agent:0,thread:thread.id,text:'must not send',typo:true}],
        ['POST','/messages',{agent:0,thread:thread.id,text:'must not send'},'typo=1'],
        ['POST','/marks',{agent:1,ids:[message.id,'2'],mark:'handled'}],
        ['POST','/locks',{project:a.id,name:'must not exist',about:'fixture',agent:null}],
        ['POST','/agents',{project:a.id,harness:'codex',task:'must not start',force:'false'}],
        ['POST','/agents',{project:a.id,harness:'codex',task:'must not start',done:null}],
        ['POST','/agents',{project:a.id,harness:'codex',task:'must not start',model:''}],
        ['POST','/agents',{project:a.id,harness:'codex',task:'must not start',model:'claude-sonnet-5-5'}],
        ['POST','/agent-config',{id:1,agent:0,effort:'high',ack_crashes:'false'}],
        ['POST','/projects',{path:serverCwd,via:'1'}],
        ['POST','/folders',{parent:clientCwd,name:'must-not-create',typo:true}],
        ['PUT',`/projects/${a.id}/config`,{config:'1'}],
        ['PUT',`/projects/${a.id}/config`,{config:1,custom:settings}],
        ['POST','/projects',[]],
        ...malformedSettings.map(value=>['POST','/configs',{name:'must not save',settings:value}]),
      ];
      for(const [method,route,body,query] of cases) {
        const before=snapshot();
        const error=await api(method,route+(query?`?${query}`:''),body,400).catch(error=>{
          error.message+=`\nRejected input: ${JSON.stringify(body)}`; throw error;
        });
        assert.equal(typeof error.error,'string'); assert.ok(error.error.length>0);
        assert.deepEqual(snapshot(),before,`${method} ${route} ${JSON.stringify(body)} must be rejected before writes`);
      }
      for(const [route,body] of [
        ['/messages',`{"agent":1,"agent":0,"thread":${thread.id},"text":"must not send"}`],
        ['/configs',JSON.stringify({name:'must not save',settings}).replace('"prompts":{','"prompts":{"launch":"duplicate",')],
      ]) {
        const before=snapshot();
        const response=await fetch(url+route,{method:'POST',headers:{'Content-Type':'application/json'},body});
        assert.equal(response.status,400);
        assert.match((await response.json()).error,/duplicate/i);
        assert.deepEqual(snapshot(),before,'duplicate JSON keys must not overwrite caller identity or settings');
      }
      for(const route of [
        '/agents?cateogry=active','/agents?project=0','/threads?agent=1&viewer=1&typo=1',
        '/agents?project=1&project=2','/agents?%70roject=1&project=2','/folders?hidden=true',
        '/folders?hidden=2','/folders?path=%FF','/projects?path',
        `/threads/${thread.id}?agent=1&version=must-not-ignore`,
      ]) {
        const before=snapshot();
        assert.equal(typeof (await api('GET',route,undefined,400)).error,'string');
        assert.deepEqual(snapshot(),before,`invalid read ${route} must not mutate state`);
      }
      assert.deepEqual(await api('GET',`/agents?%70roject=${a.id}`),await api('GET',`/agents?project=${a.id}`),'encoded known query names must still apply their filter');
      const deepLink=await fetch(`${url}/?project=${a.id}`);
      assert.equal(deepLink.status,200);
      assert.match(deepLink.headers.get('content-type'),/text\/html/);
      assert.match(await deepLink.text(),/<title>acom<\/title>/);
      assert.equal((await fetch(`${url}/?project=99999999-9999-4999-8999-999999999999`)).status,200,'a stale UUID bookmark must still load the UI shell');
      for(const ids of ['',',','1,',',1','1,,2','0','1,0']) {
        const before=snapshot();
        const rejected=cli(['resume',ids]);
        assert.notEqual(rejected.status,0,`invalid resume IDs ${JSON.stringify(ids)} must fail`);
        assert.match(rejected.stderr,/ID|integer/i);
        assert.deepEqual(snapshot(),before,'invalid ID lists must fail before resuming any agent');
      }
      assert.equal(fs.existsSync(path.join(clientCwd,'must-not-create')),false);
      const custom=structuredClone(settings);
      custom.harnesses.codex.models.push('custom-local-model');
      custom.harnesses.codex.model='custom-local-model';
      const saved=await api('POST','/configs',{name:'Custom model',settings:custom});
      assert.equal((await api('GET',`/configs/${saved.id}`)).settings.harnesses.codex.model,'custom-local-model','open-ended model IDs stay supported');
      assert.equal((await api('GET','/agents')).length,2,'rejected launches must not create agents');
    });
  } finally {
    if(server.exitCode===null && server.signalCode===null) {
      const exited=new Promise(resolve=>server.once('exit',resolve));server.kill('SIGTERM');await exited;
    }
    fs.rmSync(root,{recursive:true,force:true});
  }
});

test('CLI wait validates delivery envelopes before acknowledgement', async t => {
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'acom-wait-envelope-'));
  const home=path.join(root,'state'), emptyBin=path.join(root,'empty-bin');
  fs.mkdirSync(home); fs.mkdirSync(emptyBin);
  const env={...process.env,ACOM_HOME:home,ACOM_ID:'1',PATH:emptyBin};
  delete env.CLAUDE_CODE_OAUTH_TOKEN;
  const cases=[
    ['missing text',{delivery_id:1,timed_out:false},false],
    ['null text',{delivery_id:1,text:null,timed_out:false},false],
    ['nonstring text',{delivery_id:1,text:3,timed_out:false},false],
    ['empty delivery text',{delivery_id:1,text:'',timed_out:false},false],
    ['zero ID',{delivery_id:0,text:'notice',timed_out:false},false],
    ['negative ID',{delivery_id:-1,text:'notice',timed_out:false},false],
    ['fractional ID',{delivery_id:1.5,text:'notice',timed_out:false},false],
    ['string ID',{delivery_id:'1',text:'notice',timed_out:false},false],
    ['missing timed_out',{delivery_id:1,text:'notice'},false],
    ['delivery and timeout',{delivery_id:1,text:'notice',timed_out:true},false],
    ['nonboolean timed_out',{delivery_id:1,text:'notice',timed_out:0},false],
    ['missing delivery ID',{text:'',timed_out:true},false],
    ['timeout carries text',{delivery_id:null,text:'notice',timed_out:true},false],
    ['null JSON',null,false],
    ['scalar JSON','notice',false],
    ['valid delivery',{delivery_id:7,text:'[acom] 1 new message from user.',timed_out:false},true],
    ['valid timeout',{delivery_id:null,text:'',timed_out:true},true],
    ['ACK rejected',{delivery_id:7,text:'[acom] 1 new message from user.',timed_out:false},true,{acknowledged:false}],
    ['ACK missing acknowledgement',{delivery_id:7,text:'[acom] 1 new message from user.',timed_out:false},true,{}],
    ['ACK null response',{delivery_id:7,text:'[acom] 1 new message from user.',timed_out:false},true,null],
  ];
  try {
    for(const [name,payload,valid,ackResponse={acknowledged:true}] of cases) await t.test(name,async()=>{
      const requests=[];
      const mock=http.createServer((req,res)=>{
        requests.push(req.url); req.resume();
        res.writeHead(200,{'Content-Type':'application/json'});
        res.end(JSON.stringify(req.url.endsWith('/ack') ? ackResponse : payload));
      });
      await new Promise(resolve=>mock.listen(0,'127.0.0.1',resolve));
      let child;
      try {
        const url=`http://127.0.0.1:${mock.address().port}/p/11111111-1111-4111-8111-111111111111`;
        child=spawn(binary,['wait','--timeout','1s'],{env:{...env,ACOM_URL:url},stdio:['ignore','pipe','pipe']});
        let stdout='',stderr=''; child.stdout.on('data',chunk=>stdout+=chunk); child.stderr.on('data',chunk=>stderr+=chunk);
        const status=await new Promise((resolve,reject)=>{child.once('error',reject);child.once('exit',resolve);});
        assert.equal(requests.filter(route=>route.endsWith('/wait/1')).length,1);
        assert.equal(requests.filter(route=>route.endsWith('/wait/1/ack')).length,valid && payload.delivery_id ? 1 : 0,'malformed response must never be acknowledged');
        if(valid) {
          if(payload.delivery_id && ackResponse?.acknowledged!==true) {
            assert.notEqual(status,0); assert.match(stderr,/acom wait --ack 7/);
          } else assert.equal(status,0,stderr);
          assert.match(stdout,payload.delivery_id ? /Delivery #7/ : /timed out/i);
        }
        else {assert.notEqual(status,0);assert.match(stderr,/invalid.*response/i);assert.doesNotMatch(stdout,/Delivery #/);}
      } finally {
        if(child && child.exitCode===null && child.signalCode===null) child.kill('SIGTERM');
        await new Promise(resolve=>mock.close(resolve));
      }
    });
  } finally {fs.rmSync(root,{recursive:true,force:true});}
});

test('CLI resume-restart retains compact partial failure status', async t => {
  const root=fs.mkdtempSync(path.join(os.tmpdir(),'acom-resume-restart-envelope-'));
  const home=path.join(root,'state'), emptyBin=path.join(root,'empty-bin');
  fs.mkdirSync(home); fs.mkdirSync(emptyBin);
  const env={...process.env,ACOM_HOME:home,PATH:emptyBin};
  delete env.ACOM_ID; delete env.CLAUDE_CODE_OAUTH_TOKEN;
  try {
    for(const errors of [1,0]) for(const nested of [false,true]) await t.test(`${nested?'project-qualified':'flat compact'} ${errors?'error still fails':'success'}`,async()=>{
      const requests=[];
      const mock=http.createServer((req,res)=>{
        requests.push([req.method,req.url]); req.resume();
        res.writeHead(200,{'Content-Type':'application/json'});
        res.end(JSON.stringify(nested ? {
          results:[
            {project:'00000000-0000-4000-8000-000000000001',ids:[1],errors:[],warnings:[]},
            {project:'00000000-0000-4000-8000-000000000002',ids:[1],errors:errors?['agent 2: synthetic startup failure']:[],warnings:[]},
          ],errors:[],
        } : {result_truncated:true,counts:{ids:2,errors,warnings:0},ids:[],errors:[],warnings:[],receipt_event:77}));
      });
      await new Promise(resolve=>mock.listen(0,'127.0.0.1',resolve));
      let child;
      try {
        child=spawn(binary,['resume-restart'],{env:{...env,ACOM_URL:`http://127.0.0.1:${mock.address().port}`},stdio:['ignore','pipe','pipe']});
        let stdout='',stderr=''; child.stdout.on('data',chunk=>stdout+=chunk); child.stderr.on('data',chunk=>stderr+=chunk);
        const status=await new Promise((resolve,reject)=>{child.once('error',reject);child.once('exit',resolve);});
        assert.equal(status,errors ? 1 : 0,stderr);
        assert.match(stdout,/resumed 2 restart-paused agent/i);
        if(!nested) assert.match(stderr,/acom receipt 77/,'full error details remain recoverable without reexecuting the action');
        else if(errors) assert.match(stderr,/project 00000000-0000-4000-8000-000000000002: agent 2: synthetic startup failure/,'partial global errors retain their project qualifier');
        assert.deepEqual(requests,[['POST','/resume-restart']],'receipt sampling must not trigger automatic resumption retries');
      } finally {
        if(child && child.exitCode===null && child.signalCode===null) child.kill('SIGTERM');
        await new Promise(resolve=>mock.close(resolve));
      }
    });
  } finally {fs.rmSync(root,{recursive:true,force:true});}
});

test('single server scopes projects, preserves settings and supervises first/resumed turns', async () => {
  // acom prepends its executable directory to child PATH. Reject any client
  // there before starting the isolated server, even when ACOM_BINARY is overridden.
  const executableDir=path.dirname(fs.realpathSync(binary));
  for(const client of ['codex','claude']) assert.equal(fs.existsSync(path.join(executableDir,client)),false,`${client} must not shadow the isolated fake client`);
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'acom-test-'));
  const home = path.join(root, 'state'), bin = path.join(root, 'bin');
  const first = path.join(root, 'first'), second = path.join(root, 'second');
  for (const dir of [home, bin, first, second, path.join(first, 'child')]) fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(bin, 'codex'), `#!${process.execPath}
const fs = require('node:fs'), path = require('node:path'), crypto = require('node:crypto');
if (process.argv[2] === 'app-server') {
  let buffer=''; process.stdin.setEncoding('utf8');
  process.stdin.on('data',chunk=>{
    buffer+=chunk; let i;
    while((i=buffer.indexOf('\\n'))>=0) {
      const line=buffer.slice(0,i); buffer=buffer.slice(i+1); const request=JSON.parse(line);
      if(request.method==='initialize') console.log(JSON.stringify({id:request.id,result:{}}));
      if(request.method==='account/rateLimits/read') {
        fs.appendFileSync(path.join(process.env.ACOM_HOME,'checks.jsonl'),JSON.stringify({at:Date.now()})+'\\n');
        const file=path.join(process.env.ACOM_HOME,'subscription.json');
        const value=fs.existsSync(file) ? JSON.parse(fs.readFileSync(file)) : {rateLimits:{primary:{usedPercent:0,resetsAt:Math.floor(Date.now()/1000)+3600}}};
        if(value.hang) {
          const child=require('node:child_process').spawn(process.execPath,['-e','setInterval(()=>{},1000)'],{stdio:['ignore','inherit','inherit']});
          fs.writeFileSync(path.join(process.env.ACOM_HOME,'usage-child-pid'),String(child.pid)); return;
        }
        console.log(JSON.stringify({id:request.id,result:value}));
      }
    }
  });
} else {
let prompt = '';
process.stdin.setEncoding('utf8');
process.stdin.on('data', chunk => prompt += chunk);
process.stdin.on('end', async () => {
  const args = process.argv.slice(2), id = Number(process.env.ACOM_ID), claude = path.basename(process.argv[1]) === 'claude';
  const resume = claude ? args.includes('--resume') : args[1] === 'resume';
  const model = args[args.indexOf(claude ? '--model' : '-m') + 1];
  const previous=fs.existsSync(path.join(process.env.ACOM_HOME,'runs.jsonl')) ? fs.readFileSync(path.join(process.env.ACOM_HOME,'runs.jsonl'),'utf8').split('\\n').slice(0,-1).map(JSON.parse).filter(r=>r.id===id) : [];
  const task=previous[0]?.prompt || prompt;
  const membership_snapshot=task.includes('MEMBERSHIP_HOLD_TEST') || task.includes('NEXT_TURN_') || task.includes('Project B defaults') ? {
    state:(await fetch(process.env.ACOM_URL+'/agents/'+id).then(r=>r.json())).state,
    threads:(await fetch(process.env.ACOM_URL+'/threads?agent='+id).then(r=>r.json())).items.map(t=>t.id)
  } : undefined;
  fs.appendFileSync(path.join(process.env.ACOM_HOME, 'runs.jsonl'), JSON.stringify({ id, args, prompt, model, pid:process.pid, at:Date.now(), harness:claude?'claude':'codex', cwd: process.cwd(), resume, membership_snapshot }) + '\\n');
  const session = claude ? args[args.indexOf(resume?'--resume':'--session-id')+1] : resume ? args.at(-2) : crypto.randomUUID();
  if(!task.includes('NEXT_TURN_NO_SESSION')) {
    const sessions=claude ? path.join(process.env.CLAUDE_CONFIG_DIR,'projects','-fixture') : path.join(process.env.CODEX_HOME,'sessions','2026','10','08');
    fs.mkdirSync(sessions,{recursive:true});
    const transcript=path.join(sessions,(claude?'':'rollout-')+session+'.jsonl');
    fs.appendFileSync(transcript,JSON.stringify(claude?{type:'system',sessionId:session}:{type:'session_meta',payload:{id:session}})+'\\n');
    console.log(JSON.stringify(claude ? {type:'system',subtype:'init',session_id:session} : { type: 'thread.started', thread_id: session }));
  }
  if(task.includes('LATE_FAILURE_PIPE_TEST')) {
    const child=require('node:child_process').spawn(process.execPath,['-e',${JSON.stringify("setTimeout(()=>console.log(JSON.stringify({type:'turn.failed',error:{message:'Delayed background failure'}})),500);setInterval(()=>{},1000)")}],{stdio:['ignore','inherit','ignore']});
    fs.writeFileSync(path.join(process.env.ACOM_HOME,'late-failure-child-'+id),String(child.pid)); child.unref(); return;
  }
  if(task.includes('NEXT_TURN_FAIL_OWN_HISTORY') && claude) {
    while(!fs.existsSync(path.join(process.env.ACOM_HOME,'release-'+id))) await new Promise(resolve=>setTimeout(resolve,25));
    console.log(JSON.stringify({type:'turn.completed'})); return;
  }
  if (task.includes('NEXT_TURN_') && !claude) {
    if(previous.length===0) {
      if(task.includes('NEXT_TURN_REPLACE_CHILD') || task.includes('NEXT_TURN_LATE_')) {
        const child=require('node:child_process').spawn(process.execPath,['-e','setInterval(()=>{},1000)'],{stdio:['ignore','inherit','ignore']});
        fs.writeFileSync(path.join(process.env.ACOM_HOME,'replacement-child-'+id),String(child.pid)); child.unref();
      }
      if(!task.includes('NEXT_TURN_LATE_')) while(!fs.existsSync(path.join(process.env.ACOM_HOME,'release-'+id))) await new Promise(resolve=>setTimeout(resolve,25));
      if(task.includes('NEXT_TURN_FAIL')) { console.log(JSON.stringify({type:'turn.failed',error:{message:'Controlled first-turn failure'}})); return; }
    } else {
      if(task.includes('NEXT_TURN_FAIL_OWN_HISTORY') && previous.length%2===1) while(!fs.existsSync(path.join(process.env.ACOM_HOME,'release-'+id+'-'+previous.length))) await new Promise(resolve=>setTimeout(resolve,25));
      const inbox=await fetch(process.env.ACOM_URL+'/inbox/'+id+'?mark=new').then(r=>r.json());
      const ids=inbox.items.filter(m=>!m.outside_membership).map(m=>m.id);
      if(ids.length) await fetch(process.env.ACOM_URL+'/marks',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({agent:id,ids,mark:'handled'})});
    }
    if(previous.length && !(task.includes('NEXT_TURN_FAIL_OWN_HISTORY') && previous.length%2===1) || task.includes('NEXT_TURN_DONE')) {
      await new Promise(resolve=>setTimeout(resolve,300));
      await fetch(process.env.ACOM_URL+'/agents/'+id+'/done',{method:'POST',headers:{'Content-Type':'application/json'},body:'{}'});
    }
    console.log(JSON.stringify({type:'turn.completed',usage:{input_tokens:10,output_tokens:2}})); return;
  }
  if (prompt.includes('CRASH_TEST') && !resume) { process.exitCode=1; return; }
  if (prompt.includes('REROUTE_TEST') && !resume) console.log(JSON.stringify({ type: 'model_reroute', from_model: 'gpt-6.1-sol', to_model: 'gpt-other', reason: 'high_risk_cyber_activity' }));
  if (prompt.includes('POLICY_TEST') && !resume) console.log(JSON.stringify({ type: 'turn.failed', error: { code: 'policy_violation', message: 'request blocked under the usage policy' } }));
  if (prompt.includes('LIMIT_TEST') && !resume) {
    console.log(JSON.stringify(claude ? {type:'result',is_error:true,result:'Subscription usage limit reached'} : {type:'turn.failed',error:{message:'Your workspace is out of credits. Ask your workspace owner to refill in order to continue.'}}));
    process.exitCode=1; return;
  }
  if (task.includes('PERCENT_ONLY_TEST')) {
    if(claude) console.log(JSON.stringify({type:'rate_limit_event',rate_limit_info:{status:'allowed',unifiedWindows:{five_hour:{utilization:1}}}}));
    else {
      const file=path.join(process.env.CODEX_HOME,'sessions','2026','10','08','rollout-'+session+'.jsonl');
      fs.appendFileSync(file,JSON.stringify({type:'event_msg',payload:{type:'token_count',rate_limits:{limit_id:'codex',primary:{used_percent:100,window_minutes:300}}}})+'\\n');
    }
  }
  if (prompt.includes('REFUSAL_OK_TEST')) console.log(JSON.stringify({type:'refusal',message:'Cannot complete this request'}));
  if (prompt.includes('UNSUPPORTED_TEST')) { console.log(JSON.stringify({type:'turn.failed',error:{message:JSON.stringify({error:{message:"The 'gpt-6.1-sol' model is not supported when using Codex with a ChatGPT account."}})}})); process.exitCode=1;return; }
  if (['STARTUP_DIAGNOSTIC_TEST','STARTUP_DIAGNOSTIC_FAILURE_TEST','CYBER_FAILURE_TEST'].some(marker=>task.includes(marker))) console.log(JSON.stringify(${JSON.stringify(startupDiagnostic)}));
  if (task.includes('STARTUP_DIAGNOSTIC_FAILURE_TEST')) { process.exitCode=1; return; }
  if (task.includes('CYBER_FAILURE_TEST') && !resume) {
    const message='This content was flagged for possible cybersecurity risk. If this seems wrong, try rephrasing your request. If you’re doing authorized security work that requires more cyber permissive safeguards, apply for Daybreak access via https://platform.openai.com/settings/organization/status-and-access before retrying.';
    console.log(JSON.stringify({type:'error',message})); console.log(JSON.stringify({type:'turn.failed',error:{message}})); process.exitCode=1; return;
  }
  if (task.includes('RETRY_COUNT_TEST') && model==='gpt-6-sol' || task.includes('RECOVER_ONCE_TEST') && previous.length%2===0 || task.includes('RETRY_CHAIN_TEST')) {
    const failure=claude ? {type:'result',is_error:true,result:'Temporary test failure'} : {type:'turn.failed',error:{message:'Temporary test failure'}};
    console.log(JSON.stringify(failure)); console.log(JSON.stringify(failure)); return;
  }
  if (prompt.includes('HANDOFF_TEST') && !claude) { await new Promise(r=>setTimeout(r,500)); console.log(JSON.stringify({type:'turn.failed',error:{message:'Temporary handoff failure'}})); return; }
  if (prompt.includes('SELF_CHANGE_TEST') && !resume) {
    await new Promise(r=>setTimeout(r,500));
    const configured=await fetch(process.env.ACOM_URL+'/agent-config',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({id,agent:id,model:'gpt-6-luna',effort:'high'})});
    if(!configured.ok) {process.exitCode=1;return;}
    console.log(JSON.stringify({type:'response.created',response:{model}}));
  }
  if (task.includes('MEMBERSHIP_HOLD_TEST')) {
    if(task.includes('RESTART_LATE_FORK_TEST') && previous.length===0) process.on('SIGTERM',()=>{
      const child=require('node:child_process').spawn(process.execPath,['-e',"process.on('SIGTERM',()=>{});setInterval(()=>{},1000)"],{detached:true,stdio:'ignore'});
      fs.writeFileSync(path.join(process.env.ACOM_HOME,'restart-late-'+id),String(child.pid)); child.unref(); process.exit(0);
    });
    if(task.includes('RESTART_ESCAPE_TEST') && previous.length===0) {
      const child=require('node:child_process').spawn(process.execPath,['-e',"process.on('SIGTERM',()=>{});require('node:fs').writeFileSync(require('node:path').join(process.env.ACOM_HOME,'restart-escaped-'+process.env.ACOM_ID),String(process.pid));setInterval(()=>{},1000)"],{detached:true,stdio:'ignore'});
      child.unref();
    }
    const released=path.join(process.env.ACOM_HOME,'release-'+id);
    while(!fs.existsSync(released)) await new Promise(resolve=>setTimeout(resolve,25));
  }
  if(previous.length===0 && task.includes('INITIAL_LOCK_HOLD_TEST')) {
    const released=path.join(process.env.ACOM_HOME,'release-'+id);
    while(!fs.existsSync(released)) await new Promise(resolve=>setTimeout(resolve,25));
  }
  await fetch(process.env.ACOM_URL + '/hook/' + id, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}' });
  await new Promise(resolve => setTimeout(resolve, 2000));
  await fetch(process.env.ACOM_URL + '/agents/' + id + '/done', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: '{}' });
  console.log(JSON.stringify({ type: 'turn.completed', usage: { input_tokens: 10, output_tokens: 2 } }));
});
}
`, { mode: 0o755 });
  fs.copyFileSync(path.join(bin,'codex'),path.join(bin,'claude'));
  let port=await freePort();
  let url=`http://127.0.0.1:${port}`;
  // No inherited PATH: a missing fake client must never fall through to a real provider.
  const env = { ...process.env, ACOM_HOME: home, CODEX_HOME:path.join(root,'codex'), CLAUDE_CONFIG_DIR:path.join(root,'no-credentials'), PATH: bin };
  delete env.ACOM_ID; delete env.ACOM_URL; delete env.CLAUDE_CODE_OAUTH_TOKEN;
  let server, stderr = '', compiledGuide='';
  const start = async (nextPort=port) => {
    const interrupted = server?.signalCode === 'SIGKILL';
    port=nextPort; url=`http://127.0.0.1:${port}`;
    const guide=spawnSync(binary,['guide'],{env,encoding:'utf8'});
    assert.equal(guide.status,0,guide.stderr);compiledGuide=guide.stdout;
    server = spawn(binary, ['serve', '--port', String(port)], { env, stdio: ['ignore', 'ignore', 'pipe'] });
    server.stderr.on('data', chunk => stderr += chunk);
    await until(async () => {
      if (server.exitCode !== null) throw new Error(`Server exited: ${stderr}`);
      try { return (await fetch(url + '/overview')).ok; } catch { return false; }
    }, 'server startup');
    if (interrupted) {
      const projects = await fixtureRead(url, 'GET', '/projects');
      const expected = `Previous startup or shutdown was interrupted. SQLite checks passed for the registry, shared settings and ${projects.length} project databases. Review Issues before resuming interrupted agents.\n`;
      await until(() => stderr.includes(expected), 'startup checked every project after the deliberate kill');
      // Consume exactly one expected line. Clean restarts and any additional
      // output still go through the strict end-of-run stderr assertion.
      stderr = stderr.replace(expected, '');
      const issues = await fixtureRead(url,'GET','/issues');
      const incident = issues.find(row => row.code==='server.unclean');
      assert.equal(incident?.occurrences,1);
      assert.equal(incident.details.databases_checked,projects.length + 2);
    }
    assert.ok(storedConfigs().every(c=>c.id!==1 && c.name!=='Default'),'startup must not persist the virtual Default');
  };
  const stop = async (signal='SIGTERM') => {
    if (server && server.exitCode === null) {
      const exited = new Promise(resolve => server.once('exit', resolve));
      server.kill(signal); await exited;
    }
  };
  const projectPaths=new Map();
  const projectApi = project => {
    const request=async(method,route,body,status=200)=>{
      const value=await fixtureRead(url,method,route,body,status,project);
      if(method==='POST'&&route==='/projects'&&status===200){
        for(const [id,path]of projectPaths)if(path===value.path&&id!==value.id)projectPaths.delete(id);
        projectPaths.set(value.id,value.path);
      }
      return value;
    };
    request.forProject=projectApi;
    request.url=()=>project ? `${url}/p/${project}` : url;
    return request;
  };
  let api=projectApi();
  const cli = (cwd, args, extra = {}, input) => {
    const context=[...projectPaths].filter(([,folder])=>cwd===folder||cwd.startsWith(folder+path.sep)).sort((a,b)=>b[1].length-a[1].length)[0]?.[0] ?? primaryProject;
    const result = spawnSync(binary, args, { cwd, env: { ...env, ...(context?{ACOM_URL:`${url}/p/${context}`}:{}) ,...extra }, encoding: 'utf8', input });
    assert.equal(result.status, 0, result.stderr);
    return result.stdout;
  };
  // A read can overlap appendFileSync; only newline-terminated records are complete.
  let primaryProject;
  const runs = (project=primaryProject) => {
    const projects=project ? [project] : fs.readdirSync(path.join(home,'projects')).filter(name=>/^[0-9a-f-]{36}$/.test(name));
    return projects.flatMap(project=>{
      const file=path.join(projectHome(home,project),'runs.jsonl');
      return fs.existsSync(file) ? fs.readFileSync(file,'utf8').split('\n').slice(0,-1).map(line=>({...JSON.parse(line),project})) : [];
    });
  };
  const storedConfigs = () => {
    const db=new DatabaseSync(path.join(home,'global','shared.db'),{readOnly:true});
    try { return db.prepare('SELECT uuid id,name,settings FROM configs ORDER BY uuid').all().map(row=>({...row})); }
    finally { db.close(); }
  };
  const finished = (id, state = 'closed', project=primaryProject) => until(async () => (await projectApi(project)('GET', `/agents/${id}`)).state === state, `agent ${id} ${state}`);
  try {
    await start();
    assert.equal((await api('GET', '/overview')).project, null);
    await api('POST', '/agents', { harness: 'codex', task: 'Missing project' }, 400);
    const builtin = (await api('GET', '/configs')).find(c=>c.id==='default');
    assert.equal(builtin.name,'Default');
    assert.deepEqual(storedConfigs(),[],'fresh database contains no saved Default settings');
    const defaults = structuredClone(builtin.settings);
    if(process.env.ACOM_WAIT_RESTART_TEST_ONLY) {
      await waitShutdownChecks({api,cli,runs,finished,start,stop,root,home,env,defaults});
      assert.equal(stderr,'');
      return;
    }
    if(process.env.ACOM_FOLLOWUP_TEST_ONLY) {
      await followupChecks({api,cli,runs,finished,start,stop,root,home,bin,env,defaults,serverErrors:()=>stderr});
      return;
    }
    const parserAsset='/assets/markdown-it-15.0.3.min.js';
    for(const [asset,file,mime] of [[parserAsset,'markdown-it-15.0.3.min.js',/^(?:text|application)\/javascript(?:;|$)/],['/assets/markdown-NOTICES.txt','NOTICES.txt',/^text\/plain(?:;|$)/]]) {
      const response=await fetch(url+asset);
      assert.equal(response.status,200);
      assert.match(response.headers.get('content-type'),mime);
      assert.equal(response.headers.get('x-content-type-options'),'nosniff');
      assert.deepEqual(Buffer.from(await response.arrayBuffer()),fs.readFileSync(path.join(__dirname,'../src/vendor',file)),'the binary serves exactly the reviewed local asset');
      await api('GET',asset+'?unknown=1',null,400);
      await api('POST',asset,{},404);
      const invalidBody=JSON.stringify({unexpected:true});
      const bodyResponse=await new Promise((resolve,reject)=>{
        const request=http.request(url+asset,{method:'GET',headers:{'Content-Type':'application/json','Content-Length':Buffer.byteLength(invalidBody)}},response=>{
          let body='';response.on('data',chunk=>body+=chunk);response.on('end',()=>resolve({status:response.statusCode,body}));
        });
        request.on('error',reject);request.end(invalidBody);
      });
      assert.equal(bodyResponse.status,400);
      assert.match(JSON.parse(bodyResponse.body).error,/GET requests do not accept body fields/);
    }
    await api('GET','/assets/unknown.js',null,404);
    await api('GET',parserAsset+'/extra',null,404);
    assert.equal(defaults.harnesses.codex.model,'gpt-6-sol');
    await api('PUT','/configs/default',{settings:defaults},409);
    await api('PUT','/configs/default',{name:'Changed Default',settings:defaults},409);
    await api('POST','/configs/default/remove',{},409);
    defaults.prompts={...defaults.prompts,launch:'Literal {task} launch',wake:'Literal {updates} wake',resume:'Literal {updates} resume'};
    const mine=await api('POST','/configs',{name:'Mine',settings:defaults});
    assert.match(mine.id,/^[0-9a-f]{32}$/,'named configuration IDs are opaque strings');
    await api('PUT',`/configs/${mine.id}`,{name:'Default',settings:defaults},409);
    await api('POST','/configs',{name:'Default',settings:defaults},409);
    assert.deepEqual(storedConfigs().map(c=>({id:c.id,name:c.name})),[{id:mine.id,name:'Mine'}]);
    const folder = await api('GET', '/folders');
    assert.equal(folder.path, fs.realpathSync(os.homedir()));
    fs.writeFileSync(path.join(first,'visible.txt'),'file listing, not file contents');
    fs.writeFileSync(path.join(first,'.hidden'),'hidden');
    const listing=await api('GET',`/folders?path=${encodeURIComponent(first)}`);
    assert.equal(listing.entries[0].directory,true);
    assert.ok(listing.entries.some(e=>e.name==='visible.txt' && !e.directory));
    assert.ok(!listing.entries.some(e=>e.name==='.hidden'));
    assert.ok((await api('GET',`/folders?path=${encodeURIComponent(first)}&hidden=1`)).entries.some(e=>e.name==='.hidden'));
    for(const name of ['', '.', '..', '../escape','x/y','x\\y']) await api('POST','/folders',{parent:first,name},400);
    const made=await api('POST','/folders',{parent:first,name:'new folder'});
    assert.equal(made.path,path.join(first,'new folder'));
    await api('POST','/folders',{parent:first,name:'new folder'},400);
    await api('GET',`/folders?path=${encodeURIComponent(path.join(first,'visible.txt'))}`,null,400);
    await api('POST','/usage/check',{provider:'unknown'},400);
    assert.equal(defaults.done_closes, true);
    assert.deepEqual(defaults.harnesses.codex.flags, ['--dangerously-bypass-approvals-and-sandbox']);
    assert.deepEqual(defaults.harnesses.claude.flags, ['--dangerously-skip-permissions']);
    assert.equal(defaults.allow_agent_model_change,false);
    assert.equal(defaults.allow_agent_effort_change,false);
    assert.deepEqual(defaults.crash_retries,{});
    assert.equal(defaults.max_lock_ttl_secs,900);
    for (const ttl of [0,-1,1.5,4294967296,null]) {
      await api('PUT',`/configs/${mine.id}`,{settings:{...defaults,max_lock_ttl_secs:ttl}},400);
    }
    assert.match(cli(root,['models']),/Models and providers/);
    assert.match(cli(root,['models','--catalog']),/claude-haiku-5-5/);
    const models = JSON.parse(cli(root,['--json','models','--catalog']));
    for (const [provider, ids, lastEffort] of [
      ['claude',['claude-fable-5-2','claude-mythos-5-2','claude-mythos-5','claude-opus-4-6'],'max'],
      ['codex',['gpt-6.3-astra'],'persistent'],
      ['codex',['gpt-6.2-sol','gpt-6.2-astra','gpt-6.1-terra'],'ultra'],
    ]) {
      for (const id of ids) {
        assert.equal(models[provider].filter(model=>model.id===id).length,1);
        assert.equal(models[provider].find(model=>model.id===id).efforts.at(-1),lastEffort);
        assert.ok(defaults.harnesses[provider].models.includes(id));
        assert.ok(defaults.harnesses[provider].efforts.includes(lastEffort));
      }
    }
    const reference=await fetch(url+'/models');
    assert.match(reference.headers.get('content-type'),/text\/plain/);
    assert.match(await reference.text(),/Unresolved cross-generation/);
    if (process.env.ACOM_BROWSER_TEST) {
      await browserChecks(url, api, first, second, defaults, mine.id, home);
      if (process.env.ACOM_BROWSER_TEST_ONLY) return;
    }
    const a = await api('POST', '/projects', { path: first });
    const b = await api('POST', '/projects', { path: second });
    primaryProject=a.id;api=api.forProject(a.id);
    const aHome=projectHome(home,a.id), bHome=projectHome(home,b.id);
    for(const project of [a.id,b.id]) await api('PUT',`/projects/${project}/config`,{config:mine.id});
    const windowConfig = structuredClone(defaults);
    windowConfig.limits.usage.claude_five_hour = {soft:25,hard:75};
    windowConfig.limits.usage.claude_seven_day = {soft:60,hard:90};
    await api('PUT',`/configs/${mine.id}`,{settings:windowConfig});
    const windowView = await api('GET',`/overview?project=${a.id}`);
    assert.deepEqual(windowView.settings.limits.usage.claude_five_hour,{soft:25,hard:75});
    assert.deepEqual(windowView.settings.limits.usage.claude_seven_day,{soft:60,hard:90});
    const windowLimits=cli(first,['limits']);
    assert.match(windowLimits,/claude five-hour \[five_hour\] unknown \(soft 25%, hard 75%\)/);
    assert.match(windowLimits,/claude weekly \[seven_day\] unknown \(soft 60%, hard 90%\)/);
    assert.match(windowLimits,/claude weekly Fable \[seven_day_fable\] unknown/);
    const invalid = structuredClone(windowConfig); invalid.limits.usage.claude_seven_day.hard = 101;
    await api('PUT',`/configs/${mine.id}`,{settings:invalid},400);
    await api('PUT',`/configs/${mine.id}`,{settings:defaults});
    assert.equal((await api('POST', '/projects', { path: first })).id, a.id);
    assert.equal((await api('GET', `/projects?path=${encodeURIComponent(path.join(first, 'child'))}`)).id, a.id);
    await api('POST', '/projects', { path: path.join(root, 'missing') }, 400);
    const duplicate = spawnSync(binary, ['serve', '--port', String(port + 1)], { env, encoding: 'utf8' });
    assert.equal(duplicate.status, 1);
    assert.match(duplicate.stderr, /already running/);
    const waitProjects=process.env.ACOM_CORE_TEST_ONLY ? [] : await waitShutdownChecks({api,cli,runs,finished,start,stop,root,home,env,defaults});
    const lifecycleProject=process.env.ACOM_CORE_TEST_ONLY ? null : await lifecycleChecks({api,cli,runs,finished,start,stop,root,home,defaults});
    const followupProject=process.env.ACOM_CORE_TEST_ONLY ? null : await followupChecks({api,cli,runs,finished,start,stop,root,home,bin,env,defaults,serverErrors:()=>stderr});
    await api('POST', '/agents', { project: a.id, harness: 'codex', model: 'gpt-6-luna', effort: 'ultra', task: 'Unsupported effort' }, 400);
    await api('POST', '/agents', { project: a.id, harness: 'codex', model: 'gpt-6.2-astra', effort: 'persistent', task: 'Unsupported effort' }, 400);
    await api('POST', '/agents', { project: a.id, harness: 'claude', model: 'claude-opus-4-6', effort: 'xhigh', task: 'Unsupported effort' }, 400);
    await api('POST', '/agents', { project: a.id, harness: 'claude', model: 'claude-sonnet-4-6', effort: 'xhigh', task: 'Unsupported effort' }, 400);
    await api('POST', '/agents', { project: a.id, harness: 'claude', model: 'claude-fable-5-2', effort: 'ultra', task: 'Unsupported effort' }, 400);
    const boundedLocks=structuredClone(defaults); boundedLocks.max_lock_ttl_secs=60;
    await api('PUT',`/projects/${b.id}/config`,{custom:boundedLocks});
    const one = await api('POST', '/agents', { project: a.id, harness: 'codex', task: 'First project INITIAL_LOCK_HOLD_TEST' });
    const two = await api('POST', '/agents', { project: b.id, harness: 'codex', model: 'custom-id', task: 'Second project INITIAL_LOCK_HOLD_TEST' });
    assert.equal(one.id,two.id,'independent project-local agent counters both start at one');
    await until(() => [[one.id,a.id],[two.id,b.id]].every(([id,project])=>runs(project).some(r=>r.id===id)), 'both harnesses started');
    for (const [agent, project, folder, ttl] of [[one.id,a.id,first,900],[two.id,b.id,second,60]]) {
      const run = runs(project).find(r => r.id === agent);
      assert.equal(run.cwd, folder);
      assert.ok(run.args.includes('--dangerously-bypass-approvals-and-sandbox'));
      assert.ok(run.args.includes('--skip-git-repo-check'));
      assert.match(run.prompt, /Messages wait until it is reopened/);
      assert.match(run.prompt, /# acom guide/);
      assert.ok(run.prompt.includes(compiledGuide),'launch includes the server binary’s complete guide');
      assert.match(run.prompt, /acom inbox/);
      assert.match(run.prompt, /acom lock acquire/);
      assert.match(run.prompt, new RegExp(`Lock TTL: maximum ${ttl}s`));
      assert.ok(run.prompt.includes(folder));
      assert.match(run.prompt,/Literal \{task\} launch/);
    }
    assert.deepEqual((await api('GET', `/overview?project=${a.id}`)).agents.map(x => x.id), [one.id]);
    assert.deepEqual((await api('GET', `/overview?project=${b.id}`)).agents.map(x => x.id), [two.id]);
    assert.match(cli(first, ['agents']), new RegExp(`agent ${one.id}`));
    assert.doesNotMatch(cli(first, ['agents']), /Second project/);
    assert.doesNotMatch(cli(root, ['agents'], { ACOM_ID: String(one.id) }), /Second project/);
    for (const p of [a.id, b.id]) await api('POST', '/locks', { project: p, name: 'build', about: 'Independent' });
    for (const [agent,project] of [[one.id,a.id],[two.id,b.id]]) await api.forProject(project)('POST', '/locks/acquire', { agent, name: 'build', wait: 0 });
    assert.equal((await api('GET', `/locks?project=${a.id}`))[0].holder, one.id);
    assert.equal((await api('GET', `/locks?project=${b.id}`))[0].holder, two.id);
    const ownLock=(await api('GET',`/locks?project=${b.id}`))[0];
    assert.ok(ownLock.expires_at>Math.floor(Date.now()/1000) && ownLock.expires_at<=Math.floor(Date.now()/1000)+60);
    for (const ttl of [0,-1,1.5,'10',true,61,Number.MAX_SAFE_INTEGER]) {
      await api.forProject(b.id)('POST','/locks/acquire',{agent:two.id,name:'build',wait:0,ttl},400);
    }
    assert.equal((await api('GET',`/locks?project=${b.id}`))[0].expires_at,ownLock.expires_at,'invalid renewals preserve the lease');
    assert.match(cli(second,['lock','acquire','build','--ttl','30s'],{ACOM_ID:String(two.id)}),/renewed build, expires/);
    const overflow=spawnSync(binary,['lock','acquire','build','--ttl','18446744073709551615h'],{cwd:second,env:{...env,ACOM_ID:String(two.id)},encoding:'utf8'});
    assert.equal(overflow.status,1); assert.match(overflow.stderr,/bad duration/); assert.doesNotMatch(overflow.stderr,/panicked/);
    boundedLocks.max_lock_ttl_secs=10;
    await api('PUT',`/projects/${b.id}/config`,{custom:boundedLocks});
    const shortened=(await api('GET',`/locks?project=${b.id}`))[0].expires_at;
    assert.ok(shortened<=Math.floor(Date.now()/1000)+10);
    boundedLocks.max_lock_ttl_secs=120;
    await api('PUT',`/projects/${b.id}/config`,{custom:boundedLocks});
    assert.equal((await api('GET',`/locks?project=${b.id}`))[0].expires_at,shortened,'raising the ceiling never extends a held lock');
    assert.ok((await api('GET',`/locks?project=${a.id}`))[0].expires_at>shortened,'other project retains its ceiling');
    await api('PUT',`/projects/${b.id}/config`,{config:mine.id});
    await api('POST', `/p/${a.id}/threads`, { project: b.id, title: 'Wrong project', members: [String(two.id)] }, 400);
    const thread = await api('POST', '/threads', { project: a.id, title: 'Review', members: [String(one.id)] });
    await api.forProject(b.id)('POST', '/messages', { agent: two.id, thread: thread.id, text: 'Wrong project' }, 404);
    await api('POST', `/projects/${a.id}/remove`, {}, 409);
    for(const [id,runHome] of [[one.id,aHome],[two.id,bHome]]) fs.writeFileSync(path.join(runHome,'release-'+id),'');
    await finished(one.id); await finished(two.id,'closed',b.id);
    const cliThread=await api('POST','/threads',{project:a.id,title:'CLI stdin delivery',members:[]});
    const actor={ACOM_ID:String(one.id),ACOM_URL:api.url()};
    cli(first,['thread','add',String(cliThread.id),String(one.id)],actor);
    const multiline='**First line from stdin**\n`Second line from stdin`\n';
    const acknowledged=cli(first,['send','--thread',String(cliThread.id)],actor,multiline);
    const sent=acknowledged.match(/^sent #(\d+) to thread (\d+)$/m);
    assert.ok(sent,'success reports the real message ID');
    assert.equal(Number(sent[2]),cliThread.id);
    const fromStdin=await api('GET',`/threads/${cliThread.id}`);
    assert.equal(fromStdin.messages.at(-1).id,Number(sent[1]));
    assert.equal(fromStdin.messages.at(-1).sender,one.id);
    assert.equal(fromStdin.messages.at(-1).text,multiline);
    assert.ok(fromStdin.members.includes(one.id),'sending preserves explicit membership');
    assert.ok(fromStdin.members.includes(0));
    assert.equal(fromStdin.unread,1);
    assert.match(cli(first,['send','--thread',String(cliThread.id),'Positional','text'],actor),/^sent #\d+ to thread/m);
    const delivered=await api('GET',`/threads/${cliThread.id}`);
    assert.deepEqual(delivered.messages.map(m=>m.text),[multiline,'Positional text']);
    assert.ok(delivered.messages.every(m=>m.sender===one.id));
    assert.equal(delivered.unread,2);
    assert.ok(cli(first,['thread','read',String(cliThread.id)],actor).includes(multiline),'CLI output retains the original Markdown source');
    for(const failure of [
      {args:['send','--thread',String(cliThread.id),'--stdin'],input:multiline,error:/unexpected argument.*--stdin/},
      {args:['send','--thread',String(cliThread.id),'--invented-input'],input:multiline,error:/unexpected argument.*--invented-input/},
      {args:['send','--thread',String(cliThread.id)],input:' \n\t',error:/message is empty/},
      {args:['send','--thread',String(cliThread.id)],input:Buffer.from([97,255]),error:/stdin must be valid UTF-8/},
      {args:['send','--thread',String(cliThread.id)],input:Buffer.alloc(16*1024*1024+1,97),error:/stdin exceeds 16 MiB/},
      {args:['send','--thread','99999'],input:multiline,error:/no thread/},
    ]) {
      const failed=spawnSync(binary,failure.args,{cwd:first,env:{...env,...actor},encoding:'utf8',input:failure.input});
      assert.notEqual(failed.status,0,'failed sends return a failing exit status');
      assert.match(failed.stderr,failure.error);
      assert.doesNotMatch(failed.stdout,/sent #/,'failed sends never claim delivery');
      assert.equal((await api('GET',`/threads/${cliThread.id}`)).messages.length,2,'failed sends do not write a message');
    }
    await api('POST',`/threads/${cliThread.id}/read`,{message:delivered.messages.at(-1).id});
    const firstMessage = await api('POST', '/messages', { agent: one.id, thread: thread.id, text: 'Unread for the user' });
    const snapshot = await api('GET', `/threads/${thread.id}`);
    assert.equal(snapshot.unread, 1);
    assert.equal((await api('GET', `/threads?project=${a.id}`)).find(t => t.id === thread.id).unread, 1);
    assert.equal((await api('GET', `/overview?project=${a.id}`)).projects.find(p => p.id === a.id).unread, 1);
    // Agent reads and notification cursors must not clear the user's unread state.
    assert.match(cli(root, ['thread', 'read', String(thread.id)], { ACOM_ID: String(one.id), ACOM_URL: api.url() }), /Unread for the user/);
    assert.equal((await api('GET', `/threads/${thread.id}`)).last_read, 0);
    await api('POST', `/threads/${thread.id}/read`, { agent: one.id, message: firstMessage.id }, 400);
    assert.equal((await api('GET', `/threads/${thread.id}`)).last_read, 0);
    const secondMessage = await api('POST', '/messages', { agent: one.id, thread: thread.id, text: 'Arrived after the snapshot' });
    assert.equal((await api('POST', `/threads/${thread.id}/read`, { message: snapshot.messages.at(-1).id })).unread, 1);
    assert.equal((await api('POST', `/threads/${thread.id}/read`, { message: 0 })).last_read, firstMessage.id);
    for (const message of [null, '1', 1.5, -1, 99999]) await api('POST', `/threads/${thread.id}/read`, { message }, 400);
    await api('POST', '/threads/99999/read', { message: 0 }, 404);
    assert.match(cli(first, ['thread', 'read', String(thread.id)]), /Arrived after the snapshot/);
    assert.equal((await api('GET', `/threads/${thread.id}`)).last_read, secondMessage.id);
    assert.equal((await api('GET', `/threads/${thread.id}`)).unread, 0);
    if (process.env.ACOM_BROWSER_TEST) await browserMessageChecks(url, api, a.id, one.id, thread.id, aHome);
    // Closed agents miss rule-change notices, so their next turn needs a fresh snapshot.
    const changedWhileClosed = structuredClone(defaults);
    changedWhileClosed.done_closes = false;
    changedWhileClosed.limits.usage.claude_five_hour = {soft:25,hard:75};
    changedWhileClosed.limits.usage.claude_seven_day = {soft:60,hard:90};
    await api('PUT', `/projects/${a.id}/config`, {custom:changedWhileClosed});
    const waiting = await api('POST', '/messages', { thread: thread.id, text: 'User wake' });
    assert.match(waiting.not_woken.find(a=>a.agent===one.id).reason,/Messages wait until it is reopened/);
    await new Promise(resolve=>setTimeout(resolve,1100));
    assert.equal((await api('GET',`/agents/${one.id}`)).state,'closed');
    assert.equal(runs().filter(r=>r.id===one.id).length,1);
    const beforeReopen=await api('GET',`/agents/${one.id}`);
    assert.ok(fs.existsSync(beforeReopen.conversation_history));
    assert.ok(beforeReopen.conversation_history.includes(beforeReopen.session));
    assert.equal(beforeReopen.activity_command, `acom log ${one.id}`);
    if (process.env.ACOM_BROWSER_TEST) await browserReopenSender(url,a.id,one.id,thread.id,secondMessage.id);
    else await api('POST',`/agents/${one.id}/reopen`,{});
    await until(() => runs().filter(r => r.id === one.id).length === 2, 'resumed turn');
    assert.equal(runs().filter(r => r.id === one.id)[1].resume, true);
    const reopenedPrompt = runs().filter(r=>r.id===one.id)[1].prompt;
    assert.match(reopenedPrompt,/Literal \{updates\} wake/);
    assert.doesNotMatch(reopenedPrompt, /# acom guide|user changed the limits or rules/);
    assert.match(reopenedPrompt, /claude five-hour \[five_hour\] unknown \(soft 25%, hard 75%\)/);
    assert.match(reopenedPrompt, /claude weekly \[seven_day\] unknown \(soft 60%, hard 90%\)/);
    assert.match(reopenedPrompt, /New messages in its threads can wake it, subject to limits/);
    assert.ok(runs().filter(r => r.id === one.id)[1].args.includes('--dangerously-bypass-approvals-and-sandbox'));
    await finished(one.id, 'done');
    await api('POST', `/agents/${one.id}/close`, {});
    await api('PUT', `/projects/${a.id}/config`, {config:mine.id});
    assert.equal((await api('GET', `/locks?project=${a.id}`))[0].holder, null);
    const crashed = await api('POST', '/agents', {project:a.id,harness:'codex',task:'CRASH_TEST'});
    await finished(crashed.id, 'crashed');
    const crashSession = (await api('GET', `/agents/${crashed.id}`)).session;
    assert.ok(crashSession);
    const changedWhileCrashed = structuredClone(defaults);
    changedWhileCrashed.limits.usage.claude_seven_day = {soft:35,hard:65};
    await api('PUT', `/projects/${a.id}/config`, {custom:changedWhileCrashed});
    await api('POST', `/agents/${crashed.id}/resume`, {});
    await until(() => runs().filter(r=>r.id===crashed.id).length===2, 'crash retry');
    const crashRetry = runs().filter(r=>r.id===crashed.id)[1];
    assert.ok(crashRetry.resume);
    assert.match(crashRetry.prompt, /Resumed at .* after an error/);
    assertResumeWarning(crashRetry.prompt,defaults.prompts.resume);
    assert.match(crashRetry.prompt, /Literal \{updates\} resume/);
    assert.match(crashRetry.prompt, /claude weekly \[seven_day\] unknown \(soft 35%, hard 65%\)/);
    assert.doesNotMatch(crashRetry.prompt, /# acom guide|user changed the limits or rules/);
    await finished(crashed.id);
    assert.equal((await api('GET', `/agents/${crashed.id}`)).session, crashSession);
    await api('PUT', `/projects/${a.id}/config`, {config:mine.id});
    for (const task of ['REROUTE_TEST', 'POLICY_TEST']) {
      const failed = await api('POST', '/agents', { project: a.id, harness: 'codex', task });
      await finished(failed.id,'crashed');
      const view = await api('GET', `/agents/${failed.id}`);
      assert.match(view.problem, /rerouted|usage policy/);
      await new Promise(resolve => setTimeout(resolve, 2100));
      assert.equal((await api('GET', `/agents/${failed.id}`)).state, 'crashed');
      assert.equal(runs().filter(r=>r.id===failed.id).length,1,'no rule means no automatic retry');
      await api('POST', `/agents/${failed.id}/resume`, {});
      await until(() => runs().filter(r => r.id === failed.id).length === 2, 'same-model resume');
      const resumed = runs().filter(r => r.id === failed.id)[1];
      assert.equal(resumed.args[resumed.args.indexOf('-m') + 1], defaults.harnesses.codex.model);
      await finished(failed.id);
      assert.equal((await api('GET', `/agents/${failed.id}`)).problem, null);
    }
    // Independent self-change permissions apply to next turn, never mid-command.
    const selfConfig=structuredClone(defaults); selfConfig.allow_agent_model_change=true; selfConfig.allow_agent_effort_change=true;
    await api('PUT',`/projects/${a.id}/config`,{custom:selfConfig});
    const self=await api('POST','/agents',{project:a.id,harness:'codex',task:'SELF_CHANGE_TEST'});
    await until(()=>runs().some(r=>r.id===self.id),'self-config first turn');
    await api('POST','/agent-config',{id:self.id,agent:self.id,model:'gpt-6-luna',effort:'ultra'},400);
    await api('POST','/agent-config',{id:self.id,agent:self.id,model:'claude-opus-5-5'},400);
    await api('POST','/agent-config',{id:self.id,agent:self.id,model:'custom-unallowed'},400);
    await finished(self.id);
    const selfBefore=await api('GET',`/agents/${self.id}`);
    assert.equal(selfBefore.model,'gpt-6-luna'); assert.equal(selfBefore.effort,'high');
    assert.equal(runs().filter(r=>r.id===self.id).length,1);
    const selfThread=await api('POST','/threads',{project:a.id,title:'Continue with changed configuration',members:[String(self.id)]});
    await api('POST','/messages',{thread:selfThread.id,text:'Continue'});
    await api('POST',`/agents/${self.id}/reopen`,{});
    await until(()=>runs().filter(r=>r.id===self.id).length===2,'self-change second turn');
    const selfRun=runs().filter(r=>r.id===self.id)[1];
    assert.equal(selfRun.model,'gpt-6-luna'); assert.equal(selfRun.resume,true);
    assert.match(selfRun.prompt,/Running configuration[\s\S]*gpt-6-luna \/ effort high/);
    await finished(self.id); assert.equal((await api('GET',`/agents/${self.id}`)).session,selfBefore.session);
    await api('PUT',`/projects/${a.id}/config`,{config:mine.id});

    // Explicit same-provider recovery preserves the failed turn, not queued choices.
    const retryConfig=structuredClone(defaults);
    retryConfig.crash_retries['gpt-6-sol']={harness:'codex',model:'gpt-6-luna'};
    retryConfig.limits.active.hard=0;
    retryConfig.limits.active.soft=null;
    await api('PUT',`/projects/${a.id}/config`,{custom:retryConfig});
    assert.equal((await api('GET',`/overview?project=${a.id}`)).settings.crash_retries['gpt-6-sol'].same_model_retries,0);
    const retry=await api('POST','/agents',{project:a.id,harness:'codex',effort:'high',task:'POLICY_TEST',force:true});
    await until(async()=>(await api('GET',`/agents/${retry.id}`)).retry?.blocked?.includes('Hard limit'),'retry waits for an active slot');
    assert.equal(runs().filter(r=>r.id===retry.id).length,1);
    await api('POST','/agent-config',{id:retry.id,effort:'low'});
    await stop(); await start(); // Preserve the failed effort, not the queued one.
    retryConfig.limits.active.hard=1;
    await api('PUT',`/projects/${a.id}/config`,{custom:retryConfig});
    await until(()=>runs().filter(r=>r.id===retry.id).length===2,'configured same-provider retry');
    const retryRuns=runs().filter(r=>r.id===retry.id);
    assert.equal(retryRuns[1].resume,true); assert.equal(retryRuns[1].model,'gpt-6-luna');
    assert.ok(retryRuns[1].args.includes('model_reasoning_effort="high"'));
    assert.equal((await api('GET',`/agents/${retry.id}`)).effort,'high');
    assert.equal(fs.existsSync(`/proc/${retryRuns[0].pid}`),false,'old process exited before retry');
    assert.match(retryRuns[1].prompt,/crash recovery/i);
    await finished(retry.id);
    retryConfig.limits.active=structuredClone(defaults.limits.active);

    // An unsupported ultra maps to max on Luna, unless max is disallowed.
    await api('PUT',`/projects/${a.id}/config`,{custom:retryConfig});
    const incompatible=await api('POST','/agents',{project:a.id,harness:'codex',effort:'ultra',task:'POLICY_TEST'});
    await until(()=>runs().filter(r=>r.id===incompatible.id).length===2,'ultra mapped to Luna max');
    assert.ok(runs().filter(r=>r.id===incompatible.id)[1].args.includes('model_reasoning_effort="max"'));
    assert.equal((await api('GET',`/agents/${incompatible.id}`)).effort,'max');
    await finished(incompatible.id);

    const forbiddenMapping=structuredClone(retryConfig);
    forbiddenMapping.harnesses.codex.efforts=forbiddenMapping.harnesses.codex.efforts.filter(e=>e!=='max');
    await api('PUT',`/projects/${a.id}/config`,{custom:forbiddenMapping});
    const disallowed=await api('POST','/agents',{project:a.id,harness:'codex',effort:'ultra',task:'POLICY_TEST'});
    await until(async()=>(await api('GET',`/agents/${disallowed.id}`)).retry?.blocked?.includes('effort'),'mapped max remains subject to project effort permissions');
    assert.equal(runs().filter(r=>r.id===disallowed.id).length,1);
    await api('POST',`/agents/${disallowed.id}/close`,{});
    await api('PUT',`/projects/${a.id}/config`,{custom:retryConfig});

    // Item diagnostics are visible notices, not failed turns or retry triggers.
    const diagnostic=await api('POST','/agents',{project:a.id,harness:'codex',task:'STARTUP_DIAGNOSTIC_TEST'});
    await finished(diagnostic.id);
    assert.equal((await api('GET',`/agents/${diagnostic.id}`)).problem,null);
    assert.equal(runs().filter(r=>r.id===diagnostic.id).length,1,'successful startup warnings do not trigger configured recovery');
    assert.deepEqual((await api('GET',`/history?project=${a.id}&agent=${diagnostic.id}&kind=agent.failed`)).events,[]);
    const diagnosticLog=(await api('GET',`/agents/${diagnostic.id}/log`)).items;
    assert.equal(diagnosticLog.filter(entry=>entry.title.includes(startupDiagnostic.item.message)).length,1);
    assert.ok(diagnosticLog.every(entry=>Number.isInteger(entry.at) && entry.at>0));
    assert.ok(diagnosticLog.some(entry=>entry.kind==='turn' && entry.phase==='started'));
    assert.ok(diagnosticLog.some(entry=>entry.kind==='turn' && entry.phase==='ended'));
    const diagnosticFailure=await api('POST','/agents',{project:b.id,harness:'codex',task:'STARTUP_DIAGNOSTIC_FAILURE_TEST'});
    await finished(diagnosticFailure.id,'crashed',b.id);
    assert.equal((await api.forProject(b.id)('GET',`/agents/${diagnosticFailure.id}`)).problem,'its process exited with an error','a warning alone is not invented as the cause of a nonzero exit');
    await api.forProject(b.id)('POST',`/agents/${diagnosticFailure.id}/close`,{});

    // The parent already exited successfully when its stdout-owning descendant
    // reports failure. That late frame must stop the pipe owner, not hang forever.
    const lateFailure=await api('POST','/agents',{project:b.id,harness:'codex',task:'LATE_FAILURE_PIPE_TEST'});
    const lateChildFile=path.join(bHome,`late-failure-child-${lateFailure.id}`);
    await until(()=>fs.existsSync(lateChildFile),'late-failure descendant starts');
    const lateChild=Number(fs.readFileSync(lateChildFile,'utf8'));
    await finished(lateFailure.id,'crashed',b.id);
    assert.equal((await api.forProject(b.id)('GET',`/agents/${lateFailure.id}`)).problem,'Delayed background failure');
    assert.equal(fs.existsSync(`/proc/${runs(b.id).find(r=>r.id===lateFailure.id).pid}`),false,'successful parent was reaped despite the inherited stdout pipe');
    await until(()=>!fs.existsSync(`/proc/${lateChild}/stat`) || fs.readFileSync(`/proc/${lateChild}/stat`,'utf8').includes(') Z '),'late-failure descendant is stopped');
    await new Promise(resolve=>setTimeout(resolve,1100));
    assert.equal(runs(b.id).filter(r=>r.id===lateFailure.id).length,1,'no configured rule means no invented automatic retry');
    await api.forProject(b.id)('POST',`/agents/${lateFailure.id}/close`,{});

    // Duplicate error frames and the real cyber-risk wording are a single crash.
    const cyber=await api('POST','/agents',{project:a.id,harness:'codex',task:'CYBER_FAILURE_TEST'});
    await until(()=>runs().filter(r=>r.id===cyber.id).length===2,'cyber-risk process crash recovers');
    assert.equal(runs().filter(r=>r.id===cyber.id)[1].model,'gpt-6-luna');
    assert.match(runs().filter(r=>r.id===cyber.id)[1].prompt,/flagged for possible cybersecurity risk/);
    assert.ok(!runs().filter(r=>r.id===cyber.id)[1].prompt.includes(startupDiagnostic.item.message),'recovery context records the actual failure rather than the earlier hook warning');
    const cyberFailures=(await api('GET',`/history?project=${a.id}&agent=${cyber.id}&kind=agent.failed`)).events;
    assert.equal(cyberFailures.length,1);
    assert.match(cyberFailures[0].details.reason,/^This content was flagged for possible cybersecurity risk\./);
    await finished(cyber.id);
    assert.equal(runs().filter(r=>r.id===cyber.id).length,2,'duplicate terminal frames do not launch duplicate retries');
    const refusal=await api('POST','/agents',{project:a.id,harness:'codex',task:'REFUSAL_OK_TEST'});
    await finished(refusal.id);
    assert.equal(runs().filter(r=>r.id===refusal.id).length,1,'a normally completed refusal is not a crash');

    // Two retries means original + two same-session attempts, then replacement.
    retryConfig.crash_retries['gpt-6-sol'].same_model_retries=2;
    await api('PUT',`/projects/${a.id}/config`,{custom:retryConfig});
    const counted=await api('POST','/agents',{project:a.id,harness:'codex',task:'RETRY_COUNT_TEST'});
    await until(()=>runs().filter(r=>r.id===counted.id).length===2,'first same-model attempt');
    await finished(counted.id,'crashed');
    retryConfig.limits.active.hard=0; retryConfig.limits.active.soft=null;
    await api('PUT',`/projects/${a.id}/config`,{custom:retryConfig});
    await until(async()=>(await api('GET',`/agents/${counted.id}`)).retry?.blocked?.includes('Hard limit'),'second attempt waits within active limit');
    await stop(); await start();
    assert.equal(runs().filter(r=>r.id===counted.id).length,2,'restart does not bypass a waiting retry');
    retryConfig.limits.active=structuredClone(defaults.limits.active);
    await api('PUT',`/projects/${a.id}/config`,{custom:retryConfig});
    await until(()=>runs().filter(r=>r.id===counted.id).length===4,'persisted retry count reaches replacement');
    const countRuns=runs().filter(r=>r.id===counted.id);
    assert.deepEqual(countRuns.map(r=>r.model),['gpt-6-sol','gpt-6-sol','gpt-6-sol','gpt-6-luna']);
    assert.deepEqual(countRuns.map(r=>r.resume),[false,true,true,true]);
    for(let index=1;index<countRuns.length;index++) {
      assert.ok(countRuns[index].at-countRuns[index-1].at>=1900,'failures wait at least two seconds before the next attempt');
      assert.equal(fs.existsSync(`/proc/${countRuns[index-1].pid}`),false,'prior process exited before the next attempt');
    }
    await finished(counted.id);

    // Success starts a fresh retry budget on the next failed turn.
    retryConfig.crash_retries['gpt-6-sol'].same_model_retries=1;
    await api('PUT',`/projects/${a.id}/config`,{custom:retryConfig});
    const reset=await api('POST','/agents',{project:a.id,harness:'codex',task:'RECOVER_ONCE_TEST'});
    await finished(reset.id);
    assert.deepEqual(runs().filter(r=>r.id===reset.id).map(r=>r.model),['gpt-6-sol','gpt-6-sol']);
    const resetThread=await api('POST','/threads',{project:a.id,title:'A new turn after successful recovery',members:[String(reset.id)]});
    await api('POST','/messages',{thread:resetThread.id,text:'Continue with a fresh retry budget'});
    await api('POST',`/agents/${reset.id}/reopen`,{});
    await finished(reset.id);
    assert.deepEqual(runs().filter(r=>r.id===reset.id).map(r=>r.model),Array(4).fill('gpt-6-sol'));

    // An explicit manual retry also starts over rather than inheriting used attempts.
    const manual=await api('POST','/agents',{project:a.id,harness:'codex',task:'RETRY_COUNT_TEST'});
    await until(()=>runs().filter(r=>r.id===manual.id).length===2,'manual-reset first retry');
    await finished(manual.id,'crashed');
    await api('POST',`/agents/${manual.id}/resume`,{});
    await until(()=>runs().filter(r=>r.id===manual.id).length===4,'manual retry has a new same-model budget');
    assert.deepEqual(runs().filter(r=>r.id===manual.id).map(r=>r.model),Array(4).fill('gpt-6-sol'));
    await finished(manual.id,'crashed');
    await api('POST',`/agents/${manual.id}/close`,{});
    retryConfig.crash_retries['gpt-6-sol'].same_model_retries=0;

    // User pause and server shutdown remain pauses, not recovery triggers.
    await api('PUT',`/projects/${a.id}/config`,{custom:retryConfig});
    const paused=await api('POST','/agents',{project:a.id,harness:'codex',task:'USER_PAUSE_TEST'});
    await until(()=>runs().some(r=>r.id===paused.id),'pause fixture started');
    await api('POST',`/agents/${paused.id}/pause`,{});
    await new Promise(r=>setTimeout(r,2100));
    assert.equal((await api('GET',`/agents/${paused.id}`)).state,'paused');
    assert.equal(runs().filter(r=>r.id===paused.id).length,1);
    await until(async()=>!(await api('GET',`/agents/${paused.id}`)).stopping,'paused worker cleanup finishes');
    await api('POST',`/agents/${paused.id}/close`,{});
    const shutdown=await api('POST','/agents',{project:a.id,harness:'codex',task:'SERVER_STOP_TEST'});
    await until(()=>runs().some(r=>r.id===shutdown.id),'shutdown fixture started');
    await stop(); await start();
    await new Promise(r=>setTimeout(r,2100));
    assert.equal((await api('GET',`/agents/${shutdown.id}`)).state,'paused');
    assert.equal(runs().filter(r=>r.id===shutdown.id).length,1);
    await api('POST',`/agents/${shutdown.id}/close`,{});

    // Cross-provider handoff retains threads/marks, references the actual history,
    // starts a fresh native session, and leaves an inspectable replaced predecessor.
    retryConfig.crash_retries['gpt-6-sol']={harness:'claude',model:'claude-sonnet-5-5'};
    await api('PUT',`/projects/${a.id}/config`,{custom:retryConfig});
    const handoffActive=await api('POST','/threads',{project:a.id,title:'Dynamic handoff active',watch:['active','group:reviewers'],include_user:false});
    const handoffFailed=await api('POST','/threads',{project:a.id,title:'Dynamic handoff failures',watch:['crashed','group:reviewers'],include_user:false});
    const handoff=await api('POST','/agents',{project:a.id,harness:'codex',effort:'high',task:'HANDOFF_TEST',group:'reviewers'});
    await api('POST','/agent-config',{id:handoff.id,effort:'low'});
    const handoffThread=await api('POST','/threads',{project:a.id,title:'Inherited task',members:[String(handoff.id)]});
    const handoffMessage=await api('POST','/messages',{thread:handoffThread.id,text:'Context for replacement'});
    await api('POST','/marks',{agent:handoff.id,ids:[handoffMessage.id],mark:'in-progress'});
    const handed=await until(async()=>{const v=await api('GET',`/agents/${handoff.id}`);return v.retry?.replacement && v;},'cross-provider replacement');
    const replacement=handed.retry.replacement;
    await until(()=>runs().some(r=>r.id===replacement),'replacement launched');
    const replacementRun=runs().find(r=>r.id===replacement);
    const replacementHistory=await api('GET',`/history?project=${a.id}&agent=${replacement}&kind=agent.created`);
    assert.equal(replacementHistory.events.length,1);
    assert.equal(replacementHistory.events[0].actor,'acom','automatic replacement creation is not attributed to the user');
    assert.equal(replacementHistory.events[0].details.predecessor,handoff.id);
    assert.equal(replacementRun.harness,'claude'); assert.equal(replacementRun.resume,false);
    assert.equal(replacementRun.args[replacementRun.args.indexOf('--effort')+1],'high');
    assert.equal((await api('GET',`/agents/${replacement}`)).effort,'high');
    assert.ok(replacementRun.prompt.includes(handed.conversation_history));
    assert.ok(replacementRun.prompt.includes(handed.activity_command));
    assert.match(replacementRun.prompt,new RegExp(`launched by agent ${handoff.id}`));
    assert.match(replacementRun.prompt,new RegExp(`thread #${handoffThread.id}`));
    assert.equal((await api('GET',`/agents/${replacement}`)).group,'reviewers');
    assert.deepEqual((await api('GET',`/threads/${handoffActive.id}`)).members,[replacement],'the committed replacement joins its live audience, not the predecessor');
    assert.deepEqual((await api('GET',`/threads/${handoffFailed.id}`)).members,[],'derived crashed membership is not inherited as a static pin');
    assert.ok((await api('GET',`/threads/${handoffThread.id}`)).members.includes(replacement));
    assert.ok((await api('GET',`/inbox/${replacement}?mark=in-progress`)).some(m=>m.id===handoffMessage.id));
    assert.doesNotMatch(replacementRun.prompt,/respect provider policies|evade refusal|prohibited work/i);
    await finished(replacement);
    assert.deepEqual((await api('GET',`/threads/${handoffActive.id}`)).members,[],'finished replacement leaves the live active audience');
    const predecessor=await api('GET',`/agents/${handoff.id}`);
    assert.equal(predecessor.state,'replaced');
    for(const action of ['resume','reopen','pause','close']) await api('POST',`/agents/${handoff.id}/${action}`,{},409);
    await api('POST','/agent-config',{id:handoff.id,model:'gpt-6-luna',effort:'medium'},409);
    await api('POST',`/agents/${handoff.id}/status`,{text:'Cannot edit a replaced agent'},409);
    await api('POST',`/agents/${handoff.id}/group`,{group:'Cannot move a replaced agent'},409);
    await api('POST',`/agents/${handoff.id}/done`,{},409);
    const unchangedPredecessor=await api('GET',`/agents/${handoff.id}`);
    assert.deepEqual(unchangedPredecessor.retry,predecessor.retry,'terminal operations preserve the replacement link and retry history');
    assert.equal(unchangedPredecessor.state,'replaced');
    assert.equal(unchangedPredecessor.session,predecessor.session);
    assert.equal(unchangedPredecessor.group,predecessor.group);
    assert.equal(unchangedPredecessor.status,predecessor.status);
    assert.ok((await api('GET',`/agents/${handoff.id}/log`)).items.length>0,'replaced output remains readable');

    // Ownership belongs to the committed successor even if its client is absent.
    fs.renameSync(path.join(bin,'claude'),path.join(bin,'claude-unavailable'));
    try {
      const failedHandoff=await api('POST','/agents',{project:a.id,harness:'codex',task:'HANDOFF_TEST'});
      const failedView=await until(async()=>{
        const view=await api('GET',`/agents/${failedHandoff.id}`);
        return view.state==='replaced' && view.retry?.replacement && view;
      },'replacement owns the failed start');
      const failedTarget=failedView.retry.replacement;
      await finished(failedTarget,'crashed');
      assert.match((await api('GET',`/agents/${failedTarget}`)).problem,/claude|No such file|not found/i);
      assert.equal(runs().some(run=>run.id===failedTarget),false,'missing client never activates a replacement process');
      await api('POST',`/agents/${failedHandoff.id}/resume`,{},409);
      await api('POST',`/agents/${failedTarget}/close`,{});
    } finally { fs.renameSync(path.join(bin,'claude-unavailable'),path.join(bin,'claude')); }

    for(const [model,expected] of [['claude-sonnet-5-5','max'],['claude-haiku-4-5','medium']]) {
      retryConfig.crash_retries['gpt-6-sol']={harness:'claude',model};
      await api('PUT',`/projects/${a.id}/config`,{custom:retryConfig});
      const effortSource=await api('POST','/agents',{project:a.id,harness:'codex',effort:'ultra',task:'HANDOFF_TEST'});
      const targetId=await until(async()=>(await api('GET',`/agents/${effortSource.id}`)).retry?.replacement,`${model} mapped effort handoff`);
      await until(()=>runs().some(r=>r.id===targetId),'mapped effort replacement launched');
      const effortRun=runs().find(r=>r.id===targetId);
      assert.equal(effortRun.model,model);
      assert.equal((await api('GET',`/agents/${targetId}`)).effort,expected);
      if(expected==='medium') assert.equal(effortRun.args.includes('--effort'),false,'fixed-effort Haiku receives no artificial flag');
      else assert.equal(effortRun.args[effortRun.args.indexOf('--effort')+1],expected);
      assert.match(effortRun.prompt,new RegExp(`ultra[^\\n]*${expected}`));
      await finished(targetId);
    }

    // A -> B -> A cycle stops after B even across providers and server restart.
    retryConfig.crash_retries['gpt-6-sol']={harness:'claude',model:'claude-sonnet-5-5'};
    retryConfig.crash_retries['claude-sonnet-5-5']={harness:'codex',model:'gpt-6-sol'};
    await api('PUT',`/projects/${a.id}/config`,{custom:retryConfig});
    const cycle=await api('POST','/agents',{project:a.id,harness:'codex',task:'RETRY_CHAIN_TEST'});
    const cycleNext=await until(async()=>{const v=await api('GET',`/agents/${cycle.id}`);return v.retry?.replacement;},'cycle first replacement');
    await until(async()=>{const v=await api('GET',`/agents/${cycleNext}`);return v.retry?.blocked?.includes('cycle');},'cycle stopped');
    assert.equal(runs().filter(r=>r.id===cycle.id).length,1); assert.equal(runs().filter(r=>r.id===cycleNext).length,1);
    await stop(); await start();
    await new Promise(r=>setTimeout(r,1100));
    assert.equal(runs().filter(r=>r.id===cycleNext).length,1);
    assert.equal((await api('GET',`/agents/${handoff.id}`)).state,'replaced');
    assert.deepEqual((await api('GET',`/agents/${handoff.id}`)).retry,predecessor.retry,'replacement history survives restart');
    await api('PUT',`/projects/${a.id}/config`,{config:mine.id});

    const rejected=await api('POST','/agents',{project:a.id,harness:'codex',model:'gpt-6.1-sol',task:'UNSUPPORTED_TEST'});
    await until(async()=>(await api('GET',`/agents/${rejected.id}`)).state==='crashed','unsupported model error');
    assert.match((await api('GET',`/agents/${rejected.id}`)).problem,/^The 'gpt-6.1-sol' model is not supported/);
    const noCap=structuredClone(defaults); noCap.limits.usage.codex={soft:null,hard:null}; noCap.auto_resume=false;
    noCap.crash_retries['gpt-6-sol']={harness:'codex',model:'gpt-6-luna',same_model_retries:2};
    await api('PUT',`/configs/${mine.id}`,{settings:noCap});
    await api('PUT','/global-settings',{settings:{usage_poll_secs:15,metrics_sample_secs:5}});
    const quota=(used,reset)=>({rateLimits:{primary:{usedPercent:used,resetsAt:reset}}});
    const subscription=path.join(home,'subscription.json');
    const resetAt=Math.floor(Date.now()/1000)+2;
    fs.writeFileSync(subscription,JSON.stringify(quota(100,resetAt)));
    const exhausted=await api('POST','/agents',{project:a.id,harness:'codex',task:'LIMIT_TEST'});
    await until(async()=>(await api('GET',`/agents/${exhausted.id}`)).pause_reason==='limit','harness subscription pause with no hard cap');
    await new Promise(resolve=>setTimeout(resolve,3200));
    assert.equal((await api('GET',`/agents/${exhausted.id}`)).state,'paused');
    assert.equal(runs().filter(r=>r.id===exhausted.id).length,1,'quota waits do not consume crash retries');
    const checks=fs.readFileSync(path.join(home,'checks.jsonl'),'utf8').trim().split('\n').map(JSON.parse);
    assert.ok(checks.some(c=>c.at>=resetAt*1000 && c.at<=(resetAt+2)*1000),'provider-reported reset gets an immediate check, not the periodic delay');
    await api('PUT','/global-settings',{settings:{usage_poll_secs:3600,metrics_sample_secs:5}});
    fs.writeFileSync(subscription,JSON.stringify({hang:true})); await api('POST','/usage/check',{provider:'codex'});
    await until(async()=>(await api('GET',`/limits?project=${a.id}`)).checks.some(c=>c.provider==='codex'&&c.error?.includes('timed out')),'a stalled usage probe times out',20000);
    assert.equal((await api('GET',`/agents/${exhausted.id}`)).state,'paused');
    if(os.platform()==='linux') {
      const child=Number(fs.readFileSync(path.join(home,'usage-child-pid'),'utf8'));
      await until(()=> !fs.existsSync(`/proc/${child}/stat`) || fs.readFileSync(`/proc/${child}/stat`,'utf8').includes(') Z '),'usage probe descendants stop too');
    }
    fs.writeFileSync(subscription,'{}'); await api('POST','/usage/check',{provider:'codex'});
    await until(async()=>(await api('GET',`/limits?project=${a.id}`)).checks.some(c=>c.provider==='codex'&&c.error),'unknown status does not clear quota');
    assert.equal((await api('GET',`/agents/${exhausted.id}`)).state,'paused');
    await api('PUT','/global-settings',{settings:{usage_poll_secs:15,metrics_sample_secs:5}});
    fs.writeFileSync(subscription,JSON.stringify(quota(0,Math.floor(Date.now()/1000)+3600)));
    await until(async()=>(await api('GET',`/limits?project=${a.id}`)).usage.filter(u=>u.provider==='codex').every(u=>u.used_pct===0),'periodic checks discover an early reset',20000);
    assert.equal((await api('GET',`/agents/${exhausted.id}`)).state,'paused','auto-resume is off');
    noCap.auto_resume=true; await api('PUT',`/configs/${mine.id}`,{settings:noCap});
    await until(()=>runs().filter(r=>r.id===exhausted.id).length===2,'automatic same-session recovery');
    const recovery=runs().filter(r=>r.id===exhausted.id)[1];
    assert.ok(recovery.resume); assertResumeWarning(recovery.prompt,defaults.prompts.resume);
    assert.match(recovery.prompt,/Literal \{updates\} resume/);
    assert.match(recovery.prompt,/codex 0% \(no limit\)/);
    assert.ok(recovery.prompt.lastIndexOf('## Limits and rules right now') > recovery.prompt.lastIndexOf('user changed the limits or rules'));
    await finished(exhausted.id); await api('PUT',`/configs/${mine.id}`,{settings:defaults});
    const solo=await api('POST','/threads',{project:a.id,title:'User notes',members:[]});
    assert.deepEqual((await api('GET',`/threads/${solo.id}`)).members,[0]);
    assert.match(cli(first,['thread','read',String(solo.id)]),/user/);
    await api('POST',`/threads/${solo.id}/user`,{joined:false});
    assert.deepEqual((await api('GET',`/threads/${solo.id}`)).members,[]);
    await api('POST','/messages',{thread:solo.id,text:'Posting joins me again'});
    assert.deepEqual((await api('GET',`/threads/${solo.id}`)).members,[0]);
    assert.deepEqual(await api('GET','/settings'),defaults);
    await api('GET',`/p/${a.id}/not-a-route`,null,404);
    await api('POST', '/configs/default/remove', {}, 409);
    await api('POST', '/configs', { name: '  ', settings: defaults }, 400);
    await api('POST', '/configs', { name: 'Default', settings: defaults }, 409);
    const small = structuredClone(defaults);
    small.limits.active = { soft: null, hard: 1 };
    small.harnesses.codex.model = 'gpt-6-luna'; small.harnesses.codex.effort = 'low';
    small.harnesses.codex.models = ['gpt-6-luna']; small.harnesses.codex.efforts = ['low'];
    small.harnesses.codex.flags.push('--config', 'acom_test=true');
    small.limits.context = { soft: null, hard: 123456 };
    small.done_closes = false; small.auto_resume = false;
    const saved = await api('POST', '/configs', { name: 'Small', settings: small });
    await api('PUT', `/projects/${a.id}/config`, { config: saved.id });
    const custom = structuredClone(defaults);
    custom.limits.active = { soft: null, hard: 1 };
    custom.auto_resume = false; custom.done_closes = false;
    await api('PUT', `/projects/${b.id}/config`, { custom });
    await api('PUT', `/projects/${a.id}/config`, { config: saved.id, custom }, 400);
    await api('PUT', `/projects/${a.id}/config`, { config: '99999999999999999999999999999999' }, 404);
    await api('POST', `/configs/${saved.id}/remove`, {}, 409);
    const scopedA = await api('POST', '/agents', { project: a.id, harness: 'codex', task: 'Project A defaults' });
    const scopedB = await api('POST', '/agents', { project: b.id, harness: 'codex', task: 'Project B defaults' });
    // Each hard-1 project gets a slot: there is no machine-wide hard-1 cap.
    for (const p of [a.id, b.id]) assert.equal((await api('GET', `/limits?project=${p}`)).active.total, 1);
    await api('POST', '/agents', { project: a.id, harness: 'codex', task: 'Over project cap' }, 409);
    await api('POST', `/p/${a.id}/agents`, { agent: scopedA.id, project: b.id, harness: 'codex', model: 'gpt-6.1-sol', task: 'Disallowed helper' }, 400);
    await until(() => runs().some(r => r.id === scopedA.id), 'saved config harness started');
    const scopedRun = runs().find(r => r.id === scopedA.id);
    assert.equal(scopedRun.args[scopedRun.args.indexOf('-m') + 1], 'gpt-6-luna');
    assert.ok(scopedRun.args.includes('model_reasoning_effort="low"'));
    assert.ok(scopedRun.args.includes('acom_test=true'));
    assert.ok(scopedRun.args.includes('model_auto_compact_token_limit=123456'));
    assert.match(scopedRun.prompt, /New messages in its threads can wake it, subject to limits/);
    await finished(scopedA.id, 'done'); await finished(scopedB.id, 'done',b.id);
    // A queued wake in a full project must not hold up a different project's wake.
    const blocker = await api('POST', '/agents', { project: a.id, harness: 'codex', task: 'Hold project A slot' });
    const configThread = await api('POST', '/threads', { project: a.id, title: 'Changed rules', members: [String(scopedA.id)] });
    await api('POST', '/messages', { thread: configThread.id, text: 'Wait for project A slot' });
    assert.ok((await api('GET', `/agents/${scopedA.id}`)).wake_queued_at);
    const otherThread = await api('POST', '/threads', { project: b.id, title: 'Independent done-only wake', watch: ['done'] });
    await api.forProject(b.id)('POST', '/messages', { thread: otherThread.id, text: 'Use project B slot' });
    await until(() => runs(b.id).filter(r => r.id === scopedB.id).length === 2, 'project B wakes despite blocked project A');
    const doneWake=runs(b.id).filter(r=>r.id===scopedB.id)[1];
    assert.match(doneWake.prompt, /## Limits and rules right now/);
    const doneCoordination=doneWake.prompt.split('\n').find(line=>line.startsWith('[acom] Coordination:'));
    assert.match(doneCoordination,/\bleft 1\b/,'done-only membership leaves before the wake prompt is rendered');
    assert.match(doneCoordination,/\bpending 1\b/,'the triggering message remains pending after leaving its audience');
    assert.doesNotMatch(doneCoordination,/\bthreads [1-9]/,'summary describes the current working audience rather than the old done audience');
    assert.equal(doneWake.membership_snapshot.state,'working');
    assert.ok(!doneWake.membership_snapshot.threads.includes(otherThread.id));
    assert.deepEqual((await api.forProject(b.id)('GET',`/threads/${otherThread.id}`)).members,[0]);
    assert.equal((await api('GET', `/agents/${scopedA.id}`)).state, 'done');
    await finished(blocker.id, 'done');
    await until(() => runs().filter(r => r.id === scopedA.id).length === 2, 'project A wakes when its slot clears');
    await finished(scopedA.id, 'done'); await finished(scopedB.id, 'done',b.id);
    // Shared config edits propagate, while a project's custom config is unchanged.
    small.limits.active.hard = 2;
    await api('PUT', `/configs/${saved.id}`, { name: 'Small renamed', settings: small });
    assert.equal((await api('GET', `/overview?project=${a.id}`)).settings.limits.active.hard, 2);
    assert.equal((await api('GET', `/overview?project=${b.id}`)).settings.limits.active.hard, 1);
    assert.equal((await api('GET', '/configs')).find(config=>config.id==='default').settings.limits.active.hard, 8);
    await api('POST', '/messages', { thread: configThread.id, text: 'Check changed settings' });
    await until(() => runs().filter(r => r.id === scopedA.id).length === 3, 'rule change delivered on wake');
    assert.match(runs().filter(r => r.id === scopedA.id)[2].prompt, /user changed the limits or rules/);
    const changedWake = runs().filter(r=>r.id===scopedA.id)[2].prompt;
    assert.match(changedWake.split('## Limits and rules right now').at(-1), /Active agents: \d+ \(soft none, hard 2\)/);
    assert.ok(changedWake.lastIndexOf('## Limits and rules right now') > changedWake.indexOf('user changed the limits or rules'));
    await finished(scopedA.id, 'done');
    const savedRead = (await api('GET', `/threads/${thread.id}`)).last_read;
    await api('POST', '/messages', { agent: one.id, thread: thread.id, text: 'Unread survives restart' });
    await api('PUT',`/configs/${mine.id}`,{name:'Mine renamed',settings:defaults});
    const savedConfigRows=storedConfigs();
    await stop(); await start();
    assert.deepEqual(storedConfigs(),savedConfigRows,'restart leaves only named configs and preserves their exact saved settings');
    assert.equal((await api('GET', `/threads/${thread.id}`)).last_read, savedRead);
    assert.equal((await api('GET', `/threads/${thread.id}`)).unread, 1);
    assert.equal((await api('GET', `/overview?project=${a.id}`)).settings.auto_resume, false);
    assert.equal((await api('GET', `/overview?project=${b.id}`)).project.config, null);
    assert.equal((await api('GET', '/configs')).find(c => c.id === saved.id).name, 'Small renamed');
    assert.deepEqual((await api('GET','/configs')).find(c=>c.id==='default').settings,builtin.settings,'Default stays built-in after configuration edits and restart');
    assert.equal((await api('GET','/configs')).find(c=>c.id===mine.id).name,'Mine renamed');
    assert.deepEqual((await api('GET','/configs')).find(c=>c.id===mine.id).settings,defaults,'startup preserves editable saved configurations');
    await api('PUT', `/projects/${b.id}/config`, { config: saved.id });
    assert.deepEqual((await api('GET', '/configs')).find(c => c.id === saved.id).projects.toSorted(), [a.id, b.id].toSorted());
    for (const p of [a.id, b.id]) await api('PUT', `/projects/${p}/config`, { config: mine.id });
    await api('POST', `/configs/${saved.id}/remove`, {});
    assert.deepEqual((await api('GET', '/projects')).map(p=>p.id).toSorted(),[a.id,b.id,...waitProjects.map(p=>p.id),...[lifecycleProject,followupProject].filter(Boolean).map(p=>p.id)].toSorted());
    assert.equal(fs.existsSync(path.join(first, '.acom')), false);
    assert.equal(fs.existsSync(path.join(second, '.acom')), false);
    // Percentages are not provider rejections. Exercise actual stream parsing
    // and unsuccessful provider exits for both fake clients with no hard cap.
    const uncapped=structuredClone(defaults);
    uncapped.auto_resume=false; uncapped.crash_retries={};
    await api('PUT','/global-settings',{settings:{usage_poll_secs:3600,metrics_sample_secs:5}});
    uncapped.limits.active={soft:null,hard:null};
    for(const limits of [uncapped.limits.active_per_harness,uncapped.limits.usage]) for(const key of Object.keys(limits)) limits[key]={soft:null,hard:null};
    await api('PUT',`/projects/${a.id}/config`,{custom:uncapped});
    for(const harness of ['codex','claude']) {
      const percent=await api('POST','/agents',{project:a.id,harness,task:'PERCENT_ONLY_TEST ordinary work'});
      await finished(percent.id);
      assert.equal((await api('GET',`/agents/${percent.id}`)).state,'closed',`${harness} reported100% must not synthesize a hard pause`);
      assert.ok((await api('GET',`/limits?project=${a.id}`)).usage.some(row=>row.provider===harness && row.used_pct===100),`${harness} fake stream's100% reading was captured`);
      const unknown=await api('POST','/agents',{project:a.id,harness,task:'CRASH_TEST unknown exit at100%'});
      await until(async()=>(await api('GET',`/agents/${unknown.id}`)).state==='crashed',`${harness} unknown exit remains a crash`);
      assert.equal((await api('GET',`/agents/${unknown.id}`)).pause_reason,null);
      await api('POST',`/agents/${unknown.id}/close`,{});
      const model=uncapped.harnesses[harness].model;
      uncapped.crash_retries[model]={harness:harness==='codex'?'claude':'codex',model:harness==='codex'?'claude-sonnet-5-5':'gpt-6-luna',same_model_retries:1};
      await api('PUT',`/projects/${a.id}/config`,{custom:uncapped});
      const quota=await api('POST','/agents',{project:a.id,harness,task:'LIMIT_TEST explicit provider quota rejection'});
      await until(async()=>(await api('GET',`/agents/${quota.id}`)).pause_reason==='limit',`${harness} quota interruption is not a crash`);
      await new Promise(resolve=>setTimeout(resolve,2200));
      const paused=await api('GET',`/agents/${quota.id}`);
      assert.equal(paused.state,'paused'); assert.equal(paused.retry,null);
      assert.equal(runs().filter(run=>run.id===quota.id).length,1,'quota must not consume configured crash retries');
      await until(async()=>!(await api('GET',`/agents/${quota.id}`)).stopping,'quota worker cleanup finishes');
      await api('POST',`/agents/${quota.id}/close`,{});
      uncapped.crash_retries={};
      await api('PUT',`/projects/${a.id}/config`,{custom:uncapped});
    }
    assert.equal(stderr.replace(/^\[\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ\] tick: project [0-9a-f-]{36}: process pending start for agent \d+: database: TEST_REPLACEMENT_(OWNERSHIP|START)_FAILURE\n/gm,''),'','only deliberately injected replacement persistence failures may reach stderr');
  } finally {
    await stop();
    // Failed assertions can leave a deliberately held fake turn alive after
    // SIGTERM. Validate its temp home and fake path before stopping its group.
    for(const {pid,project} of runs(null)) {
      try {
        const vars=fs.readFileSync(`/proc/${pid}/environ`,'utf8').split('\0');
        const args=fs.readFileSync(`/proc/${pid}/cmdline`,'utf8').split('\0');
        if(vars.includes(`ACOM_HOME=${projectHome(home,project)}`) && args.some(arg=>arg===path.join(bin,'codex') || arg===path.join(bin,'claude'))) process.kill(-pid,'SIGKILL');
      } catch(error) { if(!['ENOENT','ESRCH'].includes(error.code)) throw error; }
    }
    for(const project of fs.readdirSync(path.join(home,'projects')).filter(name=>/^[0-9a-f-]{36}$/.test(name))) {
      const runHome=projectHome(home,project);
      for(const name of fs.readdirSync(runHome).filter(name=>/^(replacement|late-failure)-child-\d+$/.test(name) || /^restart-(escaped|late|idle)-\d+$/.test(name))) {
      try {
        const pid=Number(fs.readFileSync(path.join(runHome,name),'utf8'));
        const vars=fs.readFileSync(`/proc/${pid}/environ`,'utf8').split('\0');
        const stat=fs.readFileSync(`/proc/${pid}/stat`,'utf8');
        const group=Number(stat.slice(stat.lastIndexOf(')')+2).split(' ')[2]);
        if(vars.includes(`ACOM_HOME=${runHome}`) && (runs(project).some(run=>run.pid===group) || (name.startsWith('restart-') && group===pid))) process.kill(-group,'SIGKILL');
      } catch(error) { if(!['ENOENT','ESRCH'].includes(error.code)) throw error; }
      }
    }
    fs.rmSync(root, { recursive: true, force: true });
  }
});

async function waitShutdownChecks({api,cli,runs,finished,start,stop,root,home,env,defaults}) {
  const folder=path.join(root,'wait-restart'), otherFolder=path.join(root,'wait-restart-other');
  fs.mkdirSync(folder); fs.mkdirSync(otherFolder);
  const project=await api('POST','/projects',{path:folder}), other=await api('POST','/projects',{path:otherFolder});
  api=api.forProject(project.id);
  const accountHome=home;home=projectHome(home,project.id);
  const allRuns=runs;runs=(selected=project.id)=>allRuns(selected);
  const finish=finished;finished=(id,state,selected=project.id)=>finish(id,state,selected);
  const ownerCli=cli;cli=(cwd,args,extra={},input)=>ownerCli(cwd,args,{ACOM_URL:api.url(),...extra},input);
  env={...env,ACOM_URL:api.url()};
  const config=structuredClone(defaults);
  config.done_closes=false; config.auto_resume=false;
  config.prompts.resume='PAUSE_CUSTOM_GUIDANCE_WITHOUT_WARNINGS';
  config.allow_agent_model_change=true; config.allow_agent_effort_change=true;
  config.limits.active={soft:null,hard:null};
  for(const provider of Object.keys(config.limits.active_per_harness)) config.limits.active_per_harness[provider]={soft:null,hard:null};
  config.limits.usage.codex={soft:null,hard:50};
  for(const p of [project,other]) await api('PUT',`/projects/${p.id}/config`,{custom:config});
  const view=(id,selected=project.id)=>api.forProject(selected)('GET',`/agents/${id}`), captures=(id,selected=project.id)=>runs(selected).filter(run=>run.id===id);
  const dbAction=(action,selected=project.id)=>{
    const db=new DatabaseSync(path.join(projectHome(accountHome,selected),'acom.db'));
    try {attachGlobal(db,accountHome);return action(db);} finally {db.close();}
  };
  const alive=pid=>{
    try {return !fs.readFileSync(`/proc/${pid}/stat`,'utf8').includes(') Z ');} catch(error) {if(error.code==='ENOENT') return false;throw error;}
  };
  const launch=async(task,p=project,harness='codex')=>{
    const a=await api('POST','/agents',{project:p.id,harness,task});
    await until(()=>captures(a.id,p.id).length===1,`wait/restart fake agent ${a.id} starts`);
    await until(async()=>(await view(a.id,p.id)).session,`wait/restart fake agent ${a.id} records its session`);
    return {...a,project:p.id};
  };
  const ack=(id,delivery)=>api('POST',`/wait/${id}/ack`,{delivery_id:delivery});
  const cursor=(id,thread)=>dbAction(db=>db.prepare('SELECT last_notified FROM members WHERE agent_id=? AND thread_id=?').get(id,thread).last_notified);
  const spawnCli=(args,id)=>{
    const child=spawn(binary,args,{cwd:folder,env:{...env,ACOM_ID:String(id)},stdio:['ignore','pipe','pipe']});
    let stdout='',stderr=''; child.stdout.on('data',chunk=>stdout+=chunk); child.stderr.on('data',chunk=>stderr+=chunk);
    const done=new Promise((resolve,reject)=>{child.once('error',reject);child.once('exit',status=>resolve({status,stdout,stderr}));});
    return {child,done};
  };
  const rawWait=async(id,timeout)=>{
    try {
      const url=api.url();
      const response=await fetch(`${url}/wait/${id}`,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({timeout})});
      return {status:response.status,body:await response.json()};
    } catch(error) {return {error};}
  };
  let foreign,foreignHome,idleTool;
  const foreignHomePath=path.join(root,'foreign-tool-home'); fs.mkdirSync(foreignHomePath);
  const stopOwnedTool=(child,toolHome,toolUrl)=>{
    if(!child || !alive(child.pid)) return;
    const vars=fs.readFileSync(`/proc/${child.pid}/environ`,'utf8').split('\0');
    const stat=fs.readFileSync(`/proc/${child.pid}/stat`,'utf8');
    const group=Number(stat.slice(stat.lastIndexOf(')')+2).split(' ')[2]);
    assert.ok(vars.includes(`ACOM_HOME=${toolHome}`) && vars.includes(`ACOM_URL=${toolUrl}`) && group===child.pid,'cleanup must match the exact owned fixture process group');
    process.kill(-child.pid,'SIGKILL');
  };
  let ownUrl;
  const subscription=path.join(accountHome,'subscription.json');
  try {
    const waiter=await launch('MEMBERSHIP_HOLD_TEST foreground notification wait');
    const thread=await api('POST','/threads',{project:project.id,title:'Foreground wait notifications',members:[String(waiter.id)]});
    await api('POST',`/hook/${waiter.id}`,{});
    for(const timeout of [0,-1,3601,1.5,null,'1']) await api('POST',`/wait/${waiter.id}`,{timeout},400);
    const started=Date.now();
    const timeout=await api('POST',`/wait/${waiter.id}`,{timeout:1});
    assert.deepEqual(timeout,{text:'',delivery_id:null,timed_out:true});
    assert.ok(Date.now()-started>=800,'foreground timeout waits, rather than returning immediately');
    assert.equal((await view(waiter.id)).state,'working');
    assert.equal((await api('GET',`/limits?project=${project.id}`)).active.total,1,'foreground wait retains its active slot');
    assert.equal(captures(waiter.id).length,1,'wait does not start another provider turn');

    const exclusive=api('POST',`/wait/${waiter.id}`,{timeout:2});
    await new Promise(resolve=>setTimeout(resolve,150));
    await api('POST',`/wait/${waiter.id}`,{timeout:1},409);
    assert.equal((await exclusive).timed_out,true);

    const message=await api('POST','/messages',{thread:thread.id,text:'WAIT_PRIVATE_MESSAGE_CONTENT'});
    const batch=await api('POST',`/wait/${waiter.id}`,{timeout:1});
    assert.ok(batch.delivery_id>0); assert.equal(batch.timed_out,false);
    assert.match(batch.text,/1 new message/); assert.doesNotMatch(batch.text,/WAIT_PRIVATE_MESSAGE_CONTENT/);
    assert.deepEqual(await api('POST',`/wait/${waiter.id}`,{timeout:1}),batch,'lost response can be retried without changing its delivery');
    const later=await api('POST','/messages',{thread:thread.id,text:'WAIT_LATER_MESSAGE_CONTENT'});
    assert.equal((await api('POST',`/hook/${waiter.id}`,{})).text,'','hook cannot duplicate a pending wait receipt');
    assert.deepEqual(await ack(waiter.id,batch.delivery_id),{acknowledged:true});
    assert.equal(cursor(waiter.id,thread.id),message.id,'the delivery cursor remains pinned to its immutable snapshot after ACK');
    assert.match((await api('POST',`/hook/${waiter.id}`,{})).text,/1 new message/,'later arrival remains announceable after ACK');
    assert.equal((await api('POST',`/hook/${waiter.id}`,{})).text,'');
    for(const m of [message,later]) assert.equal((await api('GET',`/messages/${m.id}?agent=${waiter.id}`)).mark,'new','notification delivery does not mark content handled');
    await ack(waiter.id,batch.delivery_id);
    await api('POST','/messages',{thread:thread.id,text:'WAIT_THIRD_MESSAGE_CONTENT'});
    const newer=await api('POST',`/wait/${waiter.id}`,{timeout:1});
    assert.ok(newer.delivery_id>batch.delivery_id);
    await api('POST',`/wait/${waiter.id}/ack`,{delivery_id:batch.delivery_id},409);
    assert.deepEqual(await api('POST',`/wait/${waiter.id}`,{timeout:1}),newer,'stale ACK cannot clear a newer receipt');
    await ack(waiter.id,newer.delivery_id);

    const waitingCli=spawnCli(['wait','--timeout','5s'],waiter.id);
    try {
      await new Promise(resolve=>setTimeout(resolve,150));
      await api('POST','/messages',{thread:thread.id,text:'WAIT_CLI_PRIVATE_CONTENT'});
      const output=await waitingCli.done;
      assert.equal(output.status,0,output.stderr); assert.match(output.stdout,/Delivery #\d+/i);
      assert.match(output.stdout,/1 new message/); assert.doesNotMatch(output.stdout,/WAIT_CLI_PRIVATE_CONTENT/);
      assert.equal((await api('POST',`/hook/${waiter.id}`,{})).text,'','CLI ACK prevents the following hook repeating delivery');
    } finally {if(waitingCli.child.exitCode===null && waitingCli.child.signalCode===null) waitingCli.child.kill('SIGTERM');}
    assert.match(cli(folder,['wait','--timeout','1s'],{ACOM_ID:String(waiter.id)}),/timed out/i);
    const invalid=spawnSync(binary,['wait','--timeout','0s'],{cwd:folder,env:{...env,ACOM_ID:String(waiter.id)},encoding:'utf8'});
    assert.notEqual(invalid.status,0);

    await api('POST','/messages',{thread:thread.id,text:'WAIT_ACK_FAILURE_PRIVATE_CONTENT'});
    dbAction(db=>db.exec(`CREATE TRIGGER reject_test_wait_ack BEFORE UPDATE ON update_deliveries WHEN NEW.agent_id=${waiter.id} AND NEW.text IS NULL AND OLD.text IS NOT NULL BEGIN SELECT RAISE(ABORT,'TEST_WAIT_ACK_FAILURE'); END;`));
    let failedDelivery;
    try {
      const output=spawnSync(binary,['wait','--timeout','1s'],{cwd:folder,env:{...env,ACOM_ID:String(waiter.id)},encoding:'utf8'});
      assert.notEqual(output.status,0); assert.match(output.stderr,/acom wait --ack/);
      failedDelivery=Number(output.stdout.match(/Delivery #(\d+)/i)?.[1]); assert.ok(failedDelivery>0,'delivery ID and text are printed before failed ACK');
      assert.match(output.stdout,/1 new message/); assert.doesNotMatch(output.stdout,/WAIT_ACK_FAILURE_PRIVATE_CONTENT/);
      assert.equal((await api('POST',`/wait/${waiter.id}`,{timeout:1})).delivery_id,failedDelivery,'failed ACK leaves the same receipt retryable');
      assert.equal((await api('POST',`/hook/${waiter.id}`,{})).text,'');
    } finally {dbAction(db=>db.exec('DROP TRIGGER IF EXISTS reject_test_wait_ack'));}
    assert.match(cli(folder,['wait','--ack',String(failedDelivery)],{ACOM_ID:String(waiter.id)}),/acknowledged delivery/i);

    // More than one notice page remains pending, with no loss on a receipt retry.
    dbAction(db=>{const insert=db.prepare('INSERT INTO notices(agent_id,text,at) VALUES(?,?,?)');for(let i=0;i<30;i++) insert.run(waiter.id,`WAIT_BACKLOG_${i}`,Math.floor(Date.now()/1000));});
    const notes=await api('POST',`/wait/${waiter.id}`,{timeout:1});
    assert.ok(Buffer.byteLength(JSON.stringify(notes))<=16000);
    assert.match(notes.text,/WAIT_BACKLOG_0/); assert.doesNotMatch(notes.text,/WAIT_BACKLOG_29/);
    await ack(waiter.id,notes.delivery_id);
    const remaining=await api('POST',`/wait/${waiter.id}`,{timeout:1});
    assert.match(remaining.text,/WAIT_BACKLOG_29/); await ack(waiter.id,remaining.delivery_id);
    assert.equal((await api('POST',`/hook/${waiter.id}`,{})).text,'');

    await api('POST','/locks',{project:project.id,name:'wait-expiry',about:'TTL continues during foreground wait'});
    await api('POST','/locks/acquire',{agent:waiter.id,name:'wait-expiry',wait:0,ttl:2});
    await api('POST',`/hook/${waiter.id}`,{});
    const expired=await api('POST',`/wait/${waiter.id}`,{timeout:5});
    assert.match(expired.text,/TTL ran out/); await ack(waiter.id,expired.delivery_id);
    assert.equal((await api('GET',`/locks?project=${project.id}`)).find(lock=>lock.name==='wait-expiry').holder,null);
    assert.equal((await view(waiter.id)).state,'working','lease expiry does not end a waiting turn');

    await api('POST','/locks',{project:project.id,name:'usage-released',about:'Usage pauses release held locks after stopping'});
    await api('POST','/locks/acquire',{agent:waiter.id,name:'usage-released',wait:0,ttl:30});
    await api('POST',`/hook/${waiter.id}`,{});
    const interrupted=api('POST',`/wait/${waiter.id}`,{timeout:5},409);
    await new Promise(resolve=>setTimeout(resolve,150));
    fs.writeFileSync(subscription,JSON.stringify({rateLimits:{primary:{usedPercent:60,resetsAt:Math.floor(Date.now()/1000)+3600}}}));
    await api('POST','/usage/check',{provider:'codex'});
    await finished(waiter.id,'paused'); await interrupted;
    assert.equal((await view(waiter.id)).pause_reason,'limit','usage limit interrupts the waiting turn, not just its wait');
    await until(async()=>(await api('GET',`/locks?project=${project.id}`)).find(lock=>lock.name==='usage-released').holder===null,'usage pause releases its held lock');
    fs.writeFileSync(subscription,JSON.stringify({rateLimits:{primary:{usedPercent:0,resetsAt:Math.floor(Date.now()/1000)+3600}}}));
    await api('POST','/usage/check',{provider:'codex'});
    await until(async()=>(await api('GET',`/limits?project=${project.id}`)).usage.some(u=>u.provider==='codex'&&u.used_pct===0),'owned fake usage reset');

    const idle=await launch('NEXT_TURN_PLAIN idle survives shutdown');
    await api('POST','/locks',{project:project.id,name:'idle-released',about:'Pausing idle restores state but releases the reservation'});
    await api('POST','/locks/acquire',{agent:idle.id,name:'idle-released',wait:0,ttl:30});
    fs.writeFileSync(path.join(home,`release-${idle.id}`),''); await finished(idle.id,'idle');
    const contender=await launch('MEMBERSHIP_HOLD_TEST pause-release contender');
    const manual=await launch('MEMBERSHIP_HOLD_TEST RESTART_ESCAPE_TEST RESTART_LATE_FORK_TEST manual pause survives shutdown');
    await api('POST','/locks',{project:project.id,name:'manual-released',about:'Manual pauses release their locks'});
    await api('POST','/locks/acquire',{agent:manual.id,name:'manual-released',wait:0,ttl:2});
    for(const locks of ['keep','release',null]) {
      await api('POST',`/agents/${manual.id}/pause`,{locks},400);
      assert.equal((await view(manual.id)).state,'working','obsolete pause options cannot stop the worker');
    }
    await until(()=>fs.existsSync(path.join(home,`restart-escaped-${manual.id}`)),'manual pause escaped tool installs its TERM handler');
    const manualEscaped=Number(fs.readFileSync(path.join(home,`restart-escaped-${manual.id}`),'utf8'));
    const manualPauseAt=Date.now();
    await api('POST',`/agents/${manual.id}/pause`,{});
    await until(async()=>(await view(manual.id)).stopping && !alive(captures(manual.id)[0].pid),'stopping stays visible after the native leader exits');
    await until(()=>fs.existsSync(path.join(home,`restart-late-${manual.id}`)),'manual pause TERM handler creates its owned detached child');
    const manualLate=Number(fs.readFileSync(path.join(home,`restart-late-${manual.id}`),'utf8'));
    // Expire this lease without consuming the finite process-stop grace period.
    dbAction(db=>db.prepare("UPDATE locks SET expires_at=unixepoch()-1 WHERE project=? AND name='manual-released'").run(1));
    assert.ok(alive(manualEscaped),`the ready TERM-resistant tool remains alive during the protected stopping phase (${Date.now()-manualPauseAt}ms since Pause)`);
    // A newly forked tool can safely die before installing its own TERM handler;
    // both tools must still be gone before the reservation is released/resumed.
    const stoppingLock=(await api('GET',`/locks?project=${project.id}`)).find(lock=>lock.name==='manual-released');
    assert.equal(stoppingLock.holder,manual.id,'expired TTL cannot reassign a reservation while old tools are stopping');
    assert.equal(stoppingLock.holder_stopping,true,'lock previews explain that an expired reservation is still being released safely');
    await api('POST','/locks/acquire',{agent:contender.id,name:'manual-released',wait:0,ttl:5},409);
    await api('POST','/locks/acquire',{agent:manual.id,name:'manual-released',wait:0,ttl:5},409);
    await api('POST','/locks/release',{agent:manual.id,name:'manual-released'},409);
    await api('POST','/locks/free',{project:project.id,name:'manual-released'},409);
    await api('POST',`/agents/${manual.id}/close`,{},409);
    let resumeCompleted=false;
    const pendingResume=api('POST',`/agents/${manual.id}/resume`,{}).then(value=>{resumeCompleted=true;return value;});
    await new Promise(resolve=>setTimeout(resolve,150));
    assert.equal(resumeCompleted,false,'Resume waits while the old tools still own the stopping reservation');
    assert.equal(captures(manual.id).length,1,'Resume cannot overlap a still-stopping old turn');
    await until(async()=>(await api('GET',`/locks?project=${project.id}`)).find(lock=>lock.name==='manual-released').holder===null,'manual pause releases its held lock');
    assert.equal(alive(manualEscaped),false); assert.equal(alive(manualLate),false);
    await pendingResume;
    await until(()=>captures(manual.id).length===2,'Resume starts only after the old tools stopped');
    assertResumeWarning(captures(manual.id)[1].prompt,config.prompts.resume);
    assert.equal((await view(manual.id)).stopping,false);
    await api('POST','/locks/acquire',{agent:contender.id,name:'manual-released',wait:0,ttl:5});
    await api('POST','/locks/release',{agent:contender.id,name:'manual-released'});
    await api('POST',`/agents/${manual.id}/pause`,{});
    await until(async()=>!(await view(manual.id)).stopping,'the resumed manual fixture is paused again without lingering tools');
    const manualBefore=await view(manual.id);
    await api('POST','/locks',{project:project.id,name:'pause-all-released',about:'Pause all uses the same release policy'});
    await api('POST','/locks/acquire',{agent:contender.id,name:'pause-all-released',wait:0,ttl:30});
    const all=await api('POST','/pause-all',{});
    assert.deepEqual(all.errors,[]);
    assert.deepEqual(all.results.find(result=>result.project===project.id).ids.toSorted((a,b)=>a-b),[idle.id,contender.id].toSorted((a,b)=>a-b));
    await until(async()=>(await api('GET',`/locks?project=${project.id}`)).find(lock=>lock.name==='pause-all-released').holder===null,'Pause all releases its held locks');
    await until(async()=>(await api('GET',`/locks?project=${project.id}`)).find(lock=>lock.name==='idle-released').holder===null,'Pause all also releases an idle agent\'s held lease');
    await api('POST',`/agents/${idle.id}/resume`,{});
    assert.equal((await view(idle.id)).state,'idle'); assert.equal(captures(idle.id).length,1,'resuming a previously idle agent does not manufacture a provider turn');
    assert.ok((await api('GET',`/notices/${idle.id}`)).some(note=>note.text.includes('idle-released') && /acquire.*again/i.test(note.text)),'an idle agent retains its hardcoded release/reacquire notice for the next turn');
    await api('POST',`/agents/${contender.id}/resume`,{});
    await until(()=>captures(contender.id).length===2,'normal manual/all Resume restarts the interrupted working turn');
    assertResumeWarning(captures(contender.id)[1].prompt,config.prompts.resume);
    await api('POST',`/agents/${contender.id}/close`,{});
    const working=await launch('MEMBERSHIP_HOLD_TEST RESTART_ESCAPE_TEST RESTART_LATE_FORK_TEST interrupted continuation');
    const cross=await launch('MEMBERSHIP_HOLD_TEST interrupted replacement',other,'claude');
    await api('POST','/agent-config',{id:working.id,agent:working.id,effort:'high',continuation:'WAIT_RESTART_CANCELLED_CONTINUATION'});
    await api.forProject(other.id)('POST',`/agents/${cross.id}/replacement`,{harness:'codex',model:'gpt-6-luna',effort:'low',task:'WAIT_RESTART_CANCELLED_REPLACEMENT'});
    await api('POST','/locks',{project:project.id,name:'restart-released',about:'Graceful shutdown releases locks after workers stop'});
    await api('POST','/locks/acquire',{agent:working.id,name:'restart-released',wait:0,ttl:30});
    await until(()=>fs.existsSync(path.join(home,`restart-escaped-${working.id}`)),'owned escaped fake process starts');
    const escaped=Number(fs.readFileSync(path.join(home,`restart-escaped-${working.id}`),'utf8'));
    foreign=spawn(process.execPath,['-e',"process.on('SIGTERM',()=>{});setInterval(()=>{},1000)"],{env:{...env,ACOM_HOME:home,ACOM_ID:String(working.id),ACOM_URL:'http://127.0.0.1:1'},detached:true,stdio:'ignore'});
    await until(()=>alive(foreign.pid),'owned foreign-URL process starts');
    ownUrl=api.url();
    foreignHome=spawn(process.execPath,['-e',"process.on('SIGTERM',()=>{});setInterval(()=>{},1000)"],{env:{...env,ACOM_ID:String(working.id),ACOM_URL:ownUrl,ACOM_HOME:foreignHomePath},detached:true,stdio:'ignore'});
    await until(()=>alive(foreignHome.pid),'owned foreign-home process starts');
    await api('POST',`/hook/${working.id}`,{});
    const recoveryThread=await api('POST','/threads',{project:other.id,title:'Receipt survives interrupted startup',members:[String(cross.id)]});
    await api.forProject(other.id)('POST','/messages',{thread:recoveryThread.id,text:'WAIT_RECOVERED_PRIVATE_CONTENT'});
    const recovery=await api.forProject(other.id)('POST',`/wait/${cross.id}`,{timeout:1});
    assert.ok(recovery.delivery_id>0);
    await api('POST',`/wait/${manual.id}/ack`,{delivery_id:recovery.delivery_id},404);
    assert.deepEqual(await api.forProject(other.id)('POST',`/wait/${cross.id}`,{timeout:1}),recovery,'another agent cannot acknowledge this pending receipt');
    const shutdownWait=rawWait(working.id,5);
    await new Promise(resolve=>setTimeout(resolve,150));
    await stop('SIGTERM');
    const saved=()=>[
      ...dbAction(db=>db.prepare('SELECT id,state,pause_reason,pause_from,paused_at FROM agents WHERE id IN (?,?,?,?) ORDER BY id').all(waiter.id,idle.id,manual.id,working.id)).map(row=>({project:project.id,...row})),
      ...dbAction(db=>db.prepare('SELECT id,state,pause_reason,pause_from,paused_at FROM agents WHERE id=?').all(cross.id),other.id).map(row=>({project:other.id,...row})),
    ];
    const persisted=saved();
    for(const a of [working,cross]) {
      const row=persisted.find(row=>row.project===a.project && row.id===a.id);
      assert.equal(row.state,'paused','graceful handler saves pause before boot cleanup');
      assert.equal(row.pause_reason,'restart'); assert.equal(row.pause_from,'working'); assert.ok(row.paused_at>0);
      await until(()=>!alive(captures(a.id,a.project)[0].pid),`owned worker ${a.project}/${a.id} stops before server exits`);
    }
    await until(()=>!alive(escaped),'escaped owned background group stops at graceful shutdown');
    const late=Number(fs.readFileSync(path.join(home,`restart-late-${working.id}`),'utf8'));
    await until(()=>!alive(late),'same-identity child forked while handling SIGTERM also stops before shutdown returns');
    assert.ok(alive(foreign.pid),'same agent ID at another server URL is not owned by this shutdown');
    assert.ok(alive(foreignHome.pid),'same ID and URL in a different data home is not owned by this shutdown');
    assert.equal(persisted.find(row=>row.id===idle.id).state,'idle');
    assert.equal(persisted.find(row=>row.id===manual.id).pause_reason,manualBefore.pause_reason);
    assert.equal(persisted.find(row=>row.id===manual.id).paused_at,manualBefore.paused_at);
    assert.equal(persisted.find(row=>row.id===waiter.id).pause_reason,'limit');
    const released=dbAction(db=>db.prepare('SELECT holder,expires_at FROM locks WHERE project=? AND name=?').get(1,'restart-released'));
    assert.equal(released.holder,null); assert.equal(released.expires_at,null);
    const stoppedWait=await shutdownWait;
    assert.ok(stoppedWait.error || [409,503].includes(stoppedWait.status),'shutdown interrupts a foreground wait instead of delivering fake success');
    await start();
    assert.deepEqual(saved(),persisted,'boot does not resave already graceful-paused state');
    for(const a of [working,cross]) {
      assert.equal(captures(a.id,a.project).length,1,'starting the server does not automatically resume restart pauses');
      assert.equal((await view(a.id,a.project)).continuation,null); assert.equal((await view(a.id,a.project)).replacement_request,null);
    }
    await api('POST',`/wait/${manual.id}/ack`,{delivery_id:newer.delivery_id},404);
    fs.renameSync(path.join(env.PATH,'claude'),path.join(env.PATH,'claude.disabled'));
    let resumed;
    try {resumed=await api('POST','/resume-restart',{});} finally {fs.renameSync(path.join(env.PATH,'claude.disabled'),path.join(env.PATH,'claude'));}
    assert.deepEqual(resumed.errors,[]);
    assert.deepEqual(resumed.results.find(result=>result.project===project.id).ids,[working.id]);
    const failedResume=resumed.results.find(result=>result.project===other.id);
    assert.equal(failedResume.errors.length,1); assert.match(failedResume.errors[0],new RegExp(`agent ${cross.id}:`));
    assert.equal((await view(cross.id,other.id)).pause_reason,'restart');
    assert.equal(dbAction(db=>db.prepare('SELECT text FROM update_deliveries WHERE agent_id=?').get(cross.id).text,other.id),recovery.text,'failed successor turn preparation rolls back recovered receipt consumption');
    const retryResumed=await api('POST','/resume-restart',{});
    assert.deepEqual(retryResumed.results.find(result=>result.project===other.id).ids,[cross.id]); assert.deepEqual(retryResumed.errors,[]);
    const resumedKeys=[resumed,retryResumed].flatMap(reply=>reply.results.flatMap(result=>result.ids.map(id=>`${result.project}/${id}`)));
    assert.deepEqual(resumedKeys.toSorted(),[`${project.id}/${working.id}`,`${other.id}/${cross.id}`].toSorted(),'restart resume is global but excludes manual and usage pauses');
    assert.ok(resumed.results.every(result=>result.warnings.length===0),'completed pauses leave no retained-lock warnings');
    for(const a of [working,cross]) {
      await until(()=>captures(a.id,a.project).length===2,`restart-only resume starts ${a.project}/${a.id} once`);
      assertResumeWarning(captures(a.id,a.project)[1].prompt,config.prompts.resume);
    }
    assert.doesNotMatch(captures(working.id)[1].prompt,/WAIT_RESTART_CANCELLED_CONTINUATION/);
    assert.doesNotMatch(captures(cross.id,other.id)[1].prompt,/WAIT_RESTART_CANCELLED_REPLACEMENT/);
    assert.equal(captures(cross.id,other.id)[1].prompt.split(`Recovered delivery #${recovery.delivery_id}`).length-1,1,'committed startup recovers the unacknowledged immutable batch once');
    assert.doesNotMatch(captures(cross.id,other.id)[1].prompt,/WAIT_RECOVERED_PRIVATE_CONTENT/);
    assert.equal(dbAction(db=>db.prepare('SELECT text FROM update_deliveries WHERE agent_id=?').get(cross.id).text,other.id),null);
    assert.equal((await view(manual.id)).state,'paused'); assert.equal((await view(waiter.id)).state,'paused');
    assert.equal((await api('GET',`/locks?project=${project.id}`)).find(lock=>lock.name==='restart-released').holder,null,'Resume does not reacquire old locks');
    await api('POST','/locks/acquire',{agent:working.id,name:'restart-released',wait:0,ttl:30});
    await stop('SIGINT');
    assert.equal(dbAction(db=>db.prepare('SELECT holder FROM locks WHERE project=? AND name=?').get(1,'restart-released').holder),null,'SIGINT also releases held locks after stopping workers');
    for(const row of saved().filter(row=>[working,cross].some(agent=>agent.project===row.project && agent.id===row.id))) {assert.equal(row.state,'paused');assert.equal(row.pause_reason,'restart');}
    assert.ok(alive(foreign.pid),'SIGINT also preserves the foreign-URL process');
    assert.ok(alive(foreignHome.pid),'SIGINT also preserves the foreign-home process');
    await start();
    assert.match(cli(folder,['resume-restart']),/resumed 2 restart-paused agent/i,'user CLI resumes across projects, not just its current folder');
    for(const a of [working,cross]) await until(()=>captures(a.id,a.project).length===3,`CLI restart-only resume starts ${a.project}/${a.id} once`);
    await api('POST','/locks/acquire',{agent:working.id,name:'restart-released',wait:0,ttl:30});

    // Abrupt exit leaves saved working state; boot reconciles owned tools even
    // when a tool belongs to an idle agent, without altering that idle state.
    idleTool=spawn(process.execPath,['-e',"process.on('SIGTERM',()=>{});setInterval(()=>{},1000)"],{env:{...env,ACOM_HOME:home,ACOM_ID:String(idle.id),ACOM_URL:ownUrl},detached:true,stdio:'ignore'});
    fs.writeFileSync(path.join(home,`restart-idle-${idle.id}`),String(idleTool.pid));
    await until(()=>alive(idleTool.pid),'owned idle orphan fixture starts');
    await stop('SIGKILL');
    assert.equal(saved().find(row=>row.id===working.id).state,'working','abrupt stop deliberately bypasses graceful persistence');
    assert.ok(alive(idleTool.pid));
    await start();
    assert.equal((await api('GET',`/locks?project=${project.id}`)).find(lock=>lock.name==='restart-released').holder,null,'boot releases an interrupted worker\'s reservation after owned cleanup');
    await until(()=>!alive(idleTool.pid),'boot cleans an owned escaped tool of an idle agent');
    assert.equal((await view(idle.id)).state,'idle');
    assert.equal((await view(manual.id)).pause_reason,'user'); assert.equal((await view(waiter.id)).pause_reason,'limit');
    for(const a of [working,cross]) {
      assert.equal((await view(a.id,a.project)).pause_reason,'restart'); assert.equal(captures(a.id,a.project).length,3);
      assert.equal((await api('GET',`/history?project=${a.project}&agent=${a.id}&kind=agent.failed`)).events.length,0,'server interruptions do not enter normal crash history');
    }
    assert.ok(alive(foreign.pid)); assert.ok(alive(foreignHome.pid));
    for(const a of [waiter,idle,manual,working,cross]) await api.forProject(a.project)('POST',`/agents/${a.id}/close`,{});
    return [project,other];
  } finally {
    stopOwnedTool(foreign,home,'http://127.0.0.1:1');
    stopOwnedTool(foreignHome,foreignHomePath,ownUrl);
    stopOwnedTool(idleTool,home,ownUrl);
  }
}

async function followupChecks({api,cli,runs,finished,start,stop,root,home,bin,env,defaults,serverErrors}) {
  const folder=path.join(root,'followups'); fs.mkdirSync(folder);
  const project=await api('POST','/projects',{path:folder});
  api=api.forProject(project.id);
  const accountHome=home;home=projectHome(home,project.id);
  const allRuns=runs;runs=()=>allRuns(project.id);
  const finish=finished;finished=(id,state)=>finish(id,state,project.id);
  const ownerCli=cli;cli=(cwd,args,extra={},input)=>ownerCli(cwd,args,{ACOM_URL:api.url(),...extra},input);
  env={...env,ACOM_URL:api.url()};
  const config=structuredClone(defaults);
  config.done_closes=false; config.auto_resume=false;
  config.allow_agent_model_change=true; config.allow_agent_effort_change=true;
  const settings=custom=>api('PUT',`/projects/${project.id}/config`,{custom});
  const dbAction=action=>{
    const db=new DatabaseSync(path.join(home,'acom.db'));
    try { attachGlobal(db,accountHome); return action(db); } finally { db.close(); }
  };
  await settings(config);
  const view=id=>api('GET',`/agents/${id}`);
  const captures=id=>runs().filter(r=>r.id===id);
  const events=async id=>(await api('GET',`/history?project=${project.id}&agent=${id}&limit=200`)).events;
  const launch=async (task,extra={})=>{
    const agent=await api('POST','/agents',{project:project.id,harness:'codex',model:'gpt-6-luna',effort:'low',task,...extra});
    await until(()=>captures(agent.id).length===1,`controlled turn ${agent.id} starts`);
    if(!task.includes('NEXT_TURN_NO_SESSION')) await until(async()=>(await view(agent.id)).session,`controlled turn ${agent.id} records its session`);
    return agent;
  };
  const release=id=>fs.writeFileSync(path.join(home,`release-${id}`),'');
  const configure=(id,extra,status=200)=>api('POST','/agent-config',{id,agent:id,...extra},status);
  const noFollowup=async (id,state)=>{
    await finished(id,state);
    await until(async()=>!(await view(id)).stopping,'cancelled turn cleanup finishes');
    await new Promise(resolve=>setTimeout(resolve,1100));
    assert.equal(captures(id).length,1,'cancelled or absent intent must not start another turn');
    assert.equal((await view(id)).continuation,null);
    assert.equal((await view(id)).replacement_request,null);
  };
  const rejectedCli=(id,args)=>{
    const result=spawnSync(binary,args,{cwd:folder,env:{...env,ACOM_ID:String(id)},encoding:'utf8'});
    assert.notEqual(result.status,0);
    assert.doesNotMatch(result.stdout,/queued|launched agent/);
    return result.stderr;
  };

  // The current turn never changes; latest explicit continuation wins and an
  // ordinary configure only updates the choice, not the queued instruction.
  const continuing=await launch('NEXT_TURN_CONTINUE latest wins');
  const session=(await view(continuing.id)).session;
  await configure(continuing.id,{model:'gpt-6-sol',effort:'medium',continuation:'Discarded earlier instruction'});
  assert.match(cli(folder,['configure','--model','gpt-6-sol','--continue','Use the latest continuation'],{ACOM_ID:String(continuing.id)}),/continuation queued/);
  assert.match(cli(folder,['configure','--effort','high'],{ACOM_ID:String(continuing.id)}),/does not schedule a turn/);
  assert.equal((await view(continuing.id)).continuation.text,'Use the latest continuation');
  assert.deepEqual((await view(continuing.id)).running_configuration,{model:'gpt-6-luna',effort:'low'});
  const stable=await events(continuing.id);
  for(const continuation of ['  ','x'.repeat(16001),17]) {
    await configure(continuing.id,{effort:'high',continuation},400);
    assert.deepEqual(await events(continuing.id),stable,'invalid input cannot add notices/events or mutate intent');
  }
  const pendingThread=await api('POST','/threads',{project:project.id,title:'Continuation pending delivery',members:[String(continuing.id)]});
  const pending=await api('POST','/messages',{thread:pendingThread.id,text:'Fold this message into the explicit continuation'});
  assert.equal(captures(continuing.id)[0].model,'gpt-6-luna');
  release(continuing.id);
  await until(()=>captures(continuing.id).length===2,'explicit same-session continuation starts');
  const next=captures(continuing.id)[1];
  assert.equal(next.resume,true); assert.equal(next.model,'gpt-6-sol');
  assert.ok(next.args.includes(session)); assert.ok(next.args.includes('model_reasoning_effort="high"'));
  assert.match(next.prompt,/Use the latest continuation/);
  assert.doesNotMatch(next.prompt,/Discarded earlier instruction/);
  assert.match(next.prompt,/\bpending 1\b/);
  assert.equal(next.membership_snapshot.state,'working');
  assert.equal(fs.existsSync(`/proc/${captures(continuing.id)[0].pid}`),false,'old process is reaped before its continuation');
  await finished(continuing.id,'done');
  await new Promise(resolve=>setTimeout(resolve,1100));
  assert.equal(captures(continuing.id).length,2,'pending-message wake cannot duplicate the explicit continuation');
  assert.equal((await view(continuing.id)).session,session);
  assert.equal((await view(continuing.id)).running_configuration,null);
  assert.equal((await view(continuing.id)).continuation,null);
  assert.equal((await api('GET',`/messages/${pending.id}?agent=${continuing.id}`)).mark,'handled');
  const stateChanges=(await events(continuing.id)).filter(e=>e.kind==='agent.state').reverse().map(e=>e.details.to);
  assert.deepEqual(stateChanges,['working','idle','working','done'],'successful first exit does not mark the agent done before continuing');
  await configure(continuing.id,{effort:'medium',continuation:'Cannot schedule from done'},409);
  await api('POST',`/agents/${continuing.id}/close`,{});

  const plain=await launch('NEXT_TURN_PLAIN no scheduling');
  await configure(plain.id,{model:'gpt-6-sol',effort:'high'});
  release(plain.id); await noFollowup(plain.id,'idle');
  await api('POST',`/agents/${plain.id}/close`,{});

  const noSession=await launch('NEXT_TURN_NO_SESSION explicit continuation');
  await configure(noSession.id,{effort:'high',continuation:'Do not silently create a fresh session'});
  release(noSession.id); await noFollowup(noSession.id,'idle');
  assert.equal((await view(noSession.id)).session,null);
  assert.match((await view(noSession.id)).problem,/did not record a native session/);
  await api('POST',`/agents/${noSession.id}/close`,{});

  // Explicit done, user stops and actual failures cancel intent. Successful
  // exit is insufficient when a structured turn.failed was emitted.
  for(const action of ['fail','done','pause','close']) {
    const agent=await launch(`NEXT_TURN_${action==='fail' ? 'FAIL' : action==='done' ? 'DONE' : 'CANCEL'} ${action}`,action==='fail' ? {model:'gpt-6-sol'} : {});
    await configure(agent.id,{effort:'high',continuation:'This cancelled instruction must not run'});
    if(action==='pause') await api('POST',`/agents/${agent.id}/pause`,{});
    else if(action==='close') await api('POST',`/agents/${agent.id}/close`,{});
    else release(agent.id);
    await noFollowup(agent.id,{fail:'crashed',done:'done',pause:'paused',close:'closed'}[action]);
    assert.ok((await events(agent.id)).some(e=>e.kind==='agent.followup-cancelled'));
    if(action!=='close') await api('POST',`/agents/${agent.id}/close`,{});
  }
  const interrupted=await launch('NEXT_TURN_CANCEL restart');
  await configure(interrupted.id,{effort:'high',continuation:'Cancelled by restart'});
  await stop(); await start();
  await noFollowup(interrupted.id,'paused');
  release(interrupted.id);
  await api('POST',`/agents/${interrupted.id}/resume`,{});
  await finished(interrupted.id,'done');
  assert.equal(captures(interrupted.id).length,2);
  assert.doesNotMatch(captures(interrupted.id)[1].prompt,/## Continuation\n\nCancelled by restart/);
  await api('POST',`/agents/${interrupted.id}/close`,{});

  // Ready, blocked intent survives a restart without starting a provider turn.
  const waiting=await launch('NEXT_TURN_CONTINUE temporarily disabled');
  await configure(waiting.id,{model:'gpt-6-sol',continuation:'Continue after the model is allowed again'});
  const disabled=structuredClone(config); disabled.harnesses.codex.model='gpt-6-luna';
  disabled.harnesses.codex.models=disabled.harnesses.codex.models.filter(m=>m!=='gpt-6-sol');
  await settings(disabled); release(waiting.id);
  await until(async()=>{const a=await view(waiting.id); return a.state==='idle' && a.continuation?.blocked;},'blocked continuation is visible');
  assert.equal(captures(waiting.id).length,1);
  await stop(); await start();
  assert.equal((await view(waiting.id)).state,'idle');
  assert.equal((await view(waiting.id)).continuation.text,'Continue after the model is allowed again');
  await settings(config);
  await finished(waiting.id,'done');
  assert.equal(captures(waiting.id).length,2);
  await api('POST',`/agents/${waiting.id}/close`,{});

  // Warnings belong to this identity and committed replacement predecessors,
  // not coworkers, launchers or other agents that happen to share a project.
  const failed=await launch('NEXT_TURN_FAIL_OWN_HISTORY actual snapshot',{model:'gpt-6-sol'});
  await configure(failed.id,{model:'gpt-6-luna'});
  release(failed.id); await finished(failed.id,'crashed');
  const failure=(await events(failed.id)).find(e=>e.kind==='agent.failed');
  assert.equal(failure.details.model,'gpt-6-sol'); assert.equal(failure.details.harness,'codex');
  assert.equal((await view(failed.id)).model,'gpt-6-luna');
  const independent=await launch('NEXT_TURN_PLAIN independent coworker');
  await configure(independent.id,{model:'gpt-6-sol'});
  assert.equal((await view(independent.id)).model,'gpt-6-sol','an unrelated coworker does not inherit another identity\'s crash warning');
  release(independent.id); await finished(independent.id,'idle');
  await api('POST',`/agents/${independent.id}/close`,{});
  await api('POST',`/agents/${failed.id}/resume`,{});
  await until(()=>captures(failed.id).length===2,'same identity resumes with its queued unfailed model');
  assert.equal(captures(failed.id)[1].model,'gpt-6-luna');
  const warned=failed;
  const beforeWarn=await events(warned.id);
  const warning=await configure(warned.id,{model:'gpt-6-sol',continuation:'Only after acknowledgement'},409);
  assert.match(JSON.stringify(warning),/Previous crashes for codex\/gpt-6-sol/);
  assert.match(JSON.stringify(warning),/in your agent history/);
  assert.match(JSON.stringify(warning),/Controlled first-turn failure/);
  assert.equal((await view(warned.id)).model,'gpt-6-luna');
  assert.equal((await view(warned.id)).continuation,null);
  assert.deepEqual(await events(warned.id),beforeWarn);
  assert.match(rejectedCli(warned.id,['configure','--model','gpt-6-sol','--continue','Rejected CLI intent']),/Previous crashes for/);
  const helper=await api('POST','/agents',{agent:warned.id,harness:'codex',model:'gpt-6-luna',task:'NEXT_TURN_PLAIN independent helper'});
  await until(()=>captures(helper.id).length===1,'ordinary helper starts independently');
  await configure(helper.id,{model:'gpt-6-sol'});
  release(helper.id); await finished(helper.id,'idle');
  const helperOutput=cli(folder,['launch','--harness','codex','--model','gpt-6-sol','--task','Independent helper using predecessor failed model'],{ACOM_ID:String(warned.id)});
  assert.match(helperOutput,/launched agent \d+/,'ordinary launch creates a fresh identity without caller crash history');
  const cliHelperId=Number(helperOutput.match(/launched agent (\d+)/)[1]);
  const otherProvider=await api('POST','/agents',{agent:warned.id,harness:'claude',model:'claude-sonnet-5-5',task:'Different provider helper'});
  assert.match(cli(folder,['configure','--model','gpt-6-sol','--continue','Acknowledged continuation','--ack-crashes'],{ACOM_ID:String(warned.id)}),/continuation queued/);
  fs.writeFileSync(path.join(home,`release-${warned.id}-1`),'');
  await until(()=>captures(warned.id).length===3,'acknowledged own-history continuation starts');
  assert.match(captures(warned.id)[2].prompt,/Acknowledged continuation/);
  await configure(warned.id,{effort:'medium'}); // Same actual Sol model: effort changes do not warn.
  await finished(warned.id,'done');
  await api('POST','/agent-config',{id:warned.id,model:'gpt-6-luna'});
  await api('POST',`/agents/${warned.id}/close`,{});
  const ownHistoryThread=await api('POST','/threads',{project:project.id,title:'Continue this identity after success',members:[String(warned.id)],include_user:false});
  await api('POST','/messages',{thread:ownHistoryThread.id,text:'Continue after the successful acknowledged turn'});
  await api('POST',`/agents/${warned.id}/reopen`,{});
  await until(()=>captures(warned.id).length===4,'own history survives successful turns and explicit reopen');
  await configure(warned.id,{model:'gpt-6-sol'},409);
  await api('POST','/agent-config',{id:warned.id,model:'gpt-6-sol',effort:'medium'}); // User override is never gated.
  for(const [id,state] of [[helper.id,'idle'],[cliHelperId,'done'],[otherProvider.id,'done']]) {
    await until(async()=>{const agent=await view(id);return agent.state===state && !agent.stopping;},`helper ${id} finishes before close`);
    await api('POST',`/agents/${id}/close`,{});
  }

  const lineageRequest={harness:'claude',model:'claude-sonnet-5-5',effort:'high',task:'Continue this identity through another provider'};
  await api('POST',`/agents/${warned.id}/replacement`,lineageRequest);
  fs.writeFileSync(path.join(home,`release-${warned.id}-3`),'');
  await until(async()=>(await view(warned.id)).replacement,'own-history source receives a committed replacement');
  const descendant=(await view(warned.id)).replacement;
  await until(()=>captures(descendant).length===1,'own-history replacement holds its turn');
  const backToFailed={harness:'codex',model:'gpt-6-sol',effort:'medium',task:'Return to the earlier provider'};
  const beforeLineageGuard=await events(descendant);
  const lineageWarning=await api('POST',`/agents/${descendant}/replacement`,backToFailed,409);
  assert.match(JSON.stringify(lineageWarning),/Previous crashes for codex\/gpt-6-sol.*in your agent history/);
  assert.match(JSON.stringify(lineageWarning),new RegExp(`agent ${warned.id}, event`));
  assert.deepEqual(await events(descendant),beforeLineageGuard);
  assert.equal((await view(descendant)).replacement_request,null);
  assert.match(rejectedCli(descendant,['launch','--replace','--harness','codex','--model','gpt-6-sol','--task','Rejected lineage return']),/Previous crashes for/);
  assert.match(cli(folder,['launch','--replace','--harness','codex','--model','gpt-6-sol','--task','Acknowledged lineage return','--ack-crashes'],{ACOM_ID:String(descendant)}),/Replacement queued/);
  const doneOutput=cli(folder,['launch','--done','--harness','codex','--model','gpt-6-sol','--task','Distinct done-handoff helper'],{ACOM_ID:String(descendant)});
  const doneHelper=Number(doneOutput.match(/launched agent (\d+)/)[1]);
  assert.equal((await view(descendant)).replacement_request,null,'ordinary --done handoff cancels replacement, without inheriting its crash advisory');
  release(descendant); await finished(descendant,'done');
  await api('POST',`/agents/${descendant}/close`,{});
  await finished(doneHelper,'done'); await api('POST',`/agents/${doneHelper}/close`,{});

  // --replace is not an ordinary helper launch: nothing is created or replaced
  // while the predecessor is still working. Fixed memberships/marks transfer;
  // live membership follows the successor's own committed state and group.
  const live=await api('POST','/threads',{project:project.id,title:'Replacement live audience',watch:['active','group:reviewers'],include_user:false});
  const replacement=await launch('NEXT_TURN_REPLACE_CHILD deliberate',{name:'Carry name',group:'reviewers'});
  const fixed=await api('POST','/threads',{project:project.id,title:'Replacement fixed audience',members:[String(replacement.id)],include_user:false});
  const marked=await api('POST','/messages',{thread:fixed.id,text:'Carry the work mark'});
  await api('POST','/marks',{agent:replacement.id,ids:[marked.id],mark:'in-progress'});
  await api('POST','/locks',{project:project.id,name:'handoff-lock',about:'Locks do not transfer'});
  await api('POST','/locks/acquire',{agent:replacement.id,name:'handoff-lock',wait:0,ttl:30});
  await configure(replacement.id,{model:'gpt-6-sol',effort:'medium',continuation:'Superseded by replacement'});
  assert.deepEqual((await view(replacement.id)).running_configuration,{model:'gpt-6-luna',effort:'low'});
  const targetRequest={harness:'claude',model:'claude-sonnet-5-5',effort:'high',task:'Continue the deliberate handoff'};
  for(const invalid of [{...targetRequest,harness:'codex',model:'gpt-6-luna'},{...targetRequest,force:true},{...targetRequest,done:true}]) {
    await api('POST',`/agents/${replacement.id}/replacement`,invalid,400);
    assert.equal((await view(replacement.id)).continuation.text,'Superseded by replacement');
    assert.equal((await view(replacement.id)).replacement_request,null);
  }
  const beforeReplacement=await api('GET',`/agents?project=${project.id}`);
  const replacementOutput=cli(folder,['launch','--replace','--harness','claude','--model','claude-sonnet-5-5','--effort','high','--task',targetRequest.task],{ACOM_ID:String(replacement.id)});
  assert.match(replacementOutput,/Replacement queued/); assert.doesNotMatch(replacementOutput,/launched agent/);
  assert.equal((await view(replacement.id)).continuation,null);
  assert.equal((await view(replacement.id)).replacement_request.model,targetRequest.model);
  assert.equal((await view(replacement.id)).state,'working');
  assert.equal((await api('GET',`/agents?project=${project.id}`)).length,beforeReplacement.length);
  await api('POST',`/agents/${replacement.id}/replacement`,targetRequest,409);
  await configure(replacement.id,{effort:'medium'},409);
  const childFile=path.join(home,`replacement-child-${replacement.id}`);
  await until(()=>fs.existsSync(childFile),'replacement descendant started');
  const child=Number(fs.readFileSync(childFile,'utf8'));
  release(replacement.id);
  await until(async()=>(await view(replacement.id)).replacement,'deliberate replacement starts');
  const successorId=(await view(replacement.id)).replacement;
  await until(()=>captures(successorId).length===1,'replacement receives task');
  await until(async()=>(await view(successorId)).session,'replacement records its independent session');
  const successor=await view(successorId), target=captures(successorId)[0];
  assert.equal((await view(replacement.id)).state,'replaced');
  assert.equal(target.resume,false); assert.equal(target.harness,'claude'); assert.equal(target.model,targetRequest.model);
  assert.notEqual(successor.session,(await view(replacement.id)).session);
  assert.equal(successor.name,'Carry name'); assert.equal(successor.group,'reviewers');
  assert.equal(successor.effort,'high');
  assert.equal((await api('GET',`/locks?project=${project.id}`)).find(lock=>lock.name==='handoff-lock').holder,null);
  assert.match(target.prompt,/Continue the deliberate handoff/);
  assert.match(target.prompt,new RegExp(`You replace agent ${replacement.id} \\(codex / gpt-6-luna\\)`),'handoff names the actual exited model, not its queued choice');
  assert.match(target.prompt,/Conversation history:.*rollout-/);
  assert.match(target.prompt,/acom log \d+/); assert.match(target.prompt,/native context, locks and background processes do not transfer/);
  assert.doesNotMatch(target.prompt,/## Continuation\n\nSuperseded by replacement/);
  assert.equal(target.membership_snapshot.state,'working');
  assert.ok(target.membership_snapshot.threads.includes(live.id));
  assert.equal(fs.existsSync(`/proc/${captures(replacement.id)[0].pid}`),false);
  await until(()=>{try{return fs.readFileSync(`/proc/${child}/stat`,'utf8').split(' ')[2]==='Z';}catch(e){if(e.code==='ENOENT')return true;throw e;}},'predecessor background process is stopped');
  assert.deepEqual((await api('GET',`/threads/${live.id}`)).members,[successorId]);
  assert.ok((await api('GET',`/threads/${fixed.id}`)).members.includes(successorId));
  assert.equal((await api('GET',`/messages/${marked.id}?agent=${successorId}`)).mark,'in-progress');
  const created=(await events(successorId)).find(e=>e.kind==='agent.created');
  assert.equal(created.actor,`agent ${replacement.id}`); assert.equal(created.details.predecessor,replacement.id);
  assert.equal((await events(replacement.id)).filter(e=>e.kind==='agent.failed').length,0,'deliberate replacement is not recorded as a crash');
  await finished(successorId,'done'); await api('POST',`/agents/${successorId}/close`,{});

  // Queue after the successful parent has already been reaped but its descendant
  // still owns stdout. Both followup modes must release that pipe and make progress.
  for(const mode of ['CONTINUE','REPLACE']) {
    const source=await launch(`NEXT_TURN_LATE_${mode}`);
    await until(()=>!fs.existsSync(`/proc/${captures(source.id)[0].pid}`),'late-request source is already reaped');
    assert.equal((await view(source.id)).state,'working');
    const background=Number(fs.readFileSync(path.join(home,`replacement-child-${source.id}`),'utf8'));
    if(mode==='CONTINUE') {
      await configure(source.id,{effort:'high',continuation:'Continue after the parent exited'});
      await finished(source.id,'done');
      assert.equal(captures(source.id).length,2);
      assert.equal(captures(source.id)[1].resume,true);
      assert.match(captures(source.id)[1].prompt,/Continue after the parent exited/);
      await api('POST',`/agents/${source.id}/close`,{});
    } else {
      await api('POST',`/agents/${source.id}/replacement`,targetRequest);
      await until(async()=>(await view(source.id)).replacement,'late-request replacement starts');
      const target=(await view(source.id)).replacement;
      await finished(target,'done'); await api('POST',`/agents/${target}/close`,{});
    }
    await until(()=>!fs.existsSync(`/proc/${background}/stat`) || fs.readFileSync(`/proc/${background}/stat`,'utf8').includes(') Z '),'late-request descendant is stopped');
  }

  // Successful exit transfers ownership before capacity becomes available.
  const capacity=await launch('NEXT_TURN_REPLACE capacity wait');
  const blocker=await launch('NEXT_TURN_PLAIN occupy capacity');
  release(blocker.id); await finished(blocker.id,'idle');
  const limited=structuredClone(config); limited.limits.active={soft:null,hard:1};
  await settings(limited);
  const capacityThread=await api('POST','/threads',{project:project.id,title:'Waiting ownership has no normal wakes',members:[String(capacity.id)],include_user:false});
  const capacityMessage=await api('POST','/messages',{thread:capacityThread.id,text:'Carry this marked work before first startup'});
  await api('POST','/marks',{agent:capacity.id,ids:[capacityMessage.id],mark:'in-progress'});
  await api('POST',`/agents/${capacity.id}/replacement`,targetRequest);
  release(capacity.id);
  await until(async()=>{const a=await view(capacity.id);return a.state==='replaced' && a.replacement;},'capacity-waiting replacement owns the task');
  const capacityTarget=(await view(capacity.id)).replacement;
  await until(async()=>{const a=await view(capacityTarget);return a.state==='done' && a.replacement_start?.blocked;},'successor waits for target capacity');
  const waitingCount=(await api('GET',`/agents?project=${project.id}`)).length;
  const capacitySource=await view(capacity.id);
  assert.equal(capacitySource.replacement_request,null);
  assert.equal((await view(capacityTarget)).replacement_start.predecessor,capacity.id);
  const ownershipOverview=await api('GET',`/overview?project=${project.id}`);
  assert.equal(ownershipOverview.agents.find(agent=>agent.id===capacity.id).replacement,capacityTarget,'overview links the committed source to its owner');
  assert.equal(ownershipOverview.agents.find(agent=>agent.id===capacityTarget).replacement_start.predecessor,capacity.id,'overview identifies the waiting successor');
  assert.equal(captures(capacityTarget).length,0);
  assert.equal((await api('GET',`/limits?project=${project.id}`)).active.total,1,'waiting successor consumes no active slot');
  assert.ok((await api('GET',`/threads/${capacityThread.id}`)).members.includes(capacityTarget));
  assert.equal((await api('GET',`/messages/${capacityMessage.id}?agent=${capacityTarget}`)).mark,'in-progress');
  await api('POST','/messages',{thread:capacityThread.id,text:'Do not wake the replaced source or bypass pending startup'});
  await new Promise(resolve=>setTimeout(resolve,1100));
  assert.equal(captures(capacity.id).length,1);
  assert.equal(captures(capacityTarget).length,0);
  await api('POST',`/agents/${capacityTarget}/pause`,{});
  assert.equal((await view(capacityTarget)).state,'paused');
  assert.equal((await view(capacityTarget)).replacement_start.predecessor,capacity.id);
  await api('POST',`/agents/${capacityTarget}/resume`,{});
  assert.equal((await view(capacityTarget)).state,'done');
  assert.equal((await view(capacityTarget)).replacement_start.predecessor,capacity.id);
  await api('POST',`/agents/${capacityTarget}/close`,{});
  assert.equal((await view(capacityTarget)).state,'closed');
  assert.equal((await view(capacityTarget)).replacement_start.predecessor,capacity.id);
  await stop(); await start();
  assert.equal((await view(capacity.id)).state,'replaced');
  assert.equal((await view(capacity.id)).replacement,capacityTarget);
  assert.equal((await view(capacityTarget)).state,'closed');
  assert.equal((await view(capacityTarget)).replacement_start.predecessor,capacity.id);
  assert.equal((await api('GET',`/agents?project=${project.id}`)).length,waitingCount);
  await api('POST',`/agents/${capacityTarget}/reopen`,{});
  assert.equal((await view(capacityTarget)).state,'done');
  assert.equal((await view(capacityTarget)).replacement_start.predecessor,capacity.id);
  await api('POST',`/agents/${blocker.id}/close`,{});
  await until(()=>captures(capacityTarget).length===1,'same successor starts after capacity frees');
  assert.equal(captures(capacityTarget)[0].resume,false);
  assert.equal(captures(capacityTarget)[0].prompt.split('# acom guide').length-1,1);
  assert.equal(captures(capacityTarget)[0].prompt.split(`You replace agent ${capacity.id} `).length-1,1,'Pause/Close before startup preserve the original full handoff');
  assert.equal((await view(capacityTarget)).replacement_start,null);
  assert.equal(captures(capacity.id).length,1);
  await finished(capacityTarget,'done'); await api('POST',`/agents/${capacityTarget}/close`,{});
  await settings(config);

  // Failure/stop cancellation does not become an accidental helper launch.
  for(const action of ['fail','done','pause','close','restart']) {
    const source=await launch(`NEXT_TURN_${action==='fail' ? 'FAIL' : action==='done' ? 'DONE' : 'REPLACE'} replacement ${action}`);
    const before=(await api('GET',`/agents?project=${project.id}`)).length;
    await api('POST',`/agents/${source.id}/replacement`,targetRequest);
    if(action==='restart') { await stop(); await start(); }
    else if(action==='pause') await api('POST',`/agents/${source.id}/pause`,{});
    else if(action==='close') await api('POST',`/agents/${source.id}/close`,{});
    else release(source.id);
    await noFollowup(source.id,{fail:'crashed',done:'done',pause:'paused',close:'closed',restart:'paused'}[action]);
    assert.equal((await api('GET',`/agents?project=${project.id}`)).length,before);
    if(action!=='close') await api('POST',`/agents/${source.id}/close`,{});
  }
  const spawnFailure=await launch('NEXT_TURN_REPLACE missing fake target');
  await api('POST',`/agents/${spawnFailure.id}/replacement`,targetRequest);
  const countBeforeFailure=(await api('GET',`/agents?project=${project.id}`)).length;
  fs.renameSync(path.join(bin,'claude'),path.join(bin,'claude.disabled'));
  try {
    release(spawnFailure.id);
    await until(async()=>{const a=await view(spawnFailure.id);return a.state==='replaced' && a.replacement;},'failed spawn belongs to the committed successor');
    const failedTarget=(await view(spawnFailure.id)).replacement;
    await finished(failedTarget,'crashed');
    const crashed=await view(failedTarget);
    assert.match(crashed.problem,/claude|No such file|not found/i);
    assert.equal(crashed.replacement_start,null);
    assert.equal((await view(spawnFailure.id)).replacement_request,null);
    assert.equal((await api('GET',`/agents?project=${project.id}`)).length,countBeforeFailure+1,'failed setup retains exactly its owned successor');
    assert.equal((await events(spawnFailure.id)).filter(e=>e.kind==='agent.failed').length,0);
    const failures=(await events(failedTarget)).filter(e=>e.kind==='agent.failed');
    assert.equal(failures.length,1);
    assert.equal(failures[0].details.phase,'start');
    assert.equal(captures(spawnFailure.id).length,1);
    assert.equal(captures(failedTarget).length,0);
    await new Promise(resolve=>setTimeout(resolve,2100));
    assert.equal((await view(failedTarget)).state,'crashed','no matching rule means no automatic retry');
    await api('POST',`/agents/${spawnFailure.id}/resume`,{},409);
    await api('POST',`/agents/${failedTarget}/close`,{});
  } finally { fs.renameSync(path.join(bin,'claude.disabled'),path.join(bin,'claude')); }

  // Startup crashes use the successor's own configured retry budget, then may
  // replace that successor without reviving the original source.
  const recovering=structuredClone(config);
  recovering.crash_retries['claude-sonnet-5-5']={harness:'codex',model:'gpt-6-luna',same_model_retries:1};
  await settings(recovering);
  const restoredSource=await launch('NEXT_TURN_REPLACE restored initial startup');
  await api('POST',`/agents/${restoredSource.id}/replacement`,targetRequest);
  fs.renameSync(path.join(bin,'claude'),path.join(bin,'claude.disabled'));
  let restoredTarget;
  try {
    release(restoredSource.id);
    restoredTarget=await until(async()=>(await view(restoredSource.id)).replacement,'restored-client successor owns its initial failure');
    await finished(restoredTarget,'crashed');
    assert.equal(captures(restoredTarget).length,0);
  } finally {
    fs.renameSync(path.join(bin,'claude.disabled'),path.join(bin,'claude'));
  }
  await until(()=>captures(restoredTarget).length===1,'configured same-model retry can make its first native start');
  const restoredRun=captures(restoredTarget)[0];
  assert.equal(restoredRun.harness,'claude');
  assert.equal(restoredRun.resume,false,'a failed setup did not create a native conversation to resume');
  assert.equal(restoredRun.prompt.split('# acom guide').length-1,1,'the first actual turn receives exactly one full guide');
  assert.equal(restoredRun.prompt.split('## Your task').length-1,1);
  assert.equal(restoredRun.prompt.split(targetRequest.task).length-1,1,'handoff task is not duplicated by failed-start recovery');
  assert.equal(restoredRun.prompt.split(`You replace agent ${restoredSource.id} `).length-1,1);
  assert.match(restoredRun.prompt,/NEXT_TURN_REPLACE restored initial startup/);
  assert.match(restoredRun.prompt,/Conversation history:.*rollout-/);
  assert.match(restoredRun.prompt,/acom log \d+/);
  await finished(restoredTarget,'done');
  assert.equal(captures(restoredTarget).length,1);
  assert.equal((await view(restoredTarget)).replacement,null);
  assert.equal((await events(restoredTarget)).filter(event=>event.kind==='agent.failed').length,1);
  assert.equal((await view(restoredSource.id)).state,'replaced');
  assert.equal(captures(restoredSource.id).length,1);
  await api('POST',`/agents/${restoredTarget}/close`,{});

  const failedOwner=await launch('NEXT_TURN_REPLACE successor startup recovery');
  await api('POST',`/agents/${failedOwner.id}/replacement`,targetRequest);
  fs.renameSync(path.join(bin,'claude'),path.join(bin,'claude.disabled'));
  try {
    release(failedOwner.id);
    const owned=await until(async()=>(await view(failedOwner.id)).replacement,'successor is persisted before its failing setup');
    const retryReplacement=await until(async()=>(await view(owned)).retry?.replacement,'successor retry then cross-provider replacement',15000);
    const owner=await view(owned);
    assert.equal(owner.state,'replaced');
    assert.equal(owner.retry.same_model_attempts,1);
    const failures=(await events(owned)).filter(e=>e.kind==='agent.failed');
    assert.equal(failures.length,2,'initial startup and one same-model retry each fail once');
    assert.ok(failures.every(event=>event.details.phase==='start'));
    assert.equal(captures(owned).length,0,'missing client never activates a native turn');
    await until(()=>captures(retryReplacement).length===1,'configured recovery successor starts');
    assert.equal(captures(retryReplacement)[0].harness,'codex');
    assert.equal(captures(failedOwner.id).length,1);
    assert.equal((await view(failedOwner.id)).state,'replaced');
    release(retryReplacement);
    await finished(retryReplacement,'idle');
    await api('POST',`/agents/${retryReplacement}/close`,{});
  } finally {
    fs.renameSync(path.join(bin,'claude.disabled'),path.join(bin,'claude'));
    await settings(config);
  }

  // If the ownership commit fails, no successor process or partial inherited
  // records can survive; retry only that atomic transfer after persistence returns.
  const ownershipFailure=await launch('NEXT_TURN_REPLACE ownership persistence');
  await api('POST',`/agents/${ownershipFailure.id}/replacement`,targetRequest);
  const beforeOwnershipFailure=(await api('GET',`/agents?project=${project.id}`)).length;
  dbAction(db=>db.exec(`CREATE TRIGGER reject_test_replacement_ownership BEFORE INSERT ON events WHEN NEW.agent=${ownershipFailure.id} AND NEW.kind='agent.replaced' BEGIN SELECT RAISE(ABORT,'TEST_REPLACEMENT_OWNERSHIP_FAILURE'); END;`));
  try {
    release(ownershipFailure.id);
    await until(async()=>{const a=await view(ownershipFailure.id);return a.state==='done' && a.replacement_request && a.problem?.includes('TEST_REPLACEMENT_OWNERSHIP_FAILURE');},'failed ownership remains queued, not idle');
    assert.equal((await view(ownershipFailure.id)).replacement,null);
    assert.equal((await api('GET',`/agents?project=${project.id}`)).length,beforeOwnershipFailure);
    await new Promise(resolve=>setTimeout(resolve,1100));
    assert.equal((await api('GET',`/agents?project=${project.id}`)).length,beforeOwnershipFailure);
    assert.equal(captures(ownershipFailure.id).length,1);
  } finally {
    dbAction(db=>db.exec('DROP TRIGGER IF EXISTS reject_test_replacement_ownership'));
  }
  const ownedAfterCommit=await until(async()=>(await view(ownershipFailure.id)).replacement,'atomic ownership retry succeeds once');
  await until(()=>captures(ownedAfterCommit).length===1,'only committed successor activates');
  assert.equal((await api('GET',`/agents?project=${project.id}`)).length,beforeOwnershipFailure+1);
  await finished(ownedAfterCommit,'done'); await api('POST',`/agents/${ownedAfterCommit}/close`,{});

  // A start attempt is durable before spawning. Failed failure persistence must
  // never replay its implicit first start after the client returns and we restart.
  const persistenceFailure=await launch('NEXT_TURN_REPLACE start persistence');
  await api('POST',`/agents/${persistenceFailure.id}/replacement`,targetRequest);
  const beforePersistenceFailure=(await api('GET',`/agents?project=${project.id}`)).length;
  const pendingStart=()=>dbAction(db=>db.prepare('SELECT agent_id,attempted FROM agent_starts WHERE predecessor=?').get(persistenceFailure.id));
  dbAction(db=>db.exec(`CREATE TRIGGER reject_test_replacement_start BEFORE DELETE ON agent_starts WHEN OLD.predecessor=${persistenceFailure.id} BEGIN SELECT RAISE(ABORT,'TEST_REPLACEMENT_START_FAILURE'); END;`));
  fs.renameSync(path.join(bin,'claude'),path.join(bin,'claude.disabled'));
  try {
    release(persistenceFailure.id);
    await until(async()=>pendingStart()?.attempted===1 && (await view(persistenceFailure.id)).state==='replaced','owned start attempt persists despite rejected cleanup');
    const interruptedTarget=pendingStart().agent_id;
    await until(()=>serverErrors().includes(`tick: project ${project.id}: process pending start for agent ${interruptedTarget}: database: TEST_REPLACEMENT_START_FAILURE`),'failed startup recording is retried as persistence only');
    assert.equal((await api('GET',`/agents?project=${project.id}`)).length,beforePersistenceFailure+1);
    fs.renameSync(path.join(bin,'claude.disabled'),path.join(bin,'claude'));
    await stop(); await start();
    assert.equal(pendingStart().attempted,1);
    assert.equal(pendingStart().agent_id,interruptedTarget);
    assert.equal((await view(persistenceFailure.id)).state,'replaced');
    assert.equal((await api('GET',`/agents?project=${project.id}`)).length,beforePersistenceFailure+1);
    dbAction(db=>db.exec('DROP TRIGGER reject_test_replacement_start'));
    await finished(interruptedTarget,'crashed');
    await new Promise(resolve=>setTimeout(resolve,1100));
    assert.equal((await view(persistenceFailure.id)).replacement,interruptedTarget);
    assert.equal((await view(interruptedTarget)).replacement_start,null);
    assert.equal((await api('GET',`/agents?project=${project.id}`)).length,beforePersistenceFailure+1);
    assert.equal(captures(persistenceFailure.id).length,1);
    assert.equal(captures(interruptedTarget).length,0,'returning client cannot cause a duplicate implicit start');
    assert.equal((await events(persistenceFailure.id)).filter(e=>e.kind==='agent.failed').length,0);
    assert.equal((await events(interruptedTarget)).filter(e=>e.kind==='agent.failed').length,1);
    await api('POST',`/agents/${interruptedTarget}/close`,{});
  } finally {
    dbAction(db=>db.exec('DROP TRIGGER IF EXISTS reject_test_replacement_start'));
    if(fs.existsSync(path.join(bin,'claude.disabled'))) fs.renameSync(path.join(bin,'claude.disabled'),path.join(bin,'claude'));
  }

  // A persisted first-start disarm flag must survive the ownership transfer.
  // The client is available, so zero captures proves no implicit replay occurred.
  const disarmedSource=await launch('NEXT_TURN_REPLACE persisted disarmed first start');
  await api('POST',`/agents/${disarmedSource.id}/replacement`,targetRequest);
  const disarmedReason='Persisted first startup was interrupted';
  dbAction(db=>db.prepare('UPDATE agent_handoffs SET attempted=1,blocked=? WHERE agent_id=?').run(disarmedReason,disarmedSource.id));
  release(disarmedSource.id);
  const disarmedTarget=await until(async()=>(await view(disarmedSource.id)).replacement,'disarmed handoff still commits successor ownership');
  await finished(disarmedTarget,'crashed');
  await new Promise(resolve=>setTimeout(resolve,1100));
  const disarmed=await view(disarmedTarget);
  assert.equal(disarmed.problem,disarmedReason);
  assert.equal(disarmed.turns,0);
  assert.equal(disarmed.replacement_start,null);
  assert.equal(captures(disarmedTarget).length,0,'available client cannot replay a disarmed implicit first start');
  assert.equal(captures(disarmedSource.id).length,1);
  assert.equal((await view(disarmedSource.id)).state,'replaced');
  assert.equal((await view(disarmedSource.id)).replacement_request,null);
  const disarmedFailures=(await events(disarmedTarget)).filter(event=>event.kind==='agent.failed');
  assert.equal(disarmedFailures.length,1);
  assert.equal(disarmedFailures[0].details.phase,'start');
  assert.equal(disarmedFailures[0].details.reason,disarmedReason);
  await api('POST',`/agents/${disarmedTarget}/close`,{});

  for(const thread of await api('GET',`/threads?project=${project.id}`)) {
    const messages=(await api('GET',`/threads/${thread.id}`)).messages;
    if(messages.length) await api('POST',`/threads/${thread.id}/read`,{message:messages.at(-1).id});
  }
  return project;
}

async function lifecycleChecks({api,cli,runs,finished,start,stop,root,home,defaults}) {
  const folder=path.join(root,'lifecycle'); fs.mkdirSync(folder);
  const project=await api('POST','/projects',{path:folder});
  api=api.forProject(project.id);const accountHome=home;home=projectHome(home,project.id);
  const allRuns=runs;runs=()=>allRuns(project.id);
  const finish=finished;finished=(id,state)=>finish(id,state,project.id);
  const ownerCli=cli;cli=(cwd,args,extra={},input)=>ownerCli(cwd,args,{ACOM_URL:api.url(),...extra},input);
  const config=structuredClone(defaults); config.done_closes=false; config.auto_resume=false;
  await api('PUT',`/projects/${project.id}/config`,{custom:config});
  const active=await api('POST','/threads',{project:project.id,title:'Live active audience',watch:['active']});
  const grouped=await api('POST','/threads',{project:project.id,title:'Live group audience',watch:['group:blue'],include_user:false});
  const combined=await api('POST','/threads',{project:project.id,title:'States and groups',watch:['working','idle','group:blue','group:green'],include_user:false});
  const done=await api('POST','/threads',{project:project.id,title:'Done audience',watch:['done'],include_user:false});
  const paused=await api('POST','/threads',{project:project.id,title:'Paused audience',watch:['paused'],include_user:false});
  const members=async thread=>(await api('GET',`/threads/${thread.id}`)).members;
  const history=(query='')=>api('GET',`/history?project=${project.id}${query}`);
  assert.deepEqual(await members(active),[0]);
  for(const thread of [grouped,combined,done,paused]) assert.deepEqual(await members(thread),[]);
  for(const watch of [['user'],['123'],['unknown'],['group:']]) {
    await api('POST','/threads',{project:project.id,title:'Invalid watch',watch},400);
  }
  await api('POST','/threads',{project:project.id,title:'Conflicting members',members:['active'],watch:['active']},400);
  const before=await api('POST','/messages',{thread:active.id,text:'Before the first membership'});
  const agent=await api('POST','/agents',{project:project.id,harness:'codex',group:'blue',task:'MEMBERSHIP_HOLD_TEST'});
  await until(()=>runs().some(r=>r.id===agent.id),'held lifecycle turn starts');
  const firstRun=runs().find(r=>r.id===agent.id);
  assert.equal(firstRun.membership_snapshot.state,'working','task input is delivered only after the working state commits');
  for(const thread of [active,grouped,combined]) assert.ok(firstRun.membership_snapshot.threads.includes(thread.id),'the committed membership is visible when the task reaches the harness');
  assert.match(firstRun.prompt,/\[acom\] Coordination:/,'launch receives compact coordination context');
  assert.deepEqual(await members(active),[0,agent.id]);
  await api('POST',`/threads/${active.id}/members`,{agent:agent.id,members:[String(agent.id)]},403);
  await api('POST',`/threads/${active.id}/members/remove`,{agent:agent.id,members:['user']},403);
  assert.deepEqual(await members(active),[0,agent.id],'an agent cannot override live invitations or remove another member');
  for(const thread of [grouped,combined]) assert.deepEqual(await members(thread),[agent.id]);
  assert.deepEqual(await members(done),[]);
  const fixed=await api('POST','/threads',{project:project.id,title:'Fixed membership intervals',members:[String(agent.id)],include_user:false});
  const fixedInside=await api('POST','/messages',{thread:fixed.id,text:'Inside fixed membership'});
  await api('POST',`/threads/${fixed.id}/members/remove`,{members:[String(agent.id)]});
  assert.deepEqual(await members(fixed),[0]);
  const fixedGap=await api('POST','/messages',{thread:fixed.id,text:'Between fixed memberships'});
  await api('POST',`/threads/${fixed.id}/members`,{members:[String(agent.id)]});
  assert.deepEqual(await members(fixed),[0,agent.id]);
  await api('POST',`/threads/${fixed.id}/members/remove`,{members:['active']},400);
  const fixedInbox=await api('GET',`/inbox/${agent.id}?mark=new`);
  assert.equal(fixedInbox.find(m=>m.id===fixedInside.id)?.outside_membership,false);
  assert.equal(fixedInbox.find(m=>m.id===fixedGap.id)?.outside_membership,true);
  const fixedHistory=await history(`&thread=${fixed.id}&limit=200`);
  await api('POST',`/threads/${fixed.id}/members`,{members:[String(agent.id)]});
  assert.deepEqual(await history(`&thread=${fixed.id}&limit=200`),fixedHistory,'re-adding an existing member creates no event or interval');
  const unpinned=await api('POST','/threads',{agent:agent.id,title:'Creator is not pinned',watch:['done'],include_user:false});
  assert.deepEqual(await members(unpinned),[],'creating a live thread never pins the creator');
  const inside=await api('POST','/messages',{thread:active.id,text:'During active membership'});
  await api('POST',`/agents/${agent.id}/group`,{group:'red'});
  assert.deepEqual(await members(grouped),[]);
  assert.deepEqual(await members(combined),[],'groups constrain the OR of watched states');
  assert.deepEqual(await members(active),[0,agent.id]);
  const groupGap=await api('POST','/messages',{thread:grouped.id,text:'While outside the group'});
  await api('POST',`/agents/${agent.id}/group`,{group:'green'});
  assert.deepEqual(await members(grouped),[0]);
  assert.deepEqual(await members(combined),[agent.id],'groups combine with OR');
  await api('POST',`/agents/${agent.id}/group`,{group:'blue'});
  assert.deepEqual(await members(grouped),[0,agent.id]);
  const groupInside=await api('POST','/messages',{thread:grouped.id,text:'After rejoining the group'});
  await api('POST',`/agents/${agent.id}/done`,{});
  assert.equal((await api('GET',`/agents/${agent.id}`)).state,'working');
  assert.deepEqual(await members(active),[0,agent.id],'done request is not a state transition until the process finishes');
  fs.writeFileSync(path.join(home,`release-${agent.id}`),'');
  await finished(agent.id,'done');
  for(const thread of [active,grouped,combined]) assert.ok(!(await members(thread)).includes(agent.id));
  for(const thread of [done,unpinned]) assert.deepEqual(await members(thread),[agent.id]);
  const gap=await api('POST','/messages',{thread:active.id,text:'While resting outside active membership'});
  await new Promise(resolve=>setTimeout(resolve,1100));
  assert.equal(runs().filter(r=>r.id===agent.id).length,1,'live active audience never wakes a done agent');
  const restingInbox=await api('GET',`/inbox/${agent.id}?mark=new`);
  assert.equal(restingInbox.filter(m=>m.id===inside.id).length,1,'previously delivered messages remain inspectable after leaving');
  assert.equal(restingInbox.find(m=>m.id===gap.id)?.outside_membership,true);
  await api('POST','/messages',{agent:agent.id,thread:active.id,text:'Outside-filter sender cannot post'},403);
  assert.deepEqual(await members(active),[0],'an outside-filter post does not join its sender');
  await api('POST',`/agents/${agent.id}/close`,{});
  await api('POST',`/agents/${agent.id}/reopen`,{});
  assert.equal((await api('GET',`/agents/${agent.id}`)).state,'idle','outside-interval catch-up does not force a new turn on rejoin');
  const afterRejoin=await api('POST','/messages',{thread:active.id,text:'New delivery after explicit rejoin'});
  await until(()=>runs().filter(r=>r.id===agent.id).length===2,'explicit rejoin turn starts');
  const rejoinRun=runs().filter(r=>r.id===agent.id)[1];
  assert.ok(rejoinRun.membership_snapshot.threads.includes(active.id));
  assert.match(rejoinRun.prompt,/\[acom\] Coordination:/,'rejoin receives a fresh coordination summary');
  assert.deepEqual(await members(active),[0,agent.id]);
  const inbox=await api('GET',`/inbox/${agent.id}?mark=new`);
  for(const [message,outside] of [[before,true],[inside,false],[gap,true],[groupGap,true],[groupInside,false],[afterRejoin,false]]) {
    assert.equal(inbox.find(m=>m.id===message.id)?.outside_membership,outside,`message ${message.id} records its membership interval`);
    const detail=await api('GET',`/messages/${message.id}?agent=${agent.id}`);
    assert.equal(detail.outside_membership,outside);
  }
  assert.match(cli(folder,['inbox'],{ACOM_ID:String(agent.id)}),/Before the first membership/);
  await finished(agent.id,'done');

  // Restarts must reconcile paused membership once, not create duplicate joins.
  const held=await api('POST','/agents',{project:project.id,harness:'codex',group:'blue',task:'MEMBERSHIP_HOLD_TEST restart'});
  await until(()=>runs().some(r=>r.id===held.id),'restart lifecycle turn starts');
  await api('POST','/locks',{project:project.id,name:'history-lock',about:'Structured lock events'});
  await api('POST','/locks/acquire',{agent:held.id,name:'history-lock',wait:0,ttl:30});
  await api('POST','/locks/release',{agent:held.id,name:'history-lock'});
  const previousPort=Number(fs.readFileSync(path.join(accountHome,'port'),'utf8'));
  let nextPort=await freePort();
  while(nextPort===previousPort) nextPort=await freePort();
  const oldPid=runs().find(run=>run.id===held.id).pid;
  await stop(); await start(nextPort);
  assert.equal(Number(fs.readFileSync(path.join(accountHome,'port'),'utf8')),nextPort);
  await until(()=>!fs.existsSync(`/proc/${oldPid}/stat`) || fs.readFileSync(`/proc/${oldPid}/stat`,'utf8').includes(') Z '),'changed-port restart stops its previously owned fake client');
  assert.equal((await api('GET',`/agents/${held.id}`)).state,'paused');
  assert.ok(!(await members(active)).includes(held.id));
  assert.deepEqual(await members(paused),[held.id]);
  const afterPause=(await history()).events;
  await stop(); await start();
  assert.deepEqual((await history()).events,afterPause,'unchanged restart does not duplicate lifecycle or membership events');
  await api('POST',`/agents/${held.id}/resume`,{});
  await until(()=>runs().filter(r=>r.id===held.id).length===2,'paused lifecycle turn resumes');
  assert.deepEqual(await members(paused),[]);
  assert.ok((await members(active)).includes(held.id));
  fs.writeFileSync(path.join(home,`release-${held.id}`),'');
  await finished(held.id,'done');

  // Both traversal directions use exclusive, stable event cursors.
  const all=[]; let beforeCursor;
  for(let pageCount=0;pageCount<200;pageCount++) {
    const page=await history(`&limit=3${beforeCursor ? `&before=${beforeCursor}` : ''}`);
    assert.ok(Buffer.byteLength(JSON.stringify(page))<=16000);
    assert.ok(page.events.length<=3);
    for(const event of page.events) {
      assert.ok(event.project===project.id || event.project===null);
      if(all.length) assert.ok(event.id<all.at(-1).id,'backward cursor never repeats or skips ordering');
      all.push(event);
    }
    if(!page.has_more) break;
    assert.equal(page.next_before,page.events.at(-1).id);
    beforeCursor=page.next_before;
  }
  assert.ok(all.length>10,'lifecycle and membership changes have structured history');
  const ascending=[all.at(-1)]; let afterCursor=ascending[0].id;
  for(let pageCount=0;pageCount<200;pageCount++) {
    const page=await history(`&after=${afterCursor}&limit=4`);
    for(const event of page.events) {
      assert.ok(event.id>afterCursor);
      if(ascending.length) assert.ok(event.id>ascending.at(-1).id);
      ascending.push(event);
    }
    if(!page.has_more) break;
    assert.equal(page.next_after,page.events.at(-1).id);
    afterCursor=page.next_after;
  }
  assert.deepEqual(ascending.map(e=>e.id),all.map(e=>e.id).reverse(),'forward and backward history traverse the same complete event set');
  for(const query of ['&limit=0','&limit=201','&max_bytes=511','&max_bytes=65537','&before=1&after=2']) await api('GET',`/history?project=${project.id}${query}`,null,400);
  const selected=all.find(e=>e.agent===agent.id);
  assert.ok(selected);
  assert.equal((await api('GET',`/history/${selected.id}?project=${project.id}`)).id,selected.id);
  const agentHistory=await history(`&agent=${agent.id}&limit=200`);
  assert.ok(agentHistory.events.length>0);
  assert.ok(agentHistory.events.every(e=>e.agent===agent.id));
  const threadHistory=await history(`&thread=${active.id}&limit=200`);
  assert.ok(threadHistory.events.length>0);
  assert.ok(threadHistory.events.every(e=>e.thread===active.id));
  const lockHistory=await history('&lock=history-lock&limit=200');
  assert.ok(lockHistory.events.length>=2);
  assert.ok(lockHistory.events.every(e=>e.lock==='history-lock'));
  const kindHistory=await history(`&kind=${encodeURIComponent(selected.kind)}&limit=200`);
  assert.ok(kindHistory.events.length>0);
  assert.ok(kindHistory.events.every(e=>e.kind===selected.kind));
  const stable=await history(`&agent=${agent.id}&limit=200`);
  await api('POST',`/agents/${agent.id}/group`,{group:'blue'});
  assert.deepEqual(await history(`&agent=${agent.id}&limit=200`),stable,'a no-op group change emits no event');
  const longStatus='Status details '+ 'x'.repeat(4000);
  await api('POST',`/agents/${agent.id}/status`,{text:longStatus});
  const bounded=await history(`&agent=${agent.id}&limit=1&max_bytes=512`);
  assert.ok(Buffer.byteLength(JSON.stringify(bounded))<=512,'the byte budget covers the entire history response');
  assert.equal(bounded.events.length,1,'an oversized newest event still advances the cursor');
  assert.equal(bounded.events[0].truncated,true);
  assert.equal(bounded.next_before,bounded.events[0].id);
  const full=await api('GET',`/history/${bounded.events[0].id}?project=${project.id}`);
  assert.ok(JSON.stringify(full).includes(longStatus),'single-event lookup retains unabridged detail');
  for(const id of [agent.id,held.id]) await api('POST',`/agents/${id}/close`,{});
  const activeMessages=(await api('GET',`/threads/${active.id}`)).messages;
  await api('POST',`/threads/${active.id}/read`,{message:activeMessages.at(-1).id});
  await api('POST',`/projects/${project.id}/remove`,{},409);
  return project;
}

async function browserMarkdownSendCheck(page,api,{expanded=false}={}) {
  const source='**Sent through the UI** <exact text>\nSecond line with `code`';
  const project=await page.evaluate(()=>state.selectedProject);
  const receipt=page.waitForResponse(response=>new URL(response.url()).pathname===`/p/${project}/messages`&&response.request().method()==='POST');
  await page.locator('#message-form textarea').fill(source);
  if (expanded) {
    await page.locator('#expand-reply').click();
    assert.equal(await page.locator('#reply-editor textarea').inputValue(),source);
    await page.locator('#reply-editor summary').click();
    await page.locator('#reply-editor [name=tags]').fill('review, sample');
  }
  await page.locator('#message-form button[type=submit]').click();
  const sent=await(await receipt).json();
  assert.ok(Number.isSafeInteger(sent.id)&&sent.id>0);
  await page.locator(`[data-message="${sent.id}"] .message-text strong`).waitFor();
  await page.waitForFunction(()=>document.querySelector('#message-form textarea').value==='');
  assert.equal(await page.locator(`[data-message="${sent.id}"] .message-text strong`).textContent(),'Sent through the UI');
  assert.equal(await page.locator(`[data-message="${sent.id}"] .message-text code`).textContent(),'code');
  assert.equal(await page.locator('.message.sending').count(),0);
  const saved=await api('GET',`/messages/${sent.id}?agent=0`);
  assert.equal(saved.text,source);
  if (expanded) {
    assert.deepEqual(saved.tags,['review','sample']);
    assert.equal(await page.locator('#reply-editor').isHidden(),true);
    assert.equal(await page.locator('#thread-main #message-form [name=tags]').inputValue(),'');
  }
  await page.context().grantPermissions(clipboardPermissions); await page.locator(`[data-copy-message="${sent.id}"]`).click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Message copied');
  assert.equal(await page.evaluate(()=>navigator.clipboard.readText()),source);
  await page.evaluate(async()=>{await refreshThread();await refreshThread();});
  assert.equal(await page.locator(`[data-message="${sent.id}"]`).count(),1,'real POST and polling reconcile without duplicate bubbles');
}

async function browserAddFilterCondition(page,group,field,value) {
  await group.locator(':scope > .filter-editor-actions > [data-add-filter-condition]').click();
  const condition=group.locator('.filter-condition').last();
  await condition.locator('[data-filter-field]').selectOption(field);
  await condition.locator('[data-filter-value]').first().fill(value);
  return condition;
}

async function browserApplyFilters(page) {
  await page.locator('#apply-agent-filter').click();
  await page.waitForFunction(()=>!!currentAgentQuery()?.value&&!!state.pages.agentBrowser.revision&&!state.pages.agentBrowser.pending&&!state.agentFilterDraft?.pending&&state.pages.agentBrowser.scope===collectionPath('agentBrowser')&&document.querySelector('#apply-agent-filter').disabled&&!document.querySelector('#agent-filter-draft-error').textContent);
}

async function browserBooleanQueryChecks(page,api,project) {
  const settled=async search=>page.waitForFunction(search=>currentAgentQuery()?.raw===search&&!!currentAgentQuery()?.value&&!!state.pages.agentBrowser.revision&&!state.pages.agentBrowser.pending&&state.pages.agentBrowser.scope===collectionPath('agentBrowser'),search);
  for(const search of ['state:idle OR pause_reason:limit','NOT (state:closed OR state:replaced)','state:closed OR (state:paused NOT pause_reason:limit)']) {
    const expected=await api('GET',`/agents?project=${project}&search=${encodeURIComponent(search)}`);
    await page.locator('#agent-search').fill(search); await settled(search);
    assert.equal(await page.locator('[data-edit-agent-query]').count(),1,'real parser preserves grouped expression as one chip');
    assert.equal(await page.locator('[data-edit-agent-filter]').count(),0,'grouped queries are never flattened into editable clauses');
    assert.equal(await page.evaluate(()=>state.pages.agentBrowser.total),expected.length);
    assert.equal(await page.locator('#agent-search').getAttribute('aria-invalid'),'false');
  }
  await page.locator('#clear-agent-filters').click(); await settled('');
  if(!await page.locator('#agent-filters').evaluate(details=>details.open))await page.locator('#agent-filters > summary').click();
  const root=page.locator('[data-filter-root]');
  await root.locator('[data-filter-op]').first().selectOption('or');
  await browserAddFilterCondition(page,root,'state','idle');
  assert.equal(await root.locator('[data-filter-op]').first().inputValue(),'or','Match any remains selected with one draft condition');
  await browserAddFilterCondition(page,root,'pause_reason','limit');
  assert.equal(await page.locator('#agent-search').inputValue(),'','draft editing does not change the applied query');
  await browserApplyFilters(page);
  const combined=await page.locator('#agent-search').inputValue();
  await settled(combined);
  const parsed=await api('GET',`/agent-query?search=${encodeURIComponent(combined)}`);
  assert.equal(parsed.expression.op,'or');
  assert.deepEqual(parsed.expression.children.map(child=>child.clause.field),['state','pause_reason']);
  assert.equal(await page.evaluate(()=>state.pages.agentBrowser.total),(await api('GET',`/agents?project=${project}&search=${encodeURIComponent(combined)}`)).length);
  await browserAddFilterCondition(page,root,'provider','unknown-provider');
  const appliedSearch=await page.locator('#agent-search').inputValue();
  await page.waitForFunction(()=>!!document.querySelector('#agent-filter-draft-error').textContent);
  assert.equal(await page.locator('#apply-agent-filter').isDisabled(),true,'invalid visual values cannot be applied');
  assert.equal(await page.locator('#agent-search').inputValue(),appliedSearch,'invalid draft leaves the applied query intact');
  await page.locator('#cancel-agent-filter').click();
  const deepest='NOT '.repeat(32)+'state:idle';
  await page.locator('#agent-search').fill(deepest); await settled(deepest);
  await browserAddFilterCondition(page,root,'group','Boundary');
  await browserApplyFilters(page);
  await settled(await page.locator('#agent-search').inputValue());
  assert.equal(await page.locator('#agent-search').getAttribute('aria-invalid'),'false','visual serialization does not introduce unnecessary nesting beyond the supported depth');
  for(const [field,literal] of [['group','A\u0085B'],[null,'Task\u0085phrase']]) {
    const search=(field?`${field}:`:'')+JSON.stringify(literal);
    await page.locator('#agent-search').fill(search); await settled(search);
    await root.locator('[data-filter-op]').first().selectOption('or');
    await browserApplyFilters(page);
    const actual=await api('GET',`/agent-query?search=${encodeURIComponent(await page.locator('#agent-search').inputValue())}`);
    assert.equal(actual.expression.clause.field,field);
    assert.deepEqual(actual.expression.clause.values,[literal],'visual round-trip preserves Unicode whitespace inside a literal');
  }
  await page.locator('#clear-agent-filters').click(); await settled('');
}

async function browserMessageChecks(url, api, project, agent, thread, home) {
  const browser = await launchBrowser();
  const page = await browser.newPage();
  const errors = []; page.on('pageerror', e => errors.push(e.message));
  try {
    await page.goto(`${url}/?project=${project}`);
    await page.waitForFunction(() => document.querySelector('#live-text').textContent === 'live');
    await page.locator('#agent-search').fill('provider:codex state:closed "First project"');
    await page.waitForFunction(id => {
      const cards = document.querySelectorAll('#agents [data-action=details]');
      return cards.length === 1 && cards[0].dataset.id === String(id);
    }, agent);
    assert.equal(await page.locator('[data-edit-agent-filter=provider]').count(), 1);
    assert.equal(await page.locator('[data-edit-agent-filter=state]').count(), 1);
    await browserBooleanQueryChecks(page,api,project);
    await page.locator('#agent-search').fill('provider:made-up');
    await page.waitForFunction(() => document.querySelector('#agent-search').getAttribute('aria-invalid') === 'true');
    assert.match(await page.locator('#agent-query-error').textContent(), /provider/);
    assert.equal(await page.locator('#agents [data-action=details]').count(), 0, 'invalid queries never show stale results as current');
    await page.waitForTimeout(2200);
    assert.equal(await page.locator('#live-text').textContent(), 'live', 'a query error is not a server outage');
    await page.locator('#clear-agent-filters').click();
    await page.locator(`[data-action=reopen][data-id="${agent}"]`).waitFor();
    const beforeReopen = await api('GET', `/agents/${agent}`);
    assert.equal(beforeReopen.state, 'closed');
    const confirmations = [];
    page.once('dialog', async dialog => {
      confirmations.push(dialog.message());
      await dialog.dismiss();
    });
    await page.locator(`[data-action=reopen][data-id="${agent}"]`).click();
    assert.equal(confirmations.length, 1);
    assert.match(confirmations[0], new RegExp(`Reopen .*#${agent}`));
    assert.equal((await api('GET', `/agents/${agent}`)).state, beforeReopen.state, 'canceling a real-page confirmation keeps the agent closed');
    await api('POST', '/messages', { agent, thread, text: 'Live unread badge' });
    await page.waitForFunction(() => document.querySelector('#unread-total').textContent === '1 unread');
    await page.locator('[data-page=threads]').click(); await page.locator(`[data-thread="${thread}"]`).click();
    await until(async () => (await api('GET', `/threads/${thread}`)).unread === 0, 'browser persists read acknowledgement');
    await page.locator('#message-form textarea').fill('Preserve this draft');
    const message = await api('POST', '/messages', { agent, thread, text: 'Live reply in open thread' });
    await page.locator(`[data-message="${message.id}"]`).waitFor();
    await until(async () => (await api('GET', `/threads/${thread}`)).unread === 0, 'open thread clears new reply');
    assert.equal(await page.locator('#message-form textarea').inputValue(), 'Preserve this draft');
    await browserMarkdownSendCheck(page,api);
    await page.locator('#message-form textarea').fill('Preserve this draft');
    assert.ok(await page.locator('#messages').evaluate(box => box.scrollHeight-box.clientHeight-box.scrollTop<2),
      'confirming the send must preserve the latest reading position');
    await page.locator('#close-thread').click();
    await page.waitForFunction(()=>document.querySelector('#thread-main .empty strong')?.textContent==='Select a thread' && !document.querySelector('#message-form'));
    assert.equal(await page.locator('.thread-row.active').count(),0,'closing clears the selected thread');
    const closedMessage=await api('POST','/messages',{agent,thread,text:'Keep unread while the thread is closed'});
    await page.waitForFunction(thread=>document.querySelector(`[data-thread="${thread}"]`)?.textContent.includes('1 unread'),thread);
    await page.waitForTimeout(1200);
    assert.equal((await api('GET',`/threads/${thread}`)).unread,1,'closed panes never acknowledge new messages');
    assert.equal(await page.locator('#message-form').count(),0);
    await page.locator(`[data-thread="${thread}"]`).click();
    await page.locator(`[data-message="${closedMessage.id}"]`).waitFor();
    await until(async()=>(await api('GET',`/threads/${thread}`)).unread===0,'reopening marks the displayed message read');
    await page.locator('[data-page=overview]').click();
    await page.locator(`#agents [data-action=details][data-id="${agent}"]`).click();
    await page.waitForFunction(() => document.querySelector('#agent-detail-status').textContent.startsWith('Live'));
    const details = await api('GET', `/agents/${agent}`);
    assert.ok((await page.locator('#agent-details').textContent()).includes(details.conversation_history));
    const selectedTask=await page.evaluate(()=>{
      const task=document.querySelector('#agent-details dt[data-key="task"]').nextElementSibling;
      window.selectedTaskNode=task;
      const range=document.createRange(); range.selectNodeContents(task);
      const selection=getSelection(); selection.removeAllRanges(); selection.addRange(range);
      return selection.toString();
    });
    await api('POST', `/agents/${agent}/status`, { text: 'Live status from the test harness' });
    await page.waitForFunction(() => document.querySelector('#agent-details').textContent.includes('Live status from the test harness'));
    assert.match(await page.locator('#agent-details').textContent(), /Live status from the test harness/);
    assert.equal(await page.evaluate(()=>getSelection().toString()),selectedTask,'live status and activity updates preserve task selection');
    assert.equal(await page.evaluate(()=>window.selectedTaskNode===document.querySelector('#agent-details dt[data-key="task"]').nextElementSibling),true,'task field remains the same DOM node');
    await page.evaluate(()=>getSelection().removeAllRanges());
    await page.locator('#agent-tabs-activity').click();
    await page.waitForFunction(() => document.querySelector('#agent-log').textContent.includes('Turn '));
    const reply=page.locator('#log-rows .log-row').filter({hasText:'Provider reply finished'}).last();
    await reply.getByRole('button',{name:'Show details'}).click();
    await reply.locator('.log-text').filter({hasText:'input_tokens'}).waitFor();
    await page.locator('#agent-tabs-configuration').click();
    await page.locator('#agent-backups > summary').click();
    await page.locator('#backup-items code').filter({hasText:'acom storage recover'}).first().waitFor();
    await page.locator('#agent-dialog [data-close=agent-dialog]').click();
    await page.reload();
    assert.equal((await api('GET', `/threads/${thread}`)).unread, 0);
    assert.deepEqual(errors, []);
  } finally { await browser.close(); }
}

async function browserReopenSender(url,project,agent,thread,message) {
  const browser = await launchBrowser();
  try {
    const page=await browser.newPage();
    await page.goto(`${url}/?project=${project}`);
    await page.locator('[data-page=threads]').click();
    await page.locator(`[data-thread="${thread}"]`).click();
    await page.locator(`[data-message="${message}"] .message-author [data-id="${agent}"]`).click();
    const dialog=page.locator('#agent-dialog');
    const reopen=dialog.getByRole('button',{name:'Reopen agent',exact:true});
    await reopen.waitFor();
    const confirmations=[];
    page.on('dialog',async d=>{confirmations.push(d.message());await d.accept();});
    const response=page.waitForResponse(r=>r.request().method()==='POST' && new URL(r.url()).pathname===`/p/${project}/agents/${agent}/reopen`);
    await reopen.click();
    assert.equal((await response).ok(),true);
    await page.waitForFunction(()=>!agentTransitions.size && ['idle','working','done'].includes(document.querySelector('#agent-field-state')?.textContent));
    assert.equal(confirmations.length,1);
    assert.match(confirmations[0],new RegExp(`Reopen .*#${agent}`));
    assert.equal(await reopen.isVisible(),false);
    assert.equal(await dialog.isVisible(),true);
    await dialog.locator('.dialog-close').click();
    assert.equal(await page.locator(`#page-threads.active [data-message="${message}"]`).isVisible(),true);
  } finally { await browser.close(); }
}

async function browserProjectDataChecks(page,project,folder) {
  await page.locator('[data-page=storage]').click();
  const panel=page.locator('#project-data-host');
  await panel.getByText('Project archives and captured files',{exact:true}).click();
  const destination=path.join(path.dirname(folder),'browser-snapshot.tar');
  await panel.getByLabel('Archive destination',{exact:true}).fill(destination);
  assert.equal(await panel.getByLabel('Include native conversation copies',{exact:true}).isChecked(),false);
  const exported=page.waitForResponse(response=>new URL(response.url()).pathname===`/projects/${project}/export`);
  page.once('dialog',dialog=>dialog.accept());await panel.getByRole('button',{name:'Export snapshot',exact:true}).click();
  assert.equal((await(await exported).json()).exported,true);
  await page.waitForFunction(()=>document.querySelector('#project-data-host > section > [role=status]').textContent.includes('Snapshot exported'));
  assert.equal(fs.statSync(destination).isFile(),true);assert.equal(fs.statSync(destination).mode&0o777,0o600,'private archives are published owner-only');
  await panel.getByLabel('Archive source',{exact:true}).fill(destination);
  const inspected=page.waitForResponse(response=>new URL(response.url()).pathname==='/projects/inspect-archive');
  await panel.getByRole('button',{name:'Inspect archive',exact:true}).click();
  const review=await(await inspected).json();assert.equal(review.project,project,review.error);assert.equal(typeof review.version,'string');assert.equal(review.already_exists,true);
  assert.equal(typeof review.configuration.settings,'object');
  await page.waitForFunction(()=>document.querySelector('#project-data-host > section > [role=status]').textContent.includes('already exists'));
  await panel.getByLabel('Imported project folder',{exact:true}).fill(folder);
  assert.equal(await panel.getByRole('button',{name:'Import inspected archive',exact:true}).isDisabled(),true,'inspecting an existing identity never enables overwriting it');
  const previewed=page.waitForResponse(response=>new URL(response.url()).pathname===`/projects/${project}/cleanup`);
  await panel.getByRole('button',{name:'Preview cleanup',exact:true}).click();
  const preview=await(await previewed).json();assert.equal(preview.preview,true);assert.equal(preview.files,0);
  await page.waitForFunction(()=>document.querySelector('#project-data-host > section > [role=status]').textContent.includes('Cleanup preview ready'));
  assert.equal(await panel.getByRole('button',{name:'Move captured files to trash',exact:true}).isDisabled(),true,
    'an empty preview cannot move any files');
  await panel.getByText('Project archives and captured files',{exact:true}).click();
}

async function dashboardLayouts(page, state) {
  for (const [layout, width, height] of [['mobile', 390, 844], ['desktop', 1440, 900]]) {
    await page.setViewportSize({ width, height });
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), layout + ' must fit the viewport');
    const usage = await page.locator('#page-dashboard .usage-bar').boundingBox();
    const directory = await page.locator('.dashboard-directory').boundingBox();
    const locks = await page.locator('#dashboard-global-locks').boundingBox();
    assert.ok(usage.y + usage.height <= directory.y && directory.y + directory.height <= locks.y, layout + ' orders usage, projects, then locks');
    if (state === 'populated') {
      const row = page.locator('#dashboard-rows tr').first();
      assert.equal(await row.evaluate(node => getComputedStyle(node).display), layout === 'desktop' ? 'table-row' : 'flex');
      assert.equal(await row.locator('a:not(.dashboard-next-action)[href$="#agents-crashed"]').isVisible(), true);
      assert.equal(await row.locator('.dashboard-next-action[href$="#agents-crashed"]').isVisible(), true);
    }
    if (process.env.ACOM_SCREENSHOT_DIR) {
      fs.mkdirSync(process.env.ACOM_SCREENSHOT_DIR, { recursive: true });
      const prefix = path.join(process.env.ACOM_SCREENSHOT_DIR, `dashboard-${state}-${layout}`);
      for (const colorScheme of ['dark', 'light']) {
        await page.emulateMedia({colorScheme});
        await page.waitForFunction(theme => document.documentElement.dataset.theme === theme, colorScheme);
        await page.screenshot({ path: prefix + '-' + colorScheme + '.png', animations: 'disabled' });
      }
    }
  }
}

async function browserDashboardChecks(browser, url, home, first, second) {
  const page = await browser.newPage();
  const errors = [];
  // Thread lists can render before the first workspace configuration read
  // settles. Finish the navigation before going back or closing the page.
  const workspaceReady = () => page.waitForFunction(() => document.querySelector('#live-text')?.textContent === 'live');
  page.on('pageerror', error => errors.push(error.message));
  const db = new DatabaseSync(path.join(projectHome(home, first), 'acom.db'), {timeout:5000});
  const other = new DatabaseSync(path.join(projectHome(home, second), 'acom.db'), {timeout:5000});
  try {
    await page.goto(url);
    const emptyAgents = page.locator(`a[href="/?project=${first}#agents-all"]`);
    assert.equal(await emptyAgents.locator('span').first().textContent(),'0');
    await emptyAgents.click();
    await workspaceReady();
    await page.locator('#agents').getByText('No agents yet',{exact:true}).waitFor();

    const insertAgent = "INSERT INTO agents(id,project,name,task,harness,model,effort,state,launched_by,launched_at) VALUES(?,1,?,'Sample task','codex','test','medium',?,0,0)";
    const agent = db.prepare(insertAgent);
    other.prepare(insertAgent).run(1, 'Editor', 'closed');
    for (const [id, name, state] of [[1,'Review','crashed'],[2,'Documentation','closed'],[3,'Coordinator','idle']]) agent.run(id,name,state);
    db.exec("INSERT INTO threads(id,project,title,created_by,created_at) VALUES(1,1,'Progress',1,1); INSERT INTO members(thread_id,agent_id) VALUES(1,0); INSERT INTO messages(id,thread_id,sender,text,at) VALUES(1,1,1,'Update',1)");
    const projectRequests = [];
    const track = req => { const path = new URL(req.url()).pathname; if (path === '/overview' || path.startsWith('/p/')) projectRequests.push(path); };
    page.on('request', track);
    await page.goto(url);
    await page.waitForFunction(() => document.querySelector('[data-total="total_agents"]').textContent === '4');
    const rows = page.locator('#dashboard-rows tr');
    assert.equal(await rows.count(), 2);
    await dashboardLayouts(page, 'populated');
    const search = page.locator('#dashboard-search');
    await search.fill('second');
    await page.waitForFunction(() => document.querySelectorAll('#dashboard-rows tr').length === 1);
    assert.match(await rows.first().innerText(), /second/);
    assert.equal(await page.locator('[data-total="total_agents"]').textContent(), '4');
    assert.deepEqual(projectRequests, [], 'the home page must not fetch a project workspace');
    page.off('request', track);
    await search.fill('');
    const projectRow = rows.filter({has:page.locator(`.dashboard-name[href="/?project=${first}"]`)});
    for (const [category,count] of [['all',3],['working',0],['idle',1],['paused',0],['crashed',1]]) {
      await projectRow.locator(`a:not(.dashboard-next-action)[href$="#agents-${category}"]`).click();
      await workspaceReady();
      await page.locator(`[data-agent-filter="${category}"][aria-pressed="true"]`).first().waitFor({state:'attached'});
      await page.locator('#agent-count').filter({hasText:category==='all'?/^3$/:`Showing ${count} of ${count} matches · 3 total`}).waitFor();
      assert.equal(new URL(page.url()).searchParams.get('project'),first);
      assert.equal(await page.locator('#agents [data-agent]').count(),count);
      if (!count) await page.locator('#agents').getByText('No agents match',{exact:true}).waitFor();
      await page.goBack();
    }
    await projectRow.locator('a[href$="#threads-unread"]').click();
    await workspaceReady();
    await page.locator('#thread-list [data-thread="1"]').waitFor();
    assert.equal(await page.locator('[data-thread-filter="unread"]').getAttribute('aria-pressed'), 'true');
    await page.goBack();
    await rows.locator(`a[href="/?project=${second}#threads-unread"]`).click();
    await workspaceReady();
    await page.locator('#thread-list').getByText('No unread messages in this project',{exact:true}).waitFor();
    assert.equal(await page.locator('[data-thread-filter="unread"]').getAttribute('aria-pressed'),'true');
    await page.goBack();
    await rows.locator('.dashboard-name[href$="' + second + '"]').click();
    await page.locator('#page-overview').waitFor();
    await workspaceReady();
    assert.equal(new URL(page.url()).searchParams.get('project'), second);
  } finally {
    await page.close();
    other.exec('BEGIN; DELETE FROM agents WHERE id=1; DELETE FROM events WHERE agent=1; COMMIT');
    other.close();
    db.exec(`BEGIN;
      DELETE FROM messages WHERE id=1;
      DELETE FROM members WHERE thread_id=1;
      DELETE FROM member_intervals WHERE thread_id=1;
      DELETE FROM threads WHERE id=1;
      DELETE FROM agents WHERE id BETWEEN 1 AND 3;
      DELETE FROM events WHERE thread=1 OR agent BETWEEN 1 AND 3;
      COMMIT`);
    db.close();
  }
  assert.deepEqual(errors, []);
}

async function browserChecks(url, api, first, second, defaults, mineId, home) {
  const browser = await launchBrowser();
  const page = await browser.newPage();
  const errors = []; page.on('pageerror', e => errors.push(e.message));
  const storageRequests = []; page.on('request', request => {
    if (new URL(request.url()).pathname === '/storage') storageRequests.push(request.url());
  });
  const add = async folder => {
    await page.getByRole('button', {name:'Add project', exact:true}).click();
    await page.locator('#project-form [name=path]').fill(folder);
    await page.locator('#project-form button.primary').click();
    await page.waitForFunction(() => !document.querySelector('#project-dialog').open);
  };
  try {
    await page.goto(url);
    await page.waitForFunction(() => document.querySelector('#live-text').textContent === 'live');
    await page.locator('#dashboard-title').waitFor();
    await page.waitForFunction(() => document.querySelector('[data-total="total_projects"]').textContent === '0');
    await dashboardLayouts(page, 'empty');
    await page.getByRole('button', {name:'Add project', exact:true}).click();
    await page.locator('#project-form [name=path]').fill(first + '/missing');
    await page.locator('#project-form button.primary').click();
    await page.waitForFunction(() => document.querySelector('#toast').classList.contains('error'));
    assert.match(await page.locator('#toast').textContent(), /missing/);
    await page.locator('[data-close="project-dialog"]:not(.dialog-close)').click();
    await page.getByRole('button', {name:'Add project', exact:true}).click();
    await page.locator('#project-form [name=path]').fill('');
    await page.locator('#browse-project').click();
    await page.waitForFunction(p=>document.querySelector('#folder-path').textContent===p,fs.realpathSync(os.homedir()));
    await page.locator('[data-close=folder-dialog]:not(.dialog-close)').click();
    await page.locator('#project-form [name=path]').fill(first);
    await page.locator('#browse-project').click();
    await page.waitForFunction(p=>document.querySelector('#folder-path').textContent===p,first);
    assert.match(await page.locator('#folder-list').textContent(),/visible.txt/);
    await page.locator('#folder-form [name=name]').fill('browser folder');
    await page.locator('#folder-form [type=submit]').click();
    await page.waitForFunction(p=>document.querySelector('#folder-path').textContent===p,path.join(first,'browser folder'));
    assert.ok(fs.statSync(path.join(first,'browser folder')).isDirectory());
    await page.locator('#folder-up').click();
    await page.waitForFunction(p=>document.querySelector('#folder-path').textContent===p,first);
    await page.locator('#folder-use').click();
    await page.locator('#project-form button.primary').click();
    await page.waitForFunction(()=>!document.querySelector('#project-dialog').open);
    await add(second);
    const projects = await api('GET', '/projects');
    const firstId = projects.find(p => p.path === first).id;
    const secondId = projects.find(p => p.path === second).id;
    await browserDashboardChecks(browser, url, home, firstId, secondId);
    api=api.forProject(secondId);
    assert.equal(await page.locator('#project-path').textContent(), second);
    await page.locator('[data-page=settings]').click();
    await page.waitForFunction(() => document.querySelector('#config-select')?.value === 'default');
    assert.equal(storageRequests.length, 0, 'opening Settings never calculates disk usage');
    const storageResponse = page.waitForResponse(response => new URL(response.url()).pathname === '/storage');
    await page.locator('[data-page=storage]').click();
    await page.locator('#storage-calculate').click();
    const storageReport = await (await storageResponse).json();
    assert.equal(storageReport.project, secondId);
    assert.equal(storageReport.complete, true);
    assert.equal(storageReport.bytes.project_logs, 0);
    assert.equal(storageReport.bytes.total, ['all_project_logs','database','metrics','native','trash','other'].reduce((total,key)=>total+storageReport.bytes[key],0));
    await page.waitForFunction(() => document.querySelector('#storage-report').hidden === false);
    assert.equal(await page.locator('#storage-home').textContent(), storageReport.home);
    assert.equal(await page.locator('#storage-project').getAttribute('title'), `${storageReport.bytes.project.toLocaleString()} allocated bytes`);
    assert.match(await page.locator('#storage-status').textContent(), /Calculation complete/);
    assert.equal(storageRequests.length, 1, 'one click performs one non-hydrated scan');
    assert.equal(await page.locator('[form=settings-form]').isDisabled(), true, 'storage calculation does not dirty Default');
    await browserProjectDataChecks(page,secondId,second);
    assert.equal(await page.locator('#confirm-agent-actions').isChecked(), true);
    const configBeforePreference = await api('GET', '/configs');
    await page.locator('[data-page=application]').click();
    await page.locator('#confirm-agent-actions').uncheck();
    assert.equal(await page.locator('[form=settings-form]').isDisabled(), true, 'browser preferences do not dirty Default');
    await page.reload();
    await page.locator('[data-page=settings]').click();
    await page.waitForFunction(() => document.querySelector('#config-select')?.value === 'default');
    assert.equal(storageRequests.length, 1, 'reload and reopening Settings do not scan automatically');
    assert.equal(await page.locator('#storage-report').isHidden(), true, 'storage reports are tab-memory only');
    assert.equal(await page.locator('#confirm-agent-actions').isChecked(), false, 'preference survives reload against the real server');
    await page.locator('[data-page=application]').click();
    await page.locator('#confirm-agent-actions').check();
    assert.deepEqual(await api('GET', '/configs'), configBeforePreference, 'browser preferences never write project configurations');
    await page.locator('[data-page=overview]').click();
    await page.locator('#agent-filters summary').click();
    await browserAddFilterCondition(page,page.locator('[data-filter-root]'),'pause_reason','limit');
    await browserApplyFilters(page);
    assert.equal(await page.evaluate(()=>state.pages.agentBrowser.total),0);
    assert.deepEqual(await page.evaluate(()=>state.pages.agentBrowser.counts),Object.fromEntries(['all','active','attention','finished','working','idle','paused','crashed','done','closed','replaced'].map(key=>[key,0])));
    await page.locator('[data-edit-agent-filter=pause_reason]').waitFor();
    assert.match(await page.locator('[data-edit-agent-filter=pause_reason]').textContent(), /limit/);
    assert.match(await page.locator('#agent-filter-scope').textContent(), /ignore these filters/);
    await browserBooleanQueryChecks(page,api,secondId);
    await page.locator('[data-page=threads]').click();
    await page.locator('[data-open=thread-dialog]').click();
    await page.locator('#thread-form [name=title]').fill('Browser notes');
    await page.locator('#thread-form button.primary').click();
    await page.locator('#thread-summary').waitFor();
    assert.equal(await page.locator('#thread-details').evaluate(details=>details.open),false);
    assert.equal(await page.locator('#thread-metadata').isHidden(),true);
    assert.ok(await page.locator('.thread-header').evaluate(header=>header.getBoundingClientRect().height<=95));
    await page.locator('#thread-details > summary').click();
    await page.locator('#thread-membership').waitFor();
    assert.match(await page.locator('#thread-summary').textContent(),/Thread #\d+/);
    assert.equal(await page.locator('#thread-membership').textContent(),'Leave thread');
    await page.locator('#thread-membership').click();
    await page.waitForFunction(()=>document.querySelector('#thread-membership').textContent==='Join thread');
    assert.equal(await page.locator('[data-thread]').count(),0);
    await page.locator('[data-thread-filter=all]').click();
    await page.locator('[data-thread]').first().waitFor();
    assert.equal(await page.locator('[data-thread]').count(),1);
    await page.locator('#thread-membership').click();
    await page.waitForFunction(()=>document.querySelector('#thread-membership').textContent==='Leave thread');
    await browserMarkdownSendCheck(page,api,{expanded:true});
    await page.locator('[data-page=overview]').click();
    await page.locator('[data-usage=codex]').click();
    await page.locator('[data-check-usage=codex]').click();
    await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Usage check scheduled');
    await page.locator('#usage-dialog button').filter({hasText:'Close'}).click();
    await page.locator('[data-page=overview]').click();
    await api('POST', '/locks', { project: firstId, name: 'only-first', about: 'Project scope' });
    await page.locator('#project-select').selectOption(String(firstId));
    await page.locator('#locks code').waitFor();
    assert.equal(await page.locator('#locks code').textContent(), 'only-first');
    assert.equal(await page.locator('[data-action=free-lock]').count(), 0);
    await page.locator('#project-select').selectOption(String(secondId));
    await page.waitForFunction(() => document.querySelector('#locks').textContent.includes('No locks'));
    await page.locator('[data-open="launch-dialog"]').click();
    assert.equal(await page.locator('#launch-project-select').inputValue(), String(secondId));
    for (const [provider, ids, efforts] of [
      ['claude',['claude-fable-5-2','claude-mythos-5-2','claude-mythos-5'],['low','medium','high','xhigh','max']],
      ['codex',['gpt-6.3-astra'],['low','medium','high','xhigh','max','ultra','persistent']],
      ['codex',['gpt-6.2-sol','gpt-6.2-astra','gpt-6.1-terra'],['low','medium','high','xhigh','max','ultra']],
      ['claude',['claude-opus-4-6','claude-sonnet-4-6'],['low','medium','high','max']],
    ]) {
      await page.locator('#launch-harness').selectOption(provider);
      for (const id of ids) {
        await page.locator('#launch-model').selectOption(id);
        assert.deepEqual(await page.locator('#launch-effort option').evaluateAll(options=>options.map(option=>option.value)),efforts);
      }
    }
    await page.locator('#launch-harness').selectOption('codex');
    await page.locator('#launch-model').selectOption('gpt-6-luna');
    assert.equal(await page.locator('#launch-effort option[value=ultra]').count(), 0);
    await page.locator('[data-close="launch-dialog"]:not(.dialog-close)').click();
    await page.locator('[data-page=settings]').click();
    await page.locator('#config-select').selectOption(String(mineId));
    const cfg = page.locator('[data-harness=codex]');
    await cfg.locator('.model-picker summary').click();
    await cfg.locator('[name=add_model]').fill('custom-next');
    await cfg.locator('[data-add-model]').click();
    await cfg.locator('[name=model]').selectOption('custom-next');
    await page.locator('#settings-jump-limits').click();
    const active = page.locator('[data-limit=active]');
    await active.locator('[name=soft]').fill('');
    await page.locator('#settings-jump-prompts').click();
    const guidance='Literal {task} {updates} <tag> $HOME';
    await page.locator('[name=prompt_resume]').fill(guidance);
    await page.locator('[data-page=application]').click();
    const initialIntervals=await api('GET','/global-settings');
    await page.locator('[name=usage_poll_secs]').fill('45');
    await page.locator('[data-page=settings]').click();
    await page.locator('[form=settings-form]').click();
    await page.waitForFunction(() => document.querySelector('#toast').textContent === 'Settings saved');
    const editedMine=(await api('GET','/configs')).find(c=>c.id===mineId);
    assert.equal(editedMine.settings.limits.active.soft, null);
    assert.equal(editedMine.settings.prompts.resume,guidance);
    assert.equal('usage_poll_secs' in editedMine.settings,false,'account polling is not part of project configuration');
    await page.locator('[data-page=application]').click();
    await page.locator('[form=server-settings-form]').click();
    await page.waitForFunction(()=>document.querySelector('#server-settings-status').textContent==='Server settings saved.');
    assert.equal((await api('GET','/global-settings')).usage_poll_secs,45);
    await page.getByRole('button',{name:'Use defaults',exact:true}).click();
    assert.equal((await api('GET','/global-settings')).usage_poll_secs,45);
    await page.locator('[form=server-settings-form]').click();
    await page.waitForFunction(()=>document.querySelector('#server-settings-status').textContent==='Server settings saved.');
    assert.deepEqual(await api('GET','/global-settings'),initialIntervals);
    await page.reload();
    await page.locator('[data-page=settings]').click();
    await cfg.locator('[name=model] option[value=custom-next]').waitFor({ state: 'attached' });
    assert.equal(await cfg.locator('[name=model]').inputValue(), 'custom-next');
    assert.equal(await active.locator('[name=soft]').inputValue(), '');
    await page.locator('#settings-jump-limits').click();
    await active.locator('[name=soft]').fill('9');
    await active.locator('[name=hard]').fill('8');
    await page.locator('[form=settings-form]').click();
    await page.waitForFunction(() => document.querySelector('#toast').textContent.includes("soft can't be above hard"));
    assert.equal((await api('GET', '/configs')).find(c=>c.id===mineId).settings.limits.active.soft, null);
    await active.locator('[name=soft]').fill('');
    await active.locator('[name=hard]').fill('2');
    await page.locator('#save-config-as').click();
    await page.locator('#config-form [name=name]').fill('Browser config');
    await page.locator('#config-form button.primary').click();
    await page.waitForFunction(() => !document.querySelector('#config-dialog').open);
    const named = (await api('GET', '/configs')).find(c => c.name === 'Browser config');
    assert.ok(named);
    assert.equal((await api('GET', `/overview?project=${secondId}`)).project.config, named.id);
    assert.equal((await api('GET', '/configs')).find(config=>config.id==='default').settings.limits.active.hard, 8);
    await page.locator('#project-select').selectOption(String(firstId));
    await page.waitForFunction(() => document.querySelector('#config-select')?.value === 'default');
    await page.locator('#config-select').selectOption(String(named.id));
    await page.locator('[form=settings-form]').click();
    await page.waitForFunction(() => document.querySelector('#toast').textContent === 'Settings saved');
    assert.deepEqual((await api('GET', '/configs')).find(c => c.id === named.id).projects.toSorted(), [firstId, secondId].toSorted());
    await page.locator('#config-select').selectOption('custom');
    assert.equal(await active.locator('[name=hard]').inputValue(), '8');
    await active.locator('[name=soft]').fill('');
    await active.locator('[name=hard]').fill('1');
    await page.locator('[form=settings-form]').click();
    await page.waitForFunction(() => document.querySelector('#toast').textContent === 'Settings saved');
    assert.equal((await api('GET', `/overview?project=${firstId}`)).project.config, null);
    assert.equal((await api('GET', `/overview?project=${firstId}`)).settings.limits.active.hard, 1);
    assert.equal((await api('GET', `/overview?project=${secondId}`)).settings.limits.active.hard, 2);
    await page.reload(); await page.locator('[data-page=settings]').click();
    await page.waitForFunction(() => document.querySelector('#config-select')?.value === 'custom');
    assert.equal(await active.locator('[name=hard]').inputValue(), '1');
    for (const id of [firstId, secondId]) {
      await page.goto(url + '/?project=' + id);
      await page.waitForFunction(id => document.querySelector('#project-select').value === id, id);
      page.once('dialog', d => d.accept());
      await page.locator('#project-management > summary').click();
      await page.locator('#remove-project').click();
      await page.waitForURL(url + '/');
      await page.locator('#dashboard-title').waitFor();
      assert.ok(!(await api('GET', '/projects')).some(project => project.id === id));
    }
    assert.equal(fs.existsSync(first), true); assert.equal(fs.existsSync(second), true);
    assert.deepEqual(errors, []);
    await api('POST', `/configs/${named.id}/remove`, {});
    await api('PUT', `/configs/${mineId}`, { settings: defaults });
  } finally { await browser.close(); }
}
