// Opt-in protocol check for an installed Claude CLI. All model responses come from localhost.
const {test} = require('node:test');
const assert = require('node:assert/strict');
const {spawn, execFileSync} = require('node:child_process');
const {createServer} = require('node:http');
const {mkdtempSync, rmSync} = require('node:fs');
const {createInterface} = require('node:readline');
const {tmpdir} = require('node:os');
const {join} = require('node:path');
const {randomUUID} = require('node:crypto');
const {once} = require('node:events');

test('Claude can accept another input after replying while a managed Bash task is running', {
  skip: process.env.ACOM_CLAUDE_PROTOCOL_TEST !== '1', timeout: 30000
}, t => require('./provider-evidence.cjs').providerRun(t,__filename,'claude','cli-loopback','background-input',
  {model:'claude-sonnet-4-6',effort:null}, async record => {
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
    sawSecond ||= messages.includes(second);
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
  const child = spawn(cli,['-p','--verbose','--input-format','stream-json','--output-format','stream-json',
    '--model','claude-sonnet-4-6','--allowedTools','Bash(sleep 6)'],{
    detached:true,cwd:root,stdio:['pipe','pipe','ignore'],
    env:{HOME:root,TMPDIR:root,PATH:'/usr/bin:/bin',SHELL:'/bin/bash',CLAUDE_CONFIG_DIR:join(root,'config'),
      ANTHROPIC_API_KEY:'synthetic',ANTHROPIC_BASE_URL:`http://127.0.0.1:${model.address().port}`,
      DISABLE_AUTOUPDATER:'1',CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC:'1',DISABLE_TELEMETRY:'1',
      HTTPS_PROXY:'http://127.0.0.1:1',HTTP_PROXY:'http://127.0.0.1:1',NO_PROXY:'127.0.0.1'}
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
