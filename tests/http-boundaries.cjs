// Disposable HTTP transport regressions; no provider clients or live data.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const net = require('node:net');
const http = require('node:http');
const { spawn, execFileSync } = require('node:child_process');
const { DatabaseSync } = require('node:sqlite');
const { attachGlobal } = require('./fixture-workspace.cjs');

const binary = process.env.ACOM_BINARY || path.resolve(__dirname, '../target/debug/acom');
const MAX_BODY = 16 * 1024 * 1024;

async function fixture(run) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'acom-http-boundary-'));
  for (const name of ['data', 'user', 'empty-bin', 'project']) fs.mkdirSync(path.join(root, name));
  const home = path.join(root, 'data'), project = path.join(root, 'project');
  const env = { ...process.env, ACOM_HOME: home, HOME: path.join(root, 'user'), CODEX_HOME: path.join(root, 'codex'), CLAUDE_CONFIG_DIR: path.join(root, 'claude'), PATH: path.join(root, 'empty-bin') };
  for (const key of ['ACOM_ID', 'ACOM_URL', 'CLAUDE_CODE_OAUTH_TOKEN', 'OPENAI_API_KEY', 'ANTHROPIC_API_KEY']) delete env[key];
  const probe = net.createServer();
  await new Promise(resolve => probe.listen(0, '127.0.0.1', resolve));
  const port = probe.address().port;
  await new Promise(resolve => probe.close(resolve));
  const base = `http://127.0.0.1:${port}`;
  const server = spawn(binary, ['serve', '--port', String(port)], { cwd: root, env, stdio: ['ignore', 'ignore', 'pipe'] });
  let errors = ''; server.stderr.on('data', chunk => errors += chunk);
  const sockets = new Set();
  const raw = ({ headers = [], body, end = false, timeout = 3000 } = {}) => new Promise((resolve, reject) => {
    const socket = net.createConnection({ host: '127.0.0.1', port, allowHalfOpen: true });
    sockets.add(socket);
    let pending = '', informational = [], done = false;
    const finish = (error, result) => {
      if (done) return;
      done = true; clearTimeout(timer); sockets.delete(socket); socket.destroy();
      error ? reject(error) : resolve(result);
    };
    const timer = setTimeout(() => finish(Error(`No final HTTP response; informational=${informational.join(',')}`)), timeout);
    socket.on('error', error => finish(error));
    socket.on('close', () => { if (!done) finish(Error('Connection closed without a complete response')); });
    socket.on('data', chunk => {
      pending += chunk.toString('utf8');
      for (;;) {
        const boundary = pending.indexOf('\r\n\r\n');
        if (boundary < 0) return;
        const head = pending.slice(0, boundary), status = Number(head.match(/^HTTP\/1\.[01] (\d+)/)?.[1]);
        if (status < 200) { informational.push(status); pending = pending.slice(boundary + 4); continue; }
        const length = Number(head.match(/\r\nContent-Length:\s*(\d+)/i)?.[1]);
        if (!Number.isSafeInteger(length) || pending.length < boundary + 4 + length) return;
        finish(null, { status, informational, value: JSON.parse(pending.slice(boundary + 4, boundary + 4 + length)) });
        return;
      }
    });
    socket.once('connect', () => {
      socket.write(['POST /projects HTTP/1.1', `Host: 127.0.0.1:${port}`, 'Connection: close', ...headers, '', ''].join('\r\n'));
      if (body) socket.write(body);
      if (end) socket.end();
    });
  });
  let db;
  try {
    const deadline = Date.now() + 10000;
    for (;;) {
      if (server.exitCode !== null) throw Error(`Fixture exited: ${errors}`);
      try { if ((await fetch(base + '/catalog')).ok) break; } catch {}
      if (Date.now() > deadline) throw Error(`Fixture startup timed out: ${errors}`);
      await new Promise(resolve => setTimeout(resolve, 25));
    }
    db = new DatabaseSync(path.join(home, 'global', 'acom.db'));
    attachGlobal(db,home);
    const snapshot = () => ({
      ...Object.fromEntries(Object.entries({projects:'workspace_projects',agents:'agents',configs:'global.configs',activity:'activity',events:'events'}).map(([key,table])=>[key,db.prepare(`SELECT * FROM ${table} ORDER BY rowid`).all()])),
      projectDirectories:fs.readdirSync(path.join(home,'projects')).sort(),
    });
    await run({ raw, project, snapshot, base, env });
  } finally {
    for (const socket of sockets) socket.destroy();
    db?.close();
    if (server.exitCode === null) {
      const stopped = new Promise(resolve => server.once('exit', resolve));
      server.kill('SIGTERM'); await stopped;
    }
    fs.rmSync(root, { recursive: true, force: true });
  }
}

