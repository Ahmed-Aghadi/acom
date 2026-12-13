// Opt-in protocol check for an installed Claude CLI. All model responses come from localhost.
const {test} = require('node:test');
const assert = require('node:assert/strict');
const {spawn, execFileSync} = require('node:child_process');
const {createServer} = require('node:http');
const {mkdtempSync, rmSync, mkdirSync, symlinkSync} = require('node:fs');
const {createInterface} = require('node:readline');
const {tmpdir} = require('node:os');
const {join} = require('node:path');
const {randomUUID} = require('node:crypto');
const {once} = require('node:events');

for(const throughAcom of [false,true])test((throughAcom?'acom delivers a message to Claude':'Claude can accept another input')+' after replying while a managed Bash task is running', {
  skip: process.env.ACOM_CLAUDE_PROTOCOL_TEST !== '1', timeout: 30000
}, t => require('./provider-evidence.cjs').providerRun(t,__filename,'claude','cli-loopback',throughAcom?'acom-background-input':'background-input',
  {model:'claude-sonnet-4-6',effort:throughAcom?'low':null}, async record => {
  const cli = execFileSync('which',['claude'],{encoding:'utf8'}).trim();
  const root = mkdtempSync(join(tmpdir(),'acom-claude-stream-'));
  const second = 'synthetic second input';
  let sawSecond = false;
  const model = createServer(async (request,response) => {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    if (request.url.startsWith('/v1/messages/count_tokens')) {
      response.writeHead(200,{'Content-Type':'application/json'}).end('{"input_tokens":8}');
      return;
    }
    if (!request.url.startsWith('/v1/messages')) {response.writeHead(404).end();return;}
    const body = JSON.parse(Buffer.concat(chunks));
    record.observed={model:body.model,effort:body.output_config?.effort??null};
    const messages = JSON.stringify(body.messages);
    sawSecond ||= messages.includes(throughAcom?'[acom] 1 new message from':second);
    const callTool = !sawSecond && !messages.includes('toolu_synthetic');
    response.writeHead(200,{'Content-Type':'text/event-stream'});
    const event = (type,data) => response.write(`event: ${type}\ndata: ${JSON.stringify({type,...data})}\n\n`);
    event('message_start',{message:{id:'msg_'+randomUUID(),type:'message',role:'assistant',
      model:body.model,content:[],stop_reason:null,stop_sequence:null,usage:{input_tokens:8,output_tokens:0}}});
    if (callTool) {
      event('content_block_start',{index:0,content_block:{type:'tool_use',id:'toolu_synthetic',name:'Bash',input:{}}});
      event('content_block_delta',{index:0,delta:{type:'input_json_delta',
        partial_json:JSON.stringify({command:'sleep 6',description:'Synthetic timing check',run_in_background:true})}});
    } else {
      event('content_block_start',{index:0,content_block:{type:'text',text:''}});
      event('content_block_delta',{index:0,delta:{type:'text_delta',text:'Synthetic reply'}});
    }
    event('content_block_stop',{index:0});
    event('message_delta',{delta:{stop_reason:callTool?'tool_use':'end_turn',stop_sequence:null},usage:{output_tokens:8}});
    event('message_stop',{});response.end();
  });
  model.listen(0,'127.0.0.1');await once(model,'listening');
  const env={HOME:root,TMPDIR:root,PATH:'/usr/bin:/bin',SHELL:'/bin/bash',CLAUDE_CONFIG_DIR:join(root,'config'),
      ANTHROPIC_API_KEY:'synthetic',ANTHROPIC_BASE_URL:`http://127.0.0.1:${model.address().port}`,
      DISABLE_AUTOUPDATER:'1',CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC:'1',DISABLE_TELEMETRY:'1',
      HTTPS_PROXY:'http://127.0.0.1:1',HTTP_PROXY:'http://127.0.0.1:1',NO_PROXY:'127.0.0.1'};
  if(throughAcom){
    try{await supervised(t,root,cli,env,()=>sawSecond);}
    finally{model.closeAllConnections();await new Promise(resolve=>model.close(resolve));rmSync(root,{recursive:true,force:true});}
    return;
  }
  const child = spawn(cli,['-p','--verbose','--input-format','stream-json','--output-format','stream-json',
    '--model','claude-sonnet-4-6','--allowedTools','Bash(sleep 6)'],{
    detached:true,cwd:root,stdio:['pipe','pipe','ignore'],
    env
  });
  const stop = () => {try{process.kill(-child.pid,'SIGKILL');}catch(error){if(error.code!=='ESRCH')throw error;}};
  t.signal.addEventListener('abort',stop,{once:true});
  const exited = once(child,'exit');
  try {
    const input = content => child.stdin.write(JSON.stringify({type:'user',message:{role:'user',content}})+'\n');
    input('synthetic first input');
    let task, replies=0;
    for await (const line of createInterface({input:child.stdout})) {
      const event=JSON.parse(line);
      if(event.subtype==='task_started' && event.is_backgrounded) task=event.task_id;
      if(task && event.subtype==='task_notification' && event.task_id===task) task=null;
      if(event.type==='result') {
        assert.equal(event.subtype,'success');assert.ok(task,'background job must still be running');
        if(++replies===1) input(second);
        else {assert.ok(sawSecond);break;}
      }
    }
    assert.equal(replies,2);
  } finally {
    stop();await exited;
    model.closeAllConnections();await new Promise(resolve=>model.close(resolve));
    rmSync(root,{recursive:true,force:true});
  }
}));

