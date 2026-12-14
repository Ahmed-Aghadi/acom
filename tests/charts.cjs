// Isolated browser tests for the first-party renderer. No server or provider calls.
const {test}=require('node:test');
const assert=require('node:assert/strict');
const path=require('node:path');
const { browserName: engine, launchBrowser } = require('./browser.cjs');
const asset=path.join(__dirname,'../src/charts.js');

function sample(id,at,value,extra={}) {
  const point={observed_at:at,value_observed_at:value===null?null:at,value:value===null?null:{kind:'counter',value},quality:value===null?'unknown':'final'};
  return {id,series:{entity:'agent:1',metric:'total_tokens',kind:'counter'},origin:{id:'origin-a',source_instance:'installation-a',imported_at:null},envelope:{first:point,last:point,minimum:value===null?null:point,maximum:value===null?null:point,observations:1,qualities:[point.quality],has_gap:value===null,has_correction:false,checkpoint:false,resolution_secs:0,sampled_at:at},crosses_range:false,...extra};
}
async function browserTest(run,options={}) {
  const browser=await launchBrowser();
  try {
    const page=await browser.newPage({viewport:{width:1100,height:800},...options});
    if(process.env.ACOM_UI_TIMEOUT)page.setDefaultTimeout(Number(process.env.ACOM_UI_TIMEOUT));
    await page.setContent('<meta name="viewport" content="width=device-width, initial-scale=1"><div id="chart" style="width:900px"></div>');
    await page.addScriptTag({path:path.join(__dirname,'../src/ui-navigation.js')});
    await page.addScriptTag({path:asset});
    await run(page);
  }
  finally {await browser.close();}
}

test('counter point text and scaling remain exact above JavaScript precision, with safe labels',async()=>browserTest(async page=>{
  const rows=[sample(1,110,'18446744073709551614'),sample(2,190,'18446744073709551615')];
  rows[0].series.entity='<img src=x onerror="window.injected=true">';rows[1].series.entity=rows[0].series.entity;
  await page.evaluate(rows=>{window.chart=acomCharts.mount(document.querySelector('#chart'),{samples:rows,range:{from:100,to:200},scope:'all'});},rows);
  const plot=page.locator('#chart svg');await plot.focus();await plot.press('Home');
  assert.match(await page.locator('.acom-chart-readout').innerText(),/18,446,744,073,709,551,614/);
  await plot.press('End');assert.match(await page.locator('.acom-chart-readout').innerText(),/18,446,744,073,709,551,615/);
  assert.equal(await page.locator('.acom-chart-readout').getAttribute('aria-live'),'polite');
  const ticks=await plot.getByRole('group',{name:'Value axis'}).locator('text').evaluateAll(nodes=>nodes.map(node=>({label:node.textContent,left:node.getBBox().x})));
  assert.deepEqual(ticks.map(tick=>tick.label),['18,446,744,073,709,551,615','18,446,744,073,709,551,614']);
  assert.ok(ticks.every(tick=>tick.left>=0),'the whole counter label fits inside the plot');
  const times=await plot.getByRole('group',{name:'Time axis'}).locator('text').evaluateAll(nodes=>nodes.map(node=>{const {x,width}=node.getBBox();return {x,width};}));
  assert.ok(times.every((tick,i)=>i===0||tick.x>times[i-1].x+times[i-1].width),'time labels remain separate when long values widen the margin');
  const ys=await plot.locator('g').first().locator('circle').evaluateAll(nodes=>nodes.map(node=>Number(node.getAttribute('cy'))));
  assert.ok(Math.abs(ys[0]-ys[1])>100,'a one-token change is visible despite the large absolute count');
  assert.equal(await page.locator('#chart img').count(),0);assert.equal(await page.evaluate(()=>window.injected),undefined);
  assert.equal(await page.locator('.acom-chart-empty').isVisible(),false);
}));

test('project summaries distinguish missing counters from zero and scope subtotals from the plotted interval',async()=>browserTest(async page=>{
  await page.evaluate(()=>{
    const project='sample-id';
    window.chart=acomCharts.mount(document.querySelector('#chart'),{
      projects:[{id:project,name:'Demo'}],
      summaries:[{project,values:{total_tokens:{known_subtotal:null,quality:'unknown'}}}]
    });
  });
  const summary=page.locator('.acom-chart-summary');
  assert.equal(await summary.innerText(),'Demo · Total tokens · Subtotal unavailable');
  await page.evaluate(()=>chart.update({summaries:[
    {project:'sample-id',values:{total_tokens:{known_subtotal:'0',quality:'partial',unknown_series:2,corrections:1}}},
    {project:'second-id',values:{total_tokens:{known_subtotal:'18446744073709551615',quality:'final'}}}
  ]}));
  const text=await summary.innerText();
  assert.match(text,/sample-id.*Known subtotal 0.*partial.*2 unknown series.*1 correction/);
  assert.match(text,/second-id.*18,446,744,073,709,551,615.*final/);
  assert.match(text,/all time/i);
}));

