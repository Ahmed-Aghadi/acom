    // All storage scans share a nonblocking lock. Polling only reuses snapshots.
    const storageView = (() => {
      const disk = {path:'/storage', validate:validateDisk, reports:new Map(), errors:new Map()};
      const retention = {path:'/storage/retention', validate:validateRetention, reports:new Map(), errors:new Map()};
      const all = $('#retention-all');
      let scope = state.selectedProject, revision = 0, pending = null, displayed = null;
      const count = value => Number.isSafeInteger(value) && value >= 0;
      function sizeOf(value, roundingMode) {
        const unit = Math.min(5, Math.floor(Math.log2(Math.max(1, value)) / 10));
        return `${(value / 1024 ** unit).toLocaleString(undefined, {maximumFractionDigits:unit ? 2 : 0, roundingMode})} ${['B','KiB','MiB','GiB','TiB','PiB'][unit]}`;
      }

      const details = createStorageDetails({
        count, sizeOf, invalidate,
        async run(work) {
          if (pending) return;
          pending = {view:details, revision};
          render();
          try { await work(); }
          finally { pending = null; render(); }
        }
      });
      function invalidate() {
        revision++;
        for (const view of [disk,retention]) {
          view.errors.clear();
          view.reports.clear();
        }
        displayed = null;
        clearContent($('#retention-report'));
        details.clear();
        render();
      }
      function select(project) {
        details.select(project);
        scope = project;
        revision++;
        all.checked = project == null;
        displayed = null;
        clearContent($('#retention-report'));
        $('#retention-report').hidden = true;
      }
      function render() {
        if (scope !== state.selectedProject) select(state.selectedProject);
        details.render(!!pending, pending?.view === details);
        renderDisk(scope);
        renderRetention(scope == null || all.checked ? null : scope);
      }
      function remember(map, project, value) {
        map.delete(project);
        if (map.size >= 12) map.delete(map.keys().next().value);
        map.set(project, value);
      }
      async function scan(view) {
        if (pending || details.activeJob()) return;
        render();
        const project = view === retention && all.checked ? null : scope;
        const request = {view, project, revision};
        pending = request;
        const current = () => scope === state.selectedProject && request.revision === revision;
        view.errors.delete(project);
        render();
        try {
          const report = await api(query(view.path,{project}));
          view.validate(report,project);
          if (current()) remember(view.reports, project, report);
        } catch (error) {
          if (current()) remember(view.errors, project, error.message);
        } finally {
          pending = null;
          render();
        }
      }
      $('#storage-calculate').addEventListener('click', () => scan(disk));
      $('#retention-check').addEventListener('click', () => scan(retention));
      all.addEventListener('change', () => {
        revision++;
        displayed = null;
        clearContent($('#retention-report'));
        render();
      });

      function renderDisk(project) {
        const report = disk.reports.get(project), error = disk.errors.get(project);
        const busy = pending?.view === disk;
        const name = state.projects.find(p => p.id === project)?.name;
        setText($('#storage-scope'), project == null ? 'All projects; no project selected.' : `Project #${project}${name ? ` · ${name}` : ''}`);
        $('#storage-panel').setAttribute('aria-busy', String(busy));
        $('#storage-calculate').disabled = !!pending || details.activeJob();
        setText($('#storage-calculate'), busy ? 'Calculating…' : report ? 'Calculate again' : 'Calculate disk usage');
        let status = 'Not calculated yet.';
        if (busy) status = pending.project === project && pending.revision === revision ? 'Calculating disk usage…' : 'A previous selection’s calculation is still running. Wait before calculating this selection.';
        else if (error) status = `Calculation failed: ${error}${report ? ' Previous result retained.' : ''}`;
        else if (report) status = report.complete ? 'Calculation complete. Usage may have changed since this scan.' : `Partial calculation${report.limited ? ' (scan limit reached)' : ''}: totals are lower bounds. ${fmt(report.skipped)} entries skipped; additional entries may not have been visited.`;
        setText($('#storage-status'), status);
        $('#storage-status').classList.toggle('inline-error', !!error && !busy);
        $('#storage-report').hidden = !report;
        if (!report) return;
        $('[data-storage-project]').hidden = project == null;
        const sizes = report.bytes;
        const showSize = (id, value, total) => {
          const node = $(`#storage-${id}`);
          setText(node, `${report.complete ? '' : 'At least '}${sizeOf(value)}`);
          node.title = `${fmt(value)} allocated bytes`;
          const measured = report.complete && total > 0;
          node.classList.toggle('measured', measured);
          if (measured) node.style.setProperty('--share', `${100 * value / total}%`);
          else node.style.removeProperty('--share');
        };
        if (project != null) {
          showSize('project', sizes.project);
          let other = sizes.project;
          for (const key of ['core','logs','metrics','native']) {
            const bytes = sizes[`project_${key}`];
            other -= bytes;
            showSize(`project-${key}`, bytes, sizes.project);
          }
          showSize('project-other', other, sizes.project);
        }
        showSize('total', sizes.total);
        showSize('all-projects', sizes.all_project_logs, sizes.total);
        for (const key of ['database','metrics','native','trash','other']) showSize(key, sizes[key], sizes.total);
        setText($('#storage-home'), report.home);
        setText($('#storage-scanned'), `${when(report.started_at)} → ${when(report.completed_at)}`);
      }

      function validateDisk(report, project) {
        if (report.project !== project || typeof report.home !== 'string' || typeof report.complete !== 'boolean' || typeof report.limited !== 'boolean'
            || ![report.started_at, report.completed_at, report.entries, report.skipped,...['all_project_logs','database','metrics','native','trash','other','total'].map(key=>report.bytes?.[key])].every(count)
            || !['project','project_core','project_logs','project_metrics','project_native'].every(key=>project==null?report.bytes?.[key]===null:count(report.bytes?.[key]))
            || report.completed_at < report.started_at || (report.complete && (report.limited || report.skipped !== 0))
            || report.bytes.total !== ['all_project_logs','database','metrics','native','trash','other'].reduce((total,key)=>total+report.bytes[key],0)
            || (project!=null&&(report.bytes.project>report.bytes.total||report.bytes.project<['project_core','project_logs','project_metrics','project_native'].reduce((total,key)=>total+report.bytes[key],0)
              || [['project_core','database'],['project_logs','all_project_logs'],['project_metrics','metrics'],['project_native','native']].some(([local,global])=>report.bytes[local]>report.bytes[global])))) throw new Error('Invalid disk usage response.');
      }

      const ages = {lt_7d:'0–6 days', d7_30:'7–29 days', d30_90:'30–89 days', gte_90d:'90+ days', unknown:'Unknown'};
      const types = {captured_logs:'Output logs', captured_native:'Native copies', removed_project:'Removed projects', metrics_history:'Metric history', other:'Other'};
      const categories = {
        project_receipts: ['Project receipts','Receipts','JSON bytes','logical_bytes','Age starts when the command receipt was recorded. Size includes the saved event details.'],
        global_receipts: ['Installation receipts','Receipts','JSON bytes','logical_bytes','Age starts when the installation saved the response. Size covers the response text.'],
        trash: ['Recoverable trash','Entries','Allocated','allocated_bytes','Counts files and directories by modification date. A file can be older than its time in the trash.'],
        native_history: ['Native history','Revisions','Compressed','unique_payload_bytes','Only older revisions are counted. Age starts at capture. Shared chunks appear in each group that uses them and only once in the total.']
      };
      const reasons = {
        scan_limit:'Scan limit reached', older_events_not_scanned:'Older events omitted', older_receipts_not_scanned:'Older receipts omitted',
        older_revisions_not_scanned:'Older revisions omitted', hardlink_shared:'Shared hard links skipped', native_blob_missing:'Missing history data'
      };
      function validateRetention(report, project) {
        const invalid = () => { throw new Error('Invalid retention response.'); };
        if (!report || report.project !== project || !count(report.as_of) || !count(report.limits?.scanned) ||
            !Array.isArray(report.scopes) || report.scopes.length !== Object.keys(categories).length) invalid();
        for (const key of Object.keys(categories)) {
          const row = report.scopes.find(item => item?.scope === key);
          const outside = key === 'global_receipts' && project != null;
          if (!row || !(row.reason == null || typeof row.reason === 'string') || !(outside ? row.status === 'out_of_scope' : ['complete','partial','unavailable'].includes(row.status))) invalid();
          if (outside || row.status === 'unavailable') continue;
          if (!count(row.skipped) || (row.status === 'complete' && (row.limited || row.skipped))) invalid();
          const valid = amount => count(amount?.count) && count(amount.logical_bytes)
            && (key !== 'trash' || count(amount.allocated_bytes))
            && (key !== 'native_history' || (count(amount.unique_payload_bytes) && count(amount.shared_payload_bytes) &&
                amount.shared_payload_bytes <= amount.unique_payload_bytes));
          const check = (total, buckets) => {
            const groups = Object.keys(ages).map(age => buckets?.[age]);
            if (!valid(total) || !groups.every(valid)) invalid();
            for (const field of key === 'trash' ? ['count','logical_bytes','allocated_bytes'] : ['count','logical_bytes']) {
              if (groups.reduce((sum,group) => sum+group[field],0) !== total[field]) invalid();
            }
          };
          check(row,row.buckets);
          if (key === 'native_history' && !count(row.archive_allocated_bytes)) invalid();
          if (key === 'trash') {
            for (const kind of Object.keys(types)) check(row.types?.[kind]?.total,row.types?.[kind]?.buckets);
            for (const field of ['count','logical_bytes','allocated_bytes']) {
              if (Object.keys(types).reduce((sum,kind) => sum+row.types[kind].total[field],0) !== row[field]) invalid();
            }
          }
        }
        if (report.complete !== report.scopes.every(row => ['complete','out_of_scope'].includes(row.status))) invalid();
      }
      function ageTable(key, buckets, name) {
        const [,units,label,field] = categories[key];
        const rows = Object.entries(ages).map(([age,title]) => {
          const data = buckets[age];
          if (age === 'unknown' && !data.count) return '';
          return `<tr><th scope="row">${title}</th><td>${fmt(data.count)}</td><td title="${fmt(data[field])} bytes">${sizeOf(data[field])}</td></tr>`;
        }).join('');
        return `<table aria-label="${name} by age"><thead><tr><th scope="col">Age</th><th scope="col">${units}</th><th scope="col">${label}</th></tr></thead><tbody>${rows}</tbody></table>`;
      }
      function category(row) {
        const key = row.scope;
        if (row.status === 'out_of_scope') return '';
        const [title,units,label,field,description] = categories[key];
        if (row.status === 'unavailable') {
          return `<div class="retention-missing"><strong>${title}</strong>Unavailable · ${esc((row.reason || 'read failed').replaceAll('_',' '))}</div>`;
        }
        const partial = row.status === 'partial';
        const warning = partial ? `<p class="inline-error">${esc(reasons[row.reason] || 'Incomplete scan')}. Values are lower bounds. ${fmt(row.skipped)} skipped.</p>` : '';
        const value = row[field];
        const noun = row.count !== 1 ? units.toLowerCase() : key === 'trash' ? 'entry' : key === 'native_history' ? 'revision' : 'receipt';
        const details = key === 'native_history'
          ? `<p>${sizeOf(row.logical_bytes)} in revision files. ${sizeOf(row.shared_payload_bytes)} compressed across multiple age groups. The entire archive, including current data, uses ${sizeOf(row.archive_allocated_bytes)} on disk.</p>`
          : key === 'trash' ? Object.entries(types).map(([kind,title]) => {
              const group = row.types[kind];
              if (!group.total.count) return '';
              return `<details><summary>${title}<strong>${sizeOf(group.total.allocated_bytes)}</strong></summary>${ageTable(key,group.buckets,title)}</details>`;
            }).join('') : '';
        return `<details class="retention-category" data-retention="${key}">
          <summary><strong>${title}</strong><span>${partial?'Partial · ':''}${fmt(row.count)} ${noun}</span>
          <span title="${fmt(value)} bytes"><b>${sizeOf(value)}</b> ${label === 'JSON bytes' ? 'JSON' : label.toLowerCase()}</span></summary>
          ${warning}<p>${description}</p>${ageTable(key,row.buckets,title)}${details}</details>`;
      }
      function renderRetention(project) {
        const report = retention.reports.get(project), error = retention.errors.get(project);
        const busy = pending?.view === retention;
        all.checked = project == null;
        all.disabled = scope == null || !!pending;
        $('#retention-check').disabled = !!pending || details.activeJob();
        $('#retention-panel').setAttribute('aria-busy', String(busy));
        setText($('#retention-check'), busy ? 'Checking…' : report ? 'Check again' : 'Check retention');
        const name = state.projects.find(item => item.id === project)?.name;
        setText($('#retention-scope'), project == null ? 'Entire installation' : name || `Project #${project}`);
        let message = 'Not checked yet.';
        if (busy) message = pending.revision === revision ? 'Checking retention…' : 'Finishing the check for the previous selection…';
        else if (error) message = `Check failed. ${error}${report ? ' Previous result retained.' : ''}`;
        else if (report) message = `${report.complete?'Checked':'Partial check'} · ${when(report.as_of)} · ${fmt(report.limits.scanned)} items scanned`;
        setText($('#retention-status'), message);
        $('#retention-status').classList.toggle('inline-error', !!error && !busy);
        const output = $('#retention-report');
        output.hidden = !report;
        if (report && displayed !== report) {
          setHTML(output, report.scopes.map(category).join('') +
            '<p>Sizes use different measures. They cannot be added or used to predict how much space deletion would free.</p>');
        }
        displayed = report;
      }
      return {select, render, invalidate, sizeOf};
    })();
