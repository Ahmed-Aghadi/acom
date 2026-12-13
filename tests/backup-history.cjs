// Synthetic owner-browser checks. The request callback never contacts a server.
const {test}=require('node:test');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const {chromium}=require(process.env.PLAYWRIGHT_MODULE||'playwright');

async function browser(run) {
  const launch={headless:true};
  if(process.env.PLAYWRIGHT_CHROMIUM)launch.executablePath=process.env.PLAYWRIGHT_CHROMIUM;
  const instance=await chromium.launch(launch);
  try {
    const page=await instance.newPage({viewport:{width:960,height:800}});
    const css=require('./fixture-ui.cjs').styles;
    await page.setContent('<meta name="viewport" content="width=device-width,initial-scale=1">'+css+'<main><div id="history"></div></main>');
    await page.addScriptTag({path:path.join(__dirname,'../src/backup-history.js')});
    await run(page);
  } finally {await instance.close();}
}

const revisions={items:[
  {revision:7,captured_at:1770000100,complete:true,files:1,bytes:100,latest:false},
  {revision:8,captured_at:1770000200,complete:false,files:2,bytes:120,latest:false},
  {revision:9,captured_at:1770000300,complete:true,files:2,bytes:140,latest:true}
],latest_revision:9,has_more:false,next_after:null};
const changes={items:[
  {id:3,revision:9,before_revision:8,path:'session.jsonl',kind:'rewrite',first_difference:40,old_bytes:120,new_bytes:140,before_captured_at:1770000200,after_captured_at:1770000300},
  {id:2,revision:8,before_revision:7,path:'sidecar.json',kind:'sidecar_difference',first_difference:0,old_bytes:0,new_bytes:20,before_captured_at:1770000100,after_captured_at:1770000200}
],has_more:false,next_after:null};

test('history is lazy, labels revisions and changes, and shows a selected recovery command',async()=>browser(async page=>{
  await page.evaluate(({revisions,changes})=>{
    window.calls=[];
    window.historyPanel=AcomBackupHistory.mount(document.querySelector('#history'),{
      project:'fixture-project',agent:4,session:'session-a',
      request:async path=>{calls.push(path);return path.includes('/revisions')?revisions:changes;},
      recoverCommand:revision=>`acom storage recover 4 session-a "$HOME/recovered" --revision ${revision}`
    });
  },{revisions,changes});
  assert.equal(await page.evaluate(()=>calls.length),0);
  await page.getByRole('button',{name:'Review versions'}).click();
  await page.getByRole('button',{name:/Revision 9/}).waitFor();
  assert.equal(await page.evaluate(()=>calls.length),2);
  await page.getByRole('button',{name:/Revision 8/}).click();
  const region=page.locator('#history');
  assert.match(await region.innerText(),/Older revision/);
  assert.match(await region.innerText(),/1 file\b/);
  assert.match(await region.innerText(),/Latest revision/);
  assert.match(await region.innerText(),/Rewrite/);
  assert.match(await region.innerText(),/Sidecar difference/);
  assert.match(await region.innerText(),/Before.*After/s);
  assert.match(await region.locator('[data-recovery-command]').innerText(),/--revision 8/);
  assert.ok(await region.locator('time[datetime]').count()>=3);
  assert.equal(await region.locator('img').count(),0);
}));

test('issue jump selects the exact revision and rejects stale responses after refresh',async()=>browser(async page=>{
  await page.evaluate(({revisions,changes})=>{
    window.calls=[];
    window.pending=[];
    window.historyPanel=AcomBackupHistory.mount(document.querySelector('#history'),{
      project:'fixture-project',agent:4,session:'session-a',
      request:path=>new Promise(resolve=>{calls.push(path);pending.push({path,resolve});}),
      recoverCommand:revision=>`recover --revision ${revision}`
    });
    void historyPanel.open(8);
  },{revisions,changes});
  await page.waitForFunction(()=>pending.length===2);
  await page.evaluate(()=>{historyPanel.refresh();void historyPanel.open(7);});
  await page.waitForFunction(()=>pending.length===4);
  await page.evaluate(({revisions,changes})=>{
    pending[2].resolve(revisions);pending[3].resolve(changes);
  },{revisions,changes});
  await page.getByRole('button',{name:/Revision 7/}).waitFor();
  await page.evaluate(({revisions,changes})=>{
    pending[0].resolve({items:[{revision:8,captured_at:1,bytes:1,files:1}],has_more:false});
    pending[1].resolve(changes);
  },{revisions,changes});
  assert.match(await page.locator('[data-recovery-command]').innerText(),/--revision 7/);
  assert.equal(await page.locator('text=1970').count(),0);
  await page.evaluate(()=>historyPanel.destroy());
  assert.equal(await page.locator('#history').innerText(),'');
}));