test('unknown samples break lines and project or origin boundaries are not joined',async()=>browserTest(async page=>{
  const rows=[sample(1,110,'10'),sample(2,140,null),sample(3,170,'12'),sample(4,180,'15',{project:'project-b'}),sample(5,190,'20',{origin:{id:'origin-b',source_instance:'installation-b',imported_at:150}})];
  rows[2].envelope.has_correction=true;
  await page.evaluate(rows=>{window.chart=acomCharts.mount(document.querySelector('#chart'),{samples:rows,range:{from:100,to:200},scope:'all'});},rows);
  assert.equal(await page.locator('.acom-chart-legend li').count(),3);
  const paths=await page.locator('#chart path').evaluateAll(nodes=>nodes.map(node=>node.getAttribute('d')));
  assert.ok(paths.every(value=>!value.includes(' L')),'no path interpolates across the unknown observation');
  await page.locator('#chart svg').focus();await page.locator('#chart svg').press('ArrowRight');await page.locator('#chart svg').press('ArrowRight');
  assert.match(await page.locator('.acom-chart-readout').innerText(),/correction/);
}));

test('coalesced source coverage is visible without pretending known endpoints are unknown',async()=>browserTest(async page=>{
  const rows=[sample(1,110,'10'),sample(2,150,'12'),sample(3,190,'14')];
  rows[1].envelope.coverage_gap=true;
  await page.evaluate(rows=>{window.chart=acomCharts.mount(document.querySelector('#chart'),{samples:rows,range:{from:100,to:200},scope:'all'});},rows);
  const paths=await page.locator('#chart path').evaluateAll(nodes=>nodes.map(node=>node.getAttribute('d')));
  assert.ok(paths.every(value=>!value.includes(' L')),'an omitted interval is not drawn as a continuous line');
  await page.locator('#chart svg').focus();await page.locator('#chart svg').press('Home');await page.locator('#chart svg').press('ArrowRight');
  const text=await page.locator('.acom-chart-readout').innerText();
  assert.match(text,/12 · final/);assert.match(text,/Intermediate observations were not recorded/);assert.doesNotMatch(text,/contains unavailable data/);
}));

test('live updates preserve chart focus and user zoom, with keyboard reset and follow',async()=>browserTest(async page=>{
  await page.evaluate(rows=>{window.ranges=[];window.chart=acomCharts.mount(document.querySelector('#chart'),{samples:rows,range:{from:100,to:200},scope:'recorded_here',onRangeChange:range=>ranges.push(range)});},[sample(1,140,'10'),sample(2,160,'20')]);
  const plot=page.locator('#chart svg');await plot.focus();
  await plot.evaluate(node=>{window.previousPoint=node.querySelector('circle');chart.update({loading:true});});
  assert.equal(await plot.evaluate(node=>node.querySelector('circle')===previousPoint),true,'loading alone preserves the existing plot');
  assert.equal(await page.locator('.acom-chart').getAttribute('aria-busy'),'true');
  await plot.press('+');
  assert.deepEqual(await page.evaluate(()=>ranges.at(-1)),{from:125,to:175});
  await page.evaluate(row=>chart.update({samples:[row],loading:true}),sample(3,150,'30'));
  assert.equal(await page.evaluate(()=>document.activeElement===document.querySelector('#chart svg')),true);
  await plot.press('-');assert.deepEqual(await page.evaluate(()=>ranges.at(-1)),{from:100,to:200});
  await plot.press('0');assert.equal(await page.evaluate(()=>ranges.at(-1)),null);
  await plot.press('f');assert.equal(await page.getByRole('button',{name:'Follow latest',exact:true}).getAttribute('aria-pressed'),'true');
  await page.evaluate(()=>chart.destroy());assert.equal(await page.locator('#chart').innerHTML(),'');
}));

