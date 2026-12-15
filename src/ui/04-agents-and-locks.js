    async function agentQuery() {
      const raw = state.agentSearch;
      let parsed = state.agentQuery;
      if (parsed?.raw !== raw || (!parsed.pending && !parsed.value && !parsed.error && !parsed.failure)) {
        parsed = state.agentQuery = {raw,id:++agentQuerySequence};
        parsed.pending = (async () => {
          try {
            const value = await record(query('/agent-query', {search:raw}), undefined, () => state.agentQuery === parsed && state.agentSearch === raw);
            if (state.agentQuery !== parsed || state.agentSearch !== raw || !value) return null;
            parsed.value = value;
            return value;
          } catch (error) {
            if (state.agentQuery === parsed && state.agentSearch === raw) { if (error.status === 400) parsed.error = error.message; else parsed.failure = error; }
            return null;
          }
          finally { parsed.pending = null; }
        })();
      }
      const value = parsed.pending ? await parsed.pending : parsed.value || null;
      if (parsed.failure) { state.agentQuery = null; throw parsed.failure; }
      return value;
    }
    function currentAgentQuery() { return state.agentQuery?.raw === state.agentSearch ? state.agentQuery : null; }
    function quotedQueryValue(value) { return '"' + value.replaceAll('\\','\\\\').replaceAll('"','\\"') + '"'; }
    function filterLabel(field) { return {group:'Group',provider:'Provider',model:'Model',effort:'Effort',state:'State',pause_reason:'Pause reason',id:'Agent ID',name:'Name',launched_by:'Launched by',task:'Task contains',status:'Status contains',failure_kind:'Crash type'}[field] || 'Text'; }
    function newFilterValue(text = '', ungrouped = false) { return {id:++filterNodeSequence,text,ungrouped}; }
    function newFilterGroup(op = 'and', children = []) { return {id:++filterNodeSequence,kind:'group',op,children,negations:0}; }
    function importFilterNode(expression) {
      let negations = 0;
      while (expression.op === 'not') { negations++; expression = expression.child; }
      const node = expression.op === 'clause'
        ? {id:++filterNodeSequence,kind:'clause',field:expression.clause.field || '',values:expression.clause.values.map(value => newFilterValue(value, expression.clause.field === 'group' && value === ''))}
        : newFilterGroup(expression.op, expression.children.map(importFilterNode));
      node.negations = negations; return node;
    }
    function resetFilterEditor() {
      const parsed = currentAgentQuery()?.value; if (!parsed) return;
      const expression = parsed.expression && importFilterNode(parsed.expression);
      state.agentFilterDraft = {root:expression?.kind === 'group' ? expression : newFilterGroup('and',expression ? [expression] : []),base:state.agentSearch,project:state.selectedProject,dirty:false,revision:0,error:null,pending:false};
      renderFilterEditor(true);
    }
    function findFilterNode(id, node = state.agentFilterDraft?.root) {
      if (!node) return null;
      if (node.id === Number(id)) return node;
      for (const child of node.children || []) { const found = findFilterNode(id,child); if (found) return found; }
      return null;
    }
    function filterQueryValue(value) { return !value || /[\p{White_Space},:()"\\]/u.test(value) || ['AND','OR','NOT'].includes(value) ? quotedQueryValue(value) : value; }
    function serializeFilterNode(node) {
      let text, precedence = 4;
      if (node.kind === 'clause') text = (node.field ? `${node.field}:` : '') + node.values.map(value => filterQueryValue(value.ungrouped ? '' : value.text)).join(',');
      else {
        precedence = node.op === 'and' ? 2 : 1;
        const children = node.children.map(serializeFilterNode);
        if (children.length === 1) ({text,precedence} = children[0]);
        else text = children.map(child => child.precedence < precedence ? `(${child.text})` : child.text).join(node.op === 'and' ? ' AND ' : ' OR ');
      }
      if (node.negations) { text = 'NOT '.repeat(node.negations) + (precedence < 3 ? `(${text})` : text); precedence = 3; }
      return {text,precedence};
    }
    function filterDraftError(root) {
      let leaves = 0, values = 0;
      const enums = {provider:['claude','codex'],state:['working','idle','paused','crashed','done','closed','replaced'],pause_reason:['manual','limit','restart'],failure_kind:['unknown','transport','authentication','model_unavailable','provider_rejected','model_switched','startup','process_exit']};
      function inspect(node, top = false) {
        if (node.kind === 'group') {
          if (!node.children.length) return top && !node.negations ? null : 'Add a condition to each group, or remove the empty group.';
          for (const child of node.children) { const error = inspect(child); if (error) return error; }
          return null;
        }
        leaves++; if (node.field) values += node.values.length;
        if (!node.values.length) return 'Add a value to each condition, or remove the condition.';
        if (!node.field && node.values.length !== 1) return 'Text matches one phrase. Remove extra alternatives first.';
        for (const value of node.values) {
          if (value.ungrouped && node.field === 'group') continue;
          if (!value.text.length) return 'Enter a value for each condition. Use Ungrouped to select agents without a group.';
          if (enums[node.field] && !enums[node.field].includes(value.text)) return `${filterLabel(node.field)} must be ${enums[node.field].join(', ')}.`;
        }
        return null;
      }
      const error = inspect(root,true);
      if (error) return error;
      if (leaves > 64 || values > 128) return 'Use at most 64 conditions and 128 values.';
      if (new TextEncoder().encode(serializeFilterNode(root).text).length > 4096) return 'The filter query exceeds 4,096 UTF-8 bytes.';
      return null;
    }
    function filterNodeHTML(node, root = false) {
      const exclude = `<label class="filter-exclude"><input type="checkbox" id="filter-exclude-${node.id}" data-filter-exclude${node.negations % 2 ? ' checked' : ''}>Exclude ${node.kind === 'group' ? 'group' : 'condition'}</label>`;
      const remove = root ? '' : '<button type="button" class="small" data-remove-filter-node>Remove</button>';
      if (node.kind === 'group') return `<div class="filter-group" data-filter-node="${node.id}"${root ? ' data-filter-root' : ''}><div class="filter-node-head"><label for="filter-op-${node.id}">Match <select id="filter-op-${node.id}" data-filter-op><option value="and"${node.op === 'and' ? ' selected' : ''}>all (AND)</option><option value="or"${node.op === 'or' ? ' selected' : ''}>any (OR)</option></select></label>${exclude}${remove}</div><div class="filter-children">${node.children.map(child => filterNodeHTML(child)).join('')}</div><div class="filter-editor-actions"><button type="button" class="small" data-add-filter-condition>Add condition</button><button type="button" class="small" data-add-filter-group>Add group</button></div></div>`;
      const fields = ['', 'id','name','group','provider','model','effort','state','pause_reason','failure_kind','launched_by','task','status'];
      return `<div class="filter-condition" data-filter-node="${node.id}" role="group" aria-label="Filter condition"><div class="filter-node-head"><label for="filter-field-${node.id}">Field <select id="filter-field-${node.id}" data-filter-field>${fields.map(field => `<option value="${field}"${node.field === field ? ' selected' : ''}>${filterLabel(field)}</option>`).join('')}</select></label>${exclude}${remove}</div>${node.values.map(value => `<div class="filter-value-row" data-filter-value-row="${value.id}"><input id="filter-value-${value.id}" data-filter-value aria-label="${esc(filterLabel(node.field))} value" autocomplete="off"${['provider','state','pause_reason'].includes(node.field) ? ` list="filter-options-${node.field}"` : ''} value="${esc(value.ungrouped && node.field === 'group' ? 'Ungrouped' : value.text)}"${value.ungrouped && node.field === 'group' ? ' disabled' : ''}>${node.field === 'group' ? `<button type="button" class="small" data-filter-ungrouped aria-pressed="${value.ungrouped}">${value.ungrouped ? 'Enter group' : 'Ungrouped'}</button>` : ''}${node.values.length > 1 ? '<button type="button" class="small" data-remove-filter-alternative aria-label="Remove alternative">×</button>' : ''}</div>`).join('')}<div class="filter-editor-actions"><button type="button" class="small" data-add-filter-alternative${!node.field ? ' disabled' : ''}>Add alternative</button></div></div>`;
    }
    function renderFilterEditor(structure = false) {
      const parsed = currentAgentQuery(); let draft = state.agentFilterDraft;
      if (parsed?.value && (!draft || !draft.dirty && (draft.base !== state.agentSearch || draft.project !== state.selectedProject))) { resetFilterEditor(); return; }
      if (!draft) {
        setText($('#agent-filter-draft-status'), parsed?.error ? 'Correct the search query to use the editor.' : 'Loading query…');
        $('#apply-agent-filter').disabled = true; $('#cancel-agent-filter').disabled = true; return;
      }
      if (structure) setHTML($('#agent-filter-builder'), filterNodeHTML(draft.root,true));
      const conflict = draft.base !== state.agentSearch || draft.project !== state.selectedProject;
      const localError = filterDraftError(draft.root), error = draft.error || localError;
      setText($('#agent-filter-draft-status'), conflict ? 'Search or project changed. Your draft is preserved; Reset editor to load the current query before applying.' : draft.pending ? 'Validating filters…' : !parsed?.value ? 'Correct the search query before applying filters.' : draft.dirty ? 'Unsaved filters. Apply to update results.' : 'Applied query. Edits stay here until you apply.');
      $('#agent-filter-draft-error').hidden = !error; setText($('#agent-filter-draft-error'),error || '');
      const preview = error ? '' : serializeFilterNode(draft.root).text;
      $('#agent-filter-preview').hidden = !preview; setText($('#agent-filter-preview'),preview);
      $('#apply-agent-filter').disabled = !parsed?.value || !draft.dirty || draft.pending || conflict || !!localError;
      $('#cancel-agent-filter').disabled = !parsed?.value || draft.pending;
    }
    function clearFilterSelection() {
      if (hasSelectedText($('#agent-filter-builder'))) getSelection()?.removeAllRanges();
    }
    function changeFilterDraft(structure = false) {
      const draft = state.agentFilterDraft;
      draft.dirty = true; draft.revision++; draft.error = null;
      if (structure) clearFilterSelection();
      renderFilterEditor(structure);
    }
    function openFilterEditor(field, clause) {
      const root = $('#agent-filter-builder');
      $('#agent-filters').open = true;
      clearFilterSelection();
      renderFilterEditor(true);
      const fields = [...root.querySelectorAll('[data-filter-field]')];
      const exact = clause && fields.find(input => {
        const node = findFilterNode(input.closest('[data-filter-node]').dataset.filterNode);
        return node?.field === (clause.field || '') && JSON.stringify(node.values.map(value => value.ungrouped ? '' : value.text)) === JSON.stringify(clause.values);
      });
      const input = exact || (field == null ? $('[data-filter-op]',root) : fields.find(input => input.value === field));
      (input || $('#cancel-agent-filter')).focus({preventScroll:true});
    }
    const agentSort = $('#agent-sort'), agentDirection = $('#agent-direction'), agentCompare = $('#agent-compare');
    function agentOrderQuery() {
      // The default keeps ordinary newest-ID paging, also used by the shared directory.
      return state.agentSort === 'id' && state.agentDirection === 'desc' ? null : {sort:state.agentSort, direction:state.agentDirection};
    }
    function showAgentOrder() {
      agentSort.value = state.agentSort;
      agentCompare.checked = state.agentCompare;
      const kind = agentSort.selectedOptions[0].dataset.kind;
      const labels = kind === 'text' ? ['A–Z','Z–A'] : kind === 'date' ? ['Oldest first','Newest first'] : ['Lowest first','Highest first'];
      const index = state.agentDirection === 'asc' ? 0 : 1;
      setText(agentDirection, labels[index]);
      agentDirection.dataset.direction = state.agentDirection;
      agentDirection.title = 'Switch to ' + labels[1-index];
    }
    function restoreAgentOrder() {
      let saved;
      try { saved = JSON.parse(stored('acom:agent-sort')); } catch (_) {}
      const valid = [...agentSort.options].some(option => option.value === saved?.sort) && ['asc','desc'].includes(saved.direction);
      state.agentSort = valid ? saved.sort : 'id';
      state.agentDirection = valid ? saved.direction : 'desc';
      state.agentCompare = valid && saved.compare === true;
      showAgentOrder();
    }
    function changeAgentOrder(sort, direction) {
      const changed = sort !== state.agentSort || direction !== state.agentDirection;
      state.agentSort = sort; state.agentDirection = direction; state.agentCompare = agentCompare.checked;
      showAgentOrder();
      if (!storeValue('acom:agent-sort', JSON.stringify({sort,direction,compare:state.agentCompare}))) {
        toast('Agent sorting applies to this tab, but browser storage is unavailable.', true);
      }
      if (allAgentPages) stopLoadingAgents();
      if (!changed) { renderAgents(); return; }
      clearContent($('#agents'));
      delete state.pages.agentBrowser; state.agentBrowser = [];
      clearTimeout(agentSearchTimer); agentSearchTimer = null;
      refreshAgentBrowser();
    }
    restoreAgentOrder();
    agentSort.addEventListener('change', () => changeAgentOrder(agentSort.value, agentSort.selectedOptions[0].dataset.kind === 'text' ? 'asc' : 'desc'));
    agentDirection.addEventListener('click', () => changeAgentOrder(state.agentSort, state.agentDirection === 'asc' ? 'desc' : 'asc'));
    agentCompare.addEventListener('change', () => changeAgentOrder(state.agentSort, state.agentDirection));

    function stopLoadingAgents() {
      allAgentPages = null;
      setText($('#agent-load-progress'),'');
      updatePaging();
    }
    $('#load-all-agents').addEventListener('click', async () => {
      if (allAgentPages) { stopLoadingAgents(); return; }
      const page = state.pages.agentBrowser;
      if (!page?.has_more || page.pending || page.scope !== collectionPath('agentBrowser')) return;
      const batch = allAgentPages = {page};
      updatePaging();
      try {
        await loadCollection('agentBrowser', true, batch);
        if (batch === allAgentPages && page.retrying) toast('Agents changed during loading. Try Load all again.');
      } catch (error) { if (batch === allAgentPages) toast(error.message, true); }
      finally { if (batch === allAgentPages) { stopLoadingAgents(); renderAgents(); } }
    });
    function setAgentsCollapsed(collapsed) {
      $('#agent-panel-body').hidden = collapsed;
      const toggle = $('#toggle-agents'), label = collapsed ? 'Expand' : 'Collapse';
      toggle.setAttribute('aria-expanded',String(!collapsed));
      toggle.setAttribute('aria-label', label+' agents');
      toggle.title = label+' agents';
      $('#row-details').hidden = collapsed;
      if (collapsed) stopLoadingAgents();
    }
    const foldedGroups = new Set();
    let foldedScope;
    $('#row-details').addEventListener('click', event => {
      const expanded = $('#agents').classList.toggle('expanded-rows');
      event.currentTarget.setAttribute('aria-pressed',String(expanded));
    });
    $('#agents').addEventListener('click', event => {
      const heading = event.target.closest('[data-agent-group]');
      if (!heading || heading.disabled) return;
      const group = heading.dataset.agentGroup;
      if (!foldedGroups.delete(group)) foldedGroups.add(group);
      renderAgents();
    });
    $('#toggle-agents').addEventListener('click', () => {
      setAgentsCollapsed(!$('#agent-panel-body').hidden);
      renderAgents();
      if (!$('#agent-panel-body').hidden) refreshAgentBrowser();
    });
    function selectAgentCategory(category) {
      clearEntryHash();
      clearTimeout(agentSearchTimer);
      agentSearchTimer = null;
      state.agentFilter = category;
      return refreshAgentBrowser();
    }
    function setAgentSearch(text) {
      clearTimeout(agentSearchTimer); agentSearchTimer = null;
      filterContextRevision++;
      state.agentSearch = text; $('#agent-search').value = text;
      renderAttention();
      return refreshAgentBrowser();
    }
    function renderAgents() {
      if ($('#agent-panel-body').hidden) {
        setText($('#agent-count'),state.agentCounts?.all==null?'':fmt(state.agentCounts.all));
        return;
      }
      const root = $('#agents');
      const scope = collectionPath('agentBrowser');
      if (scope !== foldedScope) {
        foldedGroups.clear();
        foldedScope = scope;
      }
      const page = state.pages.agentBrowser?.scope === scope ? state.pages.agentBrowser : null;
      const parsed = currentAgentQuery(), invalid = !!parsed?.error;
      const agents = page ? state.agentBrowser : [], ready = !!page?.revision && !!parsed?.value;
      const complete = ready && !state.agentSearch && state.agentFilter === 'all' && agents.length === page.project_total;
      $('#agent-count').classList.toggle('simple-count', complete);
      setText($('#agent-count'), invalid ? 'Query needs correction' : !ready ? 'Loading agents…' : complete ? fmt(page.project_total)
        : `Showing ${fmt(agents.length)} of ${fmt(page.total)} matches · ${fmt(page.project_total)} total`);
      $('#agent-count').title = page?.retrying ? 'Keeping the last consistent snapshot while this collection changes. Retrying automatically.' : page?.error ? `Last available results. ${page.error}` : '';
      $('#agent-query-error').hidden = !invalid; setText($('#agent-query-error'), parsed?.error || '');
      $('#agent-search').setAttribute('aria-invalid', String(invalid)); $('#agent-search').setAttribute('aria-describedby','agent-query-error');
      document.querySelectorAll('[data-agent-filter]').forEach(button => {
        const active = button.dataset.agentFilter === state.agentFilter;
        button.classList.toggle('active', active); button.setAttribute('aria-pressed', String(active));
        const count = ready ? page.counts?.[button.dataset.agentFilter] : null;
        const total = Number.isFinite(count) ? fmt(count) : '—';
        setText($('[data-agent-count]',button), total);
        const {option, label} = categoryOptions.get(button.dataset.agentFilter);
        setText(option, label + ' (' + total + ')');
      });
      const picker = $('#compact-agent-view');
      if (picker.value !== state.agentFilter) picker.value = state.agentFilter;
      const categoryLabel = categoryOptions.get(state.agentFilter).label;
      const byState = $('#agent-states');
      const stateSelected = !!byState.querySelector('[aria-pressed=true]');
      setText($('summary',byState),stateSelected ? categoryLabel : 'By state');
      const category = state.agentFilter === 'all' ? '' : `<button type="button" class="small" data-clear-agent-filter="category" aria-label="Remove ${categoryLabel} filter">${categoryLabel} ×</button>`;
      const clauses = parsed?.value?.clauses || [];
      const hash = clauses.length === 1 && !clauses[0].field && /^#(\d+)$/.exec(clauses[0].values[0]);
      const id = hash ? BigInt(hash[1]) : 0n;
      const exact = id > 0n && id <= 9223372036854775807n
        ? `<button type="button" class="small" data-exact-agent-id="${id}" data-agent-query="${parsed.id}">Only ID #${id}</button>` : '';
      const expression = parsed?.value?.clauses === null ? `<span class="filter-chip" data-agent-query="${parsed.id}"><button type="button" class="small" data-edit-agent-query aria-label="Edit query: ${esc(parsed.value.text)}">${esc(parsed.value.text)}</button><button type="button" class="small" data-clear-agent-filter="query" aria-label="Remove query">×</button></span>` : '';
      setHTML($('#agent-filter-chips'), category + expression + clauses.map((clause,index) => {
        const label = clause.field ? `${filterLabel(clause.field)}: ${clause.values.map(value => value || 'Ungrouped').join(' OR ')}` : `Text: ${clause.values[0]}`;
        return `<span class="filter-chip" data-agent-query="${parsed.id}"><button type="button" class="small" data-edit-agent-filter="${clause.field || ''}" data-edit-agent-clause="${index}" aria-label="Edit ${esc(label)}">${esc(label)}</button><button type="button" class="small" data-remove-agent-clause="${index}" aria-label="Remove ${esc(label)} filter">×</button></span>`;
      }).join('') + exact + (state.agentSearch || category ? '<button type="button" class="small" id="clear-agent-filters">Clear filters</button>' : ''));
      $('#agent-filter-scope').hidden = !state.agentSearch && !category; renderFilterEditor();
      if (invalid) { setHTML(root, emptyState('search', 'Invalid search query', 'Correct the query above or clear filters. No unfiltered results are shown.')); return; }
      if (!ready) { setHTML(root, emptyState('agents', page?.error ? 'Agents unavailable' : 'Loading agents…', page?.error || '')); return; }
      if (!page.project_total) { setHTML(root, emptyState('agents', 'No agents yet', state.project ? 'Launch your first agent with a task. Its progress and status will appear here.' : 'Add a project folder, then launch an agent to start working.')); return; }
      if (!agents.length) { setHTML(root, emptyState('search', 'No agents match', 'Try a different query or clear filters.')); return; }
      const groups = new Map(), entries = [];
      const addRow = agent => entries.push([`agent:${localKey(agent.id)}`,agentRow(agent)]);
      for (const agent of agents) {
        if (state.agentCompare) { addRow(agent); continue; }
        const group = agent.group || '';
        if (!groups.has(group)) groups.set(group, []);
        groups.get(group).push(agent);
      }
      for (const [group, members] of groups) {
        const open = !foldedGroups.has(group);
        const count = fmt(members.length);
        const name = group || (groups.has('Ungrouped') ? 'No group' : 'Ungrouped');
        entries.push([`group:${state.selectedProject}:${group}`,
          `<button type="button" class="group-title" data-agent-group="${esc(group)}" aria-expanded="${open}">
            ${svgIcon('chevron')}<span>${esc(name)}</span><span class="group-count" title="Loaded agents in this group">${count}</span>
          </button>`]);
        if (open) members.forEach(addRow);
      }
      keepReading(root,()=>syncViews(root,entries));
      updateWaitTimers();
    }
    async function refreshAgentBrowser() {
      const scope = collectionPath('agentBrowser');
      if (allAgentPages && allAgentPages.page.scope !== scope) stopLoadingAgents();
      renderAgents();
      try { if (!await agentQuery()) { renderAgents(); updatePaging(); return; } }
      catch (error) { toast(error.message, true); return; }
      if (scope !== collectionPath('agentBrowser')) return;
      if (state.pages.agentBrowser?.scope !== scope) { state.pages.agentBrowser = {scope,items:[],loaded:0}; state.agentBrowser = []; }
      renderAgents(); updatePaging();
      try { await loadCollection('agentBrowser'); }
      catch (error) { if (state.pages.agentBrowser?.scope === scope) state.pages.agentBrowser.error = error.message; }
      if (scope === collectionPath('agentBrowser')) { renderAgents(); updatePaging(); }
    }
    function findAgent(id) { return state.agentBrowser.find(agent => agent.id === id) || state.agents.find(agent => agent.id === id); }
    function stampWaiting(value) {
      if (value?.waiting && typeof value.waiting === 'object') waitingReceipts.set(value.waiting, performance.now());
      return value;
    }
    function rememberWaiting(agent) {
      if (agent.waiting) {
        const wait = agent.waiting, previous = waitingClocks.get(localKey(agent.id,agent.project));
        if (!Number.isFinite(wait.remaining_secs) && previous && Number.isFinite(previous.remaining) && previous.waiting.started_at === wait.started_at && previous.waiting.expires_at === wait.expires_at) return;
        const received = waitingReceipts.get(wait) ?? performance.now();
        const remaining = Number.isFinite(wait.remaining_secs) ? wait.remaining_secs : serverClock && Number.isFinite(wait.expires_at) ? Math.max(0,wait.expires_at-serverClock.seconds-(received-serverClock.received)/1000) : null;
        waitingClocks.set(localKey(agent.id,agent.project), {waiting:wait,received,remaining});
      }
      else if (!agent.is_waiting) waitingClocks.delete(localKey(agent.id,agent.project));
    }
    function waitingDescription(agent) {
      const wait = agent.waiting, watches = [];
      if (wait.agents === 'all') watches.push('all project agents');
      else if (wait.agents?.length) watches.push(`agents ${wait.agents.map(id => `#${id}`).join(', ')}`);
      if (wait.states?.length) watches.push(`states: ${wait.states.join(', ')}`);
      if (wait.status_text) watches.push('status changes');
      if (wait.usage) watches.push(subscriptionCondition({watch:{usage:wait.usage}}));
      return `Waiting for notifications · <span data-wait-agent="${agent.id}" data-wait-project="${esc(agent.project??state.selectedProject)}" data-wait-started="${esc(wait.started_at)}" title="${esc(`Timeout at ${when(wait.expires_at)}`)}">checking timeout</span>${watches.length ? ` · watching ${esc(watches.join(' · '))}` : ''}`;
    }
    function updateWaitTimers() {
      document.querySelectorAll('[data-wait-agent]').forEach(node => {
        const clock = waitingClocks.get(localKey(Number(node.dataset.waitAgent),node.dataset.waitProject));
        if (!clock || String(clock.waiting.started_at) !== node.dataset.waitStarted) return;
        const remaining = clock.remaining;
        const seconds = Number.isFinite(remaining) ? Math.max(0, Math.ceil(remaining - (performance.now()-clock.received)/1000)) : null;
        setText(node, seconds == null ? 'timeout unavailable' : seconds ? `${fmt(seconds)}s left` : 'timeout due');
      });
    }
    function replacementSummary(a) {
      if (a.initial_start || a.initial_start_pending) {
        return `<div class="meta"><span class="pill waiting">First launch pending</span><div>${esc(a.initial_start?.blocked || 'Check the next status update.')}</div></div>`;
      }
      if (a.replacement) return `<div class="meta"><button type="button" class="small" data-action="details" data-id="${esc(a.replacement)}">Replacement agent #${esc(a.replacement)}</button></div>`;
      if (a.replacement_start || a.replacement_start_pending) {
        const start = a.replacement_start;
        const suspended = a.state === 'paused' ? 'Startup is paused. Resume replacement to continue.' : a.state === 'closed' ? 'Startup is closed. Reopen replacement to continue.' : '';
        return `<div class="meta"><span class="pill waiting">Replacement waiting</span>${start?.predecessor ? ` <button type="button" class="small" data-action="details" data-id="${esc(start.predecessor)}">Predecessor agent #${esc(start.predecessor)}</button>` : ''}<div>${esc(suspended || start?.blocked || (start ? start.attempted ? 'A first-session startup attempt is recorded.' : 'Waiting for the first provider session.' : 'See Details for the startup reason.'))}</div>${suspended && start?.blocked ? `<div>${esc(start.blocked)}</div>` : ''}</div>`;
      }
      if (a.replacement_request || a.replacement_pending) {
        const request = a.replacement_request;
        return `<div class="meta"><span class="pill waiting">Replacement pending</span>${request ? ` · ${esc(request.harness)} / ${esc(request.model)}` : ''}<div>${esc(request?.blocked || (request ? 'A new provider session after the current turn exits.' : 'See Details for the replacement target and reason.'))}</div></div>`;
      }
      return '';
    }
    function manualPause(a) {
      return a.state === 'paused' && ['user','all','manual'].includes(a.pause_reason);
    }
    function pauseActor(actor) {
      if (actor === 'user') return 'you';
      return typeof actor === 'string' ? actor.replace(/^user \(via /, 'you (via ').replace(/\bagent (\d+)\b/g, 'agent #$1') : '';
    }
    function agentStateLabel(a) {
      if (a.state !== 'paused' || !a.pause_reason) return a.state;
      if (a.pause_reason === 'restart') return 'Paused after restart';
      if (!manualPause(a)) return `paused · ${a.pause_reason}`;
      const actor = pauseActor(a.paused_by);
      if (actor.startsWith('you (via ')) return 'Paused on your behalf';
      return actor ? `Paused by ${actor}` : 'Paused manually';
    }
    function modelUnavailable(a) {
      return !!a.model_unavailable || /model.*(not supported|not available|not found)|not supported.*account/i.test(a.problem_preview ?? a.problem ?? '');
    }
    function agentStartAction(a) {
      if (a.state === 'closed') return 'reopen';
      if (!['paused','crashed'].includes(a.state)) return null;
      if (a.replacement_start || a.replacement_start_pending) return 'resume';
      return a.state === 'crashed' || modelUnavailable(a) ? 'retry' : 'resume';
    }
    function agentRow(a) {
      const replacement = replacementSummary(a), starting = a.replacement_start || a.replacement_start_pending;
      const stopping = a.stopping ? '<span data-part="stopping-label" class="pill waiting">Stopping</span><div data-part="stopping-reason" class="meta">Stopping processes before releasing locks.</div>' : '';
      const diagnostics = a.has_diagnostics ? '<span data-part="diagnostics" class="pill waiting" title="A suspected coordination loop was recorded; inspect Details. No automatic intervention.">Coordination warning recorded</span>' : '';
      const waiting = a.waiting ? `<div data-part="waiting" class="meta agent-wait">${waitingDescription(a)}</div>` : a.is_waiting ? '<div data-part="waiting" class="meta agent-wait">Waiting for notifications · See Details for the watch and timeout.</div>' : '';
      const pending = agentTransitions.has(localKey(a.id,a.project));
      const disabled = a.stopping || pending ? ' disabled' : '';
      const held = !!state.startupHold?.project_held;
      const startDisabled = held ? ' disabled title="Allow starts in this project first."' : disabled;
      if (a.truncated) return `<div class="agent" data-agent="${a.id}"><div class="agent-name">Agent #${a.id}</div>${stopping}${waiting}${diagnostics}<div class="meta">Details exceed the preview budget.${replacement}</div>${a.token_usage_state ? agentTokenSummary(a) : ''}<div class="agent-buttons"><button class="small" data-action="details" data-id="${a.id}">Details</button></div></div>`;
      const task = a.task_preview ?? a.task, problemText = a.problem_preview ?? a.problem;
      const summary = a.status || task;
      const taskMarkup = summary ? `<div data-part="task" class="meta agent-task" title="${esc(`${a.status ? 'Status' : 'Task'}: ${summary}`)}"><span class="agent-task-label">${a.status ? 'Status' : 'Task'}: </span>${esc(summary)}</div>` : '';
      const unavailable = modelUnavailable(a), start = agentStartAction(a);
      const action = (kind, title, label) => {
        const full = starting ? `${label} replacement` : label;
        const blocked = held && (kind === 'resume' || kind === 'reopen');
        const attributes = blocked ? startDisabled : `title="${full} · ${title}"${disabled}`;
        return `<button class="small quick-action${kind==='close'?' danger':''}" data-action="${kind}" data-id="${a.id}" ${attributes}>${svgIcon(kind)}<span class="action-label">${full}</span></button>`;
      };
      const buttons = ['working', 'idle', 'done'].includes(a.state)
        ? action('pause','Stop processes, then release every held lock','Pause')
        : start === 'retry' ? `<button class="small" data-action="resume" data-id="${a.id}"${startDisabled}>Retry same model</button><button class="small" data-action="another-model" data-id="${a.id}"${startDisabled}>Launch another model…</button>`
        : start === 'resume' ? action('resume','Allow work to continue','Resume')
        : start === 'reopen' ? action('reopen','Allow new turns','Reopen') : '';
      const hold = a.state === 'paused' && a.pause_reason === 'limit'
        ? `<button class="small" data-action="keep-paused" data-id="${a.id}" title="Keep paused after usage recovers"${pending ? ' disabled' : ''}>Keep paused</button>` : '';
      const close = !['closed','replaced'].includes(a.state) ? action('close','Stop work until reopened','Close') : '';
      const queued = !starting && a.wake_queued_at ? `<span class="pill waiting" title="${esc(a.wake_reason || '')}">wake queued since ${esc(new Date(a.wake_queued_at * 1000).toLocaleTimeString([], {hour:'2-digit', minute:'2-digit'}))}</span>` : '';
      const waitReason = !starting && a.wake_reason ? `<div class="meta wait-reason">${esc(a.wake_reason)}</div>` : '';
      const problem = a.has_problem || problemText ? `<div data-part="problem" class="problem">${a.state === 'replaced' ? 'Previous crash' : unavailable ? 'Model unavailable' : a.pause_reason === 'limit' ? 'Usage limit' : a.state === 'crashed' ? 'Crashed' : 'Problem'}: ${esc(problemText || 'See Details')}</div>` : '';
      const recovery = !starting && a.pause_reason === 'limit' ? `<div class="meta wait-reason">${state.startupHold?.project_held ? 'Startup hold is active in this project.' : state.settings?.auto_resume ? 'Auto-resume is on: waiting for confirmed usage and an active slot.' : 'Auto-resume is off: resume manually when ready.'}</div>` : '';
      const group = state.agentCompare ? `<div data-part="group" class="meta">${a.group ? 'Group · ' + esc(a.group) : 'No group'}</div>` : '';
      const date = state.agentSort.startsWith('last_') ? `<div data-part="date" class="meta">${esc(agentSort.selectedOptions[0].text)} · ${esc(when(a[state.agentSort]))}</div>` : '';
      const showLaunch = state.agentSort === 'launched' || state.agentSort === 'launched_by';
      return `<div class="agent" data-agent="${a.id}">
        <div data-part="identity"><div class="agent-name"><span>${esc(a.name)}</span><span class="pill ${starting && a.state === 'done' ? 'waiting' : esc(a.state)}">${starting && a.state === 'done' ? 'queued' : esc(agentStateLabel(a))}</span>${queued}</div><div class="meta"><span class="agent-id">#${a.id}</span> · ${esc(a.harness)} / ${esc(a.model)} / ${esc(a.effort)}</div>${group}${date}</div>
        <div data-part="body">${taskMarkup}<div data-part="notices">${stopping}${waiting}${diagnostics}${replacement}${problem}${recovery}${waitReason}</div><div class="agent-usage" data-part="usage"><div data-part="context" class="meta">context ${tokenCount(a.context)} · ${fmt(a.turns)} ${a.turns===1?'turn':'turns'}</div>${agentTokenSummary(a)}</div><div data-part="launch" class="meta${showLaunch?' sort-value':''}">launched by ${who(a.launched_by)} at ${when(a.launched_at)}</div></div>
        <div data-part="buttons" class="agent-buttons"><button class="small" data-action="details" data-id="${a.id}">Details</button>${buttons}${hold}${close}</div>
      </div>`;
    }

    const pendingLockChanges = new Set();
    function lockButtons(lock, shared) {
      const action = lock.disabled ? 'enable' : 'disable';
      const project = state.selectedProject;
      const key = `${project}:${shared}:${lock.id}`;
      const toggle = `<button type="button" class="small" data-action="${action}-lock" data-lock-id="${lock.id}" data-project="${esc(project)}" data-shared="${shared}"${pendingLockChanges.has(key) ? ' disabled' : ''}>${lock.disabled ? 'Enable' : 'Disable'}</button>`;
      const free = lock.holder ? `<button type="button" class="small danger" data-action="${shared ? 'free-global-lock' : 'free-lock'}" data-name="${esc(lock.name)}"${lock.holder_stopping ? ' disabled title="Processes are still stopping; locks release after cleanup."' : ''}>Free</button>` : '';
      const access = shared ? `<button type="button" class="small" data-action="edit-lock-access" data-id="${lock.id}">Edit project access</button>` : '';
      return `<div class="lock-actions">${toggle}${free}${access}</div>`;
    }

    async function changeLockAvailability(button) {
      const {project, lockId} = button.dataset, shared = button.dataset.shared === 'true';
      const disable = button.dataset.action === 'disable-lock';
      const collection = shared ? 'global-locks' : 'locks';
      const currentLock = () => project === state.selectedProject && state[collection]?.find(item => item.id === Number(lockId));
      let lock = currentLock();
      const key = `${project}:${shared}:${lockId}`;
      if (!lock || !!lock.disabled === disable || pendingLockChanges.has(key)) return;
      const restoreFocus = document.activeElement === button;
      pendingLockChanges.add(key);
      renderLocks();
      try {
        if (lock.truncated) {
          lock = await record(projectPath(`/${collection}/${lockId}`, project), undefined, currentLock);
          const latest = currentLock();
          if (!lock || !latest || !!latest.disabled === disable || !!lock.disabled === disable) return;
        }
        const scope = shared ? ' for all participating projects' : '';
        const detail = disable ? 'Queued acquisitions are canceled. New leases and renewals are blocked. Any holder keeps its current lease.' :
          (lock.holder ? 'The current holder keeps its lease.' : 'Agents waiting for availability can be notified.');
        if (!confirm(`${disable ? 'Disable' : 'Enable'} lock “${lock.name}”${scope}? ${detail}`)) return;
        const result = await mutate(`/locks/${disable ? 'disable' : 'enable'}`, shared ? {global:true, name:lock.name} : {project, name:lock.name}, project);
        if (result.disabled !== disable) throw new Error('Lock change unconfirmed. Check the lock before retrying.');
      } finally {
        pendingLockChanges.delete(key);
        renderLocks();
        if (restoreFocus && project === state.selectedProject && document.activeElement === document.body) {
          const panel = $(shared ? '#global-lock-list' : '#locks');
          panel.querySelector(`[data-lock-id="${lockId}"]`)?.focus({preventScroll:true});
        }
      }
    }

    function renderSharedLocks() {
      const key = installationRoute ? 'installationLocks' : 'global-locks';
      const prefix = installationRoute ? '#dashboard-lock' : '#global-lock';
      const page = state.pages[key]?.scope === collectionPath(key) ? state.pages[key] : null;
      const current = !!page?.revision;
      const items = current ? page.items : [];
      const count = current && installationRoute && page.has_more ? `${fmt(items.length)} of ${fmt(page.total)}` : current ? fmt(page.total) : '';
      setText($(prefix+'-count'), count);
      const list = $(prefix+'-list');
      if (!items.length) {
        const empty = installationRoute ? 'No global locks.' : 'No global locks available to this project.';
        setHTML(list, `<p class="lock-empty">${current ? empty : page?.error ? 'Global locks unavailable.' : 'Loading global locks…'}</p>`);
        return;
      }
      setHTML(list, items.map(lock => {
        const actions = installationRoute ? '' : lockButtons(lock,true);
        if (lock.truncated) return `<div class="global-lock-row"><div><button class="small" data-record="${key}" data-record-id="${lock.id}">Read shared lock #${lock.id}</button>${lock.disabled ? ' <span class="pill">Disabled</span>' : ''}</div>${actions}</div>`;
        const holder = lock.holder ? `Held by <span title="${esc(lock.holder_project)}">${esc(lock.holder_project_label)}</span> / agent #${lock.holder} · expires ${when(lock.expires_at)}` : lock.disabled ? 'No holder' : 'Available';
        const access = lock.project_count==null ? 'All projects' : `${fmt(lock.project_count)} project${lock.project_count===1?'':'s'}`;
        return `<div class="global-lock-row"><div><strong>${esc(lock.name)}</strong> · ${esc(lock.about)}<div class="meta">${lock.disabled ? 'Disabled · ' : ''}${holder} · Maximum lease ${fmt(lock.max_ttl)}s · ${access}</div></div>${actions}</div>`;
      }).join(''));
    }
    function renderLocks() {
      $('#new-global-lock').disabled = !state.selectedProject;
      renderSharedLocks();
      const page = state.pages.locks?.scope === collectionPath('locks') ? state.pages.locks : null;
      setText($('#lock-count'), page?.total == null ? '' : fmt(page.total));
      if (!page || !state.locks.length) {
        const text=page?.error?'Project locks unavailable.':page?.revision?'No locks in this project.':'Loading project locks…';
        setHTML($('#locks'), `<p class="lock-empty">${text}</p>`); return;
      }
      setHTML($('#locks'), `<table><thead><tr><th>Name</th><th>Purpose</th><th>Status</th><th>Since</th><th>Expires</th><th>Actions</th></tr></thead><tbody>${state.locks.map(l => l.truncated ? `<tr><td colspan="5">Lock #${l.id}${l.disabled ? ' <span class="pill">Disabled</span>' : ''}${l.holder_stopping ? ' · Releasing after stop' : ''} · Details exceed the preview budget. <button type="button" class="small" data-record="locks" data-record-id="${l.id}">Load full lock</button></td><td>${lockButtons(l,false)}</td></tr>` : `<tr>
        <td><code>${esc(l.name)}</code>${l.disabled ? ' <span class="pill">Disabled</span>' : ''}</td><td>${esc(l.about)}</td>
        <td>${l.holder ? `Held by #${l.holder} ${esc(l.holder_name || '')}` : l.disabled ? 'No holder' : 'Available'}${l.disabled && l.disabled_by ? `<div class="meta">Disabled by ${esc(l.disabled_by)} · ${esc(when(l.disabled_at))}</div>` : ''}${l.queue?.length ? `<div class="meta">queue: ${l.queue.map(x => `#${x}`).join(', ')}</div>` : ''}</td>
        <td data-label="Since" class="${l.acquired_at == null ? 'no-lock-time' : ''}">${when(l.acquired_at)}</td><td data-label="Expires" class="${!l.expires_at && !l.holder_stopping ? 'no-lock-time' : ''}">${l.holder_stopping ? 'Releasing after stop' : l.expires_at ? when(l.expires_at) : '—'}</td><td>${lockButtons(l, false)}</td>
      </tr>`).join('')}</tbody></table>`);
    }

    const activityClock = new Intl.DateTimeFormat(undefined, {hour:'2-digit', minute:'2-digit'});
    let renderedActivity;
    function renderActivity() {
      const page = state.pages.activity?.scope === collectionPath('activity') ? state.pages.activity : null;
      if (!page?.revision || (page.error && !state.activity.length)) {
        renderedActivity = null;
        setHTML($('#activity'), emptyState('overview',page?.error ? 'Activity unavailable' : 'Loading activity…'));
        return;
      }
      if (renderedActivity === state.activity) return;
      // Loading older rows can append below a selection. Live entries above it
      // wait for the selection to clear, then paint only the latest snapshot.
      if (renderedActivity?.[0]?.id !== state.activity[0]?.id && hasSelectedText($('#activity'))) {
        deferredContent.set($('#activity'), {render:renderActivity});
        return;
      }
      renderedActivity = state.activity;
      const entries = state.activity.map(event => {
        const date = new Date(event.at * 1000);
        const time = Number.isFinite(event.at) && Number.isFinite(date.getTime())
          ? `<time datetime="${date.toISOString()}" title="${esc(date.toLocaleString())}">${esc(activityClock.format(date))}</time>`
          : '<time>—</time>';
        const description = event.truncated
          ? `<button type="button" class="small" data-record="activity" data-record-id="${event.id}">Load activity #${event.id}</button> · Details exceed the preview budget.`
          : `<span class="actor">${esc(event.actor)}</span> ${esc(event.what)}`;
        return [String(event.id), `<div class="event">${time}<div>${description}</div></div>`];
      });
      syncScrollList($('#activity'), entries, emptyState('overview', 'No activity yet', 'Agent launches, messages and coordination events will appear here.'));
    }