test('HTTP origin and JSON media type reject before reading or inviting a body', async () => fixture(async ({ raw, snapshot }) => {
  const before = snapshot();
  for (const headers of [
    ['Origin: https://untrusted.invalid', 'Content-Type: application/json'],
    ['Content-Type: text/plain'],
    ['Content-Type: application/jsonp'],
  ]) {
    const response = await raw({ headers: [...headers, 'Content-Length: 4096', 'Expect: 100-continue'] });
    assert.equal(response.status, 403);
    assert.deepEqual(response.informational, [], 'rejected requests must not receive 100 Continue');
  }
  assert.deepEqual(snapshot(), before);
}));

test('HTTP oversized declared bodies reject immediately without consuming notifications or state', async () => fixture(async ({ raw, snapshot }) => {
  const before = snapshot();
  const response = await raw({ headers: ['Content-Type: application/json', `Content-Length: ${MAX_BODY + 1}`, 'Expect: 100-continue'] });
  assert.equal(response.status, 413);
  assert.deepEqual(response.informational, []);
  assert.match(response.value.error, /16 MiB|16777216/);
  assert.deepEqual(snapshot(), before);
}));

test('HTTP chunked bodies are capped before an unbounded stream finishes', async () => fixture(async ({ raw, snapshot, project }) => {
  const before = snapshot();
  const body = Buffer.alloc(MAX_BODY + 1, 32);
  Buffer.from(JSON.stringify({ path: project })).copy(body);
  const chunk = Buffer.concat([Buffer.from(`${body.length.toString(16)}\r\n`), body, Buffer.from('\r\n')]);
  // Deliberately no final zero chunk: the cap must not wait for stream EOF.
  const response = await raw({ headers: ['Content-Type: application/json', 'Transfer-Encoding: chunked'], body: chunk, timeout: 10000 });
  assert.equal(response.status, 413);
  assert.deepEqual(snapshot(), before);
}));

test('HTTP valid JSON at the byte ceiling remains supported, including media type parameters', async () => fixture(async ({ raw, project }) => {
  const body = Buffer.alloc(MAX_BODY, 32);
  Buffer.from(JSON.stringify({ path: project })).copy(body);
  const response = await raw({ headers: ['Content-Type: Application/JSON; charset=utf-8', `Content-Length: ${body.length}`], body, timeout: 10000 });
  assert.equal(response.status, 200);
  assert.equal(response.value.path, project);
}));

test('HTTP incomplete or invalid UTF-8 bodies never execute otherwise valid JSON', async () => fixture(async ({ raw, project, snapshot }) => {
  const before = snapshot(), body = Buffer.from(JSON.stringify({ path: project }));
  const incomplete = await raw({ headers: ['Content-Type: application/json', `Content-Length: ${body.length + 64}`, 'Expect: 100-continue'], body, end: true });
  assert.equal(incomplete.status, 400);
  assert.match(incomplete.value.error, /incomplete|length/i);
  const invalid = await raw({ headers: ['Content-Type: application/json', 'Content-Length: 1'], body: Buffer.from([255]) });
  assert.equal(invalid.status, 400);
  assert.deepEqual(snapshot(), before);
}));

test('HTTP truncated chunked bodies cannot commit a valid JSON prefix', async () => fixture(async ({ raw, project, snapshot }) => {
  const before = snapshot(), json = JSON.stringify({ path: project });
  for (const body of [
    `${(Buffer.byteLength(json) + 64).toString(16)}\r\n${json}`,
    `${Buffer.byteLength(json).toString(16)}\r\n${json}\r\n`,
  ]) {
    const response = await raw({ headers: ['Content-Type: application/json', 'Transfer-Encoding: chunked'], body, end: true });
    assert.equal(response.status, 400);
    assert.deepEqual(snapshot(), before);
  }
  const pieces = [json.slice(0, 9), json.slice(9)];
  const body = pieces.map(piece => `${Buffer.byteLength(piece).toString(16)}\r\n${piece}\r\n`).join('') + '0\r\n\r\n';
  const complete = await raw({ headers: ['Content-Type: application/json', 'Transfer-Encoding: chunked'], body });
  assert.equal(complete.status, 200);
  assert.equal(complete.value.path, project);
}));