test('panel is lazy and bounded, merges explicit pages once, and does not poll without follow',async()=>browserTest(async page=>{
  await page.evaluate(rows=>{
    window.requests=[];window.panel=acomCharts.createPanel(document.querySelector('#chart'),{project:'project-a',projects:[{id:'project-a',name:'Sample'}],current:()=>true,request:async(path,options)=>{requests.push({path,options});const paging=new URL(path,'http://fixture').searchParams.has('cursor');return {items:paging?rows:rows.slice(0,1),summaries:[],next:paging?null:{page:1}};}});
  },[sample(1,Math.floor(Date.now()/1000)-30,'10'),sample(2,Math.floor(Date.now()/1000)-10,'20')]);
  assert.equal(await page.evaluate(()=>requests.length),0);
  await page.locator('#chart > details > summary').click();await page.waitForFunction(()=>document.querySelector('#chart p[role=status]').textContent.includes('1 history record loaded'));
  assert.equal(await page.evaluate(()=>requests.length),1);
  await page.getByRole('button',{name:'Load more',exact:true}).click();await page.waitForFunction(()=>document.querySelector('#chart p[role=status]').textContent.includes('2 history records loaded'));
  await page.evaluate(()=>panel.refresh());assert.equal(await page.evaluate(()=>requests.length),2);
  const request=await page.evaluate(()=>requests[1]);const params=new URL(request.path,'http://fixture').searchParams;
  assert.equal(params.get('order'),'desc');assert.equal(params.get('limit'),'100');assert.equal(params.get('max_bytes'),'16000');assert.equal(params.get('projects'),'project-a');assert.deepEqual(JSON.parse(params.get('cursor')),{page:1});
  await page.evaluate(()=>panel.destroy());
}));

test('follow polling rechecks the active chart at the frame and stops on teardown',async()=>browserTest(async page=>{
  await page.evaluate(row=>{
    window.reads=0;window.visible=true;
    window.setInterval=(run,ms)=>{if(ms===5000)window.tickChart=run;return 1;};
    window.panel=acomCharts.createPanel(document.querySelector('#chart'),{
      project:'a',projects:[{id:'a',name:'A'}],current:()=>window.visible,
      request:async()=>{window.reads++;return {items:[row]};},
    });
  },sample(1,Math.floor(Date.now()/1000)-20,'10'));
  await page.locator('#chart > details > summary').click();
  await page.getByRole('button',{name:'Follow latest'}).click();
  await page.waitForFunction(()=>reads===2);
  const counts=await page.evaluate(async()=>{
    let now=Date.now();
    Date.now=()=>now;
    now+=6000;
    tickChart();window.visible=false;
    await new Promise(requestAnimationFrame);
    const hidden=reads;
    window.visible=true;tickChart();
    await new Promise(requestAnimationFrame);
    const active=reads;
    now+=6000;
    tickChart();panel.destroy();
    await new Promise(requestAnimationFrame);
    return {hidden,active,destroyed:reads};
  });
  assert.deepEqual(counts,{hidden:2,active:3,destroyed:3});
}));

test('changing a chart range during a read honors the new range and a failed metric change clears old values',async()=>browserTest(async page=>{
  const row=sample(1,Math.floor(Date.now()/1000)-60,'18');
  await page.evaluate(()=>{
    window.pending=[];
    window.panel=acomCharts.createPanel(document.querySelector('#chart'),{project:'a',projects:[{id:'a',name:'A'}],request:path=>new Promise((resolve,reject)=>pending.push({path,resolve,reject}))});
  });
  const status=page.locator('p[role=status]');
  await page.locator('#chart > details > summary').click();
  await page.waitForFunction(()=>pending.length===1);
  await page.evaluate(row=>pending[0].resolve({items:[row]}),row);
  await page.getByRole('button',{name:'Follow latest'}).click();
  await page.waitForFunction(()=>pending.length===2);
  await page.getByRole('button',{name:'Zoom in'}).click();
  await page.waitForFunction(()=>pending.length===3);
  const bounds=await page.evaluate(()=>pending.slice(1).map(item=>{const p=new URL(item.path,'http://fixture').searchParams;return p.get('to')-p.get('from');}));
  assert.ok(bounds[1]<bounds[0]);
  await page.evaluate(row=>{pending[2].resolve({items:[row]});pending[1].resolve({items:[]});},row);
  await page.waitForFunction(()=>document.querySelector('p[role=status]').textContent==='1 history record loaded.');
  assert.equal(await page.getByRole('button',{name:'Follow latest'}).getAttribute('aria-pressed'),'false');
  await page.getByLabel('Metric',{exact:true}).selectOption('output');
  await page.waitForFunction(()=>pending.length===4);
  assert.equal(await page.locator('.acom-chart-panel').count(),0);
  await page.evaluate(()=>pending[3].reject(new Error('Unavailable history')));
  await page.waitForFunction(()=>document.querySelector('p[role=status]').textContent==='Unavailable history');
  assert.equal(await page.locator('.acom-chart').getAttribute('aria-busy'),'false');
  await page.getByLabel('Source',{exact:true}).selectOption('account');
  await page.waitForFunction(()=>pending.length===5);
  await page.evaluate(()=>pending[4].reject(new Error('Account readings are unavailable')));
  await page.waitForFunction(()=>document.querySelector('p[role=status]').textContent==='Account readings are unavailable');
  assert.equal(await status.textContent(),'Account readings are unavailable');
  await page.evaluate(()=>panel.destroy());
}));

