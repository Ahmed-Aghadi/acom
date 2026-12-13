// Installed CLIs, isolated homes, synthetic model responses. No provider credentials.
const {test} = require('node:test');
const assert = require('node:assert/strict');
const {spawn, execFileSync} = require('node:child_process');
const {mkdtempSync, mkdirSync, rmSync, realpathSync, writeFileSync} = require('node:fs');
const {createServer} = require('node:http');
const {createInterface} = require('node:readline');
const {tmpdir} = require('node:os');
const {join, resolve} = require('node:path');
const {randomUUID} = require('node:crypto');
const {once} = require('node:events');
const {providerRun} = require('./provider-evidence.cjs');

const enabled = process.env.ACOM_COMPACTION_PROTOCOL_TEST === '1';
const project = 'cefda210-4b72-4d25-a43c-f160ad1c9bb6';
const manualPrompt = 'Inspect the synthetic summary.';
const quote = text => "'" + text.replaceAll("'", "'\\''") + "'";

function stream(response) {
  response.writeHead(200, {'Content-Type':'text/event-stream'});
  return (type, data) => response.write('event: '+type+'\ndata: '+JSON.stringify({type,...data})+'\n\n');
}

function claudeReply(response, body, tool) {
  // A high observed token count triggers real auto-compaction after the tool result.
  const usage = {input_tokens: tool ? 1599000 : 8, output_tokens:8};
  const item = tool ? {type:'tool_use', id:'toolu_fixture', name:'Bash', input:{}} : {type:'text',text:''};
  const message = {id:'msg_'+randomUUID(),type:'message',role:'assistant',model:body.model,
    content:[],stop_reason:null,stop_sequence:null,usage};
  if (!body.stream) {
    response.writeHead(200, {'Content-Type':'application/json'}).end(JSON.stringify({
      ...message, stop_reason:'end_turn', content:[{type:'text',text:'Synthetic summary.'}]
    }));
    return;
  }
  const emit = stream(response);
  emit('message_start',{message});
  emit('content_block_start',{index:0,content_block:item});
  emit('content_block_delta',{index:0,delta:tool
    ? {type:'input_json_delta',partial_json:JSON.stringify({command:'echo okay'})}
    : {type:'text_delta',text:'Synthetic reply.'}});
  emit('content_block_stop',{index:0});
  emit('message_delta',{delta:{stop_reason:tool?'tool_use':'end_turn'},usage:{output_tokens:8}});
  emit('message_stop',{});
  response.end();
}

function codexReply(response, tool, index) {
  const id = 'resp_'+index;
  const item = tool
    ? {type:'function_call',id:'fc_synthetic',call_id:'call_synthetic',name:'exec_command',arguments:JSON.stringify({cmd:'echo okay'})}
    : {type:'message',role:'assistant',id:'msg_'+index,content:[{type:'output_text',text:'Synthetic reply.'}]};
  const tokens = tool ? 50000 : 100;
  const emit = stream(response);
  emit('response.created',{response:{id,type:'response',status:'in_progress',output:[]}});
  emit('response.output_item.added',{output_index:0,item});
  emit('response.output_item.done',{output_index:0,item});
  emit('response.completed',{response:{id,type:'response',status:'completed',output:[item],usage:{
    input_tokens:tokens,output_tokens:8,total_tokens:tokens+8,
    input_tokens_details:{cached_tokens:0},output_tokens_details:{reasoning_tokens:0}
  }}});
  response.end();
}