test('HTTP persistent static connections never starve new connections or subsequent requests', async t => fixture(async ({base}) => {
  const agents=Array.from({length:2},()=>new http.Agent({keepAlive:true,maxSockets:64,maxFreeSockets:64}));
  const get=agent=>new Promise((resolve,reject)=>{
    const request=http.get(`${base}/assets/charts.js`,{agent},response=>{
      const socket=response.socket;let bytes=0;
      response.on('data',chunk=>bytes+=chunk.length);response.once('error',error=>{clearTimeout(timer);reject(error);});
      response.once('end',()=>{
        clearTimeout(timer);
        if(response.statusCode!==200||!response.complete||bytes===0)return reject(Error('Incomplete or rejected static response'));
        resolve(socket);
      });
    });
    const timer=setTimeout(()=>request.destroy(Error('A static request stalled while earlier keep-alive sockets remained open')),3000);
    request.once('error',error=>{clearTimeout(timer);reject(error);});
  });
  const burst=agent=>Promise.all(Array.from({length:64},()=>get(agent)));
  try {
    const started=performance.now(),first=await burst(agents[0]);
    assert.equal(new Set(first).size,64,'each initial request uses a separate persistent connection');
    assert.ok(first.every(socket=>!socket.destroyed),'completed connections must remain open for the next burst');
    const firstMs=Math.round(performance.now()-started),second=await burst(agents[1]);
    assert.ok([...first,...second].every(socket=>!socket.destroyed));
    const original=new Set(first),reused=await burst(agents[0]);
    assert.ok(reused.every(socket=>original.has(socket)),'subsequent requests reuse the original still-open sockets');
    t.diagnostic(`64 initial + 64 additional held-open sockets + 64 reused requests completed in ${Math.round(performance.now()-started)} ms (first burst ${firstMs} ms)`);
  } finally {for(const agent of agents)agent.destroy();}
}));

test('the embedded workspace serves only the declared assets with matching source and MIME types', async()=>fixture(async({base})=>{
  const html=await (await fetch(base)).text();
  for (const [name, mime] of [['workspace.css','text/css'],['workspace.js','text/javascript']]) {
    const url='/assets/'+name;
    assert.ok(html.includes('"'+url+'"'),url);
    const response=await fetch(base+url);
    assert.equal(response.status,200);
    assert.equal(response.headers.get('content-type').split(';')[0],mime);
    assert.equal(response.headers.get('x-content-type-options'),'nosniff');
    assert.equal(await response.text(),require('./fixture-ui.cjs').asset(name));
    assert.equal((await fetch(base+url+'?unknown=1')).status,400);
  }
  assert.equal((await fetch(base+'/assets/01-runtime.js')).status,404);
  assert.equal((await fetch(base+'/assets/missing.css')).status,404);
}));

test('the embedded reader and offline manual have the same source, separate from the agent guide', async()=>fixture(async({base})=>{
  const html=await (await fetch(base)).text();
  assert.match(html,/href="\/help"/);
  for(const [url,file,mime] of [
    ['/help','src/ui/help.html','text/html'],
    ['/assets/user-guide.md','docs/usage.md','text/plain'],
    ['/guide','src/guide.md','text/plain'],
  ]) {
    const response=await fetch(base+url);
    assert.equal(response.status,200,url);
    assert.equal(response.headers.get('content-type').split(';')[0],mime);
    assert.equal(response.headers.get('x-content-type-options'),'nosniff');
    assert.equal(await response.text(),fs.readFileSync(path.join(__dirname,'..',file),'utf8'));
    assert.equal((await fetch(base+url+'?topic=unknown')).status,400);
    assert.notEqual((await fetch(base+url,{method:'POST',body:'{}',headers:{'Content-Type':'application/json'}})).status,200);
  }
}));

