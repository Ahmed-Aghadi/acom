const { randomUUID } = require('node:crypto');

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

module.exports = { claudeReply, codexReply };
