window.createProjectDashboard = function ({api, onStatus}) {
  const view = document.querySelector('#page-dashboard');
  const find = selector => view.querySelector(selector);
  const search = find('#dashboard-search');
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

  function write(node, value) {
    if (node.textContent !== value) node.textContent = value;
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
    return {row, name, hold, path, counts};
  }

  function render(page) {
    const totals = (count, noun) => count.toLocaleString() + ' ' + noun + (count === 1 ? '' : 's');
    for (const field of view.querySelectorAll('[data-total]')) write(field, page[field.dataset.total]?.toLocaleString() ?? '—');
    const keep = new Set(page.items.map(project => project.id));
    for (const [id, item] of rows) {
      if (!keep.has(id)) { item.row.remove(); rows.delete(id); }
    }
    let position = body.firstElementChild;
    for (const project of page.items) {
      let item = rows.get(project.id);
      if (!item) { item = buildRow(project); rows.set(project.id, item); }
      const projectName = project.name ?? project.id;
      write(item.name, projectName);
      write(item.path, project.path ?? 'Path omitted from this page.');
      item.hold.hidden = !project.starts_held;
      for (const {link, number, key, label, mobileLabel} of item.counts) {
        const count = project[key];
        const units = count === 1 ? label.replace(/s$/, '') : label;
        const value = count?.toLocaleString();
        write(mobileLabel, units);
        write(number, value ?? '—');
        link.classList.toggle('quiet', !count);
        const subject = key === 'agents' ? 'all agents' : key === 'unread' ? 'unread messages' : label + ' agents';
        const description = `View ${subject} in ${projectName} (${value ?? 'count unavailable'})`;
        if (link.getAttribute('aria-label') !== description) link.setAttribute('aria-label', description);
      }
      if (item.row !== position) body.insertBefore(item.row, position);
      position = item.row.nextElementSibling;
    }
    write(find('#dashboard-matches'), search.value.trim() ? totals(page.total, 'matching project') : '');
    empty.hidden = page.items.length > 0;
    write(empty, page.total_projects ? 'No matching projects.' : 'No projects yet.');
    const {offset} = pages.at(-1);
    pager.hidden = !page.has_more && pages.length === 1;
    write(find('#dashboard-range'), (offset + 1).toLocaleString() + '–' + (offset + page.items.length).toLocaleString() + ' of ' + totals(page.total, 'project'));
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
    body.replaceChildren();
    write(find('#dashboard-matches'), '');
    pager.hidden = true;
    previous.disabled = next.disabled = true;
    errorMessage.hidden = true;
    write(empty, 'Loading projects…');
    empty.hidden = false;
  }

  function refresh() {
    if (timer) return Promise.resolve();
    if (running) return running;
    const ticket = generation;
    const load = async () => {
      const params = new URLSearchParams({limit: '25'});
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
        if (!snapshot && !body.childElementCount) write(empty, 'Projects unavailable. Retrying…');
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
      write(errorMessage, 'Could not load projects. ' + error.message);
      errorMessage.hidden = false;
      if (body.childElementCount === 0) empty.hidden = true;
    });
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