test('manual browser opens from the dashboard and jump menu and follows offline topic IDs', {
  skip:process.env.ACOM_BROWSER_TEST!=='1'
}, ()=>fixture(async({base,snapshot,env,project})=>{
  const {launchBrowser, browserName}=require('./browser.cjs');
  const {topics}=JSON.parse(execFileSync(binary,['usage','--json','--list'],{env,encoding:'utf8'}));
  const browser=await launchBrowser();
  try {
    const context=await browser.newContext({viewport:{width:1300,height:900},colorScheme:'light'});
    context.setDefaultTimeout(8000);
    const errors=[],external=[];
    context.on('page',page=>page.on('pageerror',error=>errors.push(error.message)));
    await context.route(url=>url.origin!==base,route=>{external.push(route.request().url());return route.abort();});
    async function capture(page,name){
      if(process.env.ACOM_SCREENSHOT_DIR) await page.screenshot({
        path:path.join(process.env.ACOM_SCREENSHOT_DIR,browserName+'-'+name+'.png'),animations:'disabled'
      });
    }
    const home=await context.newPage();
    await home.goto(base);
    await home.locator('#dashboard-title').waitFor();
    await home.getByText('No projects yet.',{exact:true}).waitFor();
    await capture(home,'empty');
    await home.setViewportSize({width:375,height:812});
    await capture(home,'empty-phone');
    await home.locator('#mobile-more').click();
    await home.locator('#user-guide').waitFor();
    await capture(home,'phone-menu');
    await home.keyboard.press('Escape');
    await home.setViewportSize({width:1300,height:900});
    const before=snapshot();
    const [page]=await Promise.all([context.waitForEvent('page'),home.locator('#user-guide').click()]);
    const heading=title=>page.getByRole('heading',{name:title,level:1,exact:true}).waitFor();
    await heading('Start here');
    assert.equal(page.url(),base+'/help');
    assert.equal(await page.locator('#content blockquote').count(),2);
    assert.equal(await page.locator('html').getAttribute('data-theme'),'light');
    assert.deepEqual(await page.locator('#topics a').evaluateAll(links=>links.map(a=>({id:a.hash.slice(1),title:a.textContent}))),topics);
    await capture(page,'start');
    await page.locator('#adjacent [rel=next]').click();
    await heading('Core concepts');
    await page.goBack();
    await heading('Start here');
    await page.locator('#content a[href="#troubleshooting"]').click();
    await heading('Troubleshooting');
    const query=page.locator('#query');
    await query.fill('zzunmatchedtopic');
    assert.equal(await page.locator('#topics a:visible').count(),0);
    assert.match(await page.locator('#count').textContent(),/No topics/);
    await capture(page,'no-matches');
    await query.fill('RESTORE-REGISTRY');
    assert.equal(await page.locator('#topics a:visible').count(),1);
    assert.equal(await page.locator('#topics mark').textContent(),'restore-registry');
    await query.press('Enter');
    await heading('Check an installation after a crash');
    assert.equal(await page.locator('#terminal code').innerText(),'acom usage check-an-installation-after-a-crash');
    assert.equal(await page.evaluate(()=>document.activeElement.id),'title');
    await page.close();
    assert.deepEqual(snapshot(),before);

    const added=await fetch(base+'/projects',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({path:project})});
    assert.ok(added.ok);
    const {id}=await added.json();
    await home.evaluate(()=>localStorage.setItem('acom:theme','dark'));
    await home.goto(base+'/?project='+id);
    await home.locator('#agents').getByText('No agents yet',{exact:true}).waitFor();
    await home.locator('#agent-search').fill('retained search');
    await home.locator('#jump-open').click();
    await home.locator('#jump-query').fill('user guide');
    const [mobile]=await Promise.all([context.waitForEvent('page'),home.locator('#jump-query').press('Enter')]);
    await mobile.setViewportSize({width:375,height:812});
    await mobile.locator('#content blockquote').first().waitFor();
    assert.equal(await mobile.locator('html').getAttribute('data-theme'),'dark');
    assert.equal(await mobile.locator('#query').isVisible(),false);
    await capture(mobile,'phone');
    assert.ok(await mobile.locator('#browse').evaluate(button=>button.getBoundingClientRect().height>=44));
    await mobile.locator('#browse').click();
    await mobile.locator('#query').fill('preferences');
    assert.equal(await mobile.locator('#topics a').first().textContent(),'Agent preferences');
    assert.ok(await mobile.locator('#query,#topics a').evaluateAll(items=>items.every(el=>el.getBoundingClientRect().height>=40)));
    await capture(mobile,'phone-search');
    await mobile.locator('#topics [href="#agent-preferences"]').click();
    await mobile.getByRole('heading',{name:'Agent preferences'}).waitFor();
    assert.equal(await mobile.locator('#query').isVisible(),false);
    assert.equal(await home.locator('#agent-search').inputValue(),'retained search');
    await capture(mobile,'phone-topic');
    await mobile.setViewportSize({width:320,height:568});
    for(const {id,title} of topics) {
      await mobile.goto(base+'/help#'+id);
      await mobile.getByRole('heading',{name:title,level:1,exact:true}).waitFor();
      assert.ok(await mobile.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),id);
    }
    await mobile.goto(base+'/help#unknown');
    await mobile.getByText('Topic not found',{exact:true}).waitFor();
    await mobile.locator('#content a').click();
    await mobile.locator('#content blockquote').first().waitFor();
    await mobile.route('**/assets/user-guide.md',route=>route.abort());
    await mobile.reload();
    await mobile.getByText('Couldn’t load the interactive guide').waitFor();
    assert.equal(await mobile.locator('#content a').getAttribute('href'),'/assets/user-guide.md');
    assert.deepEqual(errors,[]);
    assert.deepEqual(external,[]);
  } finally {await browser.close();}
}));