test('panel ignores stale project responses and recovers after becoming inactive during a request',async()=>browserTest(async page=>{
  await page.evaluate(()=>{window.pending=[];window.visible=true;window.panel=acomCharts.createPanel(document.querySelector('#chart'),{project:'project-a',projects:[{id:'project-a',name:'A'},{id:'project-b',name:'B'}],current:()=>visible,request:path=>new Promise(resolve=>pending.push({path,resolve}))});});
  await page.locator('#chart > details > summary').click();await page.waitForFunction(()=>pending.length===1);
  await page.evaluate(()=>{panel.updateContext({project:'project-b'});panel.refresh();});await page.waitForFunction(()=>pending.length===2);
  await page.evaluate(row=>pending[1].resolve({items:[row],next:null}),sample(1,Math.floor(Date.now()/1000)-10,'20',{project:'project-b'}));
  await page.waitForFunction(()=>document.querySelector('.acom-chart-legend')?.textContent.includes('project-'));
  await page.evaluate(row=>pending[0].resolve({items:[row],next:null}),sample(1,Math.floor(Date.now()/1000)-10,'99',{project:'project-a'}));
  await page.locator('#chart svg').focus();await page.locator('#chart svg').press('Home');assert.match(await page.locator('.acom-chart-readout').innerText(),/project-b/);assert.doesNotMatch(await page.locator('.acom-chart-readout').innerText(),/project-a/);
  await page.getByRole('button',{name:'Refresh',exact:true}).click();await page.waitForFunction(()=>pending.length===3);
  await page.evaluate(row=>{visible=false;pending[2].resolve({items:[row],next:null});},sample(2,Math.floor(Date.now()/1000)-5,'25',{project:'project-b'}));
  await page.waitForFunction(()=>document.querySelector('.acom-chart').getAttribute('aria-busy')==='false');
  await page.evaluate(()=>{visible=true;void panel.refresh();});await page.waitForFunction(()=>pending.length===4);
  await page.evaluate(row=>pending[3].resolve({items:[row],next:null}),sample(3,Math.floor(Date.now()/1000)-2,'30',{project:'project-b'}));
  await page.waitForFunction(()=>!document.querySelector('.acom-chart').classList.contains('acom-chart-loading'));
  await page.evaluate(()=>panel.destroy());
}));

test('removing the project selected in history discards its draft and reads the new selection',async()=>browserTest(async page=>{
  await page.evaluate(row=>{
    window.reads=[];
    window.panel=acomCharts.createPanel(document.querySelector('#chart'),{
      standalone:true,project:'a',projects:[{id:'a',name:'A'},{id:'b',name:'B'}],
      request:async path=>{reads.push(path);return {items:[row]};}
    });
  },sample(1,Math.floor(Date.now()/1000)-30,'19'));
  await page.getByLabel('Projects',{exact:true}).selectOption('b');
  await page.getByRole('button',{name:'Select range',exact:true}).click();
  await page.evaluate(()=>{panel.updateContext({projects:[{id:'a',name:'A'}]});return panel.refresh();});
  assert.equal(await page.getByLabel('Projects',{exact:true}).inputValue(),'a');
  assert.equal(await page.getByLabel('Selection start').isVisible(),false);
  assert.equal(new URL(await page.evaluate(()=>reads.at(-1)),'http://fixture').searchParams.get('projects'),'a');
}));

test('maintenance previews remain bound to their project when context changes before confirmation',async()=>browserTest(async page=>{
  await page.evaluate(()=>{window.calls=[];window.preview=null;window.panel=acomCharts.createPanel(document.querySelector('#chart'),{project:'project-a',projects:[{id:'project-a',name:'A'},{id:'project-b',name:'B'}],current:()=>true,request:async(path,options)=>{calls.push({path,options});if(options?.method==='POST')return new Promise(resolve=>preview=resolve);return {items:[],next:null};}});});
  await page.locator('#chart > details > summary').click();
  await page.getByLabel('Origins', {exact:false}).selectOption('all');await page.getByText('Manage stored history',{exact:true}).click();await page.getByRole('button',{name:'Preview clear',exact:true}).click();await page.waitForFunction(()=>preview!==null);
  await page.evaluate(()=>{panel.updateContext({project:'project-b'});preview({result:{removed:1,skipped_boundary:0}});});
  await page.waitForTimeout(30);
  const posts=await page.evaluate(()=>calls.filter(call=>call.options?.method==='POST'));
  assert.equal(posts.length,1);assert.equal(posts[0].path,'/p/project-a/metrics/maintenance');assert.equal(JSON.parse(posts[0].options.body).action,'preview_clear');
  await page.evaluate(()=>panel.destroy());
}));

