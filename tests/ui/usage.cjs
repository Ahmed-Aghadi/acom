const {
  test, assert, path, projectId, fixture, tokenFieldReport, reloadPage, visibleControl, openSidebar,
  selectText, holdRequest, manualPolling
} = require('./helpers.cjs');

test('opening Usage before the initial project response loads its history without waiting for a poll',async()=>fixture(async(page,data)=>{
  await manualPolling(page);
  const held=await holdRequest(page,url=>url.pathname==='/overview','GET');
  const status=page.locator('#overview-history-host p[role=status]');
  try{
    await page.reload();await held.started;
    await page.locator('[data-page=usage]').click();
    await status.waitFor();
    assert.equal(data.wireRequests.some(request=>request.url.startsWith('/metrics/projects?')),false);
  }finally{held.release();await held.remove();}
  await page.waitForFunction(()=>!refreshPending);
  await status.filter({hasText:/history records? loaded/}).waitFor({timeout:2000});
  const reads=data.wireRequests.filter(request=>request.url.startsWith('/metrics/projects?'));
  assert.equal(reads.length,1);
  assert.equal(new URL(reads[0].url,'http://fixture').searchParams.get('projects'),projectId(1));
}));

test('usage details show expired readings as unconfirmed and offer a status check',async()=>fixture(async(page,data)=> {
  data.settings.limits.usage={codex:{soft:null,hard:null}};
  data.usage=[{provider:'codex',win:'primary',used_pct:100,resets_at:Math.floor(Date.now()/1000)-60}];
  data.checks=[{provider:'codex',checked_at:1,next_check:Math.floor(Date.now()/1000)+30,error:'Provider unavailable'}];
  await reloadPage(page); await page.locator('[data-usage=codex]').click();
  assert.match(await page.locator('#usage-details').textContent(),/100%.*awaiting confirmation/s);
  assert.match(await page.locator('#usage-details').textContent(),/Provider unavailable/);
  await page.locator('[data-check-usage=codex]').click();
  await page.waitForFunction(()=>document.querySelector('#toast').textContent==='Usage check scheduled');
  assert.equal(data.requests.at(-1).url,'/usage/check');
}));

test('agent tokens distinguish unreported counts from measured zero in Overview and Details', async () => fixture(async (page,data) => {
  data.agents=[
    {id:1,project:projectId(1),name:'Starting worker',state:'working',token_usage_state:'unknown',total_tokens:null,fresh_in:null,cache_write:null,cache_read:null,output:null,token_usage_updated_at:null},
    {id:2,project:projectId(1),name:'Zero usage',state:'idle',token_usage_state:'final',total_tokens:0,fresh_in:0,cache_write:0,cache_read:0,output:0,token_usage_updated_at:1720000000},
  ];
  await manualPolling(page); await reloadPage(page);
  assert.match(await page.locator('[data-agent="1"]').textContent(),/Total tokens: —.*Not reported/);
  assert.match(await page.locator('[data-agent="1"]').textContent(),/context —/,'an absent context count is not measured zero');
  assert.match(await page.locator('[data-agent="2"]').textContent(),/Total tokens: 0.*Finalised/);
  await page.locator('[data-agent="1"] [data-action=details]').click();await page.locator('#agent-tabs-usage').click();
  await (await visibleControl(page,'#agent-field-total_tokens')).waitFor();
  assert.equal(await page.locator('dt[data-key="total_tokens"]').textContent(),'Total tokens');
  assert.equal(await page.locator('#agent-field-token_usage').textContent(),'Not reported');
  for(const key of ['total_tokens','fresh_in','cache_write','cache_read','output'])assert.equal(await page.locator(`#agent-field-${key}`).textContent(),'—',`${key} remains unavailable`);
  assert.equal(await page.locator('dt[data-key="token_usage_state"], dt[data-key="token_usage_updated_at"]').count(),0,'raw reporting metadata is not duplicated');
  await page.locator('#agent-dialog [data-close=agent-dialog]').click();
  await page.locator('[data-agent="2"] [data-action=details]').click();await page.locator('#agent-tabs-usage').click();
  await (await visibleControl(page,'#agent-field-total_tokens')).waitFor();
  assert.equal(await page.locator('#agent-field-token_usage').textContent(),'Finalised');
  for(const key of ['total_tokens','fresh_in','cache_write','cache_read','output'])assert.equal(await page.locator(`#agent-field-${key}`).textContent(),'0',`${key} can be an explicitly reported zero`);
}));

