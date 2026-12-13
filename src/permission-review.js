// Presentation of permission changes. The server validates files and computes every cascade.
(() => {
  'use strict';
  const describe = grant => window.acomPermissionOptions.describe(grant);
  function el(tag, text, className) {
    const node = document.createElement(tag);
    if (text) node.textContent = text;
    if (className) node.className = className;
    return node;
  }
  function button(text, onClick) {
    const node = el('button', text, 'small');
    node.type = 'button';
    node.onclick = onClick;
    return node;
  }
  function grantDetails(grant) {
    const item = el('details', '', 'grant-description');
    item.append(el('summary', describe(grant)));
    item.ontoggle = () => {
      if (item.open && !item.querySelector('pre')) item.append(el('pre', JSON.stringify(grant, null, 2)));
    };
    return item;
  }

  // These are explicit file transfers. There is no shared browser history of grant contents.
  function presets(root, {value, validate, load, current}) {
    const panel = el('details', '', 'permission-presets');
    const label = el('label', 'Preset name'), name = el('input');
    name.placeholder = 'My permissions';
    name.maxLength = 80;
    name.autocomplete = 'off';
    label.append(name);
    const error = el('p', '', 'meta'), preview = el('div'), file = el('input');
    error.setAttribute('role', 'status');
    const download = button('Download preset', () => {
      try {
        if (!current()) return;
        const blob = new Blob([JSON.stringify(value()) + '\n'], {type:'application/json'});
        const link = el('a');
        link.download = ((name.value.trim() || 'My permissions').replace(/[\\/:*?"<>|]/g, '-').replace(/\.json$/i, '')) + '.json';
        link.href = URL.createObjectURL(blob);
        link.click();
        setTimeout(() => URL.revokeObjectURL(link.href), 1000);
        error.textContent = '';
      } catch (e) { error.textContent = e.message; }
    });
    name.onkeydown = event => {
      if (event.key === 'Enter') { event.preventDefault(); if (!event.isComposing) download.click(); }
    };
    file.type = 'file';
    file.accept = '.json,application/json';
    file.hidden = true;
    let request = 0;
    file.onchange = async () => {
      const selected = file.files[0];
      if (!selected || !current()) return;
      file.value = '';
      const flight = ++request;
      const active = () => current() && flight === request && root.contains(panel);
      error.textContent = 'Checking this preset…';
      preview.replaceChildren();
      try {
        if (selected.size > 1048576) throw new Error('Choose a JSON file up to 1 MiB.');
        const text = new TextDecoder('utf-8',{fatal:true}).decode(await selected.arrayBuffer());
        if (!active()) return;
        const result = await validate(text, active);
        if (!active()) return;
        if (!Array.isArray(result?.grants)) throw new Error('Could not verify this preset.');
        const grants = result.grants;
        error.textContent = selected.name + ' · ' + grants.length + ' grants. This replaces the current selection. Check the target IDs in this project.';
        const use = button('Use these grants', () => {
          if (active()) load(grants);
        });
        preview.append(...grants.map(grantDetails), use);
      } catch (e) { if (active()) error.textContent = e.message; }
    };
    const row = el('div', '', 'grant-file-row');
    row.append(label, download, button('Load preset', () => file.click()), file);
    panel.append(el('summary','Permission presets'),
      el('p','Save the selected permissions and limits as a JSON file, or check a file before using it. It may contain private instructions.','meta'),
      row, error, preview);
    root.replaceChildren(panel);
  }

  function sources(root, records, rules, withdraw) {
    const sections = [];
    for (const rule of rules) {
      const section = el('details', '', 'bulk-item');
      section.append(el('summary', 'Also granted by live rule #' + rule.id), ...rule.grants.map(grantDetails));
      sections.push(section);
    }
    for (const [key, title] of [['received', 'Received from agents'], ['issued', 'Granted to helpers'], ['authorities', 'Delegation granted by you']]) {
      const rows = records?.[key];
      if (!rows?.length) continue;
      const section = el('details', '', 'bulk-item');
      section.append(el('summary', title + ' · ' + rows.length));
      for (const row of rows) {
        const item = el('div', '', 'grant-source');
        let line = 'Grant #' + row.id;
        if (row.issuer) {
          line += key === 'received' ? ' from agent #' + row.issuer : ' to agent #' + row.recipient;
          line += ' · Source #' + row.source;
          if (row.root !== row.source) line += ' · Original grant #' + row.root;
        }
        item.append(el('strong', line), grantDetails(row.grant));
        if (row.issuer && row.grant.action !== 'delegate') {
          const remove = button('Withdraw grant', () => withdraw(row, remove));
          item.append(remove);
        }
        section.append(item);
      }
      sections.push(section);
    }
    root.replaceChildren(...sections);
  }

  function outcome(row) {
    if (row.kept) return 'Kept as a direct grant';
    if (!row.revoked) return 'Kept through a preserved authority';
    if (row.retained) return 'Access remains through another grant';
    return 'Loses this grant';
  }

  // Bind confirmation to the exact server preview. Never reuse a version after the
  // owner changes the preservation choices, even if a later request fails.
  function review(dialog, open, preview) {
    const list = dialog.querySelector('[data-review-list]');
    const status = dialog.querySelector('[role=status]');
    const apply = dialog.querySelector('[data-apply]');
    const retry = dialog.querySelector('[data-retry]');
    const keep = new Set();
    const items = new Map();
    let generation = 0, confirmed = null, pending = null;
    list.replaceChildren();
    function render(plan) {
      const rows = plan.affected;
      const ids = new Set(rows.map(row => row.id));
      for (const [id, item] of items) {
        if (!ids.has(id)) { item.root.remove(); items.delete(id); }
      }
      for (const row of rows) {
        if (!items.has(row.id)) {
          const root = el('div', '', 'grant-source'), label = el('label', '', 'inline-check');
          const box = el('input'), result = el('span', '', 'grant-outcome');
          box.type = 'checkbox';
          box.dataset.keep = row.id;
          box.onchange = () => {
            if (box.checked) keep.add(row.id);
            else keep.delete(row.id);
            refresh();
          };
          label.append(box, 'Keep as a direct grant');
          const identity = 'Agent #' + row.recipient + ' · Grant #' + row.id + ' from agent #' + row.issuer;
          root.append(el('strong', identity), grantDetails(row.grant), result, label);
          list.append(root);
          items.set(row.id, {root, box, result});
        }
        const {box, result} = items.get(row.id);
        box.checked = row.kept;
        result.textContent = outcome(row);
        result.classList.toggle('inline-error', row.revoked && !row.retained);
      }
      list.querySelectorAll('[data-reparented]').forEach(node => node.remove());
      for (const move of plan.reparented) {
        const item = el('div', '', 'grant-source');
        item.dataset.reparented = move.id;
        item.append(el('strong', 'Agent #' + move.recipient + ' keeps grant #' + move.id + ' under this new authority'), grantDetails(plan.grants[move.grant_index]));
        list.append(item);
      }
      status.textContent = rows.length || plan.reparented.length
        ? 'Grants losing access · ' + rows.filter(row => row.revoked && !row.retained).length + '   Kept directly · ' + plan.keep.length + '   Moved · ' + plan.reparented.length
        : 'No dependent grants change.';
    }
    async function refresh() {
      const request = ++generation;
      const active = () => dialog.open && generation === request;
      pending = null;
      apply.disabled = true;
      retry.hidden = true;
      status.textContent = 'Checking dependent grants…';
      try {
        const result = await preview([...keep], active);
        if (!active()) return;
        if (typeof result?.version !== 'string') throw new Error('The review is incomplete. Try again.');
        render(result);
        pending = {version:result.version, keep:result.keep};
        apply.disabled = false;
      } catch (e) {
        if (active()) {
          status.textContent = e.message;
          retry.hidden = false;
        }
      }
    }
    retry.onclick = refresh;
    apply.onclick = () => {
      if (!pending) return;
      confirmed = pending;
      dialog.close();
    };
    return new Promise(resolve => {
      dialog.addEventListener('close', () => {
        generation++;
        list.replaceChildren();
        retry.onclick = apply.onclick = null;
        resolve(confirmed);
      }, {once:true});
      open(dialog);
      refresh();
    });
  }

  window.acomGrantReview = { presets, sources, review };
})();
