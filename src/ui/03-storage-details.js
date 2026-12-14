    function createStorageDetails({count, sizeOf, run, invalidate}) {
      const panel = $('#space-panel'), output = $('#space-report'), scope = $('#space-scope');
      const category = $('#space-category'), age = $('#space-age'), status = $('#space-status');
      const scanButton = $('#space-scan'), previous = $('#space-previous'), nextPage = $('#space-next');
      const dialog = $('#space-review'), apply = $('#space-apply'), ack = $('#space-ack input');
      const labels = {projects:'projects', agents:'agents', core:'core data', cleanup:'cleanup options'};
      const descriptions = {
        projects:'Scan projects to see how much disk space each one uses. Scanning changes nothing.',
        agents:'Compare logs and session backups by agent. Core data shows the shared project database.',
        core:'See how much space each table and its indexes use. The database can reuse free pages. Separate journal files are excluded.',
        cleanup:'Choose Review to see what you can free and what you would lose. Nothing changes until you confirm.'
      };
      const batches = {logs:'Output logs',native:'Session backups',project:'Removed project',metrics:'Metric history'};
      const stores = {registry:'Registry',shared:'Shared data',issues:'Issue journal',core:'Project database'};
      const titles = {logs:'Move logs to trash',trash:'Delete batch permanently',compact:'Compact database',queue:'Compact in background'};
      const pageSize = 10, maxSelected = 200, queuePath = '/storage/compactions';
      const selected = new Map(), selection = $('#space-selection');
      const eligible = row => row.kind==='compact' && !row.blocked && row.estimated_bytes>0;
      const large = row => row.database_bytes > 2*1024**3;
      const estimate = rows => rows.reduce((sum,row)=>sum+row.estimated_bytes,0);
      const uuid = id => typeof id === 'string' && /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/.test(id);
      let view = 'projects', project = state.selectedProject, pinned = null, generation = 0;
      let report = null, error = '', receipt = '', loading = '', review = null, locked = false;
      const shortId = id => id.slice(0,4)+'…'+id.slice(-4);
      const key = row => row.project_name || state.projects.find(p => p.id === row.project)?.name || row.project || 'Installation';
      const filters = () => ({
        view, project: view === 'projects' ? null : project,
        category: view === 'cleanup' && category.value || null,
        older_than_days: view === 'cleanup' && category.value !== 'compact' && Number(age.value) || null
      });

      function clear() {
        generation++;
        selected.clear();
        review = report = null;
        receipt = error = '';
        if (dialog.open) dialog.close();
        for (const node of [status,output,$('#space-description'),$('span',selection)]) clearContent(node);
        output.hidden = selection.hidden = true;
      }
      function select(id) {
        clear();
        project = id;
        pinned = null;
        category.value = age.value = '';
      }
      function controls() {
        const projects = new Map(state.projects.map(p => [p.id,p.name]));
        if (pinned) projects.set(pinned.project, key(pinned));
        if (project && !projects.has(project)) projects.set(project,project);
        setHTML(scope, '<option value="">All projects</option>' + Array.from(projects, ([id,name]) =>
          `<option value="${esc(id)}">${esc(name)}${name!==id?' · '+esc(shortId(id)):''}</option>`).join(''));
        if (scope.value !== (project || '')) scope.value = project || '';
        $('#space-filters').hidden = view === 'projects';
        category.parentNode.hidden = view !== 'cleanup';
        age.parentNode.hidden = view !== 'cleanup' || category.value === 'compact';
        $('#space-help').hidden = view !== 'cleanup';
      }
      function renderSelection() {
        const rows = report?.items.filter(eligible) || [];
        const full = selected.size === maxSelected;
        selection.hidden = !rows.length && !selected.size;
        setText($('span',selection),selected.size
          ? `${selected.size} selected${full?' (limit reached)':''} · About ${sizeOf(estimate([...selected.values()]))} back`
          : 'Select databases to compact together');
        $('#space-select').disabled = full || !rows.some(row=>!selected.has(row.project));
        $('#space-clear').disabled = !selected.size;
        $('#space-selected').disabled = !selected.size;
        for (const box of output.querySelectorAll('[data-space-select]')) {
          box.checked = selected.has(box.dataset.spaceSelect);
          box.disabled = locked || (full && !box.checked);
        }
      }
      function render(busy, active) {
        controls();
        locked = busy;
        output.setAttribute('aria-busy',String(active && (loading === 'scan' || loading === 'page')));
        // Keep the initiating button focusable while asynchronous work locks the controls.
        for (const button of panel.querySelectorAll('button')) {
          if (busy === button.hasAttribute('aria-disabled')) continue;
          if (busy) button.setAttribute('aria-disabled','true');
          else button.removeAttribute('aria-disabled');
        }
        for (const select of panel.querySelectorAll('select')) select.disabled = busy;
        for (const button of panel.querySelectorAll('[data-space-view]')) {
          button.setAttribute('aria-pressed', String(view === button.dataset.spaceView));
        }
        const days = filters().older_than_days;
        const hint = activeJob() ? 'Storage scans will be available when compaction finishes.'
          : view==='cleanup' && category.value==='compact' ? `Compare estimated savings. Select up to ${maxSelected} databases to review together, or choose Review for one project.`
          : view === 'projects' && report?.items.length
          ? 'Choose Agents for logs and session backups, Core data for tables, or Cleanup to preview savings.'
          : descriptions[view];
        setText($('#space-description'),hint + (days ? ' Age uses the newest modification. Unknown ages and free pages are excluded.' : ''));
        setText(scanButton,active && loading === 'scan' ? 'Scanning…' : report ? 'Scan again' : `Scan ${labels[view]}`);
        scanButton.disabled = activeJob();
        const summary = report && `${report.complete?'':'Partial scan · Some items or sizes may be missing · '}${fmt(report.total)} ${report.total===1?'result':'results'} · ${when(report.as_of)}${report.limited?' · Scan limit reached':''}${report.skipped?' · '+fmt(report.skipped)+' skipped':''}`;
        const message = active && loading ? ({scan:'Scanning storage…', page:'Loading page…', preview:'Checking selection…', confirm:'Applying cleanup…'})[loading]
          : error ? error + (report?' Previous result retained.':'') : receipt || summary || '';
        setText(status,message);
        status.classList.toggle('inline-error',!!error && !active);
        const paged = report && report.total > pageSize;
        $('#space-pages').hidden = !paged;
        previous.disabled = !report?.offset;
        nextPage.disabled = !report?.has_more;
        setText($('#space-range'),paged ? `${fmt(report.offset+1)}–${fmt(report.offset+report.items.length)} of ${fmt(report.total)}` : '');
        renderSelection();
        apply.disabled = busy || !review || review.action === 'trash' && !ack.checked;
      }

      function validate(data, params) {
        const fail = () => { throw new Error('Invalid storage details response.'); };
        const offset = params.offset ?? 0;
        if (!data || ['view','project','category','older_than_days'].some(k=>data[k]!==params[k])
          || !uuid(data.version) || (params.version && data.version !== params.version) || data.offset !== offset
          || ![data.as_of,data.total,data.scanned,data.skipped].every(count) || data.total < offset
          || typeof data.limited !== 'boolean' || data.complete !== (!data.limited && !data.skipped)
          || !Array.isArray(data.items) || data.limit !== pageSize || data.items.length !== Math.min(pageSize,data.total-offset)
          || data.has_more !== (offset+data.items.length<data.total) || data.next_offset !== (data.has_more?offset+pageSize:null)) fail();
        const allowed = {projects:['project'],agents:['agent'],core:['table','overhead','free'],cleanup:['logs','trash','compact']};
        for (const row of data.items) {
          if (!row || !allowed[params.view].includes(row.kind) || (params.category && row.kind !== params.category)
              || (params.project && row.project !== params.project) || !count(row.bytes)
              || (row.project!==null && !uuid(row.project)) || (row.modified_at!=null && !Number.isSafeInteger(row.modified_at))) fail();
          if (params.view === 'core') {
            if (!Object.hasOwn(stores,row.database) || (row.database==='core') !== (row.project!=null)
                || typeof row.name !== 'string' || ![row.table_bytes,row.index_bytes].every(count)) fail();
            continue;
          }
          if (params.view==='cleanup' && !count(row.estimated_bytes)) fail();
          if (row.kind==='compact' && (!count(row.database_bytes) || row.database_bytes<row.estimated_bytes
              || (row.blocked!=null && typeof row.blocked!=='string'))) fail();
          if (row.kind==='trash') {
            if (!uuid(row.batch) || !Object.hasOwn(batches,row.category) || (!row.project && row.category!=='metrics')
                || !count(row.files) || (row.blocked != null && typeof row.blocked !== 'string')) fail();
            continue;
          }
          if (!row.project || (row.kind!=='compact' && !count(row.files))) fail();
          if (['agent','logs'].includes(row.kind) && (!count(row.agent) || !row.agent)) fail();
          if (row.kind==='project' && ![row.core_bytes,row.logs_bytes,row.metrics_bytes,row.native_bytes,row.other_bytes].every(count)) fail();
          if (row.kind==='agent' && ![row.logs_bytes,row.activity_bytes,row.stderr_bytes,row.native_bytes].every(count)) fail();
        }
      }

      function distribution(groups, bytes) {
        const shares = groups.filter(([,amount])=>amount>0);
        if (!shares.length) return '<span>No allocated data</span>';
        return `<div class="space-meter" aria-hidden="true">${shares.map(([,n,color]) =>
          `<i style="width:${100*n/bytes}%;background:var(--${color})"></i>`).join('')}</div>
          <div class="space-parts">${shares.map(([name,n,color]) =>
          `<span title="${fmt(n)} bytes"><i style="background:var(--${color})"></i>${name} <b>${sizeOf(n)}</b></span>`).join('')}</div>`;
      }
      function subject(row) {
        if (row.kind==='project') return key(row);
        if (row.kind==='agent' || row.kind==='logs') return `${row.name || 'Agent'} #${row.agent}${row.kind==='logs'?' · Logs':''}`;
        if (row.kind==='trash') return `${batches[row.category]} · Trash`;
        if (row.kind==='compact') return 'Unused database pages';
        return row.kind==='table' ? row.name : row.kind==='free' ? 'Free pages' : 'Database overhead';
      }
      function identity(row,full=false) {
        const short = id=>full?id:shortId(id);
        const parts = [];
        if (row.kind!=='project') parts.push(key(row));
        if (row.project && (row.kind==='project' || row.project!==key(row))) parts.push(short(row.project));
        if (row.database && row.kind!=='compact') parts.push(stores[row.database]);
        if (row.batch) parts.push('Batch '+short(row.batch));
        return parts.join(' · ');
      }
      function entry(row, index) {
        let detail = '', actions = '';
        const databases = report.category==='compact' && !report.project;
        const target = `${subject(row)} · ${identity(row)}`;
        const link = (action,label) => `<button type="button" class="small" data-space-link="${action}" data-row="${index}"
          aria-label="${esc(label + ' for ' + target)}"${action === 'review' ? ' aria-haspopup="dialog"' : ''}>${label}</button>`;
        if (row.kind === 'project') {
          detail = distribution([['Core',row.core_bytes,'accent'],['Logs',row.logs_bytes,'info'],['Sessions',row.native_bytes,'warn'],
            ['Metrics',row.metrics_bytes,'success'],['Other',row.other_bytes,'muted']],row.bytes);
          actions = link('agents','Agents')+link('core','Core data')+link('cleanup','Cleanup');
        } else if (row.kind === 'agent') {
          detail = distribution([['Activity',row.activity_bytes,'info'],['Errors',row.stderr_bytes,'danger'],['Sessions',row.native_bytes,'warn']],row.bytes);
          if (row.logs_bytes) actions = link('review','Review logs');
        } else if (row.kind === 'table') {
          detail = distribution([['Table',row.table_bytes,'accent'],['Indexes',row.index_bytes,'info']],row.bytes);
        } else if (row.kind==='free' || row.kind==='overhead') {
          detail = row.kind==='free'?'Empty space the database can reuse':'Internal database pages';
          if (row.kind==='free' && row.project && row.bytes>0) actions = link('compact','See savings');
        } else {
          const modified = row.modified_at>0 && row.modified_at<=report.as_of ? when(row.modified_at) : 'Unknown';
          const files = row.kind==='compact'?`<span>${sizeOf(row.database_bytes)} database${large(row)?' · Background only':''}</span>`
            :`<span>${fmt(row.files)} ${row.files===1?'file':'files'} · Modified ${modified}</span>`;
          const effect = row.kind==='compact'?'Keeps every record':'Permanently deletes this batch';
          const estimate = row.kind==='logs'?'Moves to trash · 0 B freed now':databases?effect:`${effect} · About ${sizeOf(row.estimated_bytes)} back`;
          detail = `<div class="space-estimate">${files}<strong>${esc(row.blocked || estimate)}</strong></div>`;
          if (!row.blocked && (row.kind!=='compact' || eligible(row))) actions = link('review','Review');
        }
        const name = `<span class="space-id"><strong>${esc(databases?key(row):subject(row))}</strong>
          <span title="${esc(identity(row,true))}">${esc(databases?shortId(row.project):identity(row))}</span></span>`;
        const choice = eligible(row) ? `<label class="space-choice"><input type="checkbox" data-space-select="${row.project}" data-row="${index}"
          aria-label="Select ${esc(identity(row))} for compaction">${name}</label>` : name;
        return `<li>${choice}
          <div class="space-mix">${detail}</div>
          <strong class="space-size" title="${fmt(row.bytes)} bytes">${sizeOf(row.bytes)}</strong>
          ${actions?`<div class="space-actions">${actions}</div>`:''}</li>`;
      }
      async function scan(offset, focusOrigin) {
        if (locked || activeJob()) return;
        const params = {...filters(),limit:pageSize};
        if (offset != null) Object.assign(params,{offset,version:report.version});
        const before = generation;
        let focusResult = false;
        loading = offset == null ? 'scan':'page';
        error = receipt = '';
        await run(async () => {
          try {
            const data = await api(query('/storage/details',params),{global:true,signal:AbortSignal.timeout(45000)});
            if (before !== generation) return;
            validate(data,params);
            if (offset==null) selected.clear();
            report = data;
            const focused = document.activeElement;
            focusResult = focused === focusOrigin || (focused !== output && output.contains(focused));
            // Buttons use the index in this exact page. Replace both together,
            // even when text was selected in an earlier snapshot.
            clearContent(output);
            setHTML(output,data.items.length ? `<ol role="list" start="${data.offset+1}">${data.items.map(entry).join('')}</ol>` :
              `<p>${data.complete?'No matching items.':'No matching items found in the part scanned.'}</p>`);
            output.hidden = false;
          } catch (err) {
            if (before === generation) error = `Could not load storage details. ${err.message}`;
          } finally { loading = ''; }
        });
        if (before === generation && focusResult
            && (document.activeElement === focusOrigin || document.activeElement === document.body)) output.focus();
      }

      const post = (body,path=body.projects ? queuePath : '/storage/manage') =>
        api(path,{global:true,method:'POST',body:JSON.stringify(body),signal:path.startsWith(queuePath)?AbortSignal.timeout(45000):undefined});
      function matches(data, body) {
        return data && (data.project === (body.project ?? null)) &&
          Object.entries(body).every(([field,value])=>data[field]===value);
      }
      function singleImpact(data,body,row) {
        const {action} = body;
        if (!matches(data,body) || !count(data.bytes) || !count(data.estimated_bytes)
            || (action!=='compact' && !count(data.files))
            || (action==='compact' && (!count(data.minimum_temporary_bytes) || !data.minimum_temporary_bytes))
            || (action==='trash' && (!Array.isArray(data.largest_files) || data.largest_files.length!==Math.min(12,data.files)
                || !data.largest_files.every(file=>typeof file?.name==='string' && count(file.bytes))))) {
          throw new Error('Invalid preview. Nothing was confirmed.');
        }
        if (data.bytes !== (row.kind==='agent'?row.logs_bytes:row.bytes)
            || (row.kind!=='agent' && data.estimated_bytes!==row.estimated_bytes)
            || (action==='compact' && (data.database_bytes!==row.database_bytes || data.background))
            || (action==='logs' && (!data.files || data.estimated_bytes!==0))
            || (row.kind==='logs' && (data.modified_at!==row.modified_at || data.files!==row.files))
            || (action==='trash' && (data.files!==row.files || data.modified_at!==row.modified_at))) {
          throw new Error('The selection changed since this scan. Scan again before continuing.');
        }
        const losses = {
          logs:'This batch of activity and error logs will be permanently lost.',
          native:'All session copies and older revisions in this batch will be permanently lost. This may be the only remaining copy.',
          project:'This entire removed project will be permanently lost, including any messages, drafts, receipts and accounting still in this copy.',
          metrics:'The previous metrics database in this batch will be permanently lost. Its historical samples may be unrecoverable.'
        };
        const copy = {
          logs:['These activity and error logs will leave the agent view. Pause active agents until the move finishes.',
            'The files stay in acom trash for manual recovery. Session backups, messages, receipts and accounting are unchanged.'],
          compact:['Compaction removes empty space from the database file and keeps every saved record. If you do nothing, the database can reuse that space.',
            'Pause active agents first. The project is unavailable while acom makes and checks a smaller copy. Temporary space is needed for the copy and for rollback. Actual savings may vary.'],
          trash:[losses[data.category],'There is no undo. Other batches, current projects and external provider data are unchanged.']
        }[data.action];
        const size = data.action==='compact'
          ? `<div>Free space required temporarily<strong>${sizeOf(data.minimum_temporary_bytes,'ceil')}</strong></div>`
          : `<div>${fmt(data.files)} ${data.files===1?'file':'files'}<strong>${sizeOf(data.bytes)}</strong></div>`;
        const files = data.largest_files;
        const sample = Array.isArray(files) && files.length ? `<details class="space-sample">
          <summary>${files.length===data.files?'Files in this batch':'Largest '+fmt(files.length)+' files'}</summary>
          <ul role="list">${files.map(file=>`<li><code>${esc(file.name)}</code><strong>${sizeOf(file.bytes)}</strong></li>`).join('')}</ul></details>` : '';
        return `<div class="space-facts">${size}<div>Estimated savings<strong>${sizeOf(data.estimated_bytes)}</strong></div></div>
          <p id="space-impact-summary">${esc(copy[0])}</p><p>${esc(copy[1])}</p>${sample}`;
      }
      function validItems(items, projects) {
        return Array.isArray(items) && items.length>0 && items.length<=maxSelected
          && (!projects || projects.length===items.length)
          && items.every((item,i)=>uuid(item?.project) && (!projects || item.project===projects[i])
            && typeof item.project_name==='string' && count(item.database_bytes) && count(item.estimated_bytes)
            && item.estimated_bytes>0 && item.database_bytes>=item.estimated_bytes
            && count(item.minimum_temporary_bytes) && item.minimum_temporary_bytes>=item.database_bytes
            && (item.warning==null || typeof item.warning==='string'))
          && new Set(items.map(item=>item.project)).size===items.length;
      }
      function databaseName(item) {
        return `<span title="${esc(item.project)}"><strong>${esc(key(item))}</strong> · ${shortId(item.project)}</span>`;
      }
      function queueImpact(data, projects, rows) {
        if (!validItems(data.items,projects) || !count(data.estimated_bytes) || data.estimated_bytes!==estimate(data.items)
            || data.minimum_temporary_bytes!==Math.max(...data.items.map(item=>item.minimum_temporary_bytes))) {
          throw new Error('Invalid compaction preview. Nothing was confirmed.');
        }
        if (data.items.some((item,i)=>item.database_bytes!==rows[i].database_bytes || item.estimated_bytes!==rows[i].estimated_bytes
            || (rows[i].minimum_temporary_bytes!=null && item.minimum_temporary_bytes!==rows[i].minimum_temporary_bytes))) {
          throw new Error('A database changed since this scan. Scan again before continuing.');
        }
        const warnings = [...new Set(data.items.map(item=>item.warning).filter(Boolean))];
        if (!warnings.length) warnings.push('This may take a long time.');
        if (data.items.some(large)) warnings.unshift('Databases over 2 GiB require background compaction.');
        return `<div class="space-facts"><div>Estimated savings<strong>${sizeOf(data.estimated_bytes)}</strong></div>
          <div>Peak temporary free space<strong title="${fmt(data.minimum_temporary_bytes)} bytes">${sizeOf(data.minimum_temporary_bytes,'ceil')}</strong></div></div>
          <p id="space-impact-summary">Compaction keeps every record. Projects run one at a time and each is unavailable while its database is compacted.</p>
          <p>Keep agents paused. Projects that become active or change are skipped. Actual savings may vary.</p>
          <ol class="space-databases" role="list" aria-label="Databases to compact" tabindex="0">${data.items.map(item=>
            `<li>${databaseName(item)}<span>${sizeOf(item.database_bytes)} database</span>
            <strong>${sizeOf(item.estimated_bytes)} back</strong><span title="${fmt(item.minimum_temporary_bytes)} bytes">${sizeOf(item.minimum_temporary_bytes,'ceil')} temporary</span></li>`
          ).join('')}</ol>
          <p class="space-warning">${esc(warnings.join(' '))}</p>
          <p>You can leave this page. Cancelling stops remaining work. Changes already being applied will finish.</p>`;
      }
      async function preview(row, rows) {
        const action = rows ? 'queue' : row.kind==='agent' ? 'logs':row.kind;
        const body = rows ? {projects:rows.map(item=>item.project)} : {action};
        if (!rows && row.project) body.project = row.project;
        if (action==='logs') body.agent = row.agent;
        if (action==='trash') Object.assign(body,{batch:row.batch,category:row.category});
        const target = $('#space-review-target'), note = $('#space-review-status'), content = $('#space-impact');
        for (const node of [target,note,content]) clearContent(node);
        content.hidden = true;
        setHTML(target,rows ? `<strong>Database compaction · ${rows.length} ${rows.length===1?'project':'projects'}</strong>`
          : `<strong>${esc(subject(row))}</strong><span>${esc(identity(row,true))}</span>`);
        setText(note,'Checking the current selection…');
        note.classList.remove('inline-error');
        ack.checked = false;
        $('#space-ack').hidden = true;
        apply.disabled = true;
        apply.classList.toggle('danger',action==='trash');
        apply.classList.toggle('primary',action!=='trash');
        setText(apply,titles[action]);
        review = null;
        openDialog(dialog);
        const before = generation, session = dialog._session;
        const current = () => generation===before && dialog.open && dialog._session===session;
        loading = 'preview';
        await run(async () => {
          try {
            const data = await post(body);
            if (!current()) return;
            if (data.preview!==true || !uuid(data.preview_token) || !count(data.expires_in) || !data.expires_in) {
              throw new Error('Invalid preview. Nothing was confirmed.');
            }
            if (rows) setHTML(content,queueImpact(data,body.projects,rows));
            else setHTML(content,singleImpact(data,body,row));
            content.hidden = false;
            setText(note,`Review expires in ${fmt(data.expires_in/60)} minutes.${data.warning?' '+data.warning:''}`);
            $('#space-ack').hidden = action!=='trash';
            review = {action,body,token:data.preview_token,session,before};
          } catch (err) {
            if (current()) {
              setText(note,err.message);
              note.classList.add('inline-error');
            }
          } finally { loading = ''; }
        });
      }
      const jobPanel = $('#space-job'), jobSummary = $('#space-job-summary'), badge = $('#space-job-badge');
      const stop = $('#space-stop'), retry = $('#space-retry'), results = $('#space-results');
      const phases = {snapshot:'Taking a snapshot',checking:'Checking',compacting:'Compacting',verifying:'Verifying',applying:'Applying changes'};
      const activeJob = (value=job) => value?.state==='running' || value?.state==='cancelling';
      let job = null, stopping = false, jobRevision = 0, poll;
      function validJob(next, projects) {
        return uuid(next?.id) && ['running','cancelling','completed','cancelled','failed'].includes(next.state)
          && (next.error==null || typeof next.error==='string') && validItems(next.items,projects)
          && next.items.filter(item=>item.state==='running').length<=1
          && next.items.every(item=>(['completed','skipped','failed','cancelled'].includes(item.state)
            || (activeJob(next) && ['queued','running'].includes(item.state)))
            && (item.phase==null || Object.hasOwn(phases,item.phase)) && (item.error==null || typeof item.error==='string')
            && (item.reclaimed_physical_bytes==null || count(item.reclaimed_physical_bytes)));
      }
      function projectResult(item) {
        const state = item.state==='running' && item.phase ? phases[item.phase] : item.state[0].toUpperCase()+item.state.slice(1);
        const saved = item.reclaimed_physical_bytes;
        const detail = item.state==='completed'
          ? count(saved) ? `${sizeOf(saved)} freed on disk` : 'Savings unknown'
          : item.state==='queued' || item.state==='running' ? `${sizeOf(item.estimated_bytes)} estimated` : '';
        const problem = item.error || (item.state==='completed' && item.warning);
        return `<li>${databaseName(item)}<strong>${esc(state)}</strong>${detail?`<span>${detail}</span>`:''}
          ${problem?`<div class="inline-error">${esc(problem)}</div>`:''}</li>`;
      }
      function renderJob(problem) {
        const active = activeJob(), items = job?.items || [];
        const current = items.find(item=>item.state==='running');
        const applying = current?.phase==='applying', remaining = items.some(item=>item.state==='queued');
        const done = items.filter(item=>!['running','queued'].includes(item.state));
        jobPanel.hidden = !job && !problem;
        badge.hidden = !active;
        setText(badge,active ? `${done.length}/${items.length}` : '');
        badge.title = 'Database compaction progress';
        const cancelling = stopping || job?.state==='cancelling';
        const state = cancelling ? 'cancelling' : job?.state;
        setText($('#space-job-title'),'Database compaction'+(state?' · '+state:''));
        const summary = [];
        if (active) {
          summary.push(`${done.length} of ${items.length} finished`);
          if (current) summary.push(`${phases[current.phase] || 'Preparing'} · ${key(current)}`);
          if (applying) summary.push('Changes to this project will finish.');
        } else if (job) {
          for (const status of ['completed','skipped','failed','cancelled']) {
            const n = items.filter(item=>item.state===status).length;
            if (n) summary.push(`${n} ${status==='completed'?'compacted':status}`);
          }
          const completed = items.filter(item=>item.state==='completed');
          if (completed.length && completed.every(item=>count(item.reclaimed_physical_bytes))) {
            summary.push(sizeOf(completed.reduce((sum,item)=>sum+item.reclaimed_physical_bytes,0))+' freed on disk');
          }
        }
        setText(jobSummary,summary.join(' · '));
        setText($('#space-job-error'),problem || job?.error || '');
        const canStop = active && !cancelling && !problem && (remaining || (current && !applying));
        if ((!canStop && document.activeElement===stop) || (!problem && document.activeElement===retry)) {
          $('#space-progress').focus({preventScroll:true});
        }
        stop.hidden = !active || !!problem;
        stop.disabled = !canStop;
        setText(stop,cancelling ? 'Cancelling…' : applying && remaining ? 'Cancel remaining' : 'Cancel compaction');
        retry.hidden = !problem;
        $('details',jobPanel).hidden = !job;
        setHTML(results,items.map(projectResult).join(''));
      }
      function setJob(next, problem='') {
        clearTimeout(poll);
        if (job?.id!==next?.id) {
          for (const node of [results,jobSummary,$('#space-job-error'),$('#space-job-title')]) clearContent(node);
          $('details',jobPanel).open = false;
        }
        job = next;
        renderJob(problem);
        if (activeJob() && !document.hidden) poll = setTimeout(()=>checkJob(job.id),2000);
      }
      // A read started before confirmation or cancellation must not restore an older job or phase.
      async function checkJob(id, cancel=false) {
        if (stopping || loading==='confirm') return;
        const request = ++jobRevision;
        clearTimeout(poll);
        if (cancel) {
          stopping = true;
          renderJob();
        }
        let next = job, problem = '';
        try {
          const path = id ? `${queuePath}/${id}` : queuePath;
          const data = cancel ? await post({},path+'/cancel') : await api(path,{global:true});
          if (request!==jobRevision) return;
          if (id ? data.job?.id!==id || !validJob(data.job,job.items.map(item=>item.project))
                 : data.job!==null && !validJob(data.job)) throw new Error('Invalid compaction status.');
          next = data.job;
          if (!next && activeJob()) problem = 'The server no longer has this job. Check storage before retrying.';
        } catch (err) {
          if (request!==jobRevision) return;
          problem = (cancel ? 'Could not confirm cancellation. ' : 'Could not check compaction. ')+err.message;
          if (id && err.status===404) {
            next = null;
            problem += ' Check storage before retrying.';
          }
        }
        stopping = false;
        const active = activeJob(), changed = job?.id!==next?.id;
        setJob(next,problem);
        if (changed || active!==activeJob()) invalidate();
        if (active && !activeJob() && !$('#page-storage').classList.contains('active')) {
          toast(problem || `Database compaction ${job.state}. See Storage & archives for results.`,!!problem || job?.state==='failed');
        }
      }
      stop.addEventListener('click',()=>{if (!stop.disabled && !stop.hidden) checkJob(job.id,true);});
      retry.addEventListener('click',()=>checkJob());
      $('[data-page=storage]').addEventListener('click',()=>checkJob());
      document.addEventListener('visibilitychange',()=>{
        if (document.hidden) clearTimeout(poll);
        else if (activeJob()) checkJob(job.id);
      });
      checkJob();

      async function confirm() {
        const item = review;
        if (!item || !dialog.open || apply.disabled || dialog._session!==item.session || generation!==item.before
            || (item.action==='trash' && !ack.checked)) return;
        const queued = item.action==='queue';
        if (queued) jobRevision++;
        review = null;
        loading = 'confirm';
        const note = $('#space-review-status');
        setText(note,(queued?'Starting background compaction.':'Applying this selection.')+' Closing this review will not cancel the operation.');
        if (document.activeElement === apply) note.focus({preventScroll:true});
        apply.disabled = true;
        let focusTarget;
        await run(async () => {
          let message, failed = false;
          try {
            const data = await post({...item.body,confirm:true,preview_token:item.token});
            if (queued) {
              if (data.preview!==false || !validJob(data.job,item.body.projects)) {
                throw new Error('Compaction status unknown. Check Storage & archives before retrying.');
              }
              setJob(data.job);
              message = $('#space-job-title').textContent;
            } else {
              if (!matches(data,item.body) || data.preview!==false || typeof data.applied!=='boolean') {
                throw new Error('Outcome unknown. Check the selected data before retrying.');
              }
              failed = !data.applied || !!data.warning;
              if (data.warning || !data.applied) message = data.warning || 'No change was reported. Check the selected data.';
              else if (item.action==='logs') message = `Logs moved to trash. Batch ${data.batch}. No space freed yet.${data.recoverable_at?' Files are in '+data.recoverable_at+'.':''}`;
              else if (item.action==='trash') message = `Trash batch ${item.body.batch} permanently deleted.`;
              else message = 'Database compacted. Saved records were preserved.' + (count(data.reclaimed_physical_bytes) ? ` ${sizeOf(data.reclaimed_physical_bytes)} freed on disk.` : '');
              if (data.audit_warning) message += ' '+data.audit_warning;
            }
          } catch (err) {
            failed = true;
            message = err.message;
          } finally { loading = ''; }
          const same = generation===item.before;
          if (same && ((dialog.open && dialog._session===item.session) || output.contains(document.activeElement))) {
            focusTarget = queued && !failed ? $('#space-progress') : scanButton;
          }
          invalidate();
          if (same) {
            if (failed) error = message;
            else if (!queued) receipt = `${message} Scan again to see current usage.`;
          }
          if (queued && failed) checkJob();
          if ((queued && failed) || !same || !$('#page-storage').classList.contains('active')) toast(message,failed);
        });
        if (focusTarget && $('#page-storage').classList.contains('active')) focusTarget.focus();
      }

      function change(next) {
        clear();
        view = next;
        render(false,false);
      }
      for (const button of panel.querySelectorAll('[data-space-view]')) {
        button.addEventListener('click',()=> {
          if (!locked && button.dataset.spaceView!==view) change(button.dataset.spaceView);
        });
      }
      for (const node of [scope,category,age]) node.addEventListener('change',()=>{
        if (locked) return;
        if (node===scope) project = scope.value || null;
        if (category.value==='compact') age.value = '';
        change(view);
      });
      scanButton.addEventListener('click',()=>scan());
      previous.addEventListener('click',()=>{if (report?.offset) scan(report.offset-pageSize,previous);});
      nextPage.addEventListener('click',()=>{if (report?.has_more) scan(report.next_offset,nextPage);});
      output.addEventListener('change',event=>{
        const box = event.target.closest('[data-space-select]');
        if (!box || locked || !report) return;
        const row = report.items[box.dataset.row];
        if (box.checked) {
          if (eligible(row) && selected.size<maxSelected) selected.set(row.project,row);
        } else selected.delete(row.project);
        renderSelection();
      });
      $('#space-select').addEventListener('click',()=>{
        if (locked || !report) return;
        for (const row of report.items) {
          if (selected.size>=maxSelected) break;
          if (eligible(row)) selected.set(row.project,row);
        }
        renderSelection();
      });
      $('#space-clear').addEventListener('click',()=>{
        if (locked) return;
        selected.clear();
        renderSelection();
      });
      $('#space-selected').addEventListener('click',()=>{
        if (!locked && selected.size && !activeJob()) preview(null,[...selected.values()]);
      });
      output.addEventListener('click',event=>{
        const button = event.target.closest('[data-space-link]');
        if (!button || locked) return;
        const row = report?.items[Number(button.dataset.row)], next = button.dataset.spaceLink;
        if (!row) return;
        if (next==='review') {
          if (row.kind==='compact' && activeJob()) return;
          return preview(row,row.kind==='compact' && large(row) ? [row] : null);
        }
        project = row.project;
        pinned = row;
        category.value = next==='compact' ? 'compact':'';
        age.value = '';
        if (output.contains(document.activeElement)) scanButton.focus({preventScroll:true});
        change(next==='compact'?'cleanup':next);
        $('#space-title').scrollIntoView({block:'nearest'});
        scan(undefined,scanButton);
      });
      ack.addEventListener('change',()=>{apply.disabled = !review || !ack.checked;});
      apply.addEventListener('click',confirm);
      dialog.addEventListener('close',()=>{if (!dialog.open) review = null;});
      return {select,render,clear,activeJob};
    }