test('live token counts reconcile to reported totals and retain partial status without resetting selections', async () => fixture(async (page,data) => {
  const task='Review the synthetic example without replacing this selected task.';
  data.agents=[{id:1,project:projectId(1),name:'Worker',state:'working',task,token_usage_state:'provisional',total_tokens:null,fresh_in:1000,cache_write:2000,cache_read:3000,output:null,token_usage_updated_at:1720000000}];
  await manualPolling(page); await reloadPage(page);
  assert.match(await page.locator('[data-agent="1"]').textContent(),/Total tokens: —.*In progress \(provisional\)/,'known input alone does not invent a total');
  await page.locator('[data-agent="1"] [data-action=details]').click();await page.locator('#agent-tabs-usage').click();
  await (await visibleControl(page,'#agent-field-fresh_in')).waitFor();
  assert.equal(await page.locator('#agent-field-fresh_in').textContent(),'1,000');
  assert.equal(await page.locator('#agent-field-output').textContent(),'—');
  const selected=await selectText(page,'#agent-field-task');
  Object.assign(data.agents[0],{output:4,total_tokens:6004}); await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#agent-field-total_tokens').textContent(),'6,004');
  assert.equal(await page.locator('#agent-field-output').textContent(),'4');
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  assert.equal(await page.evaluate(()=>document.querySelector('#agent-field-task')===window.selectedNode),true);
  Object.assign(data.agents[0],{state:'idle',token_usage_state:'final',fresh_in:800,cache_write:1800,cache_read:2800,total_tokens:5404}); await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#agent-field-total_tokens').textContent(),'5,404','an authoritative total replaces the provisional value rather than accumulating it');
  assert.equal(await page.locator('#agent-field-token_usage').textContent(),'Finalised');
  assert.match(await page.locator('[data-agent="1"]').textContent(),/Total tokens: 5,404.*Finalised/);
  Object.assign(data.agents[0],{state:'crashed',token_usage_state:'partial',fresh_in:900,total_tokens:5504}); await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#agent-field-total_tokens').textContent(),'5,504');
  assert.equal(await page.locator('#agent-field-token_usage').textContent(),'Partial (incomplete)');
  assert.match(await page.locator('[data-agent="1"]').textContent(),/Total tokens: 5,504.*Partial \(incomplete\)/);
  assert.equal(await page.evaluate(()=>getSelection().toString()),task);
  assert.equal(await page.locator('dt[data-key="fresh_in"]').textContent(),'Fresh input');
  assert.equal(await page.locator('dt[data-key="cache_write"]').textContent(),'Cache writes');
  assert.equal(await page.locator('dt[data-key="cache_read"]').textContent(),'Cache reads');
}));

test('absent token metadata never invents a total from an incomplete breakdown', async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Incomplete worker',state:'paused',fresh_in:7,cache_write:0,output:3}];
  await manualPolling(page); await reloadPage(page);
  assert.match(await page.locator('[data-agent="1"]').textContent(),/Total tokens: —.*Not reported/);
  await page.locator('[data-agent="1"] [data-action=details]').click();await page.locator('#agent-tabs-usage').click(); await (await visibleControl(page,'#agent-field-total_tokens')).waitFor();
  assert.equal(await page.locator('#agent-field-total_tokens').textContent(),'—');
  assert.equal(await page.locator('#agent-field-fresh_in').textContent(),'7');
  assert.equal(await page.locator('#agent-field-cache_write').textContent(),'0');
  assert.equal(await page.locator('#agent-field-cache_read').textContent(),'—');
}));

