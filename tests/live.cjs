// Opt-in: uses the installed Codex login and spends subscription usage.
// ACOM_LIVE_TEST=1 node --test tests/live.cjs
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const { spawn } = require('node:child_process');
const { createHash, randomBytes } = require('node:crypto');
const { evidence, since, providerRun } = require('./provider-evidence.cjs');
const { once } = require('node:events');
const { DatabaseSync } = require('node:sqlite');
const {scoped,projectHome}=require('./fixture-workspace.cjs');

test('real Codex model access, tools and same-conversation reopen', { skip: process.env.ACOM_LIVE_TEST !== '1' }, t => providerRun(t,__filename,'codex','live-service','tools-and-reopen',
  {model:process.env.ACOM_LIVE_MODEL ?? 'gpt-6-sol',effort:'low'}, async record => {
  const { model, effort } = record.requested;
  assert.ok(model.trim() && model === model.trim(), 'ACOM_LIVE_MODEL must name a model');
  const binary = fs.realpathSync(process.env.ACOM_BINARY || path.resolve(__dirname, '../target/debug/acom'));
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'acom-live-'));
  const project = path.join(root, 'project'); fs.mkdirSync(project);
  const probe = net.createServer();
  await new Promise(resolve => probe.listen(0, '127.0.0.1', resolve));
  const port = probe.address().port;
  await new Promise(resolve => probe.close(resolve));
  const env = { ...process.env, ACOM_HOME: path.join(root, 'state') };
  delete env.ACOM_ID; delete env.ACOM_URL;
  const server = spawn(binary, ['serve', '--port', String(port)], { cwd:root, env, stdio: ['ignore', 'ignore', 'pipe'] });
  const stop = () => {
    if (server.exitCode === null && server.signalCode === null) server.kill('SIGTERM');
  };
  const deadline = AbortSignal.timeout(270000);
  deadline.addEventListener('abort', stop, { once:true });
  const exit = new Promise(resolve => server.once('close',resolve));
  let errors = ''; server.stderr.on('data', chunk => errors += chunk);
  const url = `http://127.0.0.1:${port}`;
  let selectedProject;
  const stopped = () => {
    if(!selectedProject)return true;
    const db=new DatabaseSync(path.join(projectHome(env.ACOM_HOME,selectedProject),'acom.db'),{readOnly:true,timeout:5000});
    try{return db.prepare('SELECT count(*) n FROM agents WHERE pid IS NOT NULL').get().n===0;}finally{db.close();}
  };
  const api = async (route, body, method = body ? 'POST' : 'GET') => {
    const res = await fetch(url + scoped(route,selectedProject,body), { method, signal:AbortSignal.any([deadline,AbortSignal.timeout(10000)]), headers: {'Content-Type':'application/json'}, ...(body ? { body: JSON.stringify(body) } : {}) });
    const value = await res.json(); assert.equal(res.status, 200, JSON.stringify(value)); return value;
  };
  const until = async (check, label) => {
    const end = Date.now()+120000;
    while(Date.now()<end && !deadline.aborted) {
      if(server.exitCode!==null || server.signalCode!==null) throw Error(errors || 'Test server stopped');
      const result = await check(); if(result) return result;
      await new Promise(resolve=>setTimeout(resolve,250));
    }
    throw Object.assign(Error(`Timed out: ${label}`), {outcome:'timeout'});
  };
  const ended = async id => until(async()=> {
    const a=await api(`/agents/${id}`);
    if(['paused','crashed'].includes(a.state)) throw Object.assign(
      Error(a.problem || a.pause_reason || a.state),
      {outcome:a.pause_reason==='limit' ? 'quota' : 'fail'});
    if (['idle','done'].includes(a.state)) throw Error('Agent finished without closing');
    return a.state==='closed' && stopped() ? a : false;
  },`agent ${id} finished`);
  try {
    await once(server,'spawn');
    await until(async()=> {try{return (await fetch(url+'/overview',{signal:AbortSignal.timeout(1000)})).ok;}catch{return false;}},'startup');
    const p=await api('/projects',{path:project});
    selectedProject=p.id;
    const settings = (await api('/configs/default?max_bytes=65536')).settings;
    settings.auto_resume = false;
    settings.allow_agent_model_change = false;
    settings.allow_agent_effort_change = false;
    settings.done_closes = true;
    settings.crash_retries = {};
    settings.limits.max_agents_created = 1;
    await api(`/projects/${p.id}/config`, {custom:settings}, 'PUT');
    const code = randomBytes(6).toString('hex');
    const task = `This is a small integration test. Remember the code ${code} in this conversation only. Do not write or repeat the code on this turn. Use a shell tool to write exactly first-turn and a newline to proof.txt here. Run acom me and acom limits. Run acom done, then finish immediately. Do not launch helpers or work on anything else.`;
    const message = 'Append the code you remember from the first turn and a newline to proof.txt using a shell tool. Do not look it up. Run acom done, then finish immediately. Do not launch helpers or work on anything else.';
    record.prompt_sha256 = [task,message].map(s => createHash('sha256').update(s).digest('hex'));
    record.attempts = 1;
    const agent=await api('/agents',{project:p.id,harness:'codex',model,effort,task});
    let offset = 0;
    record.observed = [];
    function inspect(state,turn) {
      assert.equal(state.turns,turn);
      assert.equal(state.model,model);
      assert.equal(state.effort,effort);
      const native = state.conversation_history;
      assert.ok(native && fs.existsSync(native));
      const observed = evidence('codex', [], since(native,offset));
      offset = fs.statSync(native).size;
      record.observed.push({turn, models:observed.models, efforts:observed.native_efforts, total_tokens:state.total_tokens ?? null});
      assert.deepEqual(observed.models,[model]);
      assert.deepEqual(observed.native_efforts,[effort]);
    }
    const first=await ended(agent.id);
    assert.equal(fs.readFileSync(path.join(project,'proof.txt'),'utf8'),'first-turn\n');
    assert.ok(first.session);
    inspect(first,1);
    const active=await api('/threads',{project:p.id,title:'Live active audience',watch:['active']});
    assert.deepEqual((await api(`/threads/${active.id}`)).members,[0],'closed agents are outside live active filters');
    const thread=await api('/threads',{project:p.id,title:'Live wake',members:[String(agent.id)]});
    await api('/messages',{thread:thread.id,text:message});
    await new Promise(resolve=>setTimeout(resolve,1500));
    const waiting=await api(`/agents/${agent.id}`);
    assert.equal(waiting.state,'closed');
    assert.equal(waiting.turns,1);
    assert.equal(fs.readFileSync(path.join(project,'proof.txt'),'utf8'),'first-turn\n');
    await api(`/agents/${agent.id}/reopen`,{});
    assert.ok((await api(`/threads/${active.id}`)).members.includes(agent.id),'reopening reconciles live membership before the turn');
    await until(async()=> (await api(`/agents/${agent.id}`)).turns>=2,'wake started');
    const second=await ended(agent.id);
    assert.equal(second.session,first.session);
    inspect(second,2);
    record.same_session = true;
    assert.ok(fs.readFileSync(path.join(project,'proof.txt'),'utf8') === `first-turn\n${code}\n`, 'missing or incorrect recalled code');
    record.recalled = true;
    assert.deepEqual((await api(`/threads/${active.id}`)).members,[0]);
    const history=await api(`/history?agent=${agent.id}&thread=${active.id}&limit=200&max_bytes=65536`);
    assert.ok(history.events.some(e=>e.kind==='thread.joined'));
    assert.ok(history.events.some(e=>e.kind==='thread.left'));
    t.diagnostic(`${model} tool use, closed message, live membership, same-session reopen and recall passed`);
  } catch (error) {
    if (deadline.aborted || error.name === 'TimeoutError') error.outcome = 'timeout';
    throw error;
  } finally {
    deadline.removeEventListener('abort',stop);
    stop();
    await exit;
    assert.ok(stopped(),'isolated workers must stop before cleanup');
    fs.rmSync(root,{recursive:true,force:true});
  }
}));
