(() => {
  'use strict';

  const lifecycle = {
    pause: ['working', 'idle', 'done'],
    resume: ['paused', 'crashed'],
    close: ['working', 'idle', 'paused', 'done', 'crashed'],
    reopen: ['closed'],
  };
  const editStates = ['working', 'idle', 'paused', 'done', 'closed', 'crashed'];
  const actions = {
    'self-guidance': 'Edit its own guidance',
    'self-wake': 'Edit its own wake preferences',
    'initial-guidance': 'Set initial guidance',
    'initial-wake': 'Set initial wake preferences',
    'edit-guidance': 'Edit guidance',
    'edit-wake': 'Edit wake preferences',
    pause: 'Pause agents',
    resume: 'Resume agents',
    close: 'Close agents',
    reopen: 'Reopen agents',
    'lock-disable': 'Disable project locks',
    'lock-enable': 'Enable project locks',
  };
  const selfActions = ['self-guidance', 'self-wake'];
  const preferenceActions = ['initial-guidance', 'initial-wake', 'edit-guidance', 'edit-wake'];
  const occasions = { launch: 'Launch', wake: 'Wake', resume: 'Resume', compact: 'After compaction' };
  const wakeFields = { senders: 'Senders', threads: 'Threads', tags: 'Tags', untagged: 'Untagged messages' };
  const scopes = { self: 'Self', launched: 'Direct helpers', project: 'All project agents', selected: 'Selected agents' };
  const bytes = new TextEncoder();
  const clone = value => structuredClone(value);
  const isSelf = action => action.startsWith('self-');
  const isLock = action => action.startsWith('lock-');
  const isInitial = action => action.startsWith('initial-');
  const isAdvanced = grant => isSelf(grant.action) || Object.hasOwn(grant, 'limits') || grant.action === 'delegate';
  const forSelf = action => ({ action, scope: 'self', states: ['working'] });

  function allowedStates(action) {
    if (isSelf(action)) return ['working'];
    if (isInitial(action)) return ['idle'];
    return lifecycle[action] || editStates;
  }

  function defaultGrant(action) {
    if (isSelf(action)) return forSelf(action);
    if (isLock(action)) return { action, scope: 'project' };
    return { action, scope: 'launched', states: isInitial(action) ? ['idle'] : [] };
  }

  function makeRow(draft, grant, depth) {
    const { limits, ...base } = clone(grant);
    return {
      key: 'grant-' + ++draft.next,
      base,
      limits,
      depth: depth == null ? null : String(depth),
      enabled: true,
    };
  }

  function create(grants = []) {
    const draft = { rows: [], next: 0, open: new Map(), picks: {}, view: null };
    for (const grant of grants.filter(isAdvanced)) {
      draft.rows.push(grant.action === 'delegate'
        ? makeRow(draft, grant.grant, grant.depth)
        : makeRow(draft, grant));
    }
    draft.open.set('advanced', draft.rows.some(row => row.depth !== null || row.limits !== undefined));
    return draft;
  }

  function parts(raw) {
    return typeof raw === 'string' ? raw.trim().split(/[\s,]+/).filter(Boolean) : raw;
  }

  function number(raw, min, max, label) {
    const n = Number(raw);
    if (!/^\d+$/.test(String(raw)) || !Number.isSafeInteger(n) || n < min || n > max) {
      throw new Error(`${label} must be a whole number from ${min} to ${max}.`);
    }
    return n;
  }

  function ids(raw, label, min, max) {
    const idParts = parts(raw);
    if (idParts.some(id => !/^\d+$/.test(String(id)) || !Number.isSafeInteger(Number(id)) || Number(id) <= 0)) {
      throw new Error(`${label} must be positive IDs separated by commas or spaces.`);
    }
    const result = [...new Set(idParts.map(Number))];
    if (result.length < min || result.length > max) throw new Error(`Choose ${min === 1 ? '1–' : 'up to '}${max} ${label.toLowerCase()}.`);
    return result;
  }

  function exactList(values, label, min, max) {
    if (values.length < min || values.length > max || values.some(text => !text.trim()) || new Set(values).size !== values.length) {
      throw new Error(`${label} must contain ${min ? `1–${max} ` : ''}distinct values with no blank entries.`);
    }
    return values;
  }

  function grantValue(row) {
    const grant = clone(row.base);
    if (grant.scope === 'selected') {
      if (isLock(grant.action)) grant.locks = exactList(grant.locks || [], 'Lock names', 1, 200);
      else grant.agents = ids(grant.agents || [], 'Agent IDs', 1, 200).sort((a, b) => a - b);
    } else {
      delete grant.agents;
      delete grant.locks;
    }
    if (!isLock(grant.action)) {
      if (!grant.states.length) throw new Error(`${actions[grant.action]} needs at least one target state.`);
      grant.states.sort();
    }
    if (row.limits !== undefined) {
      const limits = clone(row.limits);
      if (limits.max_bytes !== undefined) limits.max_bytes = number(limits.max_bytes, 1, 4294967295, 'Maximum guidance size');
      if (limits.templates) limits.templates = exactList(limits.templates, 'Guidance templates', 0, Infinity);
      if (limits.senders) limits.senders = ids(limits.senders, 'Sender IDs', 0, 100);
      if (limits.threads) limits.threads = ids(limits.threads, 'Thread IDs', 0, 100);
      if (limits.tags !== undefined) {
        const tags = [...new Set(parts(limits.tags))];
        if (tags.length > 8 || tags.some(tag => !/^[\p{Alphabetic}\p{Number}._-]+$/u.test(tag) || bytes.encode(tag).length > 48)) {
          throw new Error('Enter up to 8 tags of 1–48 bytes using letters, digits, dots, underscores or hyphens.');
        }
        limits.tags = tags;
      }
      grant.limits = limits;
    }
    return grant;
  }

  function value(draft) {
    const result = [];
    for (const row of draft.rows.filter(row => row.enabled)) {
      const grant = grantValue(row);
      if (row.depth === null) result.push(grant);
      else {
        if (draft.view?.bulk) throw new Error('Delegation is available only for individual agents.');
        const depth = row.depth === 'unlimited' ? row.depth : number(row.depth, 1, 64, 'Delegation depth');
        result.push({ action: 'delegate', grant, depth });
      }
    }
    if (result.length > 64) throw new Error('At most 64 grants are allowed.');
    if (bytes.encode(JSON.stringify(result)).length > 524288) throw new Error('Permissions exceed 512 KiB.');
    return result;
  }

  function shortList(values) {
    return values.slice(0, 3).join(', ') + (values.length > 3 ? ` and ${values.length - 3} more` : '');
  }

  function grantKey({ action, scope, states = [], agents = [], locks = [], limits }) {
    const sorted = values => [...values].sort();
    const restrictions = limits && Object.keys(limits).sort().map(key => [
      key, Array.isArray(limits[key]) ? sorted(limits[key]) : limits[key],
    ]);
    return JSON.stringify([action, scope, sorted(states), sorted(agents), sorted(locks), restrictions]);
  }

  function describe(grant) {
    if (grant.action === 'delegate') {
      const depth = grant.depth === 'unlimited' ? 'Unlimited levels' : grant.depth === 1 ? '1 level' : `${grant.depth} levels`;
      return `Allow delegation · ${depth} · ${describe(grant.grant)}`;
    }
    const { action, scope, states, agents, locks, limits } = grant;
    let target = scopes[scope];
    if (scope === 'selected') target = isLock(action)
      ? (locks?.length ? shortList(locks) : 'Selected locks')
      : (agents?.length ? shortList(agents.map(id => '#' + id)) : 'Selected agents');
    if (isLock(action) && scope === 'project') target = 'All current and future locks';
    const detail = [];
    if (limits) {
      if (limits.occasions) detail.push(limits.occasions.map(occasion => occasions[occasion]).join(', ') || 'No occasions');
      if (limits.max_bytes !== undefined) detail.push(`Up to ${limits.max_bytes} bytes`);
      if (limits.templates) detail.push(limits.templates.length ? `${limits.templates.length} exact template${limits.templates.length === 1 ? '' : 's'}` : 'No allowed texts');
      if (limits.fields) detail.push(limits.fields.map(field => wakeFields[field]).join(', ') || 'No wake fields');
      for (const key of ['senders', 'threads', 'tags']) {
        if (limits[key]) {
          const values = key === 'tags' ? limits[key] : limits[key].map(id => '#' + id);
          detail.push(values.length ? `${wakeFields[key]} ${shortList(values)}` : `No allowed ${key}`);
        }
      }
      detail.push(limits.allow_clear ? 'May clear' : 'Clearing blocked');
    }
    let when = states?.join(', ');
    if (isInitial(action)) when = 'At launch';
    if (isSelf(action)) when = 'While working';
    return [actions[action] || action, target, when, ...detail].filter(Boolean).join(' · ');
  }

  const styles = `
    .permission-options { display:grid; gap:12px; margin-block:12px; min-width:0; color:var(--ink); overflow-wrap:anywhere; }
    .permission-options :where(p, h4) { margin:0; }
    .permission-options .po-info { color:var(--muted); font-size:12px; }
    .permission-options .po-self { display:flex; flex-wrap:wrap; column-gap:16px; row-gap:0; }
    .permission-options .po-self > strong { flex-basis:100%; font-size:13px; }
    .permission-options .po-check { display:flex; align-items:center; min-height:34px; gap:8px; }
    .permission-options .po-check > input { margin:0; }
    .permission-options .po-panel { border:1px solid var(--line); border-radius:9px; background:var(--panel); }
    .permission-options summary { cursor:pointer; width:100%; padding:9px 12px; border-radius:8px 8px 0 0; }
    .permission-options .po-panel > summary { font-weight:600; }
    .permission-options .po-panel[open] > summary { color:var(--accent); border-bottom:1px solid var(--line); }
    .permission-options .po-section { display:grid; gap:10px; padding:12px; min-width:0; }
    .permission-options .po-section + .po-section { border-top:1px solid var(--line); }
    .permission-options .po-title { font-size:14px; }
    .permission-options .po-card { border:1px solid var(--line); border-radius:8px; background:var(--bg); }
    .permission-options .po-card > summary { color:var(--secondary); }
    .permission-options .po-card[open] > summary { border-bottom:1px solid var(--line); }
    .permission-options .po-card-body { display:grid; gap:12px; padding:12px; min-width:0; }
    .permission-options .po-grid { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,175px),1fr)); align-items:end; gap:8px; }
    .permission-options .po-checks { display:flex; flex-wrap:wrap; gap:0 14px; }
    .permission-options .po-constraint { border-top:1px solid var(--line); padding-top:6px; display:grid; gap:6px; min-width:0; }
    .permission-options .po-pick { display:flex; flex-wrap:wrap; gap:8px; align-items:end; }
    .permission-options .po-pick > label { flex:1 1 200px; }
    .permission-options .po-item { display:grid; grid-template-columns:minmax(0,1fr) auto; align-items:end; gap:8px; }
    .permission-options .po-item textarea { resize:vertical; min-height:4.4em; }
    .permission-options .po-list { display:grid; gap:8px; min-width:0; }
    .permission-options .po-list > button { justify-self:start; }
    .permission-options .po-buttons { display:flex; flex-wrap:wrap; align-items:start; gap:8px; }
    .permission-options .po-error { color:var(--danger); font-size:12px; }
  `;

  function render(root, draft, { onChange, readOnly = false, bulk = false, project, plain, onPlainChange } = {}) {
    const doc = root.ownerDocument;
    if (!doc.head.querySelector('[data-permission-options-styles]')) {
      const style = doc.createElement('style');
      style.dataset.permissionOptionsStyles = '';
      style.textContent = styles;
      doc.head.append(style);
    }

    const previous = draft.view?.project === project ? draft.view : null;
    for (const [key, details] of previous?.panels || []) {
      if (key === 'advanced' || draft.rows.some(row => row.key === key)) draft.open.set(key, details.open);
    }
    const active = doc.activeElement;
    const focused = previous?.node.contains(active) ? active
      : active === doc.body && previous && !previous.node.isConnected ? previous.focus : null;
    const selection = focused?.selectionStart == null ? null
      : [focused.selectionStart, focused.selectionEnd, focused.selectionDirection];

    const element = (tag, content, className) => {
      const node = doc.createElement(tag);
      if (className) node.className = className;
      if (typeof content === 'string') node.textContent = content;
      return node;
    };
    const node = element('div', '', 'permission-options');
    const view = { node, bulk, project, focus: null, panels: new Map() };
    draft.view = view;
    const controls = new Map();
    const focusKey = (control, key) => {
      control.dataset.poFocus = key;
      controls.set(key, control);
      return control;
    };
    node.addEventListener('focusin', event => { view.focus = event.target; });
    node.addEventListener('focusout', event => {
      if (event.relatedTarget && !node.contains(event.relatedTarget)) view.focus = null;
    });
    node.addEventListener('keydown', event => {
      if (event.key === 'Enter' && event.target.matches('input[type=text]') && !event.isComposing) event.preventDefault();
    });

    const notify = () => {
      if (draft.view === view) view.refreshDelegation?.();
      onChange?.();
    };
    const redraw = key => {
      render(root, draft, { onChange, readOnly, bulk, project, plain, onPlainChange });
      if (key) {
        [...draft.view.node.querySelectorAll('[data-po-focus]')]
          .find(control => control.dataset.poFocus === key)?.focus();
      }
      notify();
    };

    function button(text, key, fn) {
      const control = focusKey(element('button', text, 'small'), key);
      control.type = 'button';
      control.disabled = readOnly;
      control.addEventListener('click', fn);
      return control;
    }

    function label(text, control, className) {
      const wrapped = element('label', '', className);
      if (className === 'po-check') wrapped.append(control, text);
      else wrapped.append(text, control);
      return wrapped;
    }

    function checkbox(text, key, checked, fn) {
      const input = focusKey(element('input'), key);
      input.type = 'checkbox';
      input.checked = checked;
      input.disabled = readOnly;
      input.addEventListener('change', () => fn(input.checked));
      return label(text, input, 'po-check');
    }

    function select(text, key, options, current, fn) {
      const control = focusKey(element('select'), key);
      control.disabled = readOnly;
      for (const [id, title] of options) {
        const option = element('option', title);
        option.value = id;
        control.append(option);
      }
      control.value = current;
      control.addEventListener('change', () => fn(control.value));
      return label(text, control);
    }

    function input(text, key, current, fn, { multiline, numeric, placeholder } = {}) {
      const control = focusKey(element(multiline ? 'textarea' : 'input'), key);
      if (!multiline) control.type = 'text';
      if (numeric) control.inputMode = 'numeric';
      if (placeholder) control.placeholder = placeholder;
      control.value = current;
      control.readOnly = readOnly;
      control.addEventListener('input', () => fn(control.value));
      return label(text, control);
    }

    function panel(text, key, className) {
      const details = element('details', '', className);
      const summary = focusKey(element('summary', text), key);
      details.open = !!draft.open.get(key);
      view.panels.set(key, details);
      details.append(summary);
      return details;
    }

    function group(name, className) {
      const result = element('div', '', className);
      result.setAttribute('role', 'group');
      result.setAttribute('aria-label', name);
      return result;
    }

    function toggles(text, key, options, values, fn) {
      const checks = group(text, 'po-checks');
      for (const [id, title] of Object.entries(options)) {
        checks.append(checkbox(title, key + '-' + id, values.includes(id), checked => fn(id, checked)));
      }
      return checks;
    }

    function checkedValues(values, id, checked) {
      const selected = new Set(values);
      if (checked) selected.add(id); else selected.delete(id);
      return [...selected];
    }

    function entries(title, itemLabel, values, key, set, update) {
      const list = group(title, 'po-list');
      values.forEach((text, index) => {
        const item = element('div', '', 'po-item');
        item.append(input(itemLabel + ' ' + (index + 1), key + '-' + index, text, next => {
          values[index] = next;
          update();
        }, { multiline: true }));
        if (!readOnly) item.append(button('Remove', key + '-remove-' + index, () => {
          values.splice(index, 1);
          set(values);
          redraw(key + '-add');
        }));
        list.append(item);
      });
      if (!readOnly) list.append(button('Add ' + itemLabel.toLowerCase(), key + '-add', () => {
        values.push('');
        set(values);
        redraw(key + '-' + (values.length - 1));
      }));
      return list;
    }

    function targets(body, row, update) {
      const { base, key } = row;
      const lock = isLock(base.action);
      const options = lock ? { project: 'All project locks', selected: 'Selected locks' } : scopes;
      const grid = element('div', '', 'po-grid');
      if (!isInitial(base.action)) {
        grid.append(select('Applies to', key + '-scope', Object.entries(options), base.scope, selected => {
          base.scope = selected;
          redraw();
        }));
      }
      if (base.scope === 'selected' && !lock) {
        const raw = Array.isArray(base.agents) ? base.agents.join(', ') : (base.agents || '');
        grid.append(input('Agent IDs', key + '-agents', raw, next => {
          base.agents = next;
          update();
        }, { placeholder: 'IDs separated by commas or spaces' }));
      }
      if (grid.childElementCount) body.append(grid);
      if (base.scope === 'selected' && lock) {
        const names = base.locks ||= [];
        body.append(entries('Selected lock names', 'Lock name', names, key + '-locks', next => { base.locks = next; }, update));
      }
      if (!lock && !isInitial(base.action)) {
        const stateOptions = Object.fromEntries(allowedStates(base.action).map(state => [state, state]));
        const title = element('strong', 'Target agent states');
        body.append(title, toggles(title.textContent, key + '-states', stateOptions, base.states, (id, checked) => {
          base.states = checkedValues(base.states, id, checked);
          update();
        }));
      }
    }

    function limitsEditor(body, row, update) {
      const { key, limits } = row;
      const constraint = (title, name, initial, populate, note) => {
        const section = element('div', '', 'po-constraint');
        const field = key + '-limit-' + name;
        section.append(checkbox(title, field, Object.hasOwn(limits, name), checked => {
          if (checked) limits[name] = initial; else delete limits[name];
          redraw();
        }));
        if (Object.hasOwn(limits, name)) {
          if (note) section.append(element('p', note, 'po-info'));
          section.append(populate(field));
        }
        body.append(section);
      };
      const choose = (title, groupName, name, options) => constraint(title, name, [], field =>
        toggles(groupName, field, options, limits[name], (id, checked) => {
          limits[name] = checkedValues(limits[name], id, checked);
          update();
        }), 'Choose what this grant allows. Leaving every box unchecked allows none.');
      if (row.base.action.endsWith('-guidance')) {
        choose('Limit guidance occasions', 'Allowed guidance occasions', 'occasions', occasions);
        constraint('Cap guidance size', 'max_bytes', '', field =>
          input('Maximum UTF-8 bytes', field + '-value', limits.max_bytes, next => {
            limits.max_bytes = next;
            update();
          }, { numeric: true }));
        constraint('Allow only exact guidance texts', 'templates', [], field =>
          entries('Allowed guidance texts', 'Template', limits.templates, field, next => { limits.templates = next; }, update),
        'Each template includes its exact wording and whitespace. An empty list allows no text.');
      } else {
        choose('Limit which wake fields can change', 'Allowed wake fields', 'fields', wakeFields);
        for (const name of ['senders', 'threads', 'tags']) {
          const labelText = { senders: 'Sender IDs', threads: 'Thread IDs', tags: 'Message tags' }[name];
          constraint('Limit allowed ' + name, name, [], field =>
            input(labelText, field + '-value', Array.isArray(limits[name]) ? limits[name].join(', ') : limits[name], next => {
              limits[name] = next;
              update();
            }, { placeholder: 'Separated by commas or spaces' }),
          'An empty list allows none. The agent cannot reset a limited filter field to match all values.');
        }
      }
      body.append(checkbox('Allow clearing the preference', key + '-clear', !!limits.allow_clear, checked => {
        limits.allow_clear = checked;
        update();
      }));
    }

    function rowCard(row, giveDirect, addKey) {
      const { key, base } = row;
      const authority = row.depth !== null;
      const own = isSelf(base.action);
      const card = panel(actions[base.action], key, 'po-card');
      const summary = card.firstChild;
      const body = element('div', '', 'po-card-body');
      const error = element('p', '', 'po-error');
      let direct;
      error.setAttribute('role', 'status');
      function refresh() {
        try {
          const grant = grantValue(row);
          const depth = row.depth === 'unlimited' ? row.depth : (authority ? number(row.depth, 1, 64, 'Delegation depth') : null);
          summary.textContent = describe(authority ? { action: 'delegate', grant, depth } : grant);
          if (direct) {
            direct.disabled = plainGrants.some(candidate => grantKey(candidate) === grantKey(grant))
              || !!matchingRow(grant)?.enabled;
            direct.textContent = direct.disabled ? 'Direct use selected' : 'Also give direct use';
          }
          error.hidden = true;
        } catch (invalid) {
          if (direct) direct.disabled = true;
          summary.textContent = (authority ? 'Allow delegation · ' : '') + actions[base.action];
          error.textContent = invalid.message;
          error.hidden = false;
        }
      }
      const update = () => { refresh(); notify(); };

      if (!own) targets(body, row, update);
      if (authority) {
        const grid = element('div', '', 'po-grid');
        grid.append(checkbox('Unlimited depth', key + '-unlimited', row.depth === 'unlimited', checked => {
          if (checked) row.lastDepth = row.depth;
          row.depth = checked ? 'unlimited' : (row.lastDepth ?? '1');
          redraw();
        }));
        if (row.depth !== 'unlimited') {
          grid.append(input('Delegation depth (1–64)', key + '-depth', row.depth, next => {
            row.depth = next;
            update();
          }, { numeric: true }));
        }
        body.append(grid);
      }
      if (own || preferenceActions.includes(base.action)) {
        if (own || authority) {
          body.append(checkbox('Limit this preference permission', key + '-limited', row.limits !== undefined, checked => {
            if (!checked) row.lastLimits = row.limits;
            row.limits = checked ? (row.lastLimits || {}) : undefined;
            redraw();
          }));
        }
        if (row.limits !== undefined) limitsEditor(body, row, update);
      }
      if (!readOnly) {
        const buttons = element('div', '', 'po-buttons');
        if (authority && (own || row.limits !== undefined || onPlainChange)) {
          direct = button('Also give direct use', key + '-direct', () => giveDirect(row));
          buttons.append(direct);
        }
        const alternatives = draft.rows.filter(candidate => candidate.depth === null && candidate.base.action === base.action);
        if (authority || !own || alternatives.length > 1) buttons.append(button(authority ? 'Remove authority' : 'Remove permission', key + '-remove', () => {
          draft.rows.splice(draft.rows.indexOf(row), 1);
          draft.open.delete(row.key);
          redraw(addKey);
        }));
        if (buttons.childElementCount) body.append(buttons);
      }
      body.append(error);
      card.append(body);
      refresh();
      return card;
    }

    function addPick(section, key, text, actionText, choices, fn) {
      const row = element('div', '', 'po-pick');
      const options = [...choices.keys()];
      const index = options.indexOf(draft.picks[key]);
      const add = button(actionText, key + '-add', () => {
        const choice = choices.get(draft.picks[key]);
        if (choice) fn(choice);
      });
      add.disabled = index < 0;
      row.append(select(text, key + '-pick', [
        ['-1', 'Choose a permission'],
        ...options.map((id, position) => [position, choices.get(id).label]),
      ], String(index), selected => {
        draft.picks[key] = options[Number(selected)];
        add.disabled = selected === '-1';
      }), add);
      section.append(row);
    }

    let plainGrants = [];
    if (plain) {
      // Invalid or incomplete basic inputs must stay editable in the surrounding permission editor.
      try { plainGrants = plain().filter(grant => !isAdvanced(grant)); } catch (_) { /* No reusable selections yet. */ }
    }

    function addRow(grant, depth) {
      const row = makeRow(draft, grant, depth);
      draft.rows.push(row);
      draft.open.set(row.key, true);
      draft.open.set('advanced', true);
      redraw(row.key);
    }

    function giveDirect(row) {
      let grant;
      try { grant = grantValue(row); } catch (_) { return; }
      if (!isAdvanced(grant)) {
        onPlainChange(grant, true);
        redraw(row.key);
        return;
      }
      const existing = matchingRow(grant);
      if (existing) {
        existing.enabled = true;
        redraw(existing.key);
      } else addRow(grant);
    }

    function matchingRow(grant) {
      const key = grantKey(grant);
      return draft.rows.find(candidate => {
        if (candidate.depth !== null) return false;
        try { return grantKey(grantValue(candidate)) === key; } catch (_) { return false; }
      });
    }

    const self = group('Agent’s own preferences', 'po-self');
    self.append(element('strong', 'Agent’s own preferences'));
    for (const action of selfActions) {
      const entries = () => draft.rows.filter(row => row.base.action === action && row.depth === null);
      self.append(checkbox(actions[action], action, entries().some(row => row.enabled), checked => {
        if (checked && !entries().length) draft.rows.push(makeRow(draft, forSelf(action)));
        for (const row of entries()) row.enabled = checked;
        redraw();
      }));
    }
    node.append(self);

    const advanced = panel('Advanced permissions', 'advanced', 'po-panel');
    const preferences = element('div', '', 'po-section');
    preferences.append(element('h4', 'Preference limits', 'po-title'));
    const preferenceRows = draft.rows.filter(row => row.enabled && row.depth === null);
    for (const row of preferenceRows) {
      preferences.append(rowCard(row, giveDirect, 'preference-pick'));
    }
    if (!readOnly) {
      const choices = new Map(preferenceActions.map(action =>
        [action, { label: actions[action] + ' · New permission', grant: defaultGrant(action) }]));
      for (const grant of plainGrants.filter(grant => onPlainChange && preferenceActions.includes(grant.action))) {
        choices.set(JSON.stringify(grant), { label: 'Limit selected permission · ' + describe(grant), grant, move: true });
      }
      addPick(preferences, 'preference', 'Permission for limits', 'Add limits', choices, choice => {
        if (choice.move) onPlainChange(clone(choice.grant), false);
        delete draft.picks.preference;
        addRow({ ...choice.grant, limits: {} });
      });
      if (preferenceRows.some(row => row.limits !== undefined)) {
        preferences.append(element('p', 'An unrestricted permission can still allow the same changes.', 'po-info'));
      }
    } else if (preferences.childElementCount === 1) {
      preferences.append(element('p', 'No preference permissions here.', 'po-info'));
    }
    advanced.append(preferences);

    if (!bulk) {
      const delegation = element('div', '', 'po-section');
      delegation.append(element('h4', 'Delegation', 'po-title'));
      delegation.append(element('p', 'Allow the agent to grant a permission to its direct helpers. Each further handoff uses one level. Give direct use separately.', 'po-info'));
      for (const row of draft.rows.filter(row => row.enabled && row.depth !== null)) {
        delegation.append(rowCard(row, giveDirect, 'delegation-pick'));
      }
      if (!readOnly) {
        const picker = element('div');
        delegation.append(picker);
        // Rebuild only the chooser on a field edit. Its choices are snapshots,
        // so an old template or a broader limit must never be copied silently.
        view.refreshDelegation = () => {
          const choices = new Map();
          const selected = new Map(plainGrants.map(grant => [grantKey(grant), grant]));
          const covered = new Set();
          let complete = true;
          for (const row of draft.rows.filter(row => row.enabled)) {
            try {
              const grant = grantValue(row);
              if (row.depth === null) selected.set(grantKey(grant), grant);
              else covered.add(grantKey(grant));
            } catch (_) { complete = false; }
          }
          const missing = [...selected].filter(([key]) => !covered.has(key)).map(([, grant]) => grant);
          if (complete && missing.length > 1 && selected.size + covered.size + missing.length <= 64) {
            const prefix = (missing.length === selected.size ? 'All ' : 'Remaining ') + missing.length + ' selected permissions · ';
            for (const depth of [1, 'unlimited']) {
              choices.set(JSON.stringify([depth, missing]), {
                label: prefix + (depth === 1 ? 'Direct helpers only' : 'Unlimited levels'),
                grants: missing, depth,
              });
            }
          }
          for (const grant of selected.values()) {
            choices.set(JSON.stringify(grant), { label: 'Selected permission · ' + describe(grant), grant });
          }
          for (const [action, title] of Object.entries(actions)) {
            choices.set(action, { label: title + ' · New authority', grant: defaultGrant(action) });
          }
          picker.replaceChildren();
          addPick(picker, 'delegation', 'Permission to delegate', 'Allow delegation', choices, choice => {
            delete draft.picks.delegation;
            if (!choice.grants) return addRow(choice.grant, 1);
            const rows = choice.grants.map(grant => makeRow(draft, grant, choice.depth));
            draft.rows.push(...rows);
            redraw(rows[0].key);
          });
        };
        view.refreshDelegation();
      }
      advanced.append(delegation);
    }

    node.append(advanced);
    root.replaceChildren(node);
    const replacement = focused && controls.get(focused.dataset.poFocus);
    if (replacement) {
      replacement.focus({ preventScroll: true });
      if (selection) replacement.setSelectionRange(...selection);
    }
  }

  window.acomPermissionOptions = { isAdvanced, create, value, render, describe };
})();
