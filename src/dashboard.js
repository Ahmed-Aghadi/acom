window.createProjectDashboard = function ({api, onStatus}) {
  const view = document.querySelector('#page-dashboard');
  const find = selector => view.querySelector(selector);
  const search = find('#dashboard-search');
  const sort = find('#dashboard-sort');
  const directionButton = find('#dashboard-direction');
  const headers = view.querySelectorAll('[data-project-sort]');
  const preference = 'acom:dashboard-sort';
  const body = find('#dashboard-rows');
  const empty = find('#dashboard-empty');
  const errorMessage = find('#dashboard-error');
  const pager = find('.dashboard-pager');
  const previous = find('#dashboard-prev');
  const next = find('#dashboard-next');
  const metrics = [
    ['agents', 'agents', 'agents-all'], ['working', 'working', 'agents-working'],
    ['idle', 'idle', 'agents-idle'], ['paused', 'paused', 'agents-paused'],
    ['crashed', 'crashed', 'agents-crashed'], ['unread', 'unread messages', 'threads-unread']
  ];
  const rows = new Map();
  const firstPage = () => [{cursor: null, offset: 0}];
  let pages = firstPage();
  let snapshot;
  let generation = 0;
  let running;
  let timer;
  let direction;

  function dateField() {
    return sort.selectedOptions[0].parentElement.dataset.kind === 'date';
  }

  function showOrder(field, order) {
    sort.value = field;
    direction = order;
    const ascending = direction === 'asc';
    const labels = field === 'name' ? ['A–Z', 'Z–A'] : dateField() ? ['Oldest first', 'Newest first'] : ['Lowest first', 'Highest first'];
    setText(directionButton, labels[ascending ? 0 : 1]);
    directionButton.title = 'Switch to ' + labels[ascending ? 1 : 0];
    directionButton.dataset.direction = direction;
    find('#dashboard-disk-help').hidden = field !== 'disk';
    for (const button of headers) {
      const active = button.dataset.projectSort === field;
      if (active) button.parentNode.setAttribute('aria-sort', ascending ? 'ascending' : 'descending');
      else button.parentNode.removeAttribute('aria-sort');
    }
  }

  function changeOrder(field, order = field === 'name' ? 'asc' : 'desc') {
    deactivate();
    showOrder(field, order);
    if (!storeValue(preference, JSON.stringify({sort:field, direction:order}))) {
      toast('Project sorting applies to this tab, but browser storage is unavailable.', true);
    }
    restartListing();
    navigate();
  }

  let saved;
  try { saved = JSON.parse(stored(preference)); } catch (_) {}
  if ([...sort.options].some(option => option.value === saved?.sort) && ['asc','desc'].includes(saved.direction)) {
    showOrder(saved.sort, saved.direction);
  } else showOrder('name', 'asc');

  function sortValue(project) {
    const value = project[sort.value];
    if (sort.value === 'disk') {
      return value == null ? 'Disk usage unknown' : storageView.sizeOf(value) + ' · Scanned ' + when(project.disk_as_of);
    }
    if (!dateField()) return '';
    return sort.selectedOptions[0].text + ' · ' + when(value);
  }

  function child(parent, tag, className) {
    const element = document.createElement(tag);
    if (className) element.className = className;
    parent.append(element);
    return element;
  }

  function buildRow(project) {
    const row = document.createElement('tr');
    row.setAttribute('role', 'row');
    const cell = child(row, 'td');
    cell.setAttribute('role', 'cell');
    const symbol = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    symbol.setAttribute('class', 'project-symbol');
    symbol.setAttribute('aria-hidden', 'true');
    symbol.setAttribute('viewBox', '0 0 24 24');
    symbol.innerHTML = '<path d="M2 6a2 2 0 0 1 2-2h6l3 3h7a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2z"/><path d="M2 10h20"/>';
    cell.append(symbol);
    const name = child(cell, 'a', 'dashboard-name');
    name.href = '/?project=' + encodeURIComponent(project.id);
    const hold = child(cell, 'span', 'dashboard-hold');
    hold.textContent = 'Starts on hold';
    const path = child(cell, 'span', 'dashboard-path');
    const detail = child(cell, 'span', 'dashboard-sort-value');
    const signal = child(cell, 'span', 'dashboard-signal');
    const counts = metrics.map(([key, label, hash]) => {
      const cell = child(row, 'td', 'dashboard-metric');
      cell.dataset.metric = key;
      cell.setAttribute('role', 'cell');
      const link = child(cell, 'a');
      link.href = name.getAttribute('href') + '#' + hash;
      const number = child(link, 'span');
      const mobileLabel = child(link, 'span', 'dashboard-metric-label');
      return {link, number, key, label, mobileLabel};
    });
    const actionCell = child(row, 'td', 'dashboard-action-cell');
    actionCell.setAttribute('role', 'cell');
    const action = child(actionCell, 'a', 'dashboard-next-action');
    const actionText = child(action, 'span');
    const arrow = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    arrow.setAttribute('class', 'icon');
    arrow.setAttribute('viewBox', '0 0 24 24');
    arrow.setAttribute('aria-hidden', 'true');
    arrow.innerHTML = '<path d="M5 12h14m-6-6 6 6-6 6"/>';
    action.append(arrow);
    return {row, name, hold, path, detail, signal, counts, action, actionText};
  }

  function render(page) {
    const totals = (count, noun) => count.toLocaleString() + ' ' + noun + (count === 1 ? '' : 's');
    for (const field of view.querySelectorAll('[data-total]')) setText(field, page[field.dataset.total]?.toLocaleString() ?? '—');
    const summary = {
      active: page.total_working == null || page.total_idle == null ? null : page.total_working + page.total_idle,
      attention: page.total_crashed == null || page.total_paused == null ? null : page.total_crashed + page.total_paused,
    };
    for (const field of view.querySelectorAll('[data-dashboard-summary]')) {
      const count = summary[field.dataset.dashboardSummary];
      setText(field, count?.toLocaleString() ?? '—');
      field.toggleAttribute('data-clear', !count);
    }
    const keep = new Set(page.items.map(project => project.id));
    for (const [id, item] of rows) {
      if (!keep.has(id)) { item.row.remove(); rows.delete(id); }
    }
    let position = body.firstElementChild;
    for (const project of page.items) {
      let item = rows.get(project.id);
      if (!item) { item = buildRow(project); rows.set(project.id, item); }
      const projectName = project.name ?? project.id;
      setText(item.name, projectName);
      setText(item.path, project.path ?? 'Path omitted from this page.');
      setText(item.detail, sortValue(project));
      item.hold.hidden = !project.starts_held;
      const signals = [
        ['crashed', 'crashed'], ['unread', 'unread'], ['paused', 'paused']
      ].filter(([key]) => project[key] > 0).map(([key, label]) => `${project[key].toLocaleString()} ${label}`);
      if (project.starts_held) signals.push('starts on hold');
      const statusKnown = ['crashed', 'unread', 'paused'].every(key => project[key] != null);
      setText(item.signal, signals.join(' · ') || (statusKnown ? '' : 'Status unavailable'));
      item.row.dataset.attention = signals.length ? 'true' : 'false';
      const priority = project.crashed > 0 ? ['Review crashes', 'agents-crashed']
        : project.unread > 0 ? ['Read messages', 'threads-unread']
        : project.paused > 0 ? ['Review pauses', 'agents-paused']
        : project.starts_held ? ['Review start hold', '']
        : ['Open project', ''];
      setText(item.actionText, priority[0]);
      item.action.href = item.name.getAttribute('href') + (priority[1] ? '#' + priority[1] : '');
      item.action.setAttribute('aria-label', `${priority[0]} in ${projectName}`);
      for (const {link, number, key, label, mobileLabel} of item.counts) {
        const count = project[key];
        const units = count === 1 ? label.replace(/s$/, '') : label;
        const value = count?.toLocaleString();
        setText(mobileLabel, units);
        setText(number, value ?? '—');
        link.classList.toggle('quiet', !count);
        const subject = key === 'agents' ? 'all agents' : key === 'unread' ? 'unread messages' : label + ' agents';
        const description = `View ${subject} in ${projectName} (${value ?? 'count unavailable'})`;
        if (link.getAttribute('aria-label') !== description) link.setAttribute('aria-label', description);
      }
      if (item.row !== position) moveView(body, item.row, position);
      position = item.row.nextElementSibling;
    }
    setText(find('#dashboard-matches'), search.value.trim() ? totals(page.total, 'matching project') : '');
    empty.hidden = page.items.length > 0;
    setText(empty, page.total_projects ? 'No matching projects.' : 'No projects yet.');
    const {offset} = pages.at(-1);
    pager.hidden = !page.has_more && pages.length === 1;
    setText(find('#dashboard-range'), (offset + 1).toLocaleString() + '–' + (offset + page.items.length).toLocaleString() + ' of ' + totals(page.total, 'project'));
    previous.disabled = pages.length === 1;
    next.disabled = !page.has_more;
  }

  function deactivate() {
    clearTimeout(timer);
    timer = null;
    generation++;
    running = null;
  }

  function restartListing() {
    pages = firstPage();
    snapshot = null;
    rows.clear();
    clearContent(body);
    setText(find('#dashboard-matches'), '');
    pager.hidden = true;
    previous.disabled = next.disabled = true;
    errorMessage.hidden = true;
    setText(empty, 'Loading projects…');
    empty.hidden = false;
  }

  function refresh() {
    if (timer) return Promise.resolve();
    if (running) return running;
    const ticket = generation;
    const load = async () => {
      const params = new URLSearchParams({limit: '25', sort: sort.value, direction});
      const query = search.value.trim();
      if (query) params.set('search', query);
      const {cursor} = pages.at(-1);
      if (cursor) params.set('cursor', cursor);
      if (snapshot) params.set('since', snapshot.revision);
      let page;
      try {
        page = await api('/dashboard?' + params, {global: true});
      } catch (error) {
        if (ticket !== generation) return;
        if (cursor && error.status === 409) {
          restartListing();
          return load();
        }
        if (!snapshot && !body.childElementCount) setText(empty, 'Projects unavailable. Retrying…');
        throw error;
      }
      if (ticket !== generation) return;
      errorMessage.hidden = true;
      if (!page.unchanged) {
        render(page);
        snapshot = page;
      }
      if (snapshot) onStatus(snapshot.startup_hold, snapshot);
    };
    running = load().finally(() => { if (ticket === generation) running = null; });
    return running;
  }

  function navigate() {
    const ticket = generation;
    refresh().catch(error => {
      if (ticket !== generation) return;
      setText(errorMessage, 'Could not load projects. ' + error.message);
      errorMessage.hidden = false;
      if (body.childElementCount === 0) empty.hidden = true;
    });
  }

  find('#dashboard-issues').addEventListener('click', () => document.querySelector('[data-page=issues]')?.click());
  find('#dashboard-storage').addEventListener('click', () => document.querySelector('[data-page=storage]').click());
  sort.addEventListener('change', () => changeOrder(sort.value));
  const reverse = () => changeOrder(sort.value, direction === 'asc' ? 'desc' : 'asc');
  directionButton.addEventListener('click', reverse);
  for (const button of headers) {
    const field = button.dataset.projectSort;
    button.addEventListener('click', () => field === sort.value ? reverse() : changeOrder(field));
  }

  search.addEventListener('input', () => {
    deactivate();
    restartListing();
    timer = setTimeout(() => { timer = null; navigate(); }, 150);
  });
  for (const button of [previous, next]) {
    button.addEventListener('click', () => {
      if (button === next && !snapshot?.next_cursor) return;
      if (button === previous && pages.length === 1) return;
      deactivate();
      if (button === next) pages.push({cursor: snapshot.next_cursor, offset: pages.at(-1).offset + snapshot.items.length});
      else pages.pop();
      snapshot = null;
      previous.disabled = next.disabled = true;
      navigate();
    });
  }
  return {refresh, deactivate};
};
