/* First-party, dependency-free chart renderer. Fetching and paging belong to the caller. */
(() => {
  'use strict';
  const NS='http://www.w3.org/2000/svg';
  const COLORS=Array.from({length:8},(_,index)=>`var(--acom-chart-series-${index+1})`);
  const HEIGHT=286,MIN_LEFT=42,RIGHT=12,TOP=18,BOTTOM=54;
  const PROJECT_METRICS=[['total_tokens','Total tokens'],['fresh_in','Fresh input'],['cache_read','Cache reads'],['cache_write','Cache writes'],['output','Output'],['context_tokens','Context tokens']];
  const ACCOUNT_METRICS=[['usage_pct','Usage percentage'],['check_attempt_at','Last check attempt'],['check_success_at','Last successful check']];
  const METRIC_LABELS=new Map([...PROJECT_METRICS,...ACCOUNT_METRICS]);
  function metricLabel(key){return METRIC_LABELS.get(key)??key.replaceAll('_',' ');}
  const style=`
    .acom-chart{--acom-chart-series-1:var(--accent,#9aafff);--acom-chart-series-2:#d6b776;--acom-chart-series-3:#83b5a0;--acom-chart-series-4:#ba9ed0;--acom-chart-series-5:#d794a0;--acom-chart-series-6:#7bb9c8;--acom-chart-series-7:#b0bd82;--acom-chart-series-8:#cfa684;min-width:0;color:var(--ink,#eeeef0);font-size:14px;line-height:1.5}
    :root[data-theme=light] .acom-chart{--acom-chart-series-2:#8c651d;--acom-chart-series-3:#34765a;--acom-chart-series-4:#8058a0;--acom-chart-series-5:#aa4e68;--acom-chart-series-6:#277888;--acom-chart-series-7:#657a2d;--acom-chart-series-8:#a56436}
    .acom-chart [hidden],.acom-chart-history [hidden]{display:none!important}
    .acom-chart-history{min-width:0}
    .acom-chart-history>summary{width:fit-content;max-width:100%;cursor:pointer;font-size:14px;font-weight:600;line-height:1.5;padding:12px 0}
    .acom-chart-tools{display:flex;align-items:end;gap:8px;flex-wrap:wrap;margin:12px 0;color:var(--secondary,#bbbcc4);font-size:12px;line-height:1.5}
    .acom-chart-tools label{display:grid;gap:4px;min-width:0;max-width:100%;font-weight:500}
    .acom-chart-tools :is(button,select,input){box-sizing:border-box;min-height:36px;min-width:0;max-width:100%;border:1px solid var(--line,#34343a);border-radius:7px;background:var(--panel,#1b1b1e);color:var(--ink,#eeeef0);font:inherit;padding:4px 8px}
    .acom-chart-tools button{flex:0 0 auto;width:auto;cursor:pointer}
    .acom-chart-tools button.acom-chart-apply:enabled{background:var(--accent,#9aafff);color:var(--panel,#1b1b1e);border-color:transparent;font-weight:600}
    .acom-chart-tools button.acom-chart-choose{min-width:128px}
    .acom-chart-tools.acom-chart-edit{margin-top:6px;padding:12px;background:var(--surface,#242427);border:1px solid var(--line,#34343a);border-radius:10px}
    .acom-chart-edit label{flex:1 1 200px}
    .acom-chart-edit input{width:100%;font-variant-numeric:tabular-nums}
    .acom-chart-range{display:block;margin:0;min-height:1.6em;color:var(--secondary,#bbbcc4);font-size:13px;font-variant-numeric:tabular-nums;line-height:1.55}
    .acom-chart-picking .acom-chart-readout,.acom-chart-picking .acom-chart-marker{display:none}
    .acom-chart-picking .acom-chart-legend:has(li:only-child){display:none}
    .acom-chart-panel svg:focus:not(:focus-visible){outline:none}
    .acom-chart-range.active{color:var(--accent,#9aafff);font-weight:600}
    .acom-chart-toolbar{margin-top:10px;gap:6px}
    .acom-chart-body,.acom-chart-edit{container-type:inline-size;min-width:0}
    .acom-chart-body .acom-chart-filters{display:none}
    .acom-chart-history>.acom-chart-body>.acom-chart-tools{margin-top:0}
    .acom-chart-body>.acom-chart-tools.acom-chart-status{margin:8px 0 14px;align-items:center;padding-bottom:10px;border-bottom:1px solid var(--line,#34343a)}
    .acom-chart-status .acom-chart-note{flex:1 1 7rem;margin:0;overflow-wrap:anywhere}
    .acom-chart-history>.acom-chart-body>.acom-chart-tools label{flex:1 1 auto}
    .acom-chart-history>.acom-chart-body>.acom-chart-tools label:has(input[type=datetime-local]){flex-basis:185px}
    .acom-chart-history>.acom-chart-body>.acom-chart-tools select{width:100%}
    .acom-chart-history>.acom-chart-body>.acom-chart-tools input{width:100%}
    .acom-chart-handle{fill:var(--accent,#9aafff);stroke:var(--panel,#1b1b1e);stroke-width:1}
    .acom-chart-band{fill:var(--accent,#9aafff);fill-opacity:.16;stroke:var(--accent,#9aafff)}
    @container (max-width:640px){
      .acom-chart-body .acom-chart-filters{display:flex;align-items:center;gap:10px;width:100%;min-height:42px;margin:0 0 8px;padding:8px 10px;font-size:13px;text-align:left;border-radius:8px;border:1px solid var(--line,#34343a);background:var(--panel,#1b1b1e);color:var(--ink,#eeeef0)}
      .acom-chart-filters[aria-expanded=false]+.acom-chart-tools{display:none}
      .acom-chart-filters span{font-weight:400;color:var(--muted,#a0a1ab);overflow-wrap:anywhere;flex:1}
      .acom-chart-filters:after{content:'';flex:0 0 7px;height:7px;border:solid currentColor;border-width:0 1.5px 1.5px 0;transform:rotate(45deg);margin:0 3px 3px 0}
      .acom-chart-filters[aria-expanded=true]:after{transform:rotate(225deg);margin:3px 3px 0 0}
    }
    @container (max-width:248px){
      .acom-chart-tools.acom-chart-edit input,.acom-chart-history>.acom-chart-body>.acom-chart-tools input[type=datetime-local]{font-size:13px;padding-inline:4px}
    }
    @media (max-width:620px),(pointer:coarse){
      .acom-chart-tools :is(button,select,input){min-height:42px;font-size:13px}
      .acom-chart-tools input{font-size:16px}
      .acom-chart-toolbar button{flex:1 1 auto}
      .acom-chart-edit .acom-chart-apply{flex:1 1 120px}
    }
    .acom-chart-tools button:hover:not(:disabled){background:var(--surface,#242427)}
    .acom-chart-tools button[aria-pressed=true]{border-color:var(--accent,#9aafff);background:var(--accent-soft,#9aafff16);color:var(--accent,#9aafff)}
    .acom-chart-tools :is(button,select,input):focus-visible,.acom-chart-history>summary:focus-visible{outline:2px solid var(--accent,#9aafff);outline-offset:3px}
    .acom-chart-tools button:disabled{opacity:.45;cursor:default}
    .acom-chart-note{margin:8px 0;font-size:12px;line-height:1.6;color:var(--muted,#a0a1ab)}
    .acom-chart-panel{margin:12px 0;min-width:0;position:relative}
    .acom-chart-panel h4{margin:0;font-size:15px;font-weight:600;text-transform:none;line-height:1.6}
    .acom-chart-viewport{box-sizing:border-box;max-width:1226px;overflow-x:auto;overscroll-behavior-x:contain;border:1px solid var(--line,#34343a);border-radius:9px;background:var(--panel,#1b1b1e);padding:4px}
    .acom-chart-panel svg{display:block;width:100%;height:auto;touch-action:pan-y pinch-zoom;cursor:crosshair;user-select:none;-webkit-user-select:none;-webkit-touch-callout:none}
    .acom-chart-viewport:focus-visible{outline:2px solid var(--accent,#9aafff);outline-offset:3px}
    .acom-chart-panel svg:focus-visible{outline:2px solid var(--accent,#9aafff);outline-offset:-2px}
    .acom-chart-panel svg text{font-family:var(--mono,ui-monospace,monospace);font-size:12.5px;fill:var(--muted,#a0a1ab)}
    .acom-chart-readout{display:block;min-height:60px;max-height:100px;overflow:auto;overscroll-behavior:contain;font-size:12px;line-height:1.6;white-space:pre-wrap;overflow-wrap:anywhere;padding:8px 0;color:var(--secondary,#bbbcc4);font-variant-numeric:tabular-nums}
    .acom-chart-legend{display:flex;flex-wrap:wrap;gap:4px 16px;font-size:12px;line-height:1.6;max-height:100px;overflow:auto;overscroll-behavior:contain;list-style:none;padding:0;margin:4px 0;color:var(--secondary,#bbbcc4)}
    .acom-chart-legend li{display:flex;gap:8px;align-items:center;min-width:0;overflow-wrap:anywhere}
    .acom-chart-swatch{display:inline-block;width:16px;height:3px;flex:none}
    .acom-chart-empty{min-height:110px;display:grid;place-items:center;text-align:center;font-size:14px;color:var(--muted,#a0a1ab)}
    .acom-chart-summary{font-size:12px;line-height:1.6;max-height:128px;overflow:auto;overscroll-behavior:contain;white-space:pre-wrap;overflow-wrap:anywhere;color:var(--secondary,#bbbcc4);font-variant-numeric:tabular-nums}
    .acom-chart-loading .acom-chart-note{color:var(--secondary,#bbbcc4)}
  `;

  function element(name,text,className){const item=document.createElement(name);if(text!==undefined)item.textContent=text;if(className)item.className=className;return item;}
  function svg(name,attributes={}){const item=document.createElementNS(NS,name);for(const [key,value]of Object.entries(attributes))item.setAttribute(key,String(value));return item;}
  function setText(node,text){if(node.textContent!==text)node.textContent=text;}
  function time(value){const date=new Date(value*1000);return Number.isFinite(date.valueOf())?date.toLocaleString():`${value} Unix seconds`;}
  function localTime(epoch){
    const date=new Date(epoch*1000);
    return Number.isFinite(date.getTime())?new Date(date.getTime()-date.getTimezoneOffset()*60000).toISOString().slice(0,19):'';
  }
  function spanText(from,to){
    const stamp=localTime(from),end=localTime(to);
    if(!stamp||!end)return time(from)+' – '+time(to);
    const length=to-from;
    const parts=[Math.floor(length/86400),Math.floor(length/3600)%24,Math.floor(length/60)%60,length%60];
    const duration=parts.map((n,i)=>n?n+['d','h','m','s'][i]:'').filter(Boolean).join(' ');
    const sameDay=stamp.slice(0,10)===end.slice(0,10);
    const startText=sameDay?stamp.slice(11):stamp.replace('T',' ');
    return startText+' – '+(sameDay?end.slice(11):end.replace('T',' '))+' · '+duration;
  }
  function counter(value){try{return typeof value==='string'&&/^(0|[1-9]\d*)$/.test(value)?BigInt(value):null;}catch{return null;}}
  function number(point,kind){if(!point?.value||point.value.kind!==kind)return null;return kind==='counter'?counter(point.value.value):typeof point.value.value==='number'&&Number.isFinite(point.value.value)?point.value.value:null;}
  function exact(point){if(!point?.value)return 'unavailable';if(point.value.kind==='counter'){const value=counter(point.value.value);return value===null?'unavailable':value.toLocaleString();}return typeof point.value.value==='number'&&Number.isFinite(point.value.value)?point.value.value.toLocaleString(undefined,{maximumFractionDigits:6}):'unavailable';}
  function compact(value){if(typeof value!=='bigint')return value.toLocaleString(undefined,{maximumSignificantDigits:5});const abs=value<0n?-value:value;for(const [unit,label]of [[1000000000000n,'T'],[1000000000n,'B'],[1000000n,'M'],[1000n,'K']])if(abs>=unit)return `${value/unit}.${abs%unit*10n/unit}${label}`;return String(value);}
  function key(sample){return JSON.stringify([sample.project??'',sample.series?.entity,sample.series?.metric,sample.origin?.id]);}
  function pointKey(item){return JSON.stringify([key(item.sample),item.sample.id,item.point.observed_at,item.position]);}
  function validRange(range){return range&&Number.isFinite(range.from)&&Number.isFinite(range.to)&&range.from>=0&&range.to>range.from;}
  function sameRange(a,b){return a?.from===b?.from&&a?.to===b?.to;}
  function gap(envelope){return envelope.has_gap||envelope.coverage_gap;}
  function installStyle(){if(document.getElementById('acom-chart-style'))return;const item=element('style',style);item.id='acom-chart-style';document.head.append(item);}

  function mount(host,initial={}){
    if(!host||typeof host.replaceChildren!=='function')throw new TypeError('Chart host is required');
    installStyle();
    const root=element('section',undefined,'acom-chart'),tools=element('div',undefined,'acom-chart-tools');
    const note=element('div',undefined,'acom-chart-note'),panelsHost=element('div'),empty=element('div',undefined,'acom-chart-empty');
    const summary=element('div',undefined,'acom-chart-summary');
    const panels=new Map();let data=null,view=null,follow=false,destroyed=false,controlRange=null;
    const button=(label,handler,title)=>{const item=element('button',label);item.type='button';item.title=title;item.addEventListener('click',handler);tools.append(item);return item;};
    tools.classList.add('acom-chart-toolbar');
    const selectRange=button('Select range',()=>{if(draft)cancelRange();else beginRange();},'Tap two times, drag on a plot or enter the start and end below');
    selectRange.classList.add('acom-chart-choose');
    const zoomIn=button('Zoom in',()=>zoom(.5),'Zoom into the middle of the selected range (+)');
    const zoomOut=button('Zoom out',()=>zoom(2),'Show a wider time range (-)');
    const reset=button('Reset view',()=>resetView(),'Restore the range selected above (0)');
    const followButton=button('Follow latest',()=>{clearDraft();follow=!follow;view=null;data.onFollowChange?.(follow);if(follow)data.onRangeChange?.(null);render();},'Follow incoming samples (F)');
    const feedback=element('div',undefined,'acom-chart-range');
    feedback.setAttribute('aria-live','polite');
    const editor=element('div',undefined,'acom-chart-tools acom-chart-edit');
    editor.hidden=true;
    function boundary(label){
      const wrapper=element('label',label),input=element('input');
      input.type='datetime-local';input.step='1';input.setAttribute('aria-label',label);
      input.addEventListener('input',editRange);
      input.addEventListener('keydown',event=>{if(event.key==='Enter'){event.preventDefault();apply.click();}});
      wrapper.append(input);editor.append(wrapper);return input;
    }
    const start=boundary('Selection start'),end=boundary('Selection end');
    const apply=element('button','Zoom to range','acom-chart-apply');
    apply.type='button';apply.disabled=true;
    apply.addEventListener('click',()=>{
      if(!draft||apply.disabled)return;
      selectRange.focus({preventScroll:true});
      changeRange({from:draft.from,to:draft.to});
    });
    editor.append(apply);
    root.append(tools,note,feedback,panelsHost,editor,empty,summary);
    host.replaceChildren(root);
    let draft=null,gesture=null;
    // Updating an SVG can change the observed viewport (including its
    // scrollbars). Draw once after the current resize delivery has finished.
    let resizeFrame=null;
    const observer=new ResizeObserver(()=>{
      if(destroyed||resizeFrame!=null)return;
      resizeFrame=requestAnimationFrame(()=>{
        resizeFrame=null;
        if(destroyed)return;
        for(const panel of panels.values()){
          const width=panel.viewport.clientWidth;
          if(width&&panel.viewportWidth!==width)drawPanel(panel,panel.metric,panel.rows,panel.domain);
        }
      });
    });

    function clearDraft(){
      const editing=!!draft;
      draft=null;gesture=null;
      if(editing)data.onSelectionChange?.(false);
      editor.hidden=true;
      selectRange.setAttribute('aria-pressed','false');
      setText(selectRange,'Select range');
      start.value=end.value='';
      showDraft();
    }
    function cancelRange(){
      if(editor.contains(document.activeElement))selectRange.focus({preventScroll:true});
      clearDraft();render();
    }
    root.addEventListener('keydown',event=>{
      if(event.key==='Escape'&&(draft||gesture)){
        event.preventDefault();event.stopPropagation();cancelRange();
      }
    });
    function beginRange(domain=range()){
      if(!domain||draft)return;
      draft={domain,anchor:null,from:domain.from,to:domain.to};
      data.onSelectionChange?.(true);
      for(const field of [start,end]){field.min=localTime(domain.from);field.max=localTime(domain.to);}
      setText(selectRange,'Cancel selection');selectRange.setAttribute('aria-pressed','true');
      editor.hidden=false;
      showDraft();
    }
    function editRange(){
      if(!draft)return;
      gesture=null;draft.anchor=null;
      draft.from=start.value?Date.parse(start.value)/1000:NaN;
      draft.to=end.value?Date.parse(end.value)/1000:NaN;
      showDraft(false);
    }
    function choose(a,b){
      draft.anchor=null;draft.from=Math.min(a,b);draft.to=Math.max(a,b);
      showDraft();
    }
    function showDraft(sync=true){
      const visible=panels.size>0;
      feedback.hidden=!visible;
      root.classList.toggle('acom-chart-picking',!!draft);
      let message='Drag across the plot or choose Select range. Tap a point to inspect it.';
      if(draft){
        const {domain,from,to,anchor}=draft;
        if(sync){
          start.value=localTime(from);end.value=anchor===null?localTime(to):'';
        }
        const valid=validRange(draft)&&from>=domain.from&&to<=domain.to;
        const whole=sameRange(domain,draft);
        apply.disabled=!valid||whole;
        if(anchor!==null)message=time(anchor)+' · Tap the other endpoint.';
        else if(whole)message='Tap two endpoints, drag, or enter the start and end below.';
        else if(valid)message=spanText(from,to)+' selected';
        else message='Enter a start and a later end within the visible range.';
      }else apply.disabled=true;
      feedback.classList.toggle('active',!!draft);
      setText(feedback,message);
      for(const panel of panels.values())paintRange(panel);
    }
    function paintRange(panel){
      panel.plot.style.touchAction=panel.overflow&&!draft?'auto':'pan-y pinch-zoom';
      const show=draft&&(!apply.disabled||draft.anchor!==null);
      panel.brush.setAttribute('visibility',show?'visible':'hidden');
      if(!show||!panel.domain)return;
      const left=panel.x(draft.from),right=panel.x(draft.to);
      panel.band.setAttribute('x',left);panel.band.setAttribute('width',Math.max(1,right-left));
      panel.handles.forEach((handle,i)=>{
        handle.setAttribute('x',(i?right:left)-4);
        handle.setAttribute('visibility',draft.anchor!==null?'hidden':'visible');
      });
    }

    function samples(){return Array.isArray(data.samples)?data.samples.filter(sample=>sample?.series&&sample?.origin&&sample?.envelope&&Number.isFinite(sample.envelope.first?.observed_at)&&Number.isFinite(sample.envelope.last?.observed_at)):[];}
    function baseRange(){if(validRange(data.range))return data.range;const values=samples();if(!values.length)return null;let from=Infinity,to=0;for(const sample of values){from=Math.min(from,sample.envelope.first.observed_at);to=Math.max(to,sample.envelope.last.observed_at+1);}if(to-from<2){from=Math.max(0,from-30);to+=30;}return {from,to};}
    function range(){return draft?.domain??(validRange(view)?view:baseRange());}
    function changeRange(next){if(!validRange(next))return;clearDraft();view={from:Math.max(0,Math.floor(next.from)),to:Math.ceil(next.to)};follow=false;data.onFollowChange?.(false);data.onRangeChange?.({...view});render();}
    function zoom(factor){const current=range();if(!current)return;const centre=(current.from+current.to)/2,half=Math.max(1,(current.to-current.from)*factor/2);changeRange({from:Math.max(0,centre-half),to:centre+half});}
    function resetView(){clearDraft();view=null;data.onRangeChange?.(null);render();}
    function summaryText(){
      const values=Array.isArray(data.summaries)?data.summaries:[];
      return values.map(item=>{
        const metrics=Object.entries(item.values??{}).map(([metric,value])=>{
          const subtotal=counter(value.known_subtotal);
          const parts=[metricLabel(metric)];
          if(subtotal===null)parts.push('Subtotal unavailable');
          else parts.push('Known subtotal '+subtotal.toLocaleString(),value.quality??'unknown','All time for selected origins');
          if(value.unknown_series)parts.push(value.unknown_series+' unknown series');
          if(value.corrections)parts.push(value.corrections+(value.corrections===1?' correction':' corrections'));
          return parts.join(' · ');
        });
        if(item.history_error)metrics.push('History unavailable');
        if(!metrics.length)return '';
        const name=data.projects?.find(project=>project.id===item.project)?.name;
        const label=values.length===1&&name?name:item.project??'Project';
        return label+' · '+metrics.join(' | ');
      }).filter(Boolean).join('\n');
    }

    function createPanel(metric){
      const container=element('div',undefined,'acom-chart-panel'),title=element('h4',metricLabel(metric));
      const plot=svg('svg',{viewBox:`0 0 900 ${HEIGHT}`,tabindex:'0',role:'group','aria-label':`${metricLabel(metric)} history. Left and right arrows inspect points. Plus and minus zoom. Zero resets. F follows latest.`});
      const drawing=svg('g'),selection=svg('g',{'pointer-events':'none'}),line=svg('line',{y1:TOP,y2:HEIGHT-BOTTOM,stroke:'var(--muted,#a0a1ab)','stroke-dasharray':'3 3'}),dot=svg('circle',{r:4,fill:'var(--panel,#1b1b1e)',stroke:'var(--accent,#9aafff)','stroke-width':2});
      selection.classList.add('acom-chart-marker');selection.append(line,dot);selection.setAttribute('visibility','hidden');
      const brush=svg('g',{'aria-hidden':'true','pointer-events':'none',visibility:'hidden'});
      const band=svg('rect',{y:TOP,height:HEIGHT-TOP-BOTTOM,class:'acom-chart-band','data-range-band':''});
      const handles=[0,1].map(()=>svg('rect',{width:8,height:34,rx:4,y:(TOP+HEIGHT-BOTTOM)/2-17,class:'acom-chart-handle'}));
      brush.append(band,...handles);plot.append(drawing,selection,brush);
      const readout=element('output','Point details appear here on hover or with the arrow keys.','acom-chart-readout');readout.setAttribute('aria-live','off');
      const legend=element('ul',undefined,'acom-chart-legend');legend.setAttribute('aria-label','Chart series');
      const viewport=element('div',undefined,'acom-chart-viewport');viewport.tabIndex=0;viewport.setAttribute('role','region');viewport.setAttribute('aria-label',`${metricLabel(metric)} chart.`);viewport.append(plot);
      container.append(title,viewport,readout,legend);panelsHost.append(container);
      const panel={container,viewport,metric,plot,drawing,selection,line,dot,readout,legend,brush,band,handles,
        left:MIN_LEFT,points:[],selected:null,domain:null};
      observer.observe(viewport);
      function inspect(index,announce=false){const item=panel.points[index];if(!item)return;readout.setAttribute('aria-live',announce?'polite':'off');panel.selected=pointKey(item);line.setAttribute('x1',item.x);line.setAttribute('x2',item.x);dot.setAttribute('cx',item.x);dot.setAttribute('cy',item.y);selection.setAttribute('visibility','visible');const source=item.sample;const envelope=source.envelope;const details=[`${time(item.point.observed_at)} · ${source.project?source.project+' · ':''}${source.series.entity} · ${source.series.metric}`,`${exact(item.point)} · ${item.point.quality??'unknown'} · numeric observation ${item.point.value_observed_at===null||item.point.value_observed_at===undefined?'unavailable':time(item.point.value_observed_at)}`,`Origin ${source.origin.id}${source.origin.imported_at===null||source.origin.imported_at===undefined?'':' · imported '+time(source.origin.imported_at)}${envelope.resolution_secs?` · ${envelope.resolution_secs}s envelope · min ${exact(envelope.minimum)}, max ${exact(envelope.maximum)}`:''}${envelope.has_gap?' · contains unavailable data':''}${envelope.has_correction?' · correction':''}${source.crosses_range?' · overlaps range boundary':''}`];if(envelope.coverage_gap)details.push('Intermediate observations were not recorded.');setText(readout,details.join('\n'));
        if(announce){const bounds=viewport.getBoundingClientRect(),marker=dot.getBoundingClientRect();if(marker.left<bounds.left+12)viewport.scrollLeft+=marker.left-bounds.left-12;else if(marker.right>bounds.right-12)viewport.scrollLeft+=marker.right-bounds.right+12;}
      }
      function xForEvent(event){
        const bounds=plot.getBoundingClientRect();
        return Math.max(panel.left,Math.min(panel.width-RIGHT,(event.clientX-bounds.left)*panel.width/Math.max(1,bounds.width)));
      }
      function instant(x,domain){
        return Math.round(domain.from+(x-panel.left)/(panel.width-panel.left-RIGHT)*(domain.to-domain.from));
      }
      function nearest(x){
        if(!panel.points.length)return;
        let lo=0,hi=panel.points.length-1;
        while(lo<hi){
          const mid=(lo+hi)>>1;
          if(panel.points[mid].x<x)lo=mid+1;else hi=mid;
        }
        if(lo&&x-panel.points[lo-1].x<=panel.points[lo].x-x)lo--;
        inspect(lo);
      }
      function edgeAt(x,touch){
        if(!draft||apply.disabled)return null;
        const left=Math.abs(x-panel.x(draft.from)),right=Math.abs(x-panel.x(draft.to));
        if(Math.min(left,right)>(touch?22:10))return null;
        return left<=right?draft.to:draft.from;
      }
      plot.addEventListener('pointerdown',event=>{
        if(event.button!==0||!event.isPrimary||gesture||!panel.domain)return;
        const touch=event.pointerType==='touch',x=xForEvent(event),fixed=edgeAt(x,touch);
        gesture={panel,id:event.pointerId,x:event.clientX,domain:panel.domain,start:fixed??instant(x,panel.domain),
          canSelect:!touch||!!draft,prior:draft&&{...draft},dragging:false};
        plot.setPointerCapture(event.pointerId);
      });
      plot.addEventListener('pointermove',event=>{
        if(!gesture){
          if(event.pointerType!=='touch'){
            const x=xForEvent(event);
            plot.style.cursor=edgeAt(x,false)===null?'crosshair':'ew-resize';
            if(!draft)nearest(x);
          }
          return;
        }
        if(gesture.id!==event.pointerId||gesture.panel!==panel||!gesture.canSelect)return;
        if(!gesture.dragging&&Math.abs(event.clientX-gesture.x)<6)return;
        gesture.dragging=true;
        beginRange(gesture.domain);
        choose(gesture.start,instant(xForEvent(event),gesture.domain));
      });
      plot.addEventListener('pointerup',event=>{
        if(gesture?.id!==event.pointerId||gesture.panel!==panel)return;
        const current=gesture,x=xForEvent(event),at=instant(x,current.domain);
        gesture=null;
        if(current.dragging){
          choose(current.start,at);
        }else if(draft){
          if(draft.anchor===null){
            draft.anchor=at;draft.from=at;draft.to=at;showDraft();
          }else if(draft.anchor!==at)choose(draft.anchor,at);
        }else nearest(x);
      });
      function cancelGesture(event){
        if(gesture?.id!==event.pointerId||gesture.panel!==panel)return;
        const current=gesture;gesture=null;
        if(!current.dragging)return;
        if(!current.prior)cancelRange();
        else{draft=current.prior;showDraft();}
      }
      plot.addEventListener('pointercancel',cancelGesture);
      plot.addEventListener('lostpointercapture',cancelGesture);
      plot.addEventListener('keydown',event=>{const selected=panel.points.findIndex(item=>pointKey(item)===panel.selected);if(['ArrowLeft','ArrowRight','Home','End'].includes(event.key)){event.preventDefault();inspect(event.key==='Home'?0:event.key==='End'?panel.points.length-1:event.key==='ArrowLeft'?Math.max(0,selected-1):Math.min(panel.points.length-1,selected+1),true);}else if(['+','=','-','0','f','F'].includes(event.key)){event.preventDefault();if(event.key==='0')resetView();else if(event.key==='f'||event.key==='F')followButton.click();else zoom(event.key==='-'?2:.5);}});
      panel.inspect=inspect;return panel;
    }

    function drawPanel(panel,metric,rows,domain){
      panel.domain=domain;panel.rows=rows;const kind=rows[0].series.kind,groups=new Map(),extrema=[];let omitted=0;
      for(const sample of rows){if(sample.series.kind!==kind){omitted++;continue;}const id=key(sample);if(!groups.has(id))groups.set(id,[]);groups.get(id).push(sample);for(const point of [sample.envelope.first,sample.envelope.last,sample.envelope.minimum,sample.envelope.maximum]){const value=number(point,kind);if(value!==null&&point.observed_at>=domain.from&&point.observed_at<domain.to)extrema.push(value);}}
      const zero=kind==='counter'?0n:0;let min=extrema.length?extrema[0]:zero,max=min;for(const value of extrema){if(value<min)min=value;if(value>max)max=value;}
      if(max===min){if(kind==='counter'){min=min>0n?min-1n:0n;max+=1n;}else{const pad=Math.max(1,Math.abs(max)*.01);min-=pad;max+=pad;}}
      const ticks=[];
      for(let i=0;i<=4;i++){
        const value=kind==='counter'?max-(max-min)*BigInt(i)/4n:max-(max-min)*i/4;
        if(value!==ticks.at(-1))ticks.push(value);
      }
      let labels=ticks.map(compact);
      if(new Set(labels).size!==ticks.length){
        labels=ticks.map(value=>typeof value==='bigint'?value.toLocaleString():value.toLocaleString(undefined,{maximumSignificantDigits:17}));
      }
      const left=Math.max(MIN_LEFT,16+9*Math.max(...labels.map(label=>label.length)));
      panel.left=left;
      // Only exceptionally wide exact counters need a scroll region on a narrow screen.
      const minimum=left+RIGHT+162;
      panel.plot.style.minWidth=minimum+'px';
      panel.viewportWidth=panel.viewport.clientWidth;
      const WIDTH=panel.width=panel.plot.getBoundingClientRect().width||minimum;
      panel.plot.setAttribute('viewBox','0 0 '+WIDTH+' '+HEIGHT);
      const overflow=panel.overflow=panel.viewport.scrollWidth>panel.viewport.clientWidth+1;
      panel.viewport.tabIndex=overflow?0:-1;
      panel.viewport.setAttribute('aria-label',metricLabel(metric)+' chart.'+(overflow?' Scroll horizontally to view the plot.':''));
      const x=panel.x=at=>left+(at-domain.from)/(domain.to-domain.from)*(WIDTH-left-RIGHT);
      const y=value=>HEIGHT-BOTTOM-(kind==='counter'?Number((value-min)*1000000n/(max-min))/1000000:(value-min)/(max-min))*(HEIGHT-TOP-BOTTOM);
      const valueAxis=svg('g',{role:'group','aria-label':'Value axis'});
      ticks.forEach((value,index)=>{
        const cy=y(value),label=svg('text',{x:left-8,y:cy+4,'text-anchor':'end'});
        label.textContent=labels[index];
        valueAxis.append(svg('line',{x1:left,x2:WIDTH-RIGHT,y1:cy,y2:cy,stroke:'var(--line,#34343a)'}),label);
      });
      const timeAxis=svg('g',{role:'group','aria-label':'Time axis'});
      const times=[domain.from,domain.to],manyDays=domain.to-domain.from>=86400;
      if(WIDTH-left-RIGHT>=(manyDays?365:255)&&domain.to-domain.from>2)times.splice(1,0,Math.round((domain.from+domain.to)/2));
      const sameDay=localTime(domain.from).slice(0,10)===localTime(domain.to).slice(0,10);
      for(const at of times){
        const date=localTime(at),anchor=at===domain.from?'start':at===domain.to?'end':'middle';
        const label=svg('text',{x:x(at),y:HEIGHT-31,'text-anchor':anchor});
        label.textContent=date.slice(11);
        if(!sameDay){
          const day=svg('tspan',{x:x(at),dy:17});day.textContent=date.slice(0,10);label.append(day);
        }
        timeAxis.append(label);
      }
      const children=[valueAxis,timeAxis];
      const legendItems=[],points=[];let groupIndex=0;
      for(const group of groups.values()){
        group.sort((a,b)=>a.envelope.first.observed_at-b.envelope.first.observed_at||a.id-b.id);const sample=group[0],color=COLORS[groupIndex++%COLORS.length];let path='',lastPoint=null;
        const uncertain=group.some(item=>gap(item.envelope)||item.envelope.qualities?.some(quality=>quality!=='final'));
        for(const row of group){const envelope=row.envelope;if(gap(envelope))lastPoint=null;
          for(const [position,point]of [['first',envelope.first],['last',envelope.last]]){if(position==='last'&&JSON.stringify(envelope.first)===JSON.stringify(point))continue;const value=number(point,kind);if(value===null){lastPoint=null;continue;}if(point.observed_at<domain.from||point.observed_at>=domain.to)continue;const item={sample:row,point,position,x:x(point.observed_at),y:y(value)};points.push(item);path+=`${lastPoint?' L':' M'}${item.x.toFixed(2)} ${item.y.toFixed(2)}`;lastPoint=gap(envelope)?null:item;children.push(svg('circle',{cx:item.x,cy:item.y,r:envelope.has_correction?3.8:2.2,fill:envelope.has_correction?'var(--warn,#d6b776)':color}));}
          const low=number(envelope.minimum,kind),high=number(envelope.maximum,kind);if(low!==null&&high!==null&&low!==high&&envelope.last.observed_at>=domain.from&&envelope.last.observed_at<domain.to)children.push(svg('line',{x1:x(envelope.last.observed_at),x2:x(envelope.last.observed_at),y1:y(low),y2:y(high),stroke:color,'stroke-opacity':'.45','stroke-width':3}));
          if(gap(envelope)||envelope.has_correction)lastPoint=null;
        }
        if(path)children.push(svg('path',{d:path,fill:'none',stroke:color,'stroke-width':1.8,'stroke-dasharray':uncertain?'5 3':'none'}));
        const item=element('li'),swatch=element('span',undefined,'acom-chart-swatch');swatch.style.backgroundColor=color;const label=element('span',`${sample.project?sample.project.slice(0,8)+' · ':''}${sample.series.entity} · origin ${sample.origin.id.slice(0,8)}${uncertain?' · uncertain/provisional':''}`);item.append(swatch,label);legendItems.push(item);
      }
      paintRange(panel);
      panel.points=points.sort((a,b)=>a.point.observed_at-b.point.observed_at||a.sample.id-b.sample.id);panel.drawing.replaceChildren(...children);panel.legend.replaceChildren(...legendItems);
      const selected=panel.points.findIndex(item=>pointKey(item)===panel.selected);if(selected>=0)panel.inspect(selected);else{panel.selection.setAttribute('visibility','hidden');setText(panel.readout,`${points.length?`Inspect ${points.length} point${points.length===1?'':'s'} with the pointer or arrow keys.`:'No numeric observations in this range. Unavailable values are not zero.'}${omitted?' Mixed units were omitted.':''}`);}
    }

    function render(redraw=true){
      if(destroyed)return;
      root.classList.toggle('acom-chart-loading',!!data.loading);
      root.setAttribute('aria-busy',String(!!data.loading));
      followButton.setAttribute('aria-pressed',String(follow));
      setText(empty,data.loading?'Loading recorded observations…':'No recorded observations in this range.');
      if(!redraw)return;
      const rows=samples(),domain=range(),metrics=new Map();for(const row of rows){if(!['counter','gauge'].includes(row.series.kind))continue;if(!metrics.has(row.series.metric))metrics.set(row.series.metric,[]);metrics.get(row.series.metric).push(row);}
      zoomIn.disabled=zoomOut.disabled=reset.disabled=!domain;
      const notes=[];
      if(rows.some(row=>gap(row.envelope)))notes.push('Gaps indicate unavailable observations.');
      if(rows.some(row=>row.crosses_range))notes.push('Some records overlap the selected time range.');
      note.hidden=notes.length===0;setText(note,notes.join(' '));
      for(const [metric,panel]of panels)if(!metrics.has(metric)){observer.unobserve(panel.viewport);panel.container.remove();panels.delete(metric);}
      if(domain)for(const [metric,values]of metrics){let panel=panels.get(metric);if(!panel){panel=createPanel(metric);panels.set(metric,panel);}drawPanel(panel,metric,values,domain);}
      if(!metrics.size&&(draft||gesture))clearDraft();
      selectRange.disabled=!domain||!metrics.size;
      showDraft(false);
      empty.hidden=metrics.size>0;
      const text=summaryText();setText(summary,text);summary.hidden=!text;
    }
    function update(next={}){
      if(destroyed)return;
      if(Object.hasOwn(next,'range')&&!sameRange(controlRange,next.range)){controlRange=next.range;view=null;}
      if(Object.hasOwn(next,'follow'))follow=!!next.follow;
      const redraw=!data||Object.keys(next).some(key=>key!=='loading'&&key!=='follow');
      data={...data,...next};
      render(redraw);
    }
    update(initial);
    return {update,get selecting(){return !!(draft||gesture);},destroy(){if(destroyed)return;destroyed=true;observer.disconnect();if(resizeFrame!=null)cancelAnimationFrame(resizeFrame);panels.clear();if(root.parentNode===host)root.remove();}};
  }
  function createPanel(host,options={}){
    const request=options.request;if(typeof request!=='function')throw new TypeError('Chart request callback is required');
    const details=element('details'),heading=element('summary','Usage history'),body=element('div'),controls=element('div',undefined,'acom-chart-tools');
    details.className='acom-chart-history';body.className='acom-chart-body';
    const status=element('p','Expand to load bounded historical data.','acom-chart-note');status.setAttribute('role','status');
    const filters=element('button','Filters','acom-chart-filters'),filterText=element('span');
    filters.type='button';filters.setAttribute('aria-label','History filters');filters.setAttribute('aria-expanded','false');
    filters.append(filterText);
    filters.addEventListener('click',()=>filters.setAttribute('aria-expanded',String(filters.getAttribute('aria-expanded')!=='true')));
    const statusBar=element('div',undefined,'acom-chart-tools acom-chart-status');
    statusBar.append(status);
    const plot=element('div'),maintenance=element('div',undefined,'acom-chart-tools');
    const manage=element('details'),manageHeading=element('summary','Manage stored history');manage.append(manageHeading,maintenance);
    details.append(heading,body);body.append(filters,controls,statusBar,plot,manage);host.replaceChildren(details);
    const select=(label,values)=>{const wrapper=element('label',label+' '),input=element('select');input.setAttribute('aria-label',label);for(const [value,text]of values){const option=element('option',text);option.value=value;input.append(option);}wrapper.append(input);controls.append(wrapper);return input;};
    const mode=select('Source',[['project','Project agents'],['projects','Selected projects'],['account','Account usage']]);
    const projects=select('Projects',[]);projects.multiple=true;projects.size=3;
    const metric=select('Metric',[]),account=select('Account series',[]);
    const period=select('Time range',[['3600','Last hour'],['86400','Last day'],['604800','Last week'],['custom','Custom']]);period.value='86400';
    const scope=select('Origins',[['recorded_here','Recorded by this installation'],['all','All stored history'],['since_import','Since this import']]);
    const from=element('input'),to=element('input');for(const [label,input]of [['From',from],['To',to]]){input.type='datetime-local';input.step='1';const wrapper=element('label',label+' ');wrapper.append(input);controls.append(wrapper);wrapper.hidden=true;}
    const addButton=(parent,label,handler)=>{const button=element('button',label);button.type='button';button.addEventListener('click',handler);parent.append(button);return button;};
    const loadButton=addButton(statusBar,'Refresh',()=>load(false,true));
    const moreButton=addButton(statusBar,'Load more',()=>{setFollow(false);load(true,true);});moreButton.hidden=moreButton.disabled=true;
    const projectButton=addButton(controls,'More projects',async()=>{try{const result=await context.loadProjects?.();if(Array.isArray(result))updateContext({projects:result});}catch(error){setText(status,error.message);}});
    const catalogButton=addButton(controls,'More account series',()=>loadCatalog(true));catalogButton.hidden=true;
    let following=false;
    const resolution=element('input');resolution.type='number';resolution.min='1';resolution.max='31536000';resolution.step='1';resolution.value='60';resolution.setAttribute('aria-label','Downsampling resolution in seconds');resolution.style.width='7rem';
    const downsample=addButton(maintenance,'Preview downsampling',()=>maintain('downsample'));
    const clear=addButton(maintenance,'Preview clear',()=>maintain('clear'));
    maintenance.prepend(element('span','Optional history only · all origins · resolution (seconds) '),resolution);
    const resetHistory=addButton(maintenance,'Recover unavailable history',recover);resetHistory.hidden=true;
    let context={},contextKey=null,generation=0,abort=null,catalogAbort=null,destroyed=false,loading=false,maintenanceBusy=false,lastLoad=0,rows=[],summaries=[],next=null,lastQuery=null,accountRows=[],accountNext=null,catalogLoading=false,projectSignature='',metricSignature='',accountSignature='';
    let beforeZoom=null,zoomRange=null,editing=false;
    const chart=mount(plot,{
      samples:[],scope:'recorded_here',onRangeChange:changeRange,
      onFollowChange:enabled=>{following=enabled;},
      onSelectionChange:enabled=>{editing=enabled;loadButton.disabled=loading||editing;}
    });
    function restorePeriod(){
      if(beforeZoom){
        period.value=beforeZoom.period;from.value=beforeZoom.from;to.value=beforeZoom.to;
        beforeZoom=null;
      }
      zoomRange=null;
    }
    function changeRange(next){
      if(next){
        beforeZoom??={period:period.value,from:from.value,to:to.value};
        zoomRange=next;period.value='custom';from.value=localTime(next.from);to.value=localTime(next.to);
      }else{
        restorePeriod();
        if(following&&period.value==='custom')period.value='86400';
      }
      invalidateRequest();syncControls();load(false,true);
    }
    const stopPolling=window.acomNavigation.pollVisible(5000,()=>details.open&&following&&active(),()=>load(false,false));

    function active(version=generation){return !destroyed&&generation===version&&context.current?.()!==false;}
    function setFollow(enabled){following=enabled;chart.update({follow:enabled});}
    function maintenanceLock(enabled){maintenanceBusy=enabled;for(const control of [downsample,clear,resetHistory,resolution,mode,projects,metric,account,period,scope,from,to])control.disabled=enabled;}
    function range(){const end=Math.floor(Date.now()/1000)+1;if(period.value==='custom'){if(zoomRange)return zoomRange;const start=Date.parse(from.value)/1000,finish=Date.parse(to.value)/1000;if(!validRange({from:start,to:finish}))throw new Error('Select a valid custom time range.');return {from:Math.floor(start),to:Math.ceil(finish)};}return {from:Math.max(0,end-Number(period.value)),to:end};}
    function selectedProjects(){return Array.from(projects.selectedOptions,option=>option.value);}
    function importScopeAvailable(){const selected=context.agent?[context.project]:selectedProjects();return (context.agent||mode.value!=='account')&&selected.length>0&&selected.every(id=>(context.projects??[]).some(project=>project.id===id&&project.imported_at!==null&&project.imported_at!==undefined));}
    function setOptions(input,values,selected){const old=selected??input.value;input.replaceChildren(...values.map(([value,label])=>{const option=element('option',label);option.value=value;option.selected=Array.isArray(old)?old.includes(value):value===old;return option;}));if(!input.multiple&&!input.value&&input.options.length)input.value=input.options[0].value;}
    function syncControls(){
      const agent=Number.isInteger(context.agent)&&context.agent>0;
      mode.parentElement.hidden=agent;projects.parentElement.hidden=agent||mode.value==='account';account.parentElement.hidden=mode.value!=='account'||agent;
      projects.multiple=mode.value==='projects'&&!agent;projects.size=projects.multiple?3:1;
      const definitions=mode.value==='account'&&!agent?ACCOUNT_METRICS:PROJECT_METRICS;
      const key=JSON.stringify(definitions);if(key!==metricSignature){metricSignature=key;setOptions(metric,definitions);}
      for(const input of [from,to])input.parentElement.hidden=period.value!=='custom';
      projectButton.hidden=agent||mode.value==='account'||typeof context.loadProjects!=='function';
      catalogButton.hidden=agent||mode.value!=='account'||accountNext===null;
      if(mode.value==='account'&&!agent){const choices=accountRows.filter(item=>item.series.metric===metric.value).map(item=>[item.series.entity,item.series.entity]),signature=JSON.stringify(choices);if(signature!==accountSignature){accountSignature=signature;const old=account.value;setOptions(account,choices,old);}}
      const source=agent?'':mode.value==='account'?account.value||'Account':Array.from(projects.selectedOptions,opt=>opt.textContent).join(', ');
      setText(filterText,[source,period.selectedOptions[0].textContent,scope.value==='recorded_here'?'':scope.selectedOptions[0].textContent].filter(Boolean).join(' · '));
      maintenance.hidden=mode.value==='projects'&&selectedProjects().length!==1;
      scope.querySelector('option[value="since_import"]').disabled=!importScopeAvailable();
    }
    function invalidateRequest(){
      generation++;abort?.abort();catalogAbort?.abort();
      catalogLoading=false;loading=false;lastLoad=0;lastQuery=null;next=null;
    }
    function clearQuery(){
      invalidateRequest();
      rows=[];summaries=[];loadButton.disabled=false;moreButton.hidden=moreButton.disabled=true;resetHistory.hidden=true;
      chart.update({samples:[],summaries:[],range:null,loading:false,follow:following});
    }
    function updateContext(nextContext={}){
      if(destroyed)return;const updated={...context,...nextContext},key=JSON.stringify([updated.project??null,updated.agent??null]),changed=key!==contextKey;context=updated;
      if(context.standalone){details.open=true;heading.hidden=true;}
      if(changed){contextKey=key;mode.value='project';following=false;restorePeriod();clearQuery();}
      const signature=JSON.stringify((context.projects??[]).map(item=>[item.id,item.name]));
      if(signature!==projectSignature||changed){
        projectSignature=signature;
        const previous=selectedProjects();
        const preferred=!changed&&previous.length?previous:[context.project];
        setOptions(projects,(context.projects??[]).map(item=>[item.id,item.name||item.id]),preferred);
        if(!projects.value&&projects.options.length)projects.options[0].selected=true;
        const selected=selectedProjects();
        if(!changed&&!context.agent&&mode.value!=='account'&&
            (previous.length!==selected.length||selected.some(id=>!previous.includes(id)))){
          following=false;restorePeriod();clearQuery();
        }
      }
      syncControls();
    }
    function query(){
      const timeRange=range(),agent=Number.isInteger(context.agent)&&context.agent>0;
      const selected=agent?[context.project]:mode.value==='account'?[]:selectedProjects();
      if(!agent&&mode.value!=='account'&&(!selected.length||selected.length>16))throw new Error('Select 1–16 projects.');
      if(agent&&!context.project)throw new Error('An agent history requires its project.');
      if(scope.value==='since_import'&&!importScopeAvailable())throw new Error('Since this import applies only when every selected project is imported. Choose another origin scope.');
      const params=new URLSearchParams({metric:metric.value,from:String(timeRange.from),to:String(timeRange.to),scope:scope.value,order:'desc',limit:'100',max_bytes:'16000'});
      params.set('resolution_secs',String(Math.max(1,Math.ceil((timeRange.to-timeRange.from)/180))));
      let path;
      if(!agent&&mode.value==='account'){if(!account.value)throw new Error('No recorded account series is selected.');params.set('entity',account.value);path='/metrics';}
      else if(agent){params.set('entity',`agent:${context.agent}`);path=`/p/${context.project}/metrics`;}
      else{params.set('projects',selected.join(','));path='/metrics/projects';}
      return {path,params:params.toString(),range:timeRange,scope:scope.value,project:agent?context.project:selected.length===1?selected[0]:null,entity:agent?`agent:${context.agent}`:mode.value==='account'?account.value:'agent:*',metric:metric.value};
    }
    async function loadCatalog(append=false){
      if(catalogLoading||!active()||!details.open)return;catalogLoading=true;const version=generation,controller=new AbortController();catalogAbort?.abort();catalogAbort=controller;
      try{const response=await request('/metrics/series?limit=100&max_bytes=16000'+(append&&accountNext!==null?'&after='+accountNext:''),{global:true,signal:controller.signal});if(!active(version))return;accountRows=append?[...accountRows,...response.items]:response.items;accountNext=response.next;syncControls();return true;}
      catch(error){if(active(version)){setText(status,error.message);if(error.status===503)resetHistory.hidden=false;}}finally{if(catalogAbort===controller)catalogLoading=false;}
    }
    function showCount(){
      setText(status,`${rows.length} history record${rows.length===1?'':'s'} loaded.${next?' More available.':''}${rows.length>=5000?' Narrow the range to inspect more.':''}`);
    }
    async function load(append=false,force=false){
      if(!details.open||!active()||loading||(!force&&(chart.selecting||Date.now()-lastLoad<5000)))return;
      if(append&&(!next||!lastQuery))return;
      if(!context.agent&&mode.value!=='account'&&!projects.options.length){
        setText(status,context.project?'Waiting for project information…':'Select a project to view its history.');
        return;
      }
      const version=generation;
      let rendered=false;
      loading=true;lastLoad=Date.now();loadButton.disabled=true;moreButton.disabled=true;
      chart.update({loading:true});setText(status,'Loading history…');
      try{
        if(mode.value==='account'&&!context.agent&&!accountRows.length&&!await loadCatalog(false))return;
        if(!active(version))return;
        const selected=append?lastQuery:query(),controller=new AbortController();
        abort?.abort();abort=controller;
        const params=new URLSearchParams(selected.params);if(append)params.set('cursor',JSON.stringify(next));
        const response=await request(selected.path+'?'+params,{global:true,signal:controller.signal});
        if(!active(version)||abort!==controller){if(generation===version){lastLoad=0;lastQuery=null;}return;}
        // Following can already have a request in flight when selection starts.
        // Keep the original points and time scale under the handles until the user finishes.
        if(chart.selecting&&!append){
          lastLoad=0;
          showCount();
          return;
        }
        const incoming=(response.items??[]).map(item=>item.project||!selected.project?item:{...item,project:selected.project});
        const merged=append?[...rows,...incoming]:incoming,map=new Map();for(const item of merged)map.set(JSON.stringify([item.project??'',item.id,item.origin?.id]),item);rows=Array.from(map.values());
        const summaryMap=new Map((append?summaries:[]).map(item=>[item.project,item]));for(const item of response.summaries??[])summaryMap.set(item.project,item);summaries=Array.from(summaryMap.values());next=response.next;lastQuery=selected;
        chart.update({samples:rows,summaries,projects:context.projects,scope:selected.scope,range:response.range??selected.range,loading:false,follow:following});
        rendered=true;
        resetHistory.hidden=!(response.status?.available===false||response.summaries?.some(item=>item.status?.available===false));
        showCount();
      }catch(error){if(active(version)&&error.name!=='AbortError'){setText(status,error.message||'History could not be loaded.');if(error.status===503)resetHistory.hidden=false;}}
      finally{if(!destroyed&&generation===version){loading=false;loadButton.disabled=editing;moreButton.hidden=!next;moreButton.disabled=!next||rows.length>=5000;if(!rendered)chart.update({loading:false});}}
    }
    function requireAppliedRange(){
      if(chart.selecting)throw new Error('Zoom to range or cancel the selection before previewing changes.');
    }
    async function maintain(action){
      if(!active()||loading||maintenanceBusy)return;const version=generation;maintenanceLock(true);
      try{
        requireAppliedRange();
        const selected=query();if(!selected.project&&selected.path!=='/metrics')throw new Error('Select one project for history maintenance.');
        if(scope.value!=='all')throw new Error('History maintenance covers all origins. Select All stored history first.');
        const seconds=Number(resolution.value);if(action==='downsample'&&(!Number.isInteger(seconds)||seconds<1||seconds>31536000))throw new Error('Select a valid downsampling resolution.');
        setFollow(false);const kind=selected.metric==='context_tokens'||selected.metric==='usage_pct'||selected.metric.startsWith('check_')?'gauge':'counter';
        const selection={series:[{entity:selected.entity,metric:selected.metric,kind}],...selected.range};
        const endpoint=selected.project?`/p/${selected.project}/metrics/maintenance`:'/metrics/maintenance';
        const payload={action:'preview_'+action,selection,...(action==='downsample'?{resolution_secs:seconds}:{})};
        const preview=await request(endpoint,{global:true,method:'POST',body:JSON.stringify(payload)});if(!active(version))return;
        requireAppliedRange();
        const result=preview.result;const description=action==='clear'?`${result.removed} stored envelopes will be removed.`:`${result.before} stored envelopes will become ${result.after}; discarded detail cannot be recovered.`;
        if(!window.confirm(`${action==='clear'?'Clear':'Downsample'} ${selected.metric} history in ${selected.project||'account usage'}, across all origins, from ${time(selected.range.from)} to ${time(selected.range.to)}?\n${description}\n${result.skipped_boundary} boundary envelopes will be kept. Core accounting is unchanged.`))return;
        if(!active(version))return;
        const applied=await request(endpoint,{global:true,method:'POST',body:JSON.stringify({...payload,action,confirm:true})});if(!active(version))return;
        await load(false,true);if(applied.warnings?.length)setText(status,applied.warnings.join(' '));
      }catch(error){if(active(version))setText(status,error.message||'History maintenance failed. Inspect state before retrying.');}
      finally{maintenanceLock(false);}
    }
    async function recover(){
      if(!active()||maintenanceBusy)return;const version=generation;maintenanceLock(true);
      try{const selected=context.agent?[context.project]:selectedProjects(),accountMode=!context.agent&&mode.value==='account';if(!accountMode&&selected.length!==1)throw new Error('Select one project to recover its history.');const endpoint=accountMode?'/metrics/reset':`/p/${selected[0]}/metrics/reset`;if(!window.confirm('Create a fresh optional history store? Existing metric files will be preserved in history-trash. Core accounting is unchanged.'))return;if(!active(version))return;await request(endpoint,{global:true,method:'POST',body:JSON.stringify({confirm:true})});if(active(version)){resetHistory.hidden=true;accountRows=[];await load(false,true);}}
      catch(error){if(active(version))setText(status,error.message);}
      finally{maintenanceLock(false);}
    }
    for(const input of [mode,projects,metric,account,period,scope,from,to])input.addEventListener('change',()=>{
      if([period,from,to].includes(input)){beforeZoom=null;zoomRange=null;}
      clearQuery();syncControls();load(false,true);
    });
    details.addEventListener('toggle',()=>{if(details.open)load(false,true);else{invalidateRequest();}});
    updateContext(options);
    return {updateContext,refresh:()=>!lastQuery||following?load(false,false).catch(()=>{}):Promise.resolve(),destroy(){if(destroyed)return;destroyed=true;generation++;abort?.abort();catalogAbort?.abort();stopPolling();chart.destroy();details.remove();}};
  }
  window.acomCharts=Object.freeze({mount,createPanel});
})();