test('narrow charts show the entire time span, preserving keyboard inspection and readable labels',async()=>browserTest(async page=>{
  await page.setViewportSize({width:390,height:800});
  await page.evaluate(rows=>{
    document.documentElement.dataset.theme='dark';
    document.documentElement.style.cssText='--bg:#141416;--panel:#1b1b1e;--ink:#eeeef0;--muted:#a0a1ab;--line:#34343a;--accent:#9aafff';
    document.body.style.margin='16px';document.querySelector('#chart').style.width='100%';
    window.chart=acomCharts.mount(document.querySelector('#chart'),{samples:rows,range:{from:100,to:200}});
  },[sample(1,110,'10'),sample(2,190,'20')]);
  const region=page.getByRole('region',{name:/total tokens chart/i});
  const dimensions=await region.evaluate(item=>{
    const plot=item.querySelector('svg');
    return {width:item.clientWidth,scroll:item.scrollWidth,page:document.documentElement.scrollWidth,viewport:innerWidth,
      label:parseFloat(getComputedStyle(plot.querySelector('text')).fontSize)*plot.getBoundingClientRect().width/plot.viewBox.baseVal.width};
  });
  assert.ok(dimensions.scroll<=dimensions.width+1,'ordinary phone plots fit without horizontal scrolling');
  assert.ok(dimensions.page<=dimensions.viewport);
  assert.ok(dimensions.label>=12);
  const plot=page.locator('#chart svg');await plot.focus();await plot.press('Home');
  assert.match(await page.locator('.acom-chart-readout').innerText(),/10 · final/);
  const markerIsVisible=()=>region.evaluate(item=>{const bounds=item.getBoundingClientRect(),marker=item.querySelector('svg>g:nth-child(2)>circle').getBoundingClientRect();return marker.left>=bounds.left&&marker.right<=bounds.right;});
  const pageY=await page.evaluate(()=>scrollY);
  await plot.press('End');assert.equal(await markerIsVisible(),true,'End reveals its selected point inside the chart only');
  assert.match(await page.locator('.acom-chart-readout').innerText(),/20 · final/);
  await plot.press('Home');assert.equal(await markerIsVisible(),true,'Home reveals the first point again');
  await plot.press('ArrowRight');assert.equal(await markerIsVisible(),true);
  await plot.press('ArrowLeft');assert.equal(await markerIsVisible(),true);
  assert.equal(await page.evaluate(()=>scrollY),pageY,'keyboard inspection does not move the page');
  const dark=await plot.locator('path').evaluate(item=>getComputedStyle(item).stroke);
  await page.evaluate(()=>{document.documentElement.dataset.theme='light';document.documentElement.style.setProperty('--accent','#365ce5');});
  assert.notEqual(await plot.locator('path').evaluate(item=>getComputedStyle(item).stroke),dark,'series colors follow the current theme without replacing the plot');
}));

test('wide charts bound plot height and text size without changing pointer inspection coordinates',async()=>browserTest(async page=>{
  await page.evaluate(rows=>{
    document.body.style.margin='0';document.querySelector('#chart').style.width='100%';
    window.chart=acomCharts.mount(document.querySelector('#chart'),{samples:rows,range:{from:100,to:200}});
  },[sample(1,110,'10'),sample(2,190,'20')]);
  const plot=page.locator('#chart svg');
  for(const width of [1600,2600]){
    await page.setViewportSize({width,height:1000});
    const dimensions=await plot.evaluate(item=>({height:item.getBoundingClientRect().height,label:parseFloat(getComputedStyle(item.querySelector('text')).fontSize)*item.getBoundingClientRect().width/item.viewBox.baseVal.width,page:document.documentElement.scrollWidth,viewport:innerWidth}));
    assert.ok(dimensions.height<=380.5);assert.ok(dimensions.label>=12&&dimensions.label<=18);assert.ok(dimensions.page<=dimensions.viewport);
    const bounds=await plot.boundingBox();
    await page.mouse.move(bounds.x+bounds.width*.19,bounds.y+bounds.height/2);assert.match(await page.locator('.acom-chart-readout').innerText(),/10 · final/);
    await page.mouse.move(bounds.x+bounds.width*.89,bounds.y+bounds.height/2);assert.match(await page.locator('.acom-chart-readout').innerText(),/20 · final/);
  }
}));

