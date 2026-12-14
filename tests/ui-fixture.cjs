// Synthetic API and browser fixture shared by the workspace browser suites.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const http = require('node:http');
const path = require('node:path');
const { createHash } = require('node:crypto');
const markdownAsset = '/assets/markdown-it-15.0.3.min.js';
const projectId = id => `10000000-0000-4000-8000-${String(id).padStart(12,'0')}`;
const configId = id => Number(id)===1 ? 'default' : `20000000-0000-4000-8000-${String(id).padStart(12,'0')}`;

const catalog = {
  claude: [{ id: 'claude-sonnet-5-5', name: 'Sonnet 5.5', efforts: ['low', 'medium', 'high'] }, { id: 'claude-opus-5-5', name: 'Opus 5.5', efforts: ['low', 'medium', 'high', 'max'] }],
  codex: [{ id: 'gpt-6.1-sol', name: 'GPT-6.1 Sol', efforts: ['low', 'medium', 'high', 'ultra'] }, { id: 'gpt-5.6-terra', name: 'GPT-5.6 Terra', efforts: ['low', 'medium', 'high', 'ultra'] }, { id: 'gpt-6-luna', name: 'GPT-6 Luna', efforts: ['low', 'medium', 'high', 'max'] }],
};
function settings() {
  return {
    harnesses: Object.fromEntries(Object.entries(catalog).map(([name, models]) => [name, {
      enabled: true, models: models.map(x => x.id), model: models[0].id,
      efforts: ['low', 'medium', 'high'], effort: 'medium',
      flags: [name === 'claude' ? '--dangerously-skip-permissions' : '--dangerously-bypass-approvals-and-sandbox'],
    }])),
    limits: { active: { soft: 6, hard: 8 }, active_per_harness: {}, usage: {}, context: { soft: null, hard: 200000 } },
    auto_resume: true, done_closes: true,
    max_lock_ttl_secs: 900,
    allow_agent_model_change: false, allow_agent_effort_change: false, crash_retries: {},
    preference_limits: {guidance_bytes:2000,compact_bytes:1000},
    prompts: { launch:'Launch guidance', wake:'Wake guidance', resume:'Resume guidance' },
  };
}
// Test-server query fixture only; the page obtains the AST and editable clauses from the server.
function agentQueryFixture(source) {
  const fields=['group','provider','model','effort','state','pause_reason','id','name','launched_by','task','status','failure_kind']; let i=0;
  const quote=value=>'"'+value.replaceAll('\\','\\\\').replaceAll('"','\\"')+'"',fail=message=>{throw new Error(message);};
  const isSpace=char=>/[\t-\r \u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]/.test(char);
  const space=()=>{while(i<source.length&&isSpace(source[i]))i++;};
  const operator=word=>source.startsWith(word,i)&&(i+word.length===source.length||isSpace(source[i+word.length])||/[()]/.test(source[i+word.length]));
  const value=(field=false)=>{
    if(source[i]==='"') {
      i++;let text='';
      while(i<source.length) {
        const char=source[i++];if(char==='"')return text;
        if(char==='\\') {const next=source[i++];if(!['\\','"'].includes(next))fail('Invalid escape');text+=next;} else text+=char;
      }
      fail('Unclosed quote');
    }
    const start=i;while(i<source.length&&!isSpace(source[i])&&!/[:()"\\]/.test(source[i])&&(!field||source[i]!==','))i++;
    if(start===i)fail('Missing or malformed value');return source.slice(start,i);
  };
  const combine=(op,children)=>children.length===1?children[0]:{op,children:children.flatMap(child=>child.op===op?child.children:[child])};
  const primary=()=>{
    space();
    if(source[i]==='(') {i++;const expression=or();space();if(source[i++]!==')')fail('Missing closing parenthesis');return expression;}
    if(i===source.length||source[i]===')'||operator('AND')||operator('OR'))fail('Expected condition');
    const quoted=source[i]==='"',first=value();let field=null,values=[first];
    if(!quoted&&source[i]===':') {
      field=first;i++;if(!fields.includes(field))fail(`Unknown search field: ${field}`);
      values=[value(true)];while(source[i]===','){i++;values.push(value(true));}
      if(field!=='group'&&values.includes(''))fail(`Empty ${field} value`);
      const valid={provider:['claude','codex'],state:['working','idle','paused','crashed','done','closed','replaced'],pause_reason:['manual','limit','restart'],failure_kind:['unknown','transport','authentication','model_unavailable','provider_rejected','model_switched','startup','process_exit']}[field];
      if(valid&&values.some(value=>!valid.includes(value)))fail(`Unknown ${field} value`);
      if(['id','launched_by'].includes(field))values=values.map(value=>{
        if(field==='launched_by'&&value==='user')return '0';
        if(!/^\d+$/.test(value)||!Number.isSafeInteger(Number(value))||Number(value)<(field==='id'?1:0))fail(`Invalid ${field} value`);
        return String(Number(value));
      });
      values=[...new Set(values)].sort();
    } else if(first==='')fail('Empty text term');
    if(i<source.length&&!isSpace(source[i])&&!/[()]/.test(source[i]))fail('Expected space between clauses');
    return {op:'clause',clause:{field,values,text:field?`${field}:${values.map(quote).join(',')}`:quote(first)}};
  };
  const not=()=>{space();if(operator('NOT')){i+=3;return {op:'not',child:not()};}return primary();};
  const and=()=>{
    const children=[not()];
    while(true) {space();if(i===source.length||source[i]===')'||operator('OR'))break;if(operator('AND'))i+=3;children.push(not());}
    return combine('and',children);
  };
  const or=()=>{const children=[and()];while(true){space();if(!operator('OR'))break;i+=2;children.push(and());}return combine('or',children);};
  const render=(node,parent=0)=>{
    const precedence={or:1,and:2,not:3,clause:4}[node.op];
    const text=node.op==='clause'?node.clause.text:node.op==='not'?`NOT ${render(node.child,precedence)}`:node.children.map(child=>render(child,precedence)).join(node.op==='and'?' AND ':' OR ');
    return precedence<parent?`(${text})`:text;
  };
  try {
    space();if(i===source.length)return {text:'',clauses:[],expression:null};
    const expression=or();space();if(i!==source.length)fail('Unexpected closing parenthesis');
    const children=expression.op==='and'?expression.children:[expression];
    let clauses=children.every(child=>child.op==='clause')?children.map(child=>child.clause):null;
    if(clauses&&new Set(clauses.filter(clause=>clause.field).map(clause=>clause.field)).size!==clauses.filter(clause=>clause.field).length)clauses=null;
    if(clauses)clauses.sort((a,b)=>(a.field==null?fields.length:fields.indexOf(a.field))-(b.field==null?fields.length:fields.indexOf(b.field)));
    return {text:clauses?clauses.map(clause=>clause.text).join(' '):render(expression),clauses,expression};
  } catch(error) {return {status:400,error:error.message};}
}

function agentQueryMatches(expression,agent) {
  if(!expression)return true;
  if(expression.op==='and')return expression.children.every(child=>agentQueryMatches(child,agent));
  if(expression.op==='or')return expression.children.some(child=>agentQueryMatches(child,agent));
  if(expression.op==='not')return !agentQueryMatches(expression.child,agent);
  const clause=expression.clause;
  if(clause.field==null){
    const text=clause.values[0].toLowerCase();
    return (/^#\d+$/.test(text) && BigInt(text.slice(1))===BigInt(agent.id)) ||
      [agent.name,agent.id,agent.harness,agent.model,agent.group,agent.status,agent.task].some(value=>String(value??'').toLowerCase().includes(text));
  }
  if(clause.field==='pause_reason')return agent.state==='paused'&&clause.values.includes(['user','all'].includes(agent.pause_reason)?'manual':agent.pause_reason);
  if(clause.field==='failure_kind')return agent.state==='crashed'&&clause.values.includes(agent.failure_kind||'unknown');
  if(['task','status'].includes(clause.field))return clause.values.some(value=>String(agent[clause.field]??'').toLowerCase().includes(value.toLowerCase()));
  if(clause.field==='launched_by')return clause.values.some(value=>Number(value==='user'?0:value)===agent.launched_by);
  return clause.values.includes(String(clause.field==='provider'?agent.harness:clause.field==='group'?agent.group||'':agent[clause.field]));
}

function createFixture({playwright,browserName}) {
return async function fixture(run) {
  const data = { settings: settings(), globalSettings:{usage_poll_secs:120,metrics_sample_secs:5}, agents: [], threads: [], subscriptions: [], reads: {}, agentLogs: {}, detailRequests: [], getRequests: [], projects: [{ id:projectId(1), name: 'example', path: '/projects/example', config:configId(2) }, { id:projectId(2), name: 'other', path: '/projects/other', config:configId(2) }], requests: [], hardLimit: false };
  data.configs = [{ id:configId(1), name: 'Default', settings: settings() }, { id:configId(2), name: 'Mine', settings: data.settings }];
  let nextProject=3,nextConfig=3;
  data.folders = { '/home/example': { path:'/home/example', parent:'/home', home:'/home/example', entries:[{name:'work',path:'/home/example/work',directory:true},{name:'note.txt',path:'/home/example/note.txt',directory:false}] }, '/home/example/work':{path:'/home/example/work',parent:'/home/example',home:'/home/example',entries:[]} };
  const configs = () => data.configs.map(c => ({ ...c, projects: data.projects.filter(p => p.config === c.id).map(p => p.id) }));
  const effective = p => p?.config == null && p ? p.custom : data.configs.find(c => c.id === (p?.config ?? configId(1))).settings;
  const readOf=t=>data.projectReads?.[`${t.project}:${t.id}`]??(data.threads.filter(thread=>thread.id===t.id).length===1?data.reads[t.id]||0:0);
  const unread = t => t.members.includes(0) ? t.messages.filter(m => m.sender !== 0 && !m.outside_membership && m.id > readOf(t)).length : 0;
  const hash = value => createHash('sha256').update(JSON.stringify(value)).digest('hex').slice(0,16);
  const agentCategory = (agent, category) => category==='active' ? ['working','idle'].includes(agent.state) : category==='attention' ? ['paused','crashed'].includes(agent.state)||!!(agent.stopping||agent.wake_queued_at||agent.replacement_start||agent.replacement_start_pending) : category==='finished' ? ['done','closed','replaced'].includes(agent.state) : category==='all' ? true : agent.state===category;
  const agentCounts = agents => Object.fromEntries(['all','active','attention','finished','working','idle','paused','crashed','done','closed','replaced'].map(category=>[category,agents.filter(agent=>agentCategory(agent,category)).length]));
  const globalEligible = () => ({pause_eligible:data.agents.filter(agent=>['working','idle','done'].includes(agent.state)).length,resume_eligible:data.agents.filter(agent=>agent.state==='paused').length});
  const bulkResponse=(eligible,successful,warnings=[],failures=[])=>{
    const projects=[...new Set(eligible.map(agent=>agent.project))];
    const results=projects.map((project,index)=>({project,ids:successful.filter(agent=>agent.project===project).map(agent=>agent.id),warnings:index===0?warnings:[],errors:failures.filter(item=>item.agent.project===project).map(item=>item.error)}));
    return {results,errors:[],counts:{ids:successful.length,warnings:warnings.length,errors:failures.length}};
  };
  const projectRows = () => data.projects.map(p => ({...p, agents:data.agents.filter(a => a.project === p.id).length, active:data.agents.filter(a => a.project === p.id && ['working','idle'].includes(a.state)).length, unread:data.threads.filter(t => t.project === p.id).reduce((n,t) => n + unread(t),0)}));
  const collection = (key, project) => {
    if (key === 'projects') return projectRows();
    if (key === 'configs') return configs();
    if (key === 'threads') return data.threads.filter(t => t.project === project).map(t => ({...t,owner:t.owner ?? t.created_by ?? 0,user_member:t.members.includes(0),last_at:t.messages.length?Math.max(...t.messages.map(message=>message.at)):null,last_message_id:Math.max(0,...t.messages.map(message=>message.id)),messages:t.messages.length,unread:unread(t)}));
    if (key === 'agents') return data.agents.filter(a => a.project === project).map(({task,problem,...a})=>({...a,stopping:!!a.stopping,is_waiting:!!a.waiting,replacement:a.replacement ?? (a.state==='replaced' ? a.retry?.replacement : null),replacement_pending:!!a.replacement_request,replacement_start_pending:!!a.replacement_start,task_preview:task?.slice(0,400),problem_preview:problem,has_problem:!!problem,model_unavailable:/model.*(not supported|not available|not found)|not supported.*account/i.test(problem || '')}));
    if (key === 'locks') return (data.locks || []).filter(lock=>lock.project == null || lock.project === project).map((lock,i)=>({id:i+1,...lock,holder_stopping:!!(lock.holder && (lock.holder_stopping || data.agents.find(agent=>agent.id===lock.holder)?.stopping))}));
    return (data[key] || []).filter(row => row.project == null || row.project === project).map((row,i) => ({id:i+1,...row}));
  };
  const revision = (key, project) => hash([key,['projects','configs'].includes(key)?null:project,collection(key,project),key==='agents'?data.agents.filter(agent=>agent.project===project):null]);
  function paged(rows, params, rev, snapshot = true) {
    const limit = Math.min(Number(params.get('limit') || 50),data.pageLimit || 200), budget = Number(params.get('max_bytes') || 16000);
    if (snapshot && params.has('revision') && params.get('revision') !== rev) return {error:'collection changed; restart paging',status:409};
    if (params.get('since') === rev) return {unchanged:true,revision:rev};
    const through = params.has('through') ? Number(params.get('through')) : Math.max(0,...rows.map(row => row.id));
    const visible = rows.filter(row => row.id <= through), ascending = params.has('after');
    const candidates = visible.filter(row => (!params.has('before') || row.id < Number(params.get('before'))) && (!ascending || row.id > Number(params.get('after')))).sort((a,b) => ascending ? a.id-b.id : b.id-a.id);
    const envelope = items => ({items,has_more:items.length<candidates.length,next_before:ascending ? null : items.at(-1)?.id ?? null,next_after:ascending ? items.at(-1)?.id ?? null : null,through,revision:rev,total:visible.length});
    const items=[];
    for (const row of candidates.slice(0,limit)) {
      items.push(row);
      if (Buffer.byteLength(JSON.stringify(envelope(items))) > budget) {
        items.pop();
        if (!items.length) items.push({id:row.id,truncated:true,...Object.fromEntries(['project','thread','sender','at','kind','state','stopping','is_waiting','has_diagnostics','holder_stopping','disabled','user_member','unread','messages','private','joinable','owner','created_by','replacement','replacement_pending','replacement_start_pending','agent','mode','deadline','total_tokens','token_usage_state','token_usage_fields'].filter(k => row[k] != null).map(k => [k,row[k]]))});
        break;
      }
    }
    return envelope(items);
  }
  function bounded(value, params) {
    const text=JSON.stringify(value), bytes=Buffer.byteLength(text), budget=Number(params.get('max_bytes') || 16000), version=hash(value);
    if (!params.has('offset')) return bytes <= budget ? value : {id:value.id,truncated:true,total_bytes:bytes,next_offset:0,version,format:'json'};
    const offset=Number(params.get('offset'));
    if (params.has('version') && params.get('version') !== version) return {error:'record changed; restart reading',status:409};
    const remaining=Buffer.from(text).subarray(offset).toString('utf8'), chars=Array.from(remaining);
    const envelope = count => {const chunk=chars.slice(0,count).join(''),end=offset+Buffer.byteLength(chunk);return {chunk,offset,next_offset:end,total_bytes:bytes,has_more:end<bytes,version,format:'json'};};
    let low=0,high=chars.length+1;
    while(low+1<high) {const mid=Math.floor((low+high)/2);if(Buffer.byteLength(JSON.stringify(envelope(mid)))<=budget)low=mid;else high=mid;}
    return envelope(low);
  }
  function sortedThreads(rows,params,revision) {
    const sort=params.get('sort')||'latest_message';revision=hash([revision,sort]);
    if(params.has('revision')&&params.get('revision')!==revision)return {status:409,error:'collection changed; restart paging without a cursor'};
    if(params.get('since')===revision)return {unchanged:true,revision};
    rows.sort((a,b)=>sort==='oldest'?(a.created_at??a.id)-(b.created_at??b.id)||a.id-b.id:sort==='newest'?(b.created_at??b.id)-(a.created_at??a.id)||b.id-a.id:sort==='title'?Buffer.compare(Buffer.from(String(a.title).toLowerCase()),Buffer.from(String(b.title).toLowerCase()))||a.id-b.id:(b.last_at!=null)-(a.last_at!=null)||(b.last_at??0)-(a.last_at??0)||b.last_message_id-a.last_message_id||b.id-a.id);
    let offset=0;
    if(params.has('cursor')) {
      const cursor=JSON.parse(Buffer.from(params.get('cursor'),'base64url').toString());
      if(cursor.revision!==revision||cursor.sort!==sort)return {status:409,error:'collection changed; restart paging without a cursor'};
      offset=rows.findIndex(row=>row.id===cursor.last)+1;
    }
    const limit=Math.min(Number(params.get('limit')||50),data.pageLimit||200),budget=Number(params.get('max_bytes')||16000);
    const candidates=rows.slice(offset),envelope=items=>({items,revision,total:rows.length,has_more:items.length<candidates.length,next_cursor:items.length?Buffer.from(JSON.stringify({sort,revision,last:items.at(-1).id})).toString('base64url'):null});
    const items=[];
    for(const row of candidates.slice(0,limit)) {
      items.push(row);
      if(Buffer.byteLength(JSON.stringify(envelope(items)))>budget) {
        items.pop();
        if(!items.length)items.push({id:row.id,truncated:true,project:row.project,user_member:row.user_member,unread:row.unread,messages:row.messages,last_at:row.last_at,owner:row.owner,private:row.private,joinable:row.joinable});
        break;
      }
    }
    return envelope(items);
  }
  function registryPage(rows,params,revision) {
    if(params.has('revision')&&params.get('revision')!==revision)return {status:409,error:'collection changed; restart paging without a cursor'};
    if(params.get('since')===revision)return {unchanged:true,revision};
    rows=[...rows].reverse();let offset=0;
    if(params.has('cursor')) {const cursor=JSON.parse(Buffer.from(params.get('cursor'),'base64url').toString());if(cursor.revision!==revision)return {status:409,error:'collection changed; restart paging without a cursor'};offset=rows.findIndex(row=>row.id===cursor.last)+1;}
    const candidates=rows.slice(offset),limit=Math.min(Number(params.get('limit')||50),data.pageLimit||200),budget=Number(params.get('max_bytes')||16000),items=[];
    const envelope=items=>({items,revision,total:rows.length,has_more:items.length<candidates.length,next_cursor:items.length?Buffer.from(JSON.stringify({revision,last:items.at(-1).id})).toString('base64url'):null});
    for(const row of candidates.slice(0,limit)) {items.push(row);if(Buffer.byteLength(JSON.stringify(envelope(items)))>budget){items.pop();if(!items.length)items.push({id:row.id,truncated:true});break;}}
    return envelope(items);
  }
  const releaseLocks = (id,project) => {
    const agent=data.agents.find(a=>a.id===id&&(!project||a.project===project)); if(agent)agent.locks=[];
    for(const lock of data.locks || [])if(lock.holder===id&&(!project||lock.project==null||lock.project===project))Object.assign(lock,{holder:null,holder_name:null,acquired_at:null,expires_at:null});
  };
  let closing = false;
  const server = http.createServer(async (req, res) => {
    let raw = '';
    try {
      for await (const chunk of req) raw += chunk;
    } catch (error) {
      // Closing WebKit can cancel an in-flight background request. Never
      // execute a partial body or hide a disconnect during the test itself.
      if (closing && req.aborted && error.code === 'ECONNRESET') return;
      throw error;
    }
    const body = raw ? JSON.parse(raw) : null;
    const wireUrl=req.url,url = new URL(req.url,'http://localhost'), wireQuery=url.search;
    let pathname=url.pathname;
    const scope=/^\/p\/([^/]+)(\/.*)$/.exec(pathname),scopeProject=scope&&decodeURIComponent(scope[1]);
    if(scope) {pathname=scope[2];url.pathname=pathname;url.searchParams.set('project',scopeProject);req.url=pathname+(req.method==='GET'?url.search:wireQuery);}
    const params=url.searchParams;
    (data.wireRequests ||= []).push({url:wireUrl,method:req.method,body});
    if(req.method==='GET') data.getRequests.push(req.url);
    if (req.method !== 'GET'&&!/^\/threads\/\d+\/draft$/.test(pathname)) data.requests.push({ url: req.url, method: req.method, body });
    res.setHeader('Content-Type', 'application/json');
    const send = value => {if(value?.status && value?.error)res.statusCode=value.status;res.end(JSON.stringify(value));};
    if(scope&&!data.projects.some(project=>project.id===scopeProject))return send({status:404,error:'Unknown project'});
    if(!scope&&/^\/(agents|threads|messages|locks|activity|history|subscriptions|agent-config)(\/|$)/.test(pathname))return send({status:400,error:'Project context required'});
    const agentFor=id=>data.agents.find(agent=>agent.id===id&&agent.project===scopeProject);
    const threadFor=id=>data.threads.find(thread=>thread.id===id&&thread.project===scopeProject);
    if(/^\/threads\/\d+\/draft$/.test(pathname)) {
      const id=Number(pathname.split('/')[2]),key=`${scopeProject}:${id}`;
      if(!threadFor(id))return send({status:404,error:'No such thread'});
      const saved=(data.serverDrafts||={})[key]||{thread:id,text:'',version:'empty',updated_at:null};
      (data.draftRequests||=[]).push({url:wireUrl,method:req.method,body});
      if(data.draftError)return send({status:503,error:data.draftError});
      if(req.method==='GET')return send(bounded(saved,params));
      if(req.method==='PUT') {
        if(body.version!==saved.version)return send({status:409,error:'Saved draft changed; reload before saving'});
        if(typeof body.text!=='string'||Buffer.byteLength(body.text)>1048576)return send({status:400,error:'Draft text exceeds limit'});
        const version=`draft-${data.draftSequence=(data.draftSequence||0)+1}`;
        data.serverDrafts[key]={thread:id,text:body.text,version,updated_at:Math.floor(Date.now()/1000)};
        return send({saved:true,thread:id,version});
      }
    }
    if(/^\/agents\/\d+\/permissions$/.test(pathname)) {
      const id=Number(pathname.split('/')[2]),key=`${scopeProject}:${id}`;
      if(!agentFor(id))return send({status:404,error:'No such agent'});
      const grants=(data.permissionGrants||={})[key]||[],version=hash([key,grants]);
      if(req.method==='GET') {
        if(data.permissionsReadError)return send({status:503,error:data.permissionsReadError});
        return send(bounded({agent:id,grants,version},params));
      }
      if(req.method==='PUT') {
        if(data.permissionsWriteError)return send({status:503,error:data.permissionsWriteError});
        if(body.version!==version||agentFor(id).state==='replaced')return send({status:409,error:'Permissions changed; reload before saving'});
        data.permissionGrants[key]=body.grants;
        return send({agent:id,grants:body.grants,version:hash([key,body.grants])});
      }
    }
    if (new URL(req.url, 'http://localhost').pathname === '/') {
      res.setHeader('Content-Type', 'text/html');
      return res.end(fs.readFileSync(path.join(__dirname, '../src/ui.html')));
    }
    if (req.method === 'GET' && ['/assets/workspace.js','/assets/workspace.css'].includes(pathname)) {
      res.setHeader('Content-Type',pathname.endsWith('.css')?'text/css; charset=utf-8':'text/javascript; charset=utf-8');
      res.setHeader('X-Content-Type-Options','nosniff');
      return res.end(require('./fixture-ui.cjs').asset(path.basename(pathname)));
    }
    if (req.method === 'GET' && pathname === markdownAsset) {
      const asset = path.join(__dirname, '../src/vendor/markdown-it-15.0.3.min.js');
      if (!fs.existsSync(asset)) return send({status:404,error:'Markdown asset is unavailable'});
      res.setHeader('Content-Type', 'text/javascript; charset=utf-8');
      res.setHeader('X-Content-Type-Options', 'nosniff');
      return res.end(fs.readFileSync(asset));
    }
    if(req.method==='GET'&&['/assets/charts.js','/assets/issues.js','/assets/backup-history.js','/assets/project-data.js','/assets/ui-navigation.js','/assets/permission-options.js','/assets/permission-review.js','/assets/dashboard.js'].includes(pathname)) {
      res.setHeader('Content-Type','text/javascript; charset=utf-8');res.setHeader('X-Content-Type-Options','nosniff');
      return res.end(fs.readFileSync(path.join(__dirname,'../src',path.basename(pathname))));
    }
    if(req.method==='GET'&&pathname==='/issues/summary')return send({open:0,acknowledged:0,resolved:0,all:0});
    if(req.method==='GET'&&pathname==='/issues')return send({items:[],has_more:false,counts:{open:0,acknowledged:0,resolved:0,all:0}});
    if(req.method==='GET'&&(pathname==='/metrics'||pathname==='/metrics/projects'||pathname==='/metrics/series')) {
      if(pathname==='/metrics/series')return send({items:[{id:1,series:{entity:'account:claude:five_hour',metric:'usage_pct',kind:'gauge'},first_at:1,last_at:2}],next:null,status:{available:true}});
      const project=scopeProject||params.get('projects')?.split(',')[0],entity=params.get('entity')||(project?'agent:1':'account:claude:five_hour'),metric=params.get('metric')||'total_tokens',at=Math.floor(Date.now()/1000),counter=metric!=='usage_pct';
      if(!scopeProject&&pathname==='/metrics'&&entity.startsWith('agent:'))return send({status:400,error:'Agent metrics require a project context'});
      const point={observed_at:at,value_observed_at:at,value:{kind:counter?'counter':'gauge',value:counter?'9007199254740993':42},quality:'final'};
      return send({items:[{...(project?{project}:{}),id:1,series:{entity,metric,kind:counter?'counter':'gauge'},origin:{id:'30000000-0000-4000-8000-000000000001',source_instance:'40000000-0000-4000-8000-000000000001',imported_at:null},envelope:{first:point,last:point,minimum:point,maximum:point,observations:1,qualities:['final'],has_gap:false,has_correction:false,checkpoint:false,resolution_secs:60,sampled_at:at},crosses_range:false}],summaries:[],next:null,status:{available:true},range:{from:Number(params.get('from')),to:Number(params.get('to'))}});
    }
    if (pathname === '/dashboard/usage') {
      const value={usage:data.usage||[],checks:data.checks||[]}, revision=hash(value);
      return send(bounded(params.get('since')===revision?{unchanged:true,revision}:{...value,revision},params));
    }
    if (pathname === '/dashboard/global-locks') {
      const locks=data['global-locks']||[];
      return send(paged(locks,params,hash(locks)));
    }
    if (pathname === '/dashboard') {
      const rows=projectRows().map(p=>({...p, ...Object.fromEntries(['working','idle','paused','crashed'].map(state=>[state,data.agents.filter(a=>a.project===p.id&&a.state===state).length])),starts_held:!!data.holdExceptions&&!data.holdExceptions.includes(p.id)}));
      return send({items:rows,total:rows.length,total_projects:rows.length,total_agents:data.agents.length,...Object.fromEntries(['working','idle','paused','crashed','unread'].map(key=>['total_'+key,rows.reduce((n,p)=>n+p[key],0)])),revision:hash([rows,data.holdExceptions]),has_more:false,next_cursor:null,
        ...globalEligible(),restart_paused:data.agents.filter(a=>a.state==='paused'&&a.pause_reason==='restart').length,startup_hold:{active:!!data.holdExceptions,project_held:false}});
    }
    if (req.url.startsWith('/overview')) {
      const id = params.get('project');
      const project = data.projects.find(p => p.id === id) || data.projects[0] || null;
      if (data.delays?.[id]) await new Promise(resolve => setTimeout(resolve, data.delays[id]));
      const revisions = Object.fromEntries(['projects','configs','agents','threads','locks','activity'].map(key => [key,revision(key,project?.id)]));
      revisions.settings=hash([data.projects,configs()]);
      revisions.global_settings=hash(data.globalSettings);
      const restartPaused=data.agents.filter(a=>a.state==='paused' && a.pause_reason==='restart').length;
      const projectAgents=data.agents.filter(a=>a.project===project?.id);
      const projectActions={pause_eligible:projectAgents.filter(a=>['working','idle','done'].includes(a.state)).length,resume_eligible:projectAgents.filter(a=>a.state==='paused').length,restart_paused:projectAgents.filter(a=>a.state==='paused'&&a.pause_reason==='restart').length};
      const startup_hold={active:!!data.holdExceptions,project_held:!!project && !!data.holdExceptions && !data.holdExceptions.includes(project.id)};
      const rev=hash([revisions,data.usage,data.checks,restartPaused,globalEligible(),projectActions,data.unknownGlobalCounts,data.unknownProjectCounts,startup_hold]);
      if(params.get('since')===rev) return send({unchanged:true,revision:rev});
      const locks=collection('locks',project?.id);
      const resources={locks:{held:locks.filter(l=>l.holder!=null).length,total:locks.length}};
      return send(bounded({resource_counts:project?resources:null,revision:rev,revisions,startup_hold,unread_total:projectRows().reduce((n,p)=>n+p.unread,0),...(data.unknownGlobalCounts?{}:{restart_paused:restartPaused,...globalEligible()}),...(data.unknownProjectCounts?{}:{project_actions:projectActions}),agent_counts:agentCounts(projectAgents), limits:{usage:data.usage || [],checks:data.checks || [],limits:effective(project).limits},project:projectRows().find(p=>p.id===project?.id) || null,url:`http://127.0.0.1:${server.address().port}`},params));
    }
    if(req.method==='GET' && pathname==='/catalog') return send(bounded(catalog,params));
    if(pathname==='/global-settings') {
      if(data.globalSettingsError)return send({status:503,error:data.globalSettingsError});
      if(req.method==='PUT'){
        if(body.if_settings&&Object.keys(data.globalSettings).some(key=>data.globalSettings[key]!==body.if_settings[key]))return send({status:409,error:'Server settings changed elsewhere.'});
        data.globalSettings=body.settings;
      }
      return send(data.globalSettings);
    }
    if(req.method==='GET' && pathname==='/storage') {
      const project=params.has('project')?params.get('project'):null;
      const report=structuredClone(data.storageReports?.[project] || {home:'/home/example/.acom',project,started_at:1720000000,completed_at:1720000001,complete:true,limited:false,entries:8,skipped:0,bytes:{project:project===null?null:0,project_core:project===null?null:0,project_logs:project===null?null:0,project_metrics:project===null?null:0,project_native:project===null?null:0,all_project_logs:4096,database:8192,metrics:0,native:0,trash:0,other:4096,total:16384}});
      if(data.storageDelay)await new Promise(resolve=>setTimeout(resolve,data.storageDelay));
      if(data.storageError)return send({status:503,error:data.storageError});
      return send(report);
    }
    if(req.method==='GET' && pathname==='/agent-query') {
      const result=agentQueryFixture(params.get('search')||'');
      return send(result.error?result:bounded(result,params));
    }
    if(req.method==='GET' && pathname==='/limits') return send({safeguards:data.safeguardStatus??[]});
    if(req.method==='GET' && pathname==='/settings') {
      const id=params.get('project'),project=data.projects.find(p=>p.id===id);
      if(data.delays?.[id])await new Promise(resolve=>setTimeout(resolve,data.delays[id]));
      return send(bounded(effective(project),params));
    }
    if(req.method==='GET' && /^\/(projects|configs|agents|threads|locks|global-locks|activity)$/.test(pathname)) {
      const key=pathname.slice(1),project=params.get('project') || data.projects[0]?.id;
      if(key==='agents') {
        const category=params.get('category')||'all', search=params.get('search')||'',state=params.get('state'),reason=params.get('pause_reason'),parsed=agentQueryFixture(search);
        if(parsed.error)return send(parsed);
        const matched=data.agents.filter(agent=>agent.project===project&&(!state||agent.state===state)&&(!reason||(agent.state==='paused'&&(reason==='manual'?['user','all'].includes(agent.pause_reason):agent.pause_reason===reason)))&&agentQueryMatches(parsed.expression,agent));
        const ids=new Set(matched.filter(agent=>agentCategory(agent,category)).map(agent=>agent.id));
        const result=paged(collection(key,project).filter(agent=>ids.has(agent.id)),params,hash([revision(key,project),category,search,state,reason]));
        return send(result.error||result.unchanged ? result : {...result,counts:agentCounts(matched),project_total:data.agents.filter(agent=>agent.project===project).length});
      }
      if(key==='threads') {
        const search=(params.get('search')||'').toLowerCase(),id=params.has('id')?Number(params.get('id')):null;
        const members=(params.get('members')||params.get('agent')||'').split(',').filter(Boolean).map(Number),memberMatch=params.get('member_match')||'all',category=params.get('category')||'all';
        const rows=collection(key,project).filter(thread=>(!search||String(thread.title||'').toLowerCase().includes(search))&&(id===null||thread.id===id)&&(!members.length||(memberMatch==='any'?members.some(member=>thread.members.includes(member)):members.every(member=>thread.members.includes(member))))&&(category==='all'||category==='mine'&&thread.user_member||category==='unread'&&thread.unread>0||category==='agents'&&!thread.user_member));
        return send(sortedThreads(rows,params,hash([revision(key,project),search,id,members,memberMatch,category])));
      }
      if(['projects','configs'].includes(key))return send(registryPage(collection(key,project),params,revision(key,project)));
      return send(paged(collection(key,project),params,revision(key,project),key!=='activity'));
    }
    if(req.method==='GET' && pathname==='/history') {
      const selected=(data.history || []).filter(event=>(!params.has('agent')||event.agent===Number(params.get('agent')))&&(!params.has('kind')||event.kind===params.get('kind'))&&(!params.has('before')||event.id<Number(params.get('before')))&&(!params.has('after')||event.id>Number(params.get('after')))).sort((a,b)=>params.has('after')?a.id-b.id:b.id-a.id);
      if(data.historyFailure)return send({status:503,error:'History offline'});
      const events=selected.slice(0,Number(params.get('limit')||30));
      return send({events,has_more:events.length<selected.length,next_before:params.has('after')?null:events.at(-1)?.id??null,next_after:params.has('after')?events.at(-1)?.id??null:null});
    }
    if(req.method==='GET' && pathname==='/subscriptions') {
      if(data.subscriptionFailure)return send({status:503,error:data.subscriptionFailure});
      const rows=data.subscriptions.filter(item=>item.agent===Number(params.get('agent'))&&(!item.project||item.project===scopeProject));
      return send(paged(rows,params,hash(rows)));
    }
    if(req.method==='GET' && /^\/subscriptions\/\d+$/.test(pathname))return send(bounded(data.subscriptions.find(item=>item.id===Number(pathname.split('/')[2])&&(!item.project||item.project===scopeProject)),params));
    if(req.method==='POST' && /^\/subscriptions\/\d+\/cancel$/.test(pathname)) {
      if(data.cancelSubscriptionDelay)await new Promise(resolve=>setTimeout(resolve,data.cancelSubscriptionDelay));
      if(data.cancelSubscriptionError)return send({status:503,error:data.cancelSubscriptionError});
      const item=data.subscriptions.find(item=>item.id===Number(pathname.split('/')[2])&&(!item.project||item.project===scopeProject));
      Object.assign(item,{state:'canceled',completed_at:Math.floor(Date.now()/1000),completion:{kind:'notice',summary:'Canceled by user'}});
      return send({id:item.id,state:item.state});
    }
    if(req.method==='GET' && /^\/(projects|configs|locks|global-locks|activity)\/[^/]+$/.test(pathname)) {
      const [key,id]=pathname.slice(1).split('/'),project=params.get('project') || data.projects[0]?.id;
      return send(bounded(collection(key,project).find(row=>row.id===(['projects','configs'].includes(key)?id:Number(id))),params));
    }
    if(req.method==='GET' && (scopeProject?/^\/receipts\/\d+$/:/^\/global-receipts\/\d+$/).test(pathname))return send(bounded(data.receipts[Number(pathname.split('/')[2])],params));
    if(req.url.startsWith('/folders')) {
      if(req.method==='GET') {
        const p=new URL(req.url,'http://localhost').searchParams.get('path') || '/home/example';
        if(!data.folders[p]) {res.statusCode=400;return send({error:'Cannot open folder'});}
        const folder=data.folders[p], rev=hash(folder);
        if(params.has('revision') && params.get('revision')!==rev)return send({status:409,error:'folder listing changed'});
        const key=e=>`${e.directory?'d':'f'}:${e.name}`,all=[...folder.entries].sort((a,b)=>key(a).localeCompare(key(b))),candidates=all.filter(e=>!params.has('after') || key(e)>params.get('after'));
        const entries=candidates.slice(0,Math.min(Number(params.get('limit') || 50),data.pageLimit || 200));
        return send({...folder,entries,has_more:entries.length<candidates.length,next_after:entries.length?key(entries.at(-1)):null,revision:rev,total:all.length});
      }
      if(!body.name || body.name.includes('/') || body.name==='..') {res.statusCode=400;return send({error:'Give a folder name, not a path'});}
      const p=body.parent+'/'+body.name;
      data.folders[p]={path:p,parent:body.parent,home:'/home/example',entries:[]};
      data.folders[body.parent].entries.push({name:body.name,path:p,directory:true});
      return send({path:p});
    }
    if(req.url==='/usage/check') return send({});
    if(req.method==='POST'&&/^\/projects\/[^/]+\/export$/.test(pathname))return send({exported:true,archive:body.destination,files:1,warnings:[],notes:[]});
    if (req.url === '/projects') {
      while(data.projects.some(project=>project.id===projectId(nextProject)))nextProject++;
      const p = { id:projectId(nextProject++), path: body.path, name: body.path.split('/').at(-1), config:configId(1) };
      data.projects.push(p);
      return send({ id: p.id });
    }
    if (/^\/projects\/[^/]+\/remove$/.test(req.url)) {
      data.projects = data.projects.filter(p => p.id !== req.url.split('/')[2]);
      return send({});
    }
    if (req.url === '/configs') {
      if (req.method === 'GET') return send(configs());
      if (data.configs.some(c => c.name === body.name)) { res.statusCode = 409; return send({ error: 'Config name already exists' }); }
      while(data.configs.some(config=>config.id===configId(nextConfig)))nextConfig++;
      const id = configId(nextConfig++);
      data.configs.push({ id, ...body }); return send({ id });
    }
    if (/^\/configs\/[^/]+(\/remove)?$/.test(req.url)) {
      if (data.writeDelay) await new Promise(resolve => setTimeout(resolve, data.writeDelay));
      const id = req.url.split('/')[2];
      if (id === configId(1)) { res.statusCode = 403; return send({error:'Default is read-only'}); }
      if (req.url.endsWith('/remove')) data.configs = data.configs.filter(c => c.id !== id);
      else {
        Object.assign(data.configs.find(c => c.id === id), body);
        if (id === configId(2)) data.settings = body.settings;
      }
      return send({});
    }
    if (/^\/projects\/[^/]+\/config$/.test(req.url)) {
      const p = data.projects.find(p => p.id === req.url.split('/')[2]);
      Object.assign(p, body.custom ? { config: null, custom: body.custom } : { config: body.config });
      return send({});
    }
    if (req.url === '/agents') {
      if (data.hardLimit && !body.force) { res.statusCode = 409; return send({ error: 'hard limit reached: confirm to continue' }); }
      return send(data.launchResult || { id: 1, warnings: [] });
    }
    if (req.url === '/agent-config') {
      if (data.agentConfigError && !body.ack_crashes) {
        res.statusCode = data.agentConfigError.status; return send({error:data.agentConfigError.message});
      }
      if (data.agentConfigDelay) await new Promise(resolve => setTimeout(resolve, data.agentConfigDelay));
      const agent = agentFor(body.id);
      if (body.if_config && (agent.model!==body.if_config.model || agent.effort!==body.if_config.effort)) return send({status:409,error:'Agent configuration changed elsewhere. Review the saved model and effort before applying.'});
      if (body.model != null) agent.model = body.model;
      if (body.effort != null) agent.effort = body.effort;
      if (typeof body.continuation === 'string') agent.continuation = {text:body.continuation,blocked:null};
      return send({});
    }
    if (/^\/agents\/\d+\/resume$/.test(req.url)) {
      const agent=agentFor(Number(req.url.split('/')[2]));
      if(agent.stopping)return send({status:409,error:'Agent is still stopping'});
      Object.assign(agent, {state:'working',pause_reason:null,problem:null});
      return send({warnings:[]});
    }
    if (/^\/agents\/\d+\/(close|reopen)$/.test(req.url)) {
      const agent=agentFor(Number(req.url.split('/')[2]));
      if(data.agentTransitionError)return send({status:503,error:data.agentTransitionError});
      Object.assign(agent,{state:req.url.endsWith('/close')?'closed':'idle',pause_reason:null,problem:null});
      return send({});
    }
    if (req.url === '/release-hold') {
      if(data.holdError)return send({status:503,error:data.holdError});
      if (body.project) data.holdExceptions?.push(body.project);
      else delete data.holdExceptions;
      return send({active:!!data.holdExceptions,project_held:false});
    }
    if (req.url === '/resume-all') {
      if(data.resumeAllError)return send({status:503,error:data.resumeAllError});
      const eligible=data.agents.filter(a=>a.state==='paused'&&(body.project==null||a.project===body.project));
      for(const agent of eligible)Object.assign(agent,{state:'working',pause_reason:null});
      return send(data.resumeAllResult||bulkResponse(eligible,eligible));
    }
    if (req.url === '/resume-restart') {
      if(data.resumeRestartError)return send({status:503,error:data.resumeRestartError});
      const eligible=data.agents.filter(a=>a.state==='paused' && a.pause_reason==='restart'&&(body.project==null||a.project===body.project));
      const successful=eligible.filter(a=>!data.resumeRestartFailures?.[a.id]);
      for(const agent of successful)Object.assign(agent,{state:'working',pause_reason:null});
      return send(data.resumeRestartResult || bulkResponse(eligible,successful,data.resumeRestartWarnings||[],eligible.filter(agent=>data.resumeRestartFailures?.[agent.id]).map(agent=>({agent,error:data.resumeRestartFailures[agent.id]}))));
    }
    if (/^\/agents\/\d+\/keep-paused$/.test(req.url)) {
      const agent=agentFor(Number(req.url.split('/')[2]));
      if(agent.state!=='paused'||agent.pause_reason!=='limit')return send({status:409,error:'Agent is no longer limit-paused'});
      agent.pause_reason='user';
      return send({id:agent.id,state:'paused',pause_reason:'user'});
    }
    if (/^\/agents\/\d+\/pause$/.test(req.url)) {
      if(Object.hasOwn(body,'locks'))return send({status:400,error:'Pause always releases locks; lock options are unsupported'});
      if(data.pauseError)return send({status:503,error:data.pauseError});
      const id=Number(req.url.split('/')[2]);
      Object.assign(agentFor(id), {state:'paused',pause_reason:'user',stopping:!!data.pauseStopping});
      if(!data.pauseStopping)releaseLocks(id,scopeProject);
      return send({});
    }
    if(req.url==='/pause-all') {
      if(data.pauseAllError)return send({status:503,error:data.pauseAllError});
      const eligible=data.agents.filter(a=>['working','idle','done'].includes(a.state)&&(body.project==null||a.project===body.project));
      for(const agent of eligible) {
        Object.assign(agent,{state:'paused',pause_reason:body.project==null?'all':'user',stopping:!!data.pauseStopping});
        if(!data.pauseStopping)releaseLocks(agent.id,agent.project);
      }
      return send(data.pauseAllResult||bulkResponse(eligible,eligible));
    }
    if (req.method === 'POST' && pathname === '/locks/access') {
      const lock=data['global-locks'].find(l=>l.name===body.name);
      lock.projects=body.projects;
      return send({projects:lock.projects,changed:true});
    }
    if (req.method === 'POST' && ['/locks/disable','/locks/enable'].includes(pathname)) {
      const locks = data[body.global ? 'global-locks' : 'locks'] || [];
      const lock = locks.find(row => (!row.project || row.project === scopeProject) && row.name === body.name);
      if (!lock) return send({status:404,error:'No such lock'});
      lock.disabled = pathname === '/locks/disable';
      return send({disabled:lock.disabled});
    }
    if (req.url === '/locks/free') {
      const lock=(data.locks || []).find(lock=>lock.project===body.project&&lock.name===body.name);
      if(Object.hasOwn(body,'expected_holder'))return send({status:400,error:'Frozen-lock release is unsupported'});
      if(lock?.holder_stopping || data.agents.find(agent=>agent.id===lock?.holder)?.stopping)return send({status:409,error:'Lock holder is still stopping'});
      if(lock) Object.assign(lock,{holder:null,holder_name:null,acquired_at:null,expires_at:null});
      return send({});
    }
    if(req.method==='GET' && /^\/agents\/\d+\/backups$/.test(pathname)) {
      const all=data.backups||[], rows=all.filter(row=>row.id>Number(params.get('after')||0)),items=rows.slice(0,Number(params.get('limit')||10));
      return send({items,has_more:rows.length>items.length,next_after:items.at(-1)?.id||null});
    }
    if (req.method==='GET' && /^\/agents\/\d+(\/log(\/\d+)?)?$/.test(pathname)) {
      const id = Number(pathname.split('/')[2]);
      data.detailRequests.push(req.url);
      let value;
      if(pathname.includes('/log')) {
        const generation=data.logVersions?.[id]||'capture-1';
        if(params.has('generation') && params.get('generation')!==generation)return send({status:409,error:'activity capture changed'});
        const logs=data.projectLogs?.[`${scopeProject}:${id}`]??data.agentLogs[id]??[];
        const rows=logs.map((raw,i)=> typeof raw==='string'?{id:i+1,revision:i+1,kind:'message',phase:'info',at:1720000000+i,updated_at:1720000000+i,title:raw,has_detail:false}:raw);
        if(pathname.split('/')[4]) {
          const row=rows.find(row=>row.id===Number(pathname.split('/')[4]));
          if(!row)return send({status:404,error:'Unknown activity entry'});
          const bytes=Buffer.from(row.detail||''),start=Number(params.get('offset')||0);
          if(start>0&&!params.has('revision'))return send({status:400,error:'a continuation requires an entry revision'});
          if(params.has('revision')&&Number(params.get('revision'))!==row.revision)return send({status:409,error:'activity entry changed'});
          let end=Math.min(start+Math.min(data.detailBytes||16000,Number(params.get('max_bytes')||16000))-32,bytes.length);
          while(end<bytes.length&&(bytes[end]&0xc0)===0x80)end--;
          return send({revision:row.revision,text:bytes.subarray(start,end).toString(),next_offset:end,has_more:end<bytes.length});
        }
        const last=Math.max(0,...rows.map(row=>row.revision));
        if(params.has('after')&&Number(params.get('after'))>last)return send({status:409,error:'activity cursor changed'});
        const after=params.has('after');
        const selected=rows.filter(row=>(!after||row.revision>Number(params.get('after')))&&(!params.has('before')||row.id<Number(params.get('before')))).sort((a,b)=>after?a.revision-b.revision:b.id-a.id);
        const raw=selected.slice(0,Math.min(data.logPageLimit||200,Number(params.get('limit')||100)));
        const items=raw.map(({detail,...row})=>row).sort((a,b)=>a.id-b.id);
        value={generation,items,has_more:items.length<selected.length,next_before:items[0]?.id??null,next_after:after?(raw.at(-1)?.revision??last):last,latest_revision:last,summary:data.activitySummary?.[id]||{}};
      } else {
        const agent={...agentFor(id)};
        agent.subscriptions ||= {active:data.subscriptions.filter(item=>item.agent===id&&item.state==='active'&&(!item.project||item.project===scopeProject)).length,pending:data.subscriptionPending?.[id] || 0};
        if(agent.waiting) {agent.waiting={...agent.waiting};delete agent.waiting.remaining_secs;}
        value=bounded(agent,params);
      }
      if (data.detailDelay) await new Promise(resolve => setTimeout(resolve, data.detailDelay));
      if (data.detailFailure) { res.statusCode = 503; return send({ error: 'Offline' }); }
      return send(value);
    }
    if (req.url === '/threads') {
      const t = { id:Math.max(0,...data.threads.filter(thread=>thread.project===scopeProject).map(thread=>thread.id))+1, created_by:0, owner:0, ...body, private:!!body.private, joinable:body.joinable !== false && !body.private, members:[...(body.include_user === false ? [] : [0]),...(body.members || [])], messages: [] };
      data.threads.push(t);
      return send({ id: t.id });
    }
    if (req.url.startsWith('/threads/')) {
      const t=threadFor(Number(pathname.split('/')[2]));
      if(!t)return send({status:404,error:'No such thread'});
      if(req.method==='GET') {
        const metadata={...t,owner:t.owner ?? t.created_by ?? 0,messages:undefined,last_read:readOf(t),unread:unread(t),latest_message:Math.max(0,...t.messages.map(m=>m.id)),first_unread:unread(t)>0?t.messages.find(m=>m.sender!==0&&!m.outside_membership&&m.id>readOf(t)).id:null};
        if(pathname.endsWith('/metadata')){
          if(t.allEvents){metadata.events=t.allEvents.slice(-3);metadata.events_more=t.allEvents.length>3;}
          return send(bounded(metadata,params));
        }
        if(pathname.endsWith('/events')){
          const after=params.has('after'),rows=(t.allEvents||t.events||[]).filter(e=>after?e.id>Number(params.get('after')):!params.has('before')||e.id<Number(params.get('before')));
          const limit=Math.min(data.eventPageLimit||200,Number(params.get('limit')||50));
          const items=after?rows.slice(0,limit):rows.slice(-limit);
          return send({items,has_more:rows.length>items.length});
        }
        if(pathname.endsWith('/message-receipts')) {
          const ids=params.get('ids').split(',').map(Number);
          const revision=hash([ids,t.receipts_revision]);
          if(params.get('since')===revision)return send({revision,unchanged:true});
          return send({items:t.messages.filter(m=>ids.includes(m.id)).map(m=>({id:m.id,receipts:m.receipts})),revision});
        }
        if(pathname.endsWith('/messages/context')) {
          const messages=[...t.messages].sort((a,b)=>a.id-b.id),target=Number(params.get('message')),index=messages.findIndex(message=>message.id===target);
          if(index<0)return send({status:404,error:'No such message in this thread'});
          const limit=Math.min(Number(params.get('limit')||50),data.pageLimit||200),start=Math.min(Math.max(0,index-Math.floor((limit-1)/2)),Math.max(0,messages.length-limit));
          let items=messages.slice(start,start+limit);
          const envelope=items=>({items,target,total:messages.length,through:messages.at(-1)?.id||0,revision:hash([t.messages,readOf(t)]),oldest:items[0]?.id??null,newest:items.at(-1)?.id??null,has_older:messages.some(message=>message.id<items[0]?.id),has_newer:messages.some(message=>message.id>items.at(-1)?.id)});
          while(Buffer.byteLength(JSON.stringify(envelope(items)))>Number(params.get('max_bytes')||16000)) {
            if(items.length===1) {items=[{id:target,thread:t.id,sender:items[0].sender,at:items[0].at,truncated:true}];break;}
            if(items[0].id===target||items.at(-1).id-target>target-items[0].id)items.pop();else items.shift();
          }
          return send(envelope(items));
        }
        const p=new URLSearchParams(params),first=t.messages.find(m=>m.sender!==0 && !m.outside_membership && m.id>readOf(t)),catchup=!p.has('before')&&!p.has('after')&&unread(t)>0;
        if(catchup)p.set('after',first.id-1);
        const messages=paged(t.messages,p,hash([t.messages,readOf(t)]),false);
        if(pathname.endsWith('/messages'))return send({...messages,catchup});
        return send(bounded({...metadata,messages,catchup},params));
      }
      if(req.url.endsWith('/read')) {
        if(data.readDelay) await new Promise(resolve => setTimeout(resolve, data.readDelay));
        if(data.readFailure) {res.statusCode=503;return send({error:'Offline'});}
        const value=Math.max(readOf(t),body.message);(data.projectReads ||= {})[`${t.project}:${t.id}`]=value;data.reads[t.id]=value;
        return send({last_read:value,unread:unread(t)});
      }
      if(req.url.endsWith('/access')) {
        if(body.if_access && body.if_access!==(t.private?'private':t.joinable===false?'public-no-join':'public-open'))return send({status:409,error:'thread access changed; refresh before applying changes'});
        t.private=body.access==='private';t.joinable=body.access==='public-open';return send({access:body.access});}
      if(req.url.endsWith('/close')||req.url.endsWith('/reopen')) {t.closed=req.url.endsWith('/close');return send({closed:t.closed});}
      if(req.url.endsWith('/user')) t.members=body.joined ? [...new Set([0,...t.members])] : t.members.filter(id=>id!==0);
      if(req.url.endsWith('/members/remove')) {
        if(data.removeMembersFailure) return send({status:409,error:'Members could not be removed'});
        const ids=new Set(body.members.map(Number)), removed=t.members.filter(id=>ids.has(Number(id)));
        t.members=t.members.filter(id=>!ids.has(Number(id)));
        if(t.watch?.length)t.excluded_members=[...new Set([...(t.excluded_members || []),...body.members.map(Number)])];
        for(const id of removed) (t.events ||= []).push({id:Math.max(0,...t.events.map(e=>e.id))+1,at:Date.now()/1000,kind:'thread.left',agent:Number(id),actor:'user',summary:`User removed agent #${id}`,details:{reason:'member removed'}});
      }
      if(req.url.endsWith('/members')) {
        t.members=[...new Set([...t.members,...body.members])];
        if(t.watch?.length)t.excluded_members=(t.excluded_members || []).filter(id=>!body.members.map(Number).includes(Number(id)));
      }
      if(req.url.endsWith('/owner')) {
        if(data.ownerFailure) return send({status:503,error:'Ownership change unavailable'});
        if(!Number.isSafeInteger(body.owner) || body.owner<1 || !data.agents.some(agent=>agent.id===body.owner && agent.project===t.project && agent.state!=='replaced'))return send({status:400,error:'Choose an agent from this project'});
        const from=t.owner ?? t.created_by ?? 0;
        t.owner=body.owner;
        if(from!==body.owner) {
          (t.events ||= []).push({id:Math.max(0,...t.events.map(e=>e.id))+1,at:Date.now()/1000,kind:'thread.owner-changed',agent:body.owner,actor:'user',summary:`User transferred ownership to Agent #${body.owner}`,details:{from,to:body.owner}});
        }
        return send({owner:t.owner});
      }
      return send({...t,last_read:readOf(t),unread:unread(t)});
    }
    if (req.url === '/messages') {
      if (data.messageDelay) await new Promise(resolve => setTimeout(resolve, data.messageDelay));
      if (data.messageFailure) { res.statusCode = data.messageFailureStatus || 503; return send({error:'Message send failed'}); }
      const t = threadFor(body.thread);
      t.members=[...new Set([0,...t.members])];
      const id = Math.max(0,...data.threads.filter(thread=>thread.project===scopeProject).flatMap(thread=>thread.messages.map(message=>message.id))) + 1;
      t.messages.push({ id, sender: 0, at: Date.now() / 1000, text: body.text });
      return send({id});
    }
    if(req.method==='GET' && pathname==='/messages/search') {
      const text=(params.get('text')||'').toLowerCase(),tag=params.get('tag'),id=params.has('id')?Number(params.get('id')):null;
      const threads=(params.get('threads')||params.get('thread')||'').split(',').filter(Boolean).map(Number),sender=params.has('sender')?Number(params.get('sender')):null;
      const rows=data.threads.filter(thread=>thread.project===scopeProject&&(!threads.length||threads.includes(thread.id))).flatMap(thread=>thread.messages.filter(message=>(id===null||message.id===id)&&(!text||String(message.text).toLowerCase().includes(text))&&(!tag||message.tags?.includes(tag))&&(sender===null||message.sender===sender)&&(!params.has('from')||message.at>=Number(params.get('from')))&&(!params.has('to')||message.at<=Number(params.get('to')))).map(message=>({id:message.id,thread:thread.id,title:thread.title,sender:message.sender,at:message.at,snippet:String(message.text).slice(0,320),outside_membership:!!message.outside_membership,...(message.mark?{mark:message.mark}:{})})));
      return send(paged(rows,params,hash([rows,params.get('text'),tag,id,threads,sender,params.get('from'),params.get('to')]),false));
    }
    if(req.method==='GET' && /^\/messages\/\d+\/receipts$/.test(pathname)) {
      const rows=data.recipientRows?.[Number(pathname.split('/')[2])]||[];
      return send(paged(rows,params,hash(rows)));
    }
    if(req.method==='GET' && /^\/messages\/\d+$/.test(pathname)) {
      const thread=data.threads.find(thread=>thread.project===scopeProject&&thread.messages.some(message=>message.id===Number(pathname.split('/')[2])));
      if(!thread||params.has('thread')&&thread.id!==Number(params.get('thread')))return send({status:404,error:'No such message in this thread'});
      return send(bounded({...thread.messages.find(message=>message.id===Number(pathname.split('/')[2])),thread:thread.id},params));
    }
    res.statusCode = 404; send({ error: 'not found' });
  });
  await new Promise(resolve => server.listen(0, '127.0.0.1', resolve));
  let browser;
  try {
    browser = await playwright[browserName].launch({headless:true, executablePath:process.env['PLAYWRIGHT_'+browserName.toUpperCase()] || undefined});
    const context = await browser.newContext();
    const page = await context.newPage();
    if(process.env.ACOM_UI_TIMEOUT)page.setDefaultTimeout(Number(process.env.ACOM_UI_TIMEOUT));
    await page.addInitScript(`window.projectId=${projectId.toString()};window.configId=${configId.toString()};`);
    page.on('dialog', dialog => { if (page.listenerCount('dialog') === 1) dialog.accept(); });
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.goto(`http://127.0.0.1:${server.address().port}/?project=${projectId(1)}`);
    await page.waitForFunction(() => document.querySelector('#live-text').textContent === 'live');
    await run(page, data);
    assert.deepEqual(errors, [], 'no uncaught page errors');
  } finally {
    closing = true;
    await browser?.close();
    await new Promise(resolve => server.close(resolve));
  }
}
}

module.exports = {createFixture,projectId,configId,catalog,settings,agentQueryFixture};