test('issue jump fetches a known older revision directly beyond the visible page',async()=>browser(async page=>{
  await page.evaluate(({revisions})=>{
    window.paths=[];
    window.historyPanel=AcomBackupHistory.mount(document.querySelector('#history'),{
      project:'fixture-project',agent:4,session:'session-a',
      request:async path=>{
        paths.push(path);
        if(path.includes('/changes'))return {items:[],has_more:false};
        if(path.includes('after=7'))return {items:[revisions.items[1]],has_more:true,next_after:8,latest_revision:9};
        return {...revisions,items:[revisions.items[0]],has_more:true,next_after:7};
      },recoverCommand:revision=>`recover --revision ${revision}`
    });
    void historyPanel.open(8);
  },{revisions});
  await page.locator('[data-recovery-command]').waitFor();
  assert.match(await page.locator('[data-recovery-command]').innerText(),/--revision 8/);
  assert.ok((await page.evaluate(()=>paths)).some(path=>path.includes('after=7')&&path.includes('limit=1')));
}));

test('an issue highlights the exact change beyond page one without fetching private excerpts',async()=>browser(async page=>{
  await page.evaluate(async ({revisions,changes})=>{
    window.paths=[];
    window.historyPanel=AcomBackupHistory.mount(document.querySelector('#history'),{
      project:'fixture-project',agent:4,session:'session-a',issue:{change_id:3,revision:9,previous:8},
      request:async path=>{
        paths.push(path);
        if(path.includes('/revisions'))return revisions;
        if(path.includes('after=2'))return {items:[changes.items[0]],has_more:false};
        return {items:[changes.items[1]],has_more:true,next_after:2};
      },recoverCommand:revision=>'recover '+revision
    });
    await historyPanel.open(9);
  },{revisions,changes});
  const cards=page.locator('.abh-change');
  assert.match(await cards.first().innerText(),/Rewrite · Revision 8 → 9/);
  assert.equal(await page.evaluate(()=>paths.filter(path=>path.includes('after=2')&&path.includes('limit=1')).length),1);
  assert.equal(await page.evaluate(()=>paths.some(path=>path.includes('/compare'))),false);
  await page.getByRole('button',{name:'Load more changes'}).click();
  assert.equal(await cards.count(),2);
}));

test('pagination is bounded and cleanup needs preview, typed confirmation and a stale guard',async()=>browser(async page=>{
  await page.evaluate(({revisions,changes})=>{
    window.calls=[];
    window.pruned=false;
    window.historyPanel=AcomBackupHistory.mount(document.querySelector('#history'),{
      project:'fixture-project',agent:4,session:'session-a',
      request:async(path,options={})=>{
        calls.push({path,options});
        if(path.includes('/revisions'))return pruned?{...revisions,items:revisions.items.filter(row=>row.revision!==7)}:calls.filter(x=>x.path.includes('/revisions')).length===1?{...revisions,items:revisions.items.slice(0,2),has_more:true,next_after:8}:{...revisions,items:revisions.items.slice(2)};
        if(path.includes('/changes'))return pruned?{items:[{...changes.items[1],comparable:false}],has_more:false}:changes;
        if(path.includes('/prune')){if(JSON.parse(options.body).confirm){pruned=true;return {versions:1,latest_revision:9};}return {through:7,latest_revision:9,versions:1,bytes:100,releasable_payload_bytes:25,preview_token:'preview-1'};}
      },
      recoverCommand:revision=>`recover --revision ${revision}`
    });
  },{revisions,changes});
  await page.getByRole('button',{name:'Review versions'}).click();
  await page.getByRole('button',{name:'Load more revisions'}).click();
  await page.getByRole('button',{name:/Revision 7/}).waitFor();
  await page.getByRole('button',{name:/Revision 7/}).click();
  await page.getByRole('button',{name:/Preview cleanup/}).click();
  await page.getByRole('button',{name:/Delete older revisions/}).waitFor();
  assert.match(await page.locator('.abh-cleanup').textContent(), /1 revision · 100 bytes before compression/);
  assert.match(await page.locator('.abh-cleanup').textContent(), /25 bytes of compressed data/);
  assert.equal(await page.getByRole('button',{name:/Delete older revisions/}).isDisabled(),true);
  await page.getByLabel('Type DELETE to confirm').fill('DELETE');
  await page.getByRole('button',{name:/Delete older revisions/}).click();
  const posts=await page.evaluate(()=>calls.filter(x=>x.path.includes('/prune')).map(x=>JSON.parse(x.options.body)));
  assert.deepEqual(posts,[{through:7,confirm:false},{through:7,confirm:true,preview_token:'preview-1'}]);
  assert.equal(await page.getByRole('button',{name:/Revision 7/}).count(),0);
  assert.equal(await page.getByRole('button',{name:/Compare revision 8/}).count(),0);
  assert.match(await page.locator('.abh-change').innerText(),/earlier revision is no longer retained/);
}));