const dayStart=Date.UTC(2026,0,7,8)/1000;
const historyRange={from:dayStart,to:dayStart+3600};
async function rangeFixture(page) {
  await page.evaluate(({rows,range})=>{
    document.body.style.margin='14px';
    const host=document.querySelector('#chart');host.style.width='100%';
    window.changes=[];
    window.chart=acomCharts.mount(host,{samples:rows,range,onRangeChange:r=>changes.push(r)});
  },{rows:Array.from({length:60},(_,i)=>sample(i+1,dayStart+i*60,String(i*240+Math.floor(i/10)*800))),range:historyRange});
  const plot=page.locator('#chart svg'),box=await plot.boundingBox();
  const line=await plot.getByRole('group',{name:'Value axis'}).locator('line').first().boundingBox();
  const x=portion=>line.x+portion*line.width,y=box.y+box.height*.46;
  return {plot,x,y,apply:page.getByRole('button',{name:'Zoom to range'}),select:page.getByRole('button',{name:'Select range',exact:true}),
    band:plot.locator('[data-range-band]'),start:page.getByLabel('Selection start'),end:page.getByLabel('Selection end')};
}

test('reverse drags preview the interval immediately, allow resizing and keep exact edits through redraws',async()=>browserTest(async page=>{
  const {x,y,plot,band,start,end,apply}=await rangeFixture(page);
  await page.mouse.move(x(.75),y);await page.mouse.down();await page.mouse.move(x(.25),y,{steps:5});
  assert.ok(await band.isVisible(),'show the interval before pointerup');
  const interval=await end.evaluate(node=>node.valueAsNumber)-await start.evaluate(node=>node.valueAsNumber);
  assert.ok(Math.abs(interval/1000-1800)<6,'half a plot within one CSS pixel');
  assert.match(await page.locator('.acom-chart-range').innerText(),/· (29m 5[5-9]s|30m( [1-5]s)?) selected/);
  await page.mouse.up();
  assert.deepEqual(await page.evaluate(()=>changes),[],'the draft does not fetch a new range');
  const prior=await end.inputValue();
  await page.mouse.move(x(.25),y);await page.mouse.down();await page.mouse.move(x(.42),y,{steps:4});await page.mouse.up();
  assert.equal(await end.inputValue(),prior);
  assert.ok((await start.inputValue()).startsWith('2026-01-07T08:25'));
  await start.fill('2026-01-07T08:38:12');await start.focus();
  await page.evaluate(range=>chart.update({range:{from:range.from+3,to:range.to+3},loading:true}),historyRange);
  assert.equal(await start.inputValue(),'2026-01-07T08:38:12');
  assert.ok(await start.evaluate(node=>node===document.activeElement));
  await end.fill('2026-01-07T08:15:01');assert.ok(await apply.isDisabled(),'reject a reversed typed range');
  await end.fill('2026-01-07T08:47:01');await apply.click();
  assert.deepEqual(await page.evaluate(()=>changes),[{from:dayStart+38*60+12,to:dayStart+47*60+1}]);
  assert.ok(!await band.isVisible());
  await plot.press('0');assert.equal(await page.evaluate(()=>changes.at(-1)),null);
  await page.getByRole('button',{name:'Select range',exact:true}).click();await start.press('Escape');
  assert.ok(!await start.isVisible());assert.equal(await page.evaluate(()=>changes.length),2);
},{timezoneId:"UTC"}));

