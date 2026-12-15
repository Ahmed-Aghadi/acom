(() => {
  'use strict';

  const css = `
    .acom-issues{min-width:0;color:var(--ink);container:issues / inline-size}
    .acom-issues *{box-sizing:border-box}
    .acom-issues button,.acom-issues input,.acom-issues select{font:inherit}
    .acom-issues button{cursor:pointer;min-height:36px;padding:8px 12px;border:1px solid var(--line);border-radius:8px;background:var(--panel);color:var(--ink)}
    .acom-issues button:hover:not(:disabled){background:var(--surface);border-color:var(--muted)}
    .acom-issues button:disabled{cursor:default;opacity:.55}
    .acom-issues :focus-visible{outline:3px solid var(--accent);outline-offset:2px}
    .acom-issues .is-head{display:flex;align-items:start;justify-content:space-between;gap:16px;margin-bottom:22px}
    .acom-issues .is-eyebrow{margin:0 0 4px;color:var(--muted);font-size:12px;font-weight:600;letter-spacing:.06em;text-transform:uppercase}
    .acom-issues h1{margin:0;font-size:clamp(24px,2.4vw,30px);line-height:1.2;letter-spacing:-.035em}
    .acom-issues .is-description{max-width:62ch;margin:8px 0 0;color:var(--secondary)}
    .acom-issues .is-head button{flex:none}
    .acom-issues .is-tabs{display:flex;gap:6px;flex-wrap:wrap;border-bottom:1px solid var(--line);margin-bottom:18px;padding-bottom:10px}
    .acom-issues .is-tabs button{border-color:transparent;background:transparent;color:var(--secondary);font-weight:600}
    .acom-issues .is-tabs button[aria-pressed=true]{background:var(--accent-soft);color:var(--accent)}
    .acom-issues .is-tabs .is-count{margin-left:6px;font-size:12px;font-weight:500}
    .acom-issues .is-filters{display:flex;align-items:end;gap:12px;flex-wrap:wrap;margin-bottom:18px}
    .acom-issues .is-field{display:grid;gap:5px;min-width:0}
    .acom-issues .is-field>span{font-size:12px;color:var(--muted);font-weight:600}
    .acom-issues .is-project{flex:1 1 240px;max-width:420px}
    .acom-issues .is-agent{width:128px}
    .acom-issues input,.acom-issues select{width:100%;min-height:38px;padding:8px 10px;border:1px solid var(--line);border-radius:8px;background:var(--panel);color:var(--ink);min-width:0}
    .acom-issues select{overflow:hidden;text-overflow:ellipsis}
    .acom-issues .is-filter-error{color:var(--danger);margin:-10px 0 14px}
    .acom-issues .is-notice{border:1px solid var(--line);border-radius:9px;padding:10px 13px;margin-bottom:14px;background:var(--surface);color:var(--secondary)}
    .acom-issues .is-notice[data-error=true]{border-color:var(--danger);color:var(--danger)}
    .acom-issues .is-layout{display:grid;grid-template-columns:minmax(280px,1fr) minmax(320px,.9fr);gap:18px;align-items:start}
    .acom-issues .is-layout:has(.is-detail[hidden]){grid-template-columns:minmax(0,1fr)}
    .acom-issues .is-list,.acom-issues .is-detail{min-width:0;border:1px solid var(--line);border-radius:12px;background:var(--panel);box-shadow:var(--shadow)}
    .acom-issues .is-list-head{padding:15px 18px;border-bottom:1px solid var(--line);display:flex;justify-content:space-between;gap:10px;align-items:baseline;color:var(--secondary)}
    .acom-issues .is-list-head strong{color:var(--ink);font-size:15px}
    .acom-issues .is-list-head span{font-size:12px}
    .acom-issues .is-rows{list-style:none;margin:0;padding:0}
    .acom-issues .is-rows li+li{border-top:1px solid var(--line)}
    .acom-issues .is-row{display:block;width:100%;padding:15px 18px;border:0;border-radius:0;text-align:left;background:transparent;min-width:0}
    .acom-issues .is-row:hover:not(:disabled){background:var(--surface);border-color:transparent}
    .acom-issues .is-row[aria-current=true]{background:var(--accent-soft)}
    .acom-issues .is-row-top{display:flex;gap:8px;align-items:center;flex-wrap:wrap}
    .acom-issues .is-row-title{font-weight:650;overflow-wrap:anywhere;min-width:0}
    .acom-issues .is-row-message{display:block;margin-top:5px;color:var(--secondary);overflow-wrap:anywhere}
    .acom-issues .is-row-meta{display:flex;gap:5px 10px;flex-wrap:wrap;margin-top:8px;color:var(--muted);font-size:12px}
    .acom-issues .is-severity{display:inline-flex;align-items:center;border-radius:5px;padding:2px 7px;font-size:11px;font-weight:700;text-transform:uppercase;letter-spacing:.03em}
    .acom-issues .is-severity[data-severity=error]{color:var(--danger);background:color-mix(in srgb,var(--danger) 12%,transparent)}
    .acom-issues .is-severity[data-severity=warning]{color:var(--warn);background:color-mix(in srgb,var(--warn) 12%,transparent)}
    .acom-issues .is-severity[data-severity=info]{color:var(--info);background:color-mix(in srgb,var(--info) 12%,transparent)}
    .acom-issues .is-empty{padding:36px 20px;text-align:center;color:var(--secondary)}
    .acom-issues .is-empty strong{display:block;color:var(--ink);font-size:16px;margin-bottom:4px}
    .acom-issues .is-page{padding:12px 18px;border-top:1px solid var(--line)}
    .acom-issues .is-detail{padding:20px;position:sticky;top:20px}
    .acom-issues .is-detail-head{display:flex;align-items:center;justify-content:space-between;gap:12px}
    .acom-issues .is-close{width:36px;padding:0;font-size:24px;line-height:1}
    .acom-issues .is-detail h2{font-size:19px;line-height:1.3;margin:10px 0;overflow-wrap:anywhere}
    .acom-issues .is-detail h3{font-size:13px;margin:22px 0 6px}
    .acom-issues .is-detail p{margin:5px 0 0;color:var(--secondary);overflow-wrap:anywhere}
    .acom-issues .is-detail .is-action{color:var(--ink)}
    .acom-issues .is-detail dl{display:grid;grid-template-columns:minmax(100px,auto) minmax(0,1fr);gap:7px 16px;margin:12px 0;font-size:13px}
    .acom-issues .is-detail dt{color:var(--muted)}
    .acom-issues .is-detail dd{margin:0;overflow-wrap:anywhere}
    .acom-issues .is-detail-actions{display:flex;gap:8px;flex-wrap:wrap;margin-top:20px}
    .acom-issues .is-primary{background:var(--primary);border-color:var(--primary);color:var(--on-primary)}
    .acom-issues .is-primary:hover:not(:disabled){background:var(--primary);filter:brightness(.94)}
    .acom-issues .is-detail-hint{font-size:12px;color:var(--muted);margin-top:12px}
    .acom-issues .is-row-meta>span{min-width:0;overflow-wrap:anywhere}
    .acom-issues .is-back{display:none}
    .acom-issues .is-list .is-row{height:auto;white-space:normal}
    @container issues (max-width:710px){
      .acom-issues .is-layout{grid-template-columns:minmax(0,1fr)}
      .acom-issues .is-detail{position:static}
      .acom-issues .is-layout[data-selected=false] .is-detail,.acom-issues .is-layout[data-selected=true] .is-list{display:none}
      .acom-issues .is-back{display:block;margin-bottom:16px}
      .acom-issues .is-close{display:none}
      .acom-issues:has(.is-layout[data-selected=true]) :is(.is-tabs,.is-filters,.is-description,.is-filter-error){display:none}
    }
    @media(max-width:520px){.acom-issues .is-head{align-items:start}.acom-issues .is-head button{padding:7px 9px}.acom-issues .is-tabs button{padding:7px 9px}.acom-issues .is-filters{gap:9px}.acom-issues .is-project{flex-basis:100%;max-width:none}.acom-issues .is-detail{padding:17px}}
  `;

  const el = (tag, cls, value) => {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    if (value != null) node.textContent = String(value);
    return node;
  };
  const stateOf = row => row.resolved_at != null ? 'resolved' : row.acknowledged_at != null ? 'acknowledged' : 'open';
  const date = seconds => seconds == null ? '—' : new Date(seconds * 1000).toLocaleString();
  const label = key => key.replaceAll('_', ' ').replace(/\b\w/g, character => character.toUpperCase());
  const occurrences = row => {
    const count = row.occurrences || 1;
    const unit = row.code === 'usage.check' ? 'failed check' : 'occurrence';
    return `${count} ${unit}${count === 1 ? '' : 's'}`;
  };
  const safeDetails = ['revision', 'previous', 'before_revision', 'changes', 'first_difference', 'kind',
    'status','operation','phase','provider','cause','stage','expected_bytes','observed_bytes',
    'identity_changed','skipped_bytes','previous_offset','streaming','last_success','io_kind','consecutive','resource',
    'projects_checked','databases_checked','unregistered_projects','stage_directories','residual_entries','scan_limited'];

  function mount(host, { request, inspect, projects, current, onChange = () => {}, moreProjects, loadProjects }) {
    if (!(host instanceof Element)) throw new TypeError('Issues host is required');
    let destroyed = false, generation = 0, activeState = 'open', activeProject = '', activeAgent = '';
    let page = null, rows = [], selected = null, pending = false, loading = null, deferred = null;
    const root = el('section', 'acom-issues');
    const style = el('style'); style.textContent = css;
    root.append(style);
    const head = el('header', 'is-head');
    const titleBox = el('div');
    titleBox.append(el('p', 'is-eyebrow', 'Operations'), el('h1', '', 'Issues'), el('p', 'is-description', 'Review failures and changes across projects.'));
    const refreshButton = el('button', '', 'Refresh'); refreshButton.type = 'button';
    head.append(titleBox, refreshButton);
    const tabs = el('div', 'is-tabs'); tabs.setAttribute('role', 'group'); tabs.setAttribute('aria-label', 'Issue status');
    const tabButtons = {};
    for (const state of ['open', 'acknowledged', 'resolved', 'all']) {
      const button = el('button'); button.type = 'button'; button.dataset.state = state;
      button.append(el('span', '', label(state)), el('span', 'is-count'));
      button.addEventListener('click', () => { if (activeState !== state) { activeState = state; selected = null; filterChanged(); } });
      tabs.append(button); tabButtons[state] = button;
    }
    const filters = el('div', 'is-filters');
    const projectLabel = el('label', 'is-field is-project'); projectLabel.append(el('span', '', 'Project'));
    const projectSelect = el('select'); projectSelect.setAttribute('aria-label', 'Project'); projectLabel.append(projectSelect);
    const agentLabel = el('label', 'is-field is-agent'); agentLabel.append(el('span', '', 'Agent ID'));
    const agentInput = el('input'); agentInput.type = 'text'; agentInput.inputMode = 'numeric'; agentInput.placeholder = 'Any agent'; agentInput.setAttribute('aria-label', 'Agent ID'); agentLabel.append(agentInput);
    const apply = el('button', '', 'Apply filters'); apply.type = 'button';
    const clear = el('button', '', 'Clear'); clear.type = 'button';
    const more = el('button', '', 'More projects'); more.type = 'button';
    filters.append(projectLabel, more, agentLabel, apply, clear);
    more.addEventListener('click',async()=>{
      more.disabled=true;
      try { await loadProjects(); syncProjects(); }
      catch(error) { report(`Could not load projects. ${error.message}`,true); }
      finally { more.disabled=false; }
    });
    const filterError = el('p', 'is-filter-error'); filterError.hidden = true; filterError.id = `issues-filter-error-${Math.random().toString(36).slice(2)}`;
    agentInput.setAttribute('aria-describedby', filterError.id);
    const notice = el('div', 'is-notice'); notice.setAttribute('role', 'status'); notice.hidden = true;
    const layout = el('div', 'is-layout');
    const list = el('section', 'is-list'); list.setAttribute('aria-label', 'Issue list');
    const listHead = el('div', 'is-list-head'); const listTitle = el('strong', '', 'Open issues'); const listTotal = el('span'); listHead.append(listTitle, listTotal);
    const listBody = el('div'); const pageBar = el('div', 'is-page');
    const older = el('button', '', 'Load older issues'); older.type = 'button'; pageBar.append(older); pageBar.hidden = true;
    list.append(listHead, listBody, pageBar);
    const detail = el('aside', 'is-detail'); detail.setAttribute('aria-label', 'Issue details');
    const back = el('button', 'is-back', 'Back to issues');
    const close = el('button', 'is-close', '×');
    close.setAttribute('aria-label', 'Close issue details');
    close.title = 'Close issue details (Esc)';
    for (const button of [back, close]) {
      button.type = 'button';
      button.setAttribute('aria-keyshortcuts', 'Escape');
      button.addEventListener('click', dismissDetail);
    }
    layout.append(list, detail);
    root.append(head, tabs, filters, filterError, notice, layout);
    host.replaceChildren(root);

    const visible = () => !destroyed && !!current() && host.isConnected && !host.hidden && !host.closest('[hidden]');
    const hasSelectedText = () => {
      const selection = window.getSelection();
      return selection && !selection.isCollapsed && root.contains(selection.anchorNode) && root.contains(selection.focusNode);
    };
    const applyDeferred = () => {
      if (!deferred || hasSelectedText() || !visible()) return;
      const saved = deferred; deferred = null;
      if (saved.generation === generation) applyPage(saved.data);
    };
    const report = (message, error = false) => { notice.textContent = message; notice.dataset.error = String(error); notice.hidden = !message; };
    const call = (path, options) => request(path, { ...options, global: true });
    const read = position => {
      const params = new URLSearchParams({ state: activeState, limit: '50', max_bytes: '16000' });
      if (activeProject) params.set('project', activeProject);
      if (activeAgent) params.set('agent_id', activeAgent);
      for (const [key, value] of Object.entries(position)) if (value != null) params.set(key, value);
      return call(`/issues?${params}`);
    };
    const projectName = row => row.project ? (projects() || []).find(x => x.id === row.project)?.name || row.project : 'Installation';
    function syncProjects() {
      more.hidden=!loadProjects || !moreProjects?.();
      const choices = [{ id: '', name: 'All projects' }, ...(projects() || []).filter(x => x && typeof x.id === 'string').map(x => ({ id: x.id, name: x.name || x.id }))];
      if (activeProject && !choices.some(x => x.id === activeProject)) choices.push({ id: activeProject, name: `Unavailable project (${activeProject})` });
      const key = JSON.stringify(choices);
      if (projectSelect.dataset.choices !== key) {
        const draft = projectSelect.value;
        projectSelect.replaceChildren(...choices.map(choice => {
          const option = el('option', '', choice.name); option.value = choice.id; option.title = choice.name; return option;
        }));
        projectSelect.dataset.choices = key;
        projectSelect.value = choices.some(x => x.id === draft) ? draft : activeProject;
      }
    }
    function renderCounts() {
      for (const [state, button] of Object.entries(tabButtons)) {
        button.setAttribute('aria-pressed', String(activeState === state));
        button.querySelector('.is-count').textContent = page?.counts?.[state] == null ? '' : String(page.counts[state]);
      }
      listTitle.textContent = `${label(activeState)} issues`;
      listTotal.textContent = page?.total == null ? '' : `${rows.length} of ${page.total}`;
    }
    function renderRows(appendFrom = 0) {
      const focused = document.activeElement?.closest?.('.is-row')?.dataset.issueId;
      const contents = appendFrom ? listBody.querySelector('.is-rows') : el('ul', 'is-rows');
      if (!rows.length) {
        const empty = el('div', 'is-empty');
        empty.append(el('strong', '', `No ${activeState === 'all' ? '' : `${activeState} `}issues`), el('span', '', 'Adjust the filters or refresh to check for new issues.'));
        listBody.replaceChildren(empty);
      } else {
        for (const row of rows.slice(appendFrom)) {
          const li = el('li'); const button = el('button', 'is-row'); button.type = 'button'; button.dataset.issueId = String(row.id);
          button.setAttribute('aria-current', String(selected?.id === row.id));
          const top = el('span', 'is-row-top');
          const severity = el('span', 'is-severity', row.severity || 'info'); severity.dataset.severity = row.severity || 'info';
          top.append(severity, el('span', 'is-row-title', row.title || row.code || `Issue #${row.id}`));
          button.append(top, el('span', 'is-row-message', row.message || ''));
          const meta = el('span', 'is-row-meta');
          const scope = [projectName(row)];
          if (row.agent != null) scope.push(`Agent #${row.agent}`);
          if (row.code === 'usage.check' && typeof row.details?.provider === 'string') scope.push(label(row.details.provider));
          meta.append(el('span', '', scope.join(' · ')));
          meta.append(el('span', '', `#${row.id}`), el('span', '', label(stateOf(row))), el('span', '', occurrences(row)), el('span', '', `Last seen ${date(row.last_at)}`));
          button.append(meta);
          button.addEventListener('click', event => {
            listBody.querySelector('[aria-current=true]')?.setAttribute('aria-current', 'false');
            button.setAttribute('aria-current', 'true');
            selected = row;
            renderDetail();
            if (back.getClientRects().length) {
              back.focus({ preventScroll: true });
              detail.scrollIntoView({ block: 'start' });
            } else if (event.detail === 0) close.focus();
          });
          li.append(button); contents.append(li);
        }
        if (!appendFrom) listBody.replaceChildren(contents);
      }
      if (!appendFrom && focused) listBody.querySelector(`[data-issue-id="${CSS.escape(focused)}"]`)?.focus({preventScroll:true});
      pageBar.hidden = !page?.has_more;
      older.disabled = !!loading?.more || pending;
      older.textContent = loading?.more ? 'Loading…' : 'Load older issues';
      renderCounts();
    }
    function dismissDetail() {
      const origin = listBody.querySelector('[aria-current=true]');
      origin?.setAttribute('aria-current', 'false');
      selected = null;
      renderDetail();
      origin?.focus();
      document.scrollingElement._timelineTop = window.scrollY;
    }
    function onKeydown(event) {
      if (event.key !== 'Escape' || event.defaultPrevented || event.repeat || event.isComposing || !selected || !visible()) return;
      if (document.querySelector('dialog[open]') || (event.target !== document.body && !layout.contains(event.target))) return;
      event.preventDefault();
      dismissDetail();
    }
    function renderDetail() {
      layout.dataset.selected = String(Boolean(selected));
      detail.hidden = !selected;
      const focused = detail.contains(document.activeElement) ? document.activeElement?.textContent : null;
      if (!selected) {
        detail.replaceChildren();
        return;
      }
      const row = selected;
      const severity = el('span', 'is-severity', row.severity || 'info'); severity.dataset.severity = row.severity || 'info';
      const header = el('div', 'is-detail-head');
      header.append(severity, close);
      detail.replaceChildren(back, header, el('h2', '', row.title || row.code || `Issue #${row.id}`), el('p', '', row.message || ''));
      detail.append(el('h3', '', 'Suggested next step'), el('p', 'is-action', row.action || 'Inspect this issue.'));
      const facts = [
        ['Status', label(stateOf(row))], ['Code', row.code], ['Project',projectName(row)],
        ['Session', row.session], ['Agent', row.agent == null ? null : `#${row.agent}`],
        ['Turn', row.turn == null ? null : `#${row.turn}`],
        ['First seen', date(row.first_at)], ['Last seen', date(row.last_at)], ['Occurrences', row.code === 'usage.check' ? occurrences(row) : row.occurrences],
        ['Acknowledged', row.acknowledged_at && date(row.acknowledged_at)],
        ['Resolved', row.resolved_at && date(row.resolved_at)],
      ];
      const dl = el('dl');
      for (const [name, value] of facts) {
        if (value != null && value !== '') dl.append(el('dt', '', name), el('dd', '', value));
      }
      detail.append(dl);
      if (row.details && typeof row.details === 'object') {
        const evidence = safeDetails.filter(key => ['string', 'number', 'boolean'].includes(typeof row.details[key]));
        if (evidence.length) {
          detail.append(el('h3', '', 'Evidence'));
          const evidenceList = el('dl');
          for (const key of evidence) evidenceList.append(el('dt', '', label(key)), el('dd', '', key==='last_success'?date(row.details[key]):row.details[key]));
          detail.append(evidenceList);
          if (row.code === 'usage.check') detail.append(el('p', 'is-detail-hint', 'A successful check resolves this issue. A later failure starts a new issue.'));
        }
      }
      const actions = el('div', 'is-detail-actions');
      if (typeof inspect === 'function' && row.project && Number.isSafeInteger(row.agent) && row.agent > 0) {
        const revision = row.session && row.code.startsWith('native.') && row.details?.revision;
        const target = Number.isSafeInteger(revision) && revision > 0 ? `Inspect revision #${revision}` : 'Inspect context';
        const jump = el('button', '', target);
        jump.type = 'button';
        jump.addEventListener('click', () => inspect(row));
        actions.append(jump);
      }
      if (stateOf(row) !== 'resolved') {
        const action = stateOf(row) === 'open' ? 'acknowledge' : 'reopen';
        const button = el('button', action === 'acknowledge' ? 'is-primary' : '', label(action)); button.type = 'button';
        button.disabled = pending; button.addEventListener('click', () => mutate(row, action)); actions.append(button);
      }
      detail.insertBefore(actions,dl);
      if (stateOf(row) !== 'resolved') actions.after(el('p', 'is-detail-hint', stateOf(row) === 'open'
        ? 'Acknowledging moves this issue out of Open without resolving it.'
        : 'Reopen returns this issue to Open.'));
      if(focused)[...detail.querySelectorAll('button')].find(x=>x.textContent===focused)?.focus({preventScroll:true});
      if (stateOf(row) === 'resolved') detail.append(el('p', 'is-detail-hint', 'Resolved issues are read only.'));
    }
    function applyPage({ next, items, direct }) {
      const appendFrom = direct ? rows.length : 0;
      const anchor = !direct && window.scrollY > 0 && [...listBody.querySelectorAll('.is-row')].find(row => row.getBoundingClientRect().bottom > 0);
      const top = anchor && anchor.getBoundingClientRect().top;
      page = { ...next, items };
      rows = items;
      if (selected) selected = rows.find(row => row.id === selected.id) || null;
      renderRows(appendFrom);
      if (!direct) renderDetail();
      if (anchor) {
        const row = listBody.querySelector(`[data-issue-id="${CSS.escape(anchor.dataset.issueId)}"]`);
        if (row) window.scrollBy(0, row.getBoundingClientRect().top - top);
        document.scrollingElement._timelineTop = window.scrollY;
      }
    }
    async function load({ olderPage = false, force = false } = {}) {
      if (!visible() || (pending && !force) || (olderPage && !page?.has_more)) return;
      if (loading) {
        if (olderPage && !loading.more) { loading.queued = true; older.disabled = true; }
        return;
      }
      syncProjects();
      const token = generation;
      const active = () => token === generation && visible();
      const flight = loading = { more:olderPage };
      refreshButton.disabled = true;
      older.disabled = olderPage || pending;
      if (olderPage) older.textContent = 'Loading…';
      try {
        const data = await window.acomNavigation.readPages({
          page:force && page ? {...page, revision:null} : page,
          more:olderPage, current:active, limit:50, read,
        });
        if (!active() || !data) return;
        if (!data.unchanged) {
          if (!data.direct && hasSelectedText()) deferred = { generation, data };
          else { deferred = null; applyPage(data); }
        }
        report('');
      } catch (error) {
        if (!active()) return;
        report(error.status === 403 ? `Issues are unavailable: ${error.message || 'access denied'}.` : `Issues unavailable: ${error.message || 'Request failed'}`, true);
      } finally {
        if (loading === flight) {
          loading = null;
          refreshButton.disabled = older.disabled = pending;
          older.textContent = 'Load older issues';
          if (flight.queued && active()) void load({ olderPage:true });
        }
      }
    }
    function filterChanged() {
      generation++; page = null; rows = []; selected = null; deferred = null; loading = null;
      renderRows(); renderDetail(); onChange(); load({ force: true });
    }
    function applyFilters() {
      const draft = agentInput.value.trim();
      if (draft && (!/^[1-9]\d*$/.test(draft) || !Number.isSafeInteger(Number(draft)))) {
        filterError.textContent = 'Enter a positive agent ID.'; filterError.hidden = false; agentInput.setAttribute('aria-invalid', 'true'); return;
      }
      if(draft && !projectSelect.value){
        filterError.textContent='Choose a project to filter by agent ID.';filterError.hidden=false;return;
      }
      filterError.hidden = true; agentInput.removeAttribute('aria-invalid');
      const nextProject = projectSelect.value, nextAgent = draft;
      if (nextProject !== activeProject || nextAgent !== activeAgent) {
        activeProject = nextProject; activeAgent = nextAgent; filterChanged();
      }
    }
    async function mutate(row, action) {
      if (pending || stateOf(row) === 'resolved' || !visible()) return;
      const token=++generation;loading=null;deferred=null;pending = true; renderDetail();
      try {
        const updated = await call(`/issues/${row.id}/${action}`, { method: 'POST', body: JSON.stringify({ version: row.version }) });
        if (destroyed) return;
        if (token!==generation){onChange();return;}
        if (selected?.id === row.id) selected = updated;
        report(action === 'acknowledge' ? 'Issue acknowledged.' : 'Issue reopened.');
        onChange(); generation++;
        await load({ force: true });
      } catch (error) {
        if (destroyed || token!==generation) return;
        report(error.status === 409 ? 'This issue changed. Refreshing the latest state.' : `Could not ${action} issue: ${error.message || 'Request failed'}`, true);
        if (error.status === 409) { generation++; await load({ force: true }); }
      } finally {
        pending = false;
        if (!destroyed){renderDetail();refreshButton.disabled=older.disabled=!!loading;}
      }
    }
    refreshButton.addEventListener('click', () => load({ force: true }));
    older.addEventListener('click', () => load({ olderPage: true }));
    const unbindScroll = window.acomNavigation.bindPageScroll(document.scrollingElement, older,
      () => visible() && page?.has_more && !pending ? `${generation}:${page.next_before}` : null);
    projectSelect.addEventListener('change', applyFilters);
    agentInput.addEventListener('keydown', event => { if (event.key === 'Enter') applyFilters(); });
    apply.addEventListener('click', applyFilters);
    clear.addEventListener('click', () => { projectSelect.value = ''; agentInput.value = ''; applyFilters(); });
    document.addEventListener('selectionchange', applyDeferred);
    document.addEventListener('keydown', onKeydown);
    syncProjects(); renderRows(); renderDetail(); load({ force: true });
    return {
      showAgent(project, agent) {
        activeState='open';
        activeProject=project;
        activeAgent=String(agent);
        syncProjects();
        projectSelect.value=activeProject;
        agentInput.value=activeAgent;
        filterError.hidden=true;
        agentInput.removeAttribute('aria-invalid');
        filterChanged();
      },
      refresh() { if (visible()) { syncProjects(); applyDeferred(); load(); } },
      destroy() {
        destroyed = true; generation++; unbindScroll();
        document.removeEventListener('selectionchange', applyDeferred);
        document.removeEventListener('keydown', onKeydown);
        root.remove();
      },
    };
  }

  window.acomIssues = { mount };
})();