test('per-field token evidence preserves zero and partial snapshots without inventing missing counts',async()=>fixture(async(page,data)=>{
  const evidence={total_tokens:tokenFieldReport(35,true),fresh_in:tokenFieldReport(0,true),cache_write:tokenFieldReport(0),cache_read:tokenFieldReport(null,true),output:tokenFieldReport(3,true)};
  data.agents=[{id:1,project:projectId(1),name:'Partial token worker',state:'working',task:'Synthetic task',token_usage_state:'partial',total_tokens:null,fresh_in:null,cache_write:0,cache_read:null,output:3,token_usage_last_total:{tokens:999,at:1720000000},token_usage_fields:evidence}];
  await manualPolling(page);await reloadPage(page);await page.locator('[data-action=details]').click();await page.locator('#agent-tabs-usage').click();await (await visibleControl(page,'#agent-field-fresh_in')).waitFor();
  assert.equal(await page.locator('#agent-field-token_usage').textContent(),'Partial (incomplete)');
  for(const [key,value]of Object.entries({total_tokens:'35',fresh_in:'0',cache_write:'0',cache_read:'—',output:'3'}))assert.equal(await page.locator(`#agent-field-${key}`).textContent(),value,key);
  assert.equal(await page.locator('#agent-field-fresh_in .last-known.refreshing').textContent(),'0');
  assert.match(await page.locator('#agent-field-fresh_in .token-value').getAttribute('aria-label'),/Last known fresh input.*Awaiting update/);
  assert.equal(await page.locator('#agent-field-output .refreshing:not(.last-known)').textContent(),'3','an observed current count can be awaiting a later update without being incomplete');
  assert.equal(await page.locator('#agent-field-cache_read .refreshing').count(),0,'a missing observation is not fabricated as a loading zero');
  assert.equal(await page.locator('#agent-field-cache_write .refreshing').count(),0,'freshness follows this field rather than the agent state');
  assert.doesNotMatch(await page.locator('#agent-field-total_tokens').textContent(),/999/,'obsolete aggregate metadata cannot override per-field evidence');
  data.agents[0].state='idle';for(const field of Object.values(evidence))field.awaiting_update=false;
  Object.assign(data.agents[0],{fresh_in:5,output:null});evidence.fresh_in=tokenFieldReport(5,false,1720000010);evidence.output=tokenFieldReport(7,false,1720000010);
  await page.evaluate(()=>refresh());assert.equal(await page.locator('#agent-field-fresh_in').textContent(),'5');assert.equal(await page.locator('#agent-field-output .last-known').textContent(),'7');assert.equal(await page.locator('#agent-details .refreshing').count(),0);
}));