async function exercise(t, provider, manual, record) {
  const root = mkdtempSync(join(tmpdir(),'acom-compact-'));
  const binary = realpathSync(process.env.ACOM_BINARY || resolve(__dirname,'../target/debug/acom'));
  const cli = execFileSync('which',[provider],{encoding:'utf8'}).trim();
  const marker = 'acom_compact_fixture_'+randomUUID();
  // Test the tail of a long hook response after JSON escaping and UTF-8 encoding.
  const prefix = 'Synthetic reminder\n\n## Guidance\n\n' + '"\\\t\n雪🌐'.repeat(32);
  const guidance = prefix + '"'.repeat(9800 - Buffer.byteLength(prefix + marker)) + marker;
  const requests = [], hookRequests = [], errors = [];
  const server = createServer(async (req,res) => {
    try {
      if (req.url.startsWith('/p/')) {
        assert.equal(req.url,'/p/'+project+'/hook/7/compact');
        assert.equal(req.method,'GET');
        hookRequests.push(requests.length);
        res.writeHead(200, {'Content-Type':'application/json'}).end(JSON.stringify({text:guidance}));
        return;
      }
      if (req.url.startsWith('/v1/messages/count_tokens')) {
        res.writeHead(200, {'Content-Type':'application/json'}).end('{"input_tokens":8}');
        return;
      }
      if (!/^\/v1\/(?:messages|responses)(?:\?|$)/.test(req.url)) {
        res.writeHead(404).end();
        return;
      }
      let raw = '';
      for await (const chunk of req) raw += chunk;
      const body = JSON.parse(raw);
      record.observed = {model:body.model, effort:body.reasoning?.effort ?? body.output_config?.effort ?? null};
      const input = JSON.stringify(body.messages || body.input);
      assert.ok(requests.length < 8, 'unexpected model request loop');
      requests.push(input);
      const tool = requests.length === 1 && !manual;
      if (provider === 'codex') codexReply(res, tool, requests.length);
      else claudeReply(res, body, tool);
    } catch (error) {
      errors.push(error);
      res.writeHead(400).end();
    }
  });
  server.listen(0,'127.0.0.1');
  await once(server,'listening');
  const url='http://127.0.0.1:'+server.address().port;
  const hook=quote(binary)+' hook --compact';
  const env={HOME:root,TMPDIR:root,PATH:'/usr/bin:/bin',SHELL:'/bin/bash',ACOM_ID:'7',ACOM_URL:url+'/p/'+project,
    ACOM_HOME:join(root,'acom'),HTTP_PROXY:'http://127.0.0.1:1',HTTPS_PROXY:'http://127.0.0.1:1',NO_PROXY:'127.0.0.1'};
  let args;
  if(provider==='claude') {
    Object.assign(env,{CLAUDE_CONFIG_DIR:join(root,'claude'),ANTHROPIC_API_KEY:'synthetic',ANTHROPIC_BASE_URL:url,
      DISABLE_AUTOUPDATER:'1',CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC:'1',DISABLE_TELEMETRY:'1'});
    const settings=JSON.stringify({hooks:{SessionStart:[{matcher:'compact',hooks:[{type:'command',command:hook,timeout:10}]}]}});
    args=['-p','--verbose','--output-format','stream-json','--model','claude-sonnet-4-6','--autocompact','100000',
      '--settings',settings,'--allowedTools','Bash(echo okay)'];
    if(manual) args.push('--input-format','stream-json');
  } else {
    env.CODEX_HOME=join(root,'codex');
    mkdirSync(env.CODEX_HOME);
    const config=['model_provider="localtest"','model_providers.localtest.name="Local fixture"',
      'model_providers.localtest.base_url="'+url+'/v1"','model_providers.localtest.wire_api="responses"',
      'model="gpt-6-sol"','model_auto_compact_token_limit='+(manual?1000000:10000),
      'hooks.SessionStart=[{matcher="compact",hooks=[{type="command",command='+JSON.stringify(hook)+',timeout=10,additionalContextLimit=0}]}]'];
    args=manual ? ['app-server'] :
      ['exec','--json','--skip-git-repo-check','--dangerously-bypass-hook-trust','--sandbox','read-only'];
    for(const value of config) args.push('-c', value);
    if(!manual) args.push('-');
  }
  const child=spawn(cli,args,{cwd:root,env,detached:true,stdio:['pipe','pipe','pipe']});
  const exited=once(child,'exit');
  const stop=()=>{try {process.kill(-child.pid,'SIGKILL');} catch(error){if(error.code!=='ESRCH')throw error;}};
  t.signal.addEventListener('abort',stop,{once:true});
  let stderr='';
  child.stderr.on('data',chunk=>{stderr=(stderr+chunk).slice(-1500);});
  try {
    let replies=0;
    if(!manual && provider==='codex'){
      child.stdin.write('Synthetic compaction probe.\n');
      await new Promise(resolve=>setTimeout(resolve,350));
      assert.equal(requests.length,0);
      child.stdin.end('Second input fragment.');
    }else if(!manual) child.stdin.end('Synthetic compaction probe.');
    else if(provider==='claude') {
      const input=content=>child.stdin.write(JSON.stringify({type:'user',message:{role:'user',content}})+'\n');
      input('Synthetic compaction probe.');
      for await (const line of createInterface({input:child.stdout})) {
        const event=JSON.parse(line);
        if(event.type!=='result') continue;
        assert.equal(event.subtype,'success');
        if(++replies===1) input('/compact');
        else if(replies===2) input(manualPrompt);
        else child.stdin.end();
      }
      assert.equal(replies,3);
    } else {
      const rpc=(id,method,params)=>child.stdin.write(JSON.stringify({id,method,params})+'\n');
      let thread;
      rpc(1,'initialize',{clientInfo:{name:'acom-test',version:'1'},capabilities:{experimentalApi:true}});
      for await (const line of createInterface({input:child.stdout})) {
        const event=JSON.parse(line);
        assert.ok(!event.error,JSON.stringify(event.error));
        if(event.id===1) {
          child.stdin.write('{"method":"initialized"}\n');
          rpc(6,'hooks/list',{cwds:[root]});
        }
        if(event.id===6) {
          // Standalone app-server requires explicit trust. Approve only this fixture hook.
          const hooks=event.result.data.flatMap(entry=>entry.hooks);
          assert.equal(hooks.length,1);
          assert.equal(hooks[0].command,hook);
          writeFileSync(join(env.CODEX_HOME,'config.toml'),
            '[hooks.state.'+JSON.stringify(hooks[0].key)+']\ntrusted_hash='+JSON.stringify(hooks[0].currentHash)+'\n');
          rpc(2,'thread/start',{cwd:root,model:'gpt-6-sol',approvalPolicy:'never',sandbox:'read-only'});
        }
        if(event.id===2) {
          thread=event.result.thread.id;
          rpc(3,'turn/start',{threadId:thread,input:[{type:'text',text:'Synthetic compaction probe.'}]});
        }
        if(event.method==='turn/completed') {
          assert.equal(event.params.turn.status,'completed',JSON.stringify(event.params.turn.error));
          if(++replies===1) rpc(4,'thread/compact/start',{threadId:thread});
          else if(replies===2) rpc(5,'turn/start',{threadId:thread,input:[{type:'text',text:manualPrompt}]});
          else {child.stdin.end();break;}
        }
      }
      assert.equal(replies,3);
    }
    if (!manual) child.stdout.resume();
    const [code]=await exited;
    assert.equal(code,0,stderr);
    if(errors.length) throw errors[0];
    if(!manual && provider==='codex'){
      assert.ok(requests[0].includes('Synthetic compaction probe.\\nSecond input fragment.'),'exec stdin became one prompt');
      record.stdin_fragments_in_first_request=2;
    }
    assert.equal(hookRequests.length,1,'one compaction hook');
    const [continuation]=hookRequests;
    assert.ok(continuation>=2 && continuation<requests.length,'hook follows summary and precedes continuation');
    const occurrences=requests.map(input=>input.split(marker).length-1);
    record.guidance_occurrences=occurrences;
    assert.ok(occurrences.slice(0,continuation).every(count=>count===0),'no marker before compaction');
    assert.equal(occurrences[continuation],1,'guidance appears once on continuation');
    assert.ok(requests[continuation].includes(JSON.stringify(guidance).slice(1,-1)), 'complete escaped guidance reaches model');
    record.guidance_utf8_bytes=Buffer.byteLength(guidance);
    record.guidance_json_bytes=Buffer.byteLength(JSON.stringify(guidance));
  } finally {
    stop();
    await exited;
    server.closeAllConnections();
    await new Promise(resolve=>server.close(resolve));
    rmSync(root,{recursive:true,force:true});
  }
}

for(const provider of ['claude','codex']) {
  for(const manual of [false,true]) {
    test(provider+' '+(manual?'manual':'automatic mid-turn')+' compaction includes guidance in the first model request',
      {skip:!enabled,timeout:35000}, t=>providerRun(t,__filename,provider,'cli-loopback',manual?'compact-manual':'compact-auto-mid-turn',
        {model:provider==='codex'?'gpt-6-sol':'claude-sonnet-4-6',effort:null}, record=>exercise(t,provider,manual,record)));
  }
}