async function supervised(t,root,cli,env,received) {
  const binary=process.env.ACOM_BINARY;
  assert.ok(binary,'Set ACOM_BINARY to the isolated build');
  const bin=join(root,'bin'),project=join(root,'project');
  mkdirSync(bin);mkdirSync(project);
  symlinkSync(cli,join(bin,'claude'));
  const probe=createServer();
  probe.listen(0,'127.0.0.1');await once(probe,'listening');
  const port=probe.address().port;
  await new Promise(resolve=>probe.close(resolve));
  const app=spawn(binary,['serve','--port',String(port)],{
    cwd:project,env:{...env,PATH:bin+':'+env.PATH,ACOM_HOME:join(root,'data')},stdio:['ignore','ignore','pipe']
  });
  let errors='';
  app.stderr.on('data',chunk=>errors=(errors+chunk).slice(-1000));
  const exited=once(app,'exit');
  const stop=()=>app.kill('SIGTERM');
  t.signal.addEventListener('abort',stop,{once:true});
  const api=async (route,body,method=body?'POST':'GET')=>{
    const response=await fetch('http://127.0.0.1:'+port+route,{method,headers:{'Content-Type':'application/json'},body:JSON.stringify(body)});
    const value=await response.json();assert.ok(response.ok,JSON.stringify(value).slice(0,200));return value;
  };
  async function until(check,reason){
    for(let i=0;i<160;i++){if(await check())return;await new Promise(resolve=>setTimeout(resolve,75));}
    assert.fail(reason);
  }
  try{
    await until(async()=>{
      if(app.exitCode!==null || app.signalCode)assert.fail('test server exited at startup: '+errors);
      try {return await api('/overview');}
      catch(error){if(error.cause?.code!=='ECONNREFUSED')throw error;return false;}
    },'server unavailable');
    const {id}=await api('/projects',{path:project});
    const local='/p/'+id;
    const settings=(await api('/configs/default')).settings;
    settings.harnesses.claude.flags=['--input-format','stream-json','--allowedTools','Bash(sleep 6)'];
    await api('/projects/'+id+'/config',{custom:settings},'PUT');
    const agent=await api(local+'/agents',{project:id,task:'synthetic first input',harness:'claude',model:'claude-sonnet-4-6',effort:'low'});
    const {id:thread}=await api(local+'/threads',{project:id,title:'test',members:[String(agent.id)],include_user:true});
    const log=()=>api(local+'/agents/'+agent.id+'/log');
    await until(async()=>{
      const {summary}=await log();
      return summary.reply_finished && summary.background_task_count;
    },'no reply with an active background task');
    const {id:message}=await api(local+'/messages',{thread,text:'synthetic second input'});
    await until(received,'a second input did not reach the client');
    assert.ok((await log()).summary.background_task_count,'worker must receive the update while its task is still running');
    const report=()=>api(local+'/cost?by=turn');
    await until(async()=>(await report()).items[0]?.ended,'stream did not close');
    const costs=await report();
    assert.equal(costs.total,1);
    assert.equal(costs.items[0].fresh_in,32);
    assert.equal(costs.items[0].output,32);
    const receipt=(await api(local+'/messages/'+message+'/receipts')).items[0];
    assert.ok(receipt.notified_at);assert.equal(receipt.fetched_at,null);
    assert.equal((await log()).items.filter(item=>item.title==='Background update').length,1);
  }finally{
    stop();await exited;
  }
}