test('last known token totals remain visible while a newer report is incomplete', async () => fixture(async (page,data) => {
  const task='Keep this synthetic task selected while token reports update.';
  data.agents=[{id:1,project:projectId(1),name:'Worker',state:'idle',task,token_usage_state:'final',total_tokens:1000,fresh_in:900,cache_write:0,cache_read:0,output:100,token_usage_fields:{total_tokens:tokenFieldReport(1000)}}];
  await manualPolling(page); await reloadPage(page);
  await page.locator('[data-agent="1"] [data-action=details]').click();await page.locator('#agent-tabs-usage').click();
  await (await visibleControl(page,'#agent-field-total_tokens')).waitFor();
  const selected=await selectText(page,'#agent-field-task');
  Object.assign(data.agents[0],{state:'working',token_usage_state:'provisional',total_tokens:null,fresh_in:1100,output:null,token_usage_fields:{total_tokens:tokenFieldReport(1000,true)}});
  await page.evaluate(()=>refresh());
  assert.match(await page.locator('[data-agent="1"]').textContent(),/Total tokens: 1,000/,'a missing current total does not erase the latest observed total');
  assert.equal(await page.locator('[data-agent="1"] .token-value.refreshing').textContent(),'1,000');
  assert.equal(await page.locator('#agent-field-total_tokens').textContent(),'1,000');
  assert.match(await page.locator('#agent-field-total_tokens .token-value').getAttribute('aria-label'),/Last known.*Awaiting update/);
  assert.equal(await page.locator('#agent-field-output').textContent(),'—','a field without an observed snapshot remains unavailable');
  assert.equal(await page.locator('#agent-field-fresh_in').textContent(),'1,100');
  assert.equal(await page.evaluate(()=>getSelection().toString()),selected);
  assert.equal(await page.evaluate(()=>document.querySelector('#agent-field-task')===window.selectedNode),true);
  await reloadPage(page);
  assert.equal(await page.locator('[data-agent="1"] .token-value.refreshing').textContent(),'1,000','the snapshot comes from the API, not an ephemeral page cache');
  await page.locator('[data-agent="1"] [data-action=details]').click();await page.locator('#agent-tabs-usage').click();
  await (await visibleControl(page,'#agent-field-total_tokens')).waitFor();
  await selectText(page,'#agent-field-task');
  Object.assign(data.agents[0],{total_tokens:1204,output:104,token_usage_fields:{total_tokens:tokenFieldReport(1204,true,1720000010)}});
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#agent-field-total_tokens').textContent(),'1,204');
  assert.doesNotMatch(await page.locator('[data-agent="1"]').textContent(),/Last known|Awaiting update/,'a live numeric report replaces the fallback');
  Object.assign(data.agents[0],{state:'idle',token_usage_state:'final',total_tokens:900,fresh_in:800,output:100,token_usage_fields:{total_tokens:tokenFieldReport(900,false,1720000020)}});
  await page.evaluate(()=>refresh());
  assert.equal(await page.locator('#agent-field-total_tokens').textContent(),'900','a lower authoritative total is not clamped to an earlier provisional snapshot');
  assert.match(await page.locator('[data-agent="1"]').textContent(),/Total tokens: 900.*Finalised/);
  assert.equal(await page.evaluate(()=>getSelection().toString()),task);
}));

for(const width of [375,320])test(`last known token totals and their update cue stay visible at ${width}px`, async () => fixture(async (page,data) => {
  data.agents=[{id:1,project:projectId(1),name:'Worker',state:'working',task:'Synthetic task',token_usage_state:'provisional',total_tokens:null,token_usage_fields:{total_tokens:tokenFieldReport(1000,true)}}];
  await manualPolling(page); await page.setViewportSize({width,height:812}); await reloadPage(page);
  const row=page.locator('[data-agent="1"]'); await row.scrollIntoViewIfNeeded();
  const geometry=await row.evaluate(row=>{
    const meta=[...row.querySelectorAll('.meta')].find(el=>el.textContent.startsWith('Total tokens:'));
    const note=meta.querySelector('.token-value'),number=document.createRange(); number.selectNodeContents(note);
    const rect=el=>{const r=el.getBoundingClientRect(); return {left:r.left,right:r.right,top:r.top,bottom:r.bottom};};
    return {meta:rect(meta),number:rect(number),note:rect(note),text:meta.textContent,title:note.title,pageWidth:document.documentElement.scrollWidth};
  });
  assert.match(geometry.text,/Total tokens: 1,000/);
  assert.match(geometry.title,/Last known total at/,'the observed timestamp is available without widening the card');
  for(const key of ['number','note']) {
    assert.ok(geometry[key].left>=geometry.meta.left-1&&geometry[key].right<=geometry.meta.right+1,`${key} is not horizontally clipped`);
    assert.ok(geometry[key].top>=geometry.meta.top-1&&geometry[key].bottom<=geometry.meta.bottom+1,`${key} is not vertically clipped`);
  }
  assert.ok(geometry.pageWidth<=width,'the total and cue do not widen the page');
  await page.emulateMedia({reducedMotion:'reduce'});
  assert.equal(await row.locator('.token-value').evaluate(node=>getComputedStyle(node).animationName),'none','reduced-motion users retain a static freshness cue');
}));