for(const width of [320,390])test('touch range endpoints, handles and page scrolling at '+width+'px',async()=>browserTest(async page=>{
  const {plot,x,y,start,end,band,apply,select}=await rangeFixture(page);
  assert.ok((await plot.boundingBox()).width<width,'the full plot is visible');
  await page.touchscreen.tap(x(.3),y);assert.match(await page.locator('.acom-chart-readout').innerText(),/final/);
  assert.ok(!await band.isVisible());
  await select.tap();
  const tap=point=>page.touchscreen.tap(x(point),y);
  await tap(.78);assert.ok(await apply.isDisabled());
  await tap(.26);assert.ok(await band.isVisible());assert.ok(await apply.isEnabled());
  const selected=await start.inputValue(),other=await end.inputValue();assert.ok(selected<other);
  await page.evaluate(()=>chart.update({loading:true}));assert.equal(await start.inputValue(),selected);
  await apply.tap();assert.equal(await page.evaluate(()=>changes.length),1);
  await page.getByRole('button',{name:'Reset view'}).tap();
  if(engine!=='chromium')return;
  await page.evaluate(()=>{document.body.style.minHeight='1800px';window.scrollTo(0,0);});
  const session=await page.context().newCDPSession(page);
  const drag=async(a,b,dy=0,finish='touchEnd')=>{
    const send=(type,x,y)=>session.send('Input.dispatchTouchEvent',{type,touchPoints:x==null?[]:[{x,y}]});
    await send('touchStart',x(a),y);
    for(let n=1;n<=8;n++)await send('touchMove',x(a+(b-a)*n/8),y+dy*n/8);
    await send(finish);
  };
  await select.tap();await drag(.26,.78);
  assert.ok(await band.isVisible());const before=await start.inputValue(),fixed=await end.inputValue();
  await drag(.26,.49);assert.ok(await start.inputValue()>before);assert.equal(await end.inputValue(),fixed);
  await drag(.78,.64,0,'touchCancel');assert.equal(await end.inputValue(),fixed,'cancellation restores the previous endpoint');
  await drag(.4,.4,-112);await page.waitForFunction(()=>scrollY>30);
  assert.equal(await page.evaluate(()=>changes.length),2,'scrolling never applies a range');
},{viewport:{width,height:812},isMobile:true,hasTouch:true,timezoneId:'UTC'}));

test('account observations and maintenance ignore the hidden project selection',async()=>browserTest(async page=>{
  const row=sample(1,Math.floor(Date.now()/1000)-30,'25');
  row.series={entity:'account:claude:five_hour',metric:'usage_pct',kind:'gauge'};
  row.envelope.first.value={kind:'gauge',value:25};
  await page.evaluate(row=>{
    window.posts=[];window.confirm=()=>true;
    window.panel=acomCharts.createPanel(document.querySelector('#chart'),{
      standalone:true,project:'project-a',projects:[{id:'project-a',name:'A'}],
      request:async(path,options)=>{
        if(options.method==='POST'){posts.push({path,...JSON.parse(options.body)});return {result:{removed:1,skipped_boundary:0}};}
        return {items:path.startsWith('/metrics')?[row]:[]};
      }
    });
  },row);
  await page.getByLabel('Origins').selectOption('all');
  await page.getByLabel('Source').selectOption('account');
  await page.locator('#chart svg').waitFor();
  const label=await page.locator('.acom-chart-legend').innerText();
  assert.match(label,/account:claude:five_hour/);
  await page.getByText('Manage stored history',{exact:true}).click();
  await page.getByRole('button',{name:'Preview clear',exact:true}).click();
  const posts=await page.evaluate(()=>posts);
  assert.deepEqual(posts.map(p=>[p.path,p.action]),[['/metrics/maintenance','preview_clear'],['/metrics/maintenance','clear']]);
  assert.deepEqual(posts[0].selection.series,[row.series]);
  assert.deepEqual(posts[0].selection,posts[1].selection);
  assert.doesNotMatch(label,/project-/);
  assert.equal(await page.locator('.acom-chart-panel h4').innerText(),'Usage percentage');
}));

test('maintenance cannot preview a wider period while a range is being edited',async()=>browserTest(async page=>{
  await page.evaluate(row=>{
    window.posts=[];window.confirm=()=>false;
    window.panel=acomCharts.createPanel(document.querySelector('#chart'),{
      standalone:true,project:'project-a',projects:[{id:'project-a',name:'A'}],
      request:async(path,options)=>{
        if(options.method==='POST'){posts.push(JSON.parse(options.body));return {result:{removed:1,skipped_boundary:0}};}
        return {items:[row]};
      }
    });
  },sample(1,Math.floor(Date.now()/1000)-30,'40'));
  await page.getByLabel('Origins').selectOption('all');
  await page.getByRole('button',{name:'Select range',exact:true}).click();
  const field=page.getByLabel('Selection start');
  const stamp=await field.inputValue();
  const start=await field.evaluate(el=>{el.stepUp(120);el.dispatchEvent(new Event('input'));return Date.parse(el.value)/1000;});
  assert.notEqual(await field.inputValue(),stamp);
  await page.getByText('Manage stored history',{exact:true}).click();
  const preview=page.getByRole('button',{name:'Preview clear',exact:true});
  await preview.click();
  assert.deepEqual(await page.evaluate(()=>posts),[]);
  assert.match(await page.getByRole('status').innerText(),/zoom to range or cancel/i);
  await page.getByRole('button',{name:'Zoom to range',exact:true}).click();
  await preview.click();
  const posts=await page.evaluate(()=>posts);
  assert.equal(posts.length,1);assert.equal(posts[0].selection.from,start);
}));

