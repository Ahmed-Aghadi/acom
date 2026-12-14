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
      const titles = {logs:'Move logs to trash',trash:'Delete batch permanently',compact:'Compact database'};
      const pageSize = 10;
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
        review = report = null;
        receipt = error = '';
        if (dialog.open) dialog.close();
        for (const node of [status,output,$('#space-description')]) clearContent(node);
        output.hidden = true;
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
        const hint = view === 'projects' && report?.items.length
          ? 'Choose Agents for logs and session backups, Core data for tables, or Cleanup to preview savings.'
          : descriptions[view];
        setText($('#space-description'),hint + (days ? ' Age uses the newest modification. Unknown ages and free pages are excluded.' : ''));
        setText(scanButton,active && loading === 'scan' ? 'Scanning…' : report ? 'Scan again' : `Scan ${labels[view]}`);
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
        if (row.database) parts.push(stores[row.database]);
        if (row.batch) parts.push('Batch '+short(row.batch));
        return parts.join(' · ');
      }
      function entry(row, index) {
        let detail = '', actions = '';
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
          const files = row.kind==='compact'?'':`<span>${fmt(row.files)} ${row.files===1?'file':'files'} · Modified ${modified}</span>`;
          const effect = row.kind==='compact'?'Keeps every record':'Permanently deletes this batch';
          const estimate = row.kind==='logs'?'Moves to trash · 0 B freed now':`${effect} · About ${sizeOf(row.estimated_bytes)} back`;
          detail = `<div class="space-estimate">${files}<strong>${esc(row.blocked || estimate)}</strong></div>`;
          if (!row.blocked) actions = link('review','Review');
        }
        return `<li><div class="space-id"><strong>${esc(subject(row))}</strong><span title="${esc(identity(row,true))}">${esc(identity(row))}</span></div>
          <div class="space-mix">${detail}</div>
          <strong class="space-size" title="${fmt(row.bytes)} bytes">${sizeOf(row.bytes)}</strong>
          ${actions?`<div class="space-actions">${actions}</div>`:''}</li>`;
      }
      async function scan(offset, focusOrigin) {
        if (locked) return;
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

      const post = body => api('/storage/manage',{global:true,method:'POST',body:JSON.stringify(body)});
      function matches(data, body) {
        return data && (data.project === (body.project ?? null)) &&
          Object.entries(body).every(([field,value])=>data[field]===value);
      }
      function impact(data) {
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
          ? `<div>Free space required temporarily<strong>${sizeOf(data.minimum_temporary_bytes)}</strong></div>`
          : `<div>${fmt(data.files)} ${data.files===1?'file':'files'}<strong>${sizeOf(data.bytes)}</strong></div>`;
        const files = data.largest_files;
        const sample = Array.isArray(files) && files.length ? `<details class="space-sample">
          <summary>${files.length===data.files?'Files in this batch':'Largest '+fmt(files.length)+' files'}</summary>
          <ul role="list">${files.map(file=>`<li><code>${esc(file.name)}</code><strong>${sizeOf(file.bytes)}</strong></li>`).join('')}</ul></details>` : '';
        return `<div class="space-facts">${size}<div>Estimated savings<strong>${sizeOf(data.estimated_bytes)}</strong></div></div>
          <p id="space-impact-summary">${esc(copy[0])}</p><p>${esc(copy[1])}</p>${sample}`;
      }
      async function preview(row) {
        const action = row.kind==='agent' ? 'logs':row.kind;
        const body = {action};
        if (row.project) body.project = row.project;
        if (action==='logs') body.agent = row.agent;
        if (action==='trash') Object.assign(body,{batch:row.batch,category:row.category});
        const target = $('#space-review-target'), note = $('#space-review-status'), content = $('#space-impact');
        for (const node of [target,note,content]) clearContent(node);
        content.hidden = true;
        setHTML(target,`<strong>${esc(subject(row))}</strong><span>${esc(identity(row,true))}</span>`);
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
            if (!matches(data,body) || data.preview!==true || !uuid(data.preview_token) || !count(data.bytes)
                || !count(data.estimated_bytes) || (action!=='compact' && !count(data.files)) || !count(data.expires_in)
                || (action==='compact' && (!count(data.minimum_temporary_bytes) || !data.minimum_temporary_bytes))
                || (action==='trash' && (!Array.isArray(data.largest_files) || data.largest_files.length!==Math.min(12,data.files)
                    || !data.largest_files.every(file=>typeof file?.name==='string' && count(file.bytes))))) {
              throw new Error('Invalid preview. Nothing was confirmed.');
            }
            if (data.bytes !== (row.kind==='agent'?row.logs_bytes:row.bytes)
                || (row.kind!=='agent' && data.estimated_bytes!==row.estimated_bytes)
                || (action==='logs' && (!data.files || data.estimated_bytes!==0))
                || (row.kind==='logs' && (data.modified_at!==row.modified_at || data.files!==row.files))
                || (action==='trash' && (data.files!==row.files || data.modified_at!==row.modified_at))) {
              throw new Error('The selection changed since this scan. Scan again before continuing.');
            }
            setHTML(content,impact(data));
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

      async function confirm() {
        const item = review;
        if (!item || !dialog.open || apply.disabled || dialog._session!==item.session || generation!==item.before
            || (item.action==='trash' && !ack.checked)) return;
        review = null;
        loading = 'confirm';
        const note = $('#space-review-status');
        setText(note,'Applying this selection. Closing this review will not cancel the operation.');
        if (document.activeElement === apply) note.focus({preventScroll:true});
        apply.disabled = true;
        let focusScan = false;
        await run(async () => {
          let message, failed = false;
          try {
            const data = await post({...item.body,confirm:true,preview_token:item.token});
            if (!matches(data,item.body) || data.preview!==false || typeof data.applied!=='boolean') {
              throw new Error('Outcome unknown. Check the selected data before retrying.');
            }
            failed = !data.applied || !!data.warning;
            if (data.warning || !data.applied) message = data.warning || 'No change was reported. Check the selected data.';
            else if (item.action==='logs') message = `Logs moved to trash. Batch ${data.batch}. No space freed yet.${data.recoverable_at?' Files are in '+data.recoverable_at+'.':''}`;
            else if (item.action==='trash') message = `Trash batch ${item.body.batch} permanently deleted.`;
            else message = 'Database compacted. Saved records were preserved.' + (count(data.reclaimed_physical_bytes) ? ` ${sizeOf(data.reclaimed_physical_bytes)} freed on disk.` : '');
            if (data.audit_warning) message += ' '+data.audit_warning;
          } catch (err) {
            failed = true;
            message = err.message;
          } finally { loading = ''; }
          const same = generation===item.before;
          focusScan = same && ((dialog.open && dialog._session===item.session) || output.contains(document.activeElement));
          invalidate();
          if (same) {
            if (failed) error = message;
            else receipt = `${message} Scan again to see current usage.`;
          }
          if (!same || !$('#page-storage').classList.contains('active')) toast(message,failed);
        });
        if (focusScan && $('#page-storage').classList.contains('active')) scanButton.focus();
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
      output.addEventListener('click',event=>{
        const button = event.target.closest('[data-space-link]');
        if (!button || locked) return;
        const row = report?.items[Number(button.dataset.row)], next = button.dataset.spaceLink;
        if (!row) return;
        if (next==='review') return preview(row);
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
      return {select,render,clear};
    }