test('turn accounting shows partial coverage and records owner revisions',async()=>fixture(async(page)=>{
  let revision;
  await page.route('**/cost?*',route=>route.fulfill({json:{items:[{agent:1,launcher:0,turns:3,wakes:1,measured:2,total_tokens:12500,weighted_turns:0,output:80,output_samples:1}],total:1}}));
  await page.route('**/model-notes**',route=>{
    if(route.request().method()==='POST')revision=route.request().postDataJSON().entry;
    return route.fulfill({json:{items:revision?[{...revision,id:1,at:100}]:[],total:revision?1:0}});
  });
  await page.locator('[data-page=usage]').click();await page.locator('#cost-open').click();
  const dialog=page.locator('#cost-dialog');
  await dialog.locator('.cost-row summary').click();
  assert.match(await dialog.locator('#cost-results').innerText(),/2\/3/);
  for(const width of [1280,375]){
    await page.setViewportSize({width,height:850});
    if(process.env.ACOM_UI_SCREENSHOT_DIR)await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'cost-'+width+'.png')});
    assert.ok(await dialog.evaluate(e=>e.scrollWidth<=e.clientWidth+1));
  }
  await dialog.locator('#cost-notes summary').click();
  const form=dialog.locator('#cost-note-form');
  await form.locator('[name=model]').fill('example');await form.locator('[name=weight]').fill('1.5');
  await form.locator('button').click();
  await dialog.locator('#cost-revisions .bulk-item').waitFor();
  assert.equal(revision.weight,1.5);
}));