test('zoom reset restores the chosen preset and switching agent clears an unfinished range',async()=>browserTest(async page=>{
  await page.evaluate(row=>{
    window.calls=[];
    window.panel=acomCharts.createPanel(document.querySelector('#chart'),{
      standalone:true,project:'p',agent:4,projects:[{id:'p',name:'Sample'}],
      request:async path=>{calls.push(path);return {items:[row]};}
    });
  },sample(1,Math.floor(Date.now()/1000)-30,'40'));
  const period=page.getByLabel('Time range',{exact:true});
  await page.waitForFunction(()=>calls.length===1);await period.selectOption('3600');
  await page.getByRole('button',{name:'Zoom in'}).click();assert.equal(await period.inputValue(),'custom');
  await page.getByRole('button',{name:'Reset view'}).click();assert.equal(await period.inputValue(),'3600');
  await page.getByRole('button',{name:'Select range',exact:true}).click();
  await page.evaluate(()=>{panel.updateContext({agent:5});return panel.refresh()});
  assert.equal(await page.getByLabel('Selection start').isVisible(),false);
  assert.match(await page.evaluate(()=>decodeURIComponent(calls.at(-1))),/entity=agent:5/);
}));

test('a pending live refresh cannot discard a local selection and cancelled gestures leave no draft',async()=>browserTest(async page=>{
  await page.evaluate(row=>{
    window.requests=[];
    window.panel=acomCharts.createPanel(document.querySelector('#chart'),{project:'a',standalone:true,projects:[{id:'a',name:'A'}],
      request:path=>new Promise(resolve=>{requests.push({path,resolve});if(requests.length===1)resolve({items:[row]});})});
  },sample(1,Math.floor(Date.now()/1000)-30,'20'));
  const plot=page.locator('#chart svg'),select=page.getByRole('button',{name:'Select range',exact:true});
  await plot.waitFor();
  const bounds=await plot.boundingBox(),x=bounds.x+bounds.width*.27,y=bounds.y+60;
  await page.mouse.move(x,y);await page.mouse.down();await page.mouse.move(x+160,y);
  await plot.press('Escape');await page.mouse.up();
  assert.equal(await page.getByLabel('Selection start').isVisible(),false);
  assert.equal(await page.evaluate(()=>requests.length),1);
  await page.getByRole('button',{name:'Follow latest'}).click();
  await page.waitForFunction(()=>requests.length===2);await select.click();
  await page.mouse.click(x,y);await page.mouse.click(x+320,y);
  const start=page.getByLabel('Selection start'),before=await start.inputValue();
  await page.evaluate(()=>requests[1].resolve({items:[]}));
  await page.waitForFunction(()=>document.querySelector('.acom-chart').getAttribute('aria-busy')==='false');
  assert.equal(await start.isVisible(),true);
  assert.equal(await start.inputValue(),before);
  assert.ok(await page.getByRole('button',{name:'Refresh',exact:true}).isDisabled(),'refresh waits for the draft to finish');
  assert.ok(await plot.locator('[data-range-band]').isVisible());
  await page.getByRole('button',{name:'Zoom to range'}).click();await page.waitForFunction(()=>requests.length===3);
  assert.equal(await page.getByRole('button',{name:'Follow latest'}).getAttribute('aria-pressed'),'false');
  await page.evaluate(()=>requests[2].resolve({items:[]}));
  await page.locator('.acom-chart-empty').filter({hasText:/No recorded observations/}).waitFor();
  assert.ok(await select.isDisabled());
}));

test('exceptionally wide counters keep full labels, keyboard reach and scroll when refreshed on a phone',async()=>browserTest(async page=>{
  await page.setViewportSize({width:320,height:750});
  await page.evaluate(({rows,range})=>{
    const host=document.querySelector('#chart');host.style.width='100%';
    window.chart=acomCharts.mount(host,{samples:rows,range});
  },{rows:[sample(1,dayStart,'18446744073709551614'),sample(2,dayStart+3599,'18446744073709551615')],range:historyRange});
  const region=page.getByRole('region',{name:/Scroll horizontally/}),plot=page.locator('#chart svg');
  assert.equal(await region.getAttribute('tabindex'),'0');
  await plot.press('End');assert.ok((await region.evaluate(n=>n.scrollLeft))>0);
  assert.match(await page.locator('.acom-chart-readout').innerText(),/18,446,744,073,709,551,615/);
  await region.evaluate(el=>el.scrollLeft=20);await page.evaluate(()=>chart.update({loading:true}));
  assert.equal(await region.evaluate(n=>n.scrollLeft),20);
  assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  await plot.press('Home');assert.match(await page.locator('.acom-chart-readout').innerText(),/18,446,744,073,709,551,614/);
}));