test('change windows render text and hex safely at the first changed byte',async()=>browser(async page=>{
  await page.evaluate(({revisions,changes})=>{
    window.historyPanel=AcomBackupHistory.mount(document.querySelector('#history'),{
      project:'fixture-project',agent:4,session:'session-a',
      request:async path=>path.includes('/revisions')?revisions:path.includes('/changes')?changes:{revision:9,before_revision:8,path:'session.jsonl',first_difference:40,old_bytes:120,new_bytes:140,before_start:32,after_start:32,before_hex:'6162633c7363726970743e',after_hex:'61626358595a'},
      recoverCommand:revision=>`recover --revision ${revision}`
    });
  },{revisions,changes});
  await page.getByRole('button',{name:'Review versions'}).click();
  await page.getByRole('button',{name:/Compare.*session.jsonl/}).click();
  const grid=page.locator('.abh-compare-grid');
  assert.deepEqual(await grid.locator('pre mark').allTextContents(),['<script>','XYZ']);
  assert.equal(await grid.locator('details[open]').count(),0);
  assert.doesNotMatch(await grid.innerText(),/6162633c7363726970743e/i);
  await grid.locator('details summary').first().click();
  const text=await page.locator('#history').innerText();
  assert.match(text,/Before.*byte 32.*After.*byte 32/s);
  assert.match(text,/6162633c7363726970743e/i);
  assert.equal(await page.locator('#history script').count(),0);
}));

test('append has no false prior comparison and uncertain cleanup does not retry',async()=>browser(async page=>{
  await page.evaluate(revisions=>{
    window.posts=[];
    window.historyPanel=AcomBackupHistory.mount(document.querySelector('#history'),{
      project:'fixture-project',agent:4,session:'session-a',
      request:async(path,options={})=>{
        if(path.includes('/revisions'))return revisions;
        if(path.includes('/changes'))return {items:[{id:4,revision:9,before_revision:9,path:'session.jsonl',kind:'append',first_difference:140,old_bytes:140,new_bytes:160,before_captured_at:1770000300,after_captured_at:1770000400},{id:5,revision:9,before_revision:9,path:'extra',kind:'added',first_difference:0,old_bytes:0,new_bytes:1,before_captured_at:1770000300,after_captured_at:1770000400}],has_more:false};
        if(path.includes('/prune')){posts.push(JSON.parse(options.body));if(posts.at(-1).confirm)throw Object.assign(new Error('Preview expired'),{status:409});return {through:7,latest_revision:9,versions:1,bytes:100,preview_token:'one-time'};}
      },recoverCommand:revision=>`recover --revision ${revision}`
    });
  },revisions);
  await page.getByRole('button',{name:'Review versions'}).click();
  await page.getByText(/Append · Revision 9 → 9/).waitFor();
  assert.equal(await page.getByRole('button',{name:/Compare revision 9/}).count(),0);
  assert.match(await page.locator('#history').innerText(),/earlier bytes were not retained/);
  await page.getByRole('button',{name:/Revision 7/}).click();
  await page.getByRole('button',{name:/Preview cleanup/}).click();
  await page.getByLabel('Type DELETE to confirm').fill('DELETE');
  await page.getByRole('button',{name:/Delete older revisions/}).click();
  await page.getByText(/Cleanup outcome unavailable/).waitFor();
  assert.equal(await page.evaluate(()=>posts.length),2);
  assert.equal(await page.getByRole('button',{name:/Delete older revisions/}).count(),0);
}));

test('populated and empty layouts fit narrow screens in both themes',async()=>browser(async page=>{
  await page.evaluate(({revisions,changes})=>{
    window.historyPanel=AcomBackupHistory.mount(document.querySelector('#history'),{
      project:'fixture-project',agent:4,session:'session-a',
      request:async path=>path.includes('/revisions')?revisions:changes,
      recoverCommand:revision=>`acom storage recover 4 session-a "$HOME/recovered" --revision ${revision}`
    });
  },{revisions,changes});
  await page.getByRole('button',{name:'Review versions'}).click();
  await page.getByRole('button',{name:/Revision 9/}).waitFor();
  if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'backup-history-desktop.png')});
  await page.setViewportSize({width:320,height:750});
  await page.evaluate(()=>document.documentElement.dataset.theme='dark');
  await page.waitForTimeout(220);
  if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'backup-history-mobile.png'),fullPage:true});
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
  await page.evaluate(async()=>{historyPanel.destroy();historyPanel=AcomBackupHistory.mount(document.querySelector('#history'),{project:'fixture-project',agent:4,session:'empty',request:async()=>({items:[],has_more:false,latest_revision:null}),recoverCommand:revision=>`recover ${revision}`});await historyPanel.open();});
  await page.getByText('No revisions available.').waitFor();
  if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'backup-history-empty-mobile.png')});
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
}));