test('turn accounting pages forward and back without losing a failed page, and restarts a stale snapshot',async()=>fixture(async(page)=>{
  let failed=true,stale=false,fresh=0;
  await page.route('**/cost?*',route=>{
    const params=new URL(route.request().url()).searchParams,second=params.has('before');
    if(second&&failed){failed=false;return route.fulfill({status:503,json:{error:'Temporarily unavailable'}});}
    if(second&&stale){stale=false;fresh++;return route.fulfill({status:409,json:{error:'collection changed; restart paging without a cursor'}});}
    return route.fulfill({json:{items:[{agent:second?2:1,turns:1,wakes:0,measured:1,total_tokens:second?200:100+fresh,weighted_turns:0}],total:2,has_more:!second,next_before:second?null:8,through:9,revision:'rev'+fresh}});
  });
  await page.locator('[data-page=usage]').click();await page.locator('#cost-open').click();
  const results=page.locator('#cost-results'),next=page.locator('#cost-next'),prev=page.locator('#cost-prev');
  await results.getByText('Agent #1').waitFor();
  await next.click();await page.locator('#cost-status').filter({hasText:'Temporarily unavailable'}).waitFor();
  assert.match(await results.innerText(),/Agent #1/);
  assert.equal(await next.isVisible(),true);
  await next.click();await results.getByText('Agent #2').waitFor();
  assert.equal(await prev.isVisible(),true);
  await prev.click();await results.getByText('Agent #1').waitFor();
  stale=true;await next.click();
  await page.locator('#cost-status').filter({hasText:'Report changed'}).waitFor();
  assert.match(await results.innerText(),/Agent #1/);
  assert.equal(await prev.isHidden(),true);
  assert.equal(await next.isVisible(),true);
}));

for(const [width,theme] of [[320,'dark'],[390,'light'],[1280,'dark'],[1560,'light']])test('usage range drafts in project and agent views at '+width+'px',async()=>fixture(async(page,data)=>{
  await manualPolling(page);
  data.agents=[{id:1,project:projectId(1),name:'Documentation',state:'idle',task:'Review the examples'}];
  await page.setViewportSize({width,height:930});await page.emulateMedia({colorScheme:theme});await reloadPage(page);
  const reads=[];
  await page.route(/\/metrics(?:\/projects)?\?/,async route=>{
    const url=new URL(route.request().url()),params=url.searchParams;
    const from=Number(params.get('from')),to=Number(params.get('to'));
    reads.push({url,from,to});
    const items=Array.from({length:36},(_,i)=>{
      const at=from+Math.floor(i*(to-from)/36);
      const point={observed_at:at,value_observed_at:at,value:{kind:'counter',value:String(15200+i*700+Math.floor(i/9)*15000)},quality:'final'};
      return {id:i+1,series:{entity:'agent:1',metric:'total_tokens',kind:'counter'},project:projectId(1),origin:{id:'sample-origin'},envelope:{first:point,last:point,minimum:point,maximum:point,qualities:['final']}};
    });
    await route.fulfill({json:{items,range:{from,to},next:null}});
  });
  const project=page.locator('#overview-history-host'),agent=page.locator('#agent-history-host');
  await openSidebar(page);await page.locator('[data-page=usage]').click();
  for(const host of [project,agent]){
    if(host===agent){
      await openSidebar(page);await page.locator('[data-page=overview]').click();
      await page.locator('[data-action=details]').first().click();await page.locator('#agent-tabs-usage').click();
    }
    const plot=host.locator('svg'),apply=host.getByRole('button',{name:'Zoom to range'});
    await plot.waitFor();await plot.evaluate(el=>el.scrollIntoView({block:'center'}));
    const bounds=await plot.boundingBox(),y=bounds.y+100;
    assert.ok(bounds.width<=width&&bounds.x>=0&&bounds.x+bounds.width<=width+1,'the plot fits in the visible viewport');
    const loaded=reads.length;
    const filters=host.getByRole('button',{name:'History filters',exact:true});
    if(width<600){
      assert.ok(await filters.isVisible(),'phone filters use a disclosure above the plot');
      assert.ok(!await host.getByLabel('Time range',{exact:true}).isVisible());
      assert.ok(await host.getByRole('button',{name:'Refresh',exact:true}).isVisible());
      await filters.click();assert.ok(await host.getByLabel('Time range',{exact:true}).isVisible());
      await filters.click();await plot.evaluate(el=>el.scrollIntoView({block:'center'}));
    }else assert.ok(!await filters.isVisible());
    await page.mouse.move(bounds.x+bounds.width*.4,y);await page.mouse.down();await page.mouse.move(bounds.x+bounds.width*.8,y,{steps:5});await page.mouse.up();
    await apply.waitFor();
    const stamp=await host.getByLabel('Selection start').inputValue();
    await page.evaluate(()=>refresh());
    assert.equal(await host.getByLabel('Selection start').inputValue(),stamp);
    assert.equal(reads.length,loaded,'a draft is local until the owner applies it');
    assert.ok(await host.evaluate(el=>el.scrollWidth<=el.clientWidth+1),'labels and controls stay inside their chart');
    if(process.env.ACOM_UI_SCREENSHOT_DIR){
      await plot.evaluate(el=>el.scrollIntoView({block:'center'}));
      await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR,'range-'+(host===project?'project':'agent')+'-'+width+'.png'),fullPage:host===project});
    }
    await apply.click();
    await host.getByRole('status').filter({hasText:/history records loaded/}).waitFor();
    assert.equal(reads.length,loaded+1,'one request for the applied interval');
    const {url,from,to}=reads.at(-1);
    assert.equal(url.pathname,host===project?'/metrics/projects':'/p/'+projectId(1)+'/metrics');
    assert.ok(from<to&&from>reads[loaded-1].from&&to<reads[loaded-1].to);
    assert.equal(await host.getByLabel('Time range',{exact:true}).inputValue(),'custom');
    assert.ok(await host.evaluate(el=>el.scrollWidth<=el.clientWidth+1),'custom dates fit the available width');
    if(host===agent){
      await host.getByRole('button',{name:'Select range',exact:true}).click();
      await host.getByLabel('Selection start').press('Escape');
      assert.equal(await page.locator('#agent-dialog').isVisible(),true,'Escape cancels the range without closing agent details');
    }
  }
  assert.equal(data.requests.length,0,'range selection never changes recorded data');
}));
