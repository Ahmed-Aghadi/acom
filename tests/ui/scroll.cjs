const {
  test, assert, fixture, projectId, conversation, openAgentPanel, visibleControl,
  manualPolling, reloadPage, selectText, holdRequest, openGrantScope, incoming
} = require('./helpers.cjs');

async function scrollNearEnd(box, gap = 48) {
  const remaining = await box.evaluate((el, gap) => {
    el.scrollTop = el.scrollHeight - el.clientHeight - gap;
    return el.scrollHeight - el.clientHeight - el.scrollTop;
  }, gap);
  assert.ok(Math.abs(remaining - gap) <= 1, 'the fixture needs a scrollable list');
}

function history(data, count) {
  data.agents = [{ id: 1, project: projectId(1), name: 'Worker', state: 'idle' }];
  data.history = Array.from({ length: count }, (_, i) => ({
    id: i + 1, agent: 1, at: i + 1, kind: 'agent.state', details: { from: 'working', to: 'idle' }
  }));
}

test('lifecycle scroll fetches one page, keeps the visible change through polling and offers a manual retry', async () => fixture(async (page, data) => {
  history(data, 75);
  await manualPolling(page); await reloadPage(page); await openAgentPanel(page, 'lifecycle');
  const box = page.locator('#agent-lifecycle-items'), more = page.locator('#lifecycle-older');
  const older = () => data.getRequests.filter(url => url.startsWith('/history?') && url.includes('before='));
  const rows = box.locator('.event');
  assert.equal(await rows.count(), 30);
  assert.equal(older().length, 0);
  await box.focus();
  const pending = await holdRequest(page, url => url.pathname === '/history' && url.searchParams.has('before'), 'GET');
  try {
    await scrollNearEnd(box);
    await page.waitForFunction(() => document.querySelector('#lifecycle-older').disabled, null, { timeout: 2500 });
    await scrollNearEnd(box, 12);
    await more.evaluate(el => el.click());
  } finally {
    pending.release(); await pending.remove();
  }
  await rows.nth(59).waitFor();
  assert.equal(older().length, 1);
  assert.ok(await box.evaluate(el => el === document.activeElement));
  const change = rows.filter({ hasText: '#49 ·' });
  const offset = () => change.evaluate(el => el.getBoundingClientRect().top - el.parentElement.getBoundingClientRect().top);
  const top = await offset();
  data.history.push({ ...data.history.at(-1), id: 76 });
  await page.evaluate(() => refresh());
  assert.ok(Math.abs((await offset()) - top) < 2, 'the visible change should stay at the same position');
  assert.equal(older().length, 1, 'scroll restoration must not page');
  data.historyFailure = true;
  await scrollNearEnd(box);
  await page.locator('#agent-lifecycle-error').filter({ hasText: 'History offline' }).waitFor();
  await scrollNearEnd(box, 6);
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  assert.equal(older().length, 2, 'a failed cursor must not loop');
  assert.equal(await rows.count(), 60);
  data.historyFailure = false;
  await more.click();
  await rows.nth(75).waitFor();
  assert.equal(await more.isHidden(), true);
  assert.equal(older().length, 3);
  assert.equal(new Set(await page.evaluate(() => agentLifecycle.events.map(row => row.id))).size, 76);
}));

test('a burst of lifecycle changes refreshes the loaded window and quiet polls reuse it', async () => fixture(async (page, data) => {
  history(data, 75);
  await manualPolling(page); await reloadPage(page); await openAgentPanel(page, 'lifecycle');
  await page.locator('#lifecycle-older').click();
  const rows = page.locator('#agent-lifecycle-items .event');
  await rows.nth(59).waitFor();
  history(data, 110);
  await page.evaluate(() => refresh());
  assert.equal(await rows.count(), 60);
  assert.deepEqual(await page.evaluate(() => agentLifecycle.events.map(event => event.id)), Array.from({length:60}, (_, i) => 110 - i));
  assert.ok(await page.evaluate(async () => {
    const before = agentLifecycle.events;
    await refresh();
    return agentLifecycle.events === before;
  }), 'an empty delta should not rebuild the history');
  await page.locator('#lifecycle-older').click();
  await rows.nth(89).waitFor();
  assert.match(await rows.last().innerText(), /#21 ·/);
}));

test('agent coordination lists extend on downward scroll and preserve selected text', async () => fixture(async (page, data) => {
  history(data, 39);
  data.history.forEach(row => { row.kind = 'coordination.suspected-loop'; row.details = { summary: 'Repeated wake ' + row.id }; });
  data.subscriptions = data.history.map(({ id }) => ({ id, agent: 1, mode: 'persistent', created_at: id, state: 'active', watch: { agents: 'all' } }));
  data.threads = data.history.map(({ id }) => conversation([], { id, title: 'Review ' + id }));
  data.pageLimit = 30;
  await manualPolling(page); await reloadPage(page);
  await openAgentPanel(page, 'diagnostics');
  for (const [panel, selector, more] of [
    ['diagnostics', '#agent-diagnostics-items', '#diagnostics-older'],
    ['subscriptions', '#agent-subscription-items', '#subscriptions-more'],
    ['threads', '#agent-threads-items', '#agent-threads-more'],
  ]) {
    if (panel !== 'diagnostics') await (await visibleControl(page, '#agent-' + panel + ' > summary')).click();
    const box = page.locator(selector);
    await page.locator(more).waitFor();
    assert.equal(await box.locator(':scope > *').count(), 30);
    const selected = await selectText(page, selector + ' > :first-child');
    await scrollNearEnd(box);
    await page.locator(more).waitFor({ state: 'hidden' });
    assert.equal(await page.evaluate(() => getSelection().toString()), selected);
    await page.evaluate(() => getSelection().removeAllRanges());
    await box.locator(':scope > :nth-child(39)').waitFor();
    assert.ok(await box.evaluate(el => el.scrollTop > 0));
  }
}));

test('project activity and thread lists page on scroll without a background fetch or a jump', async () => fixture(async (page, data) => {
  data.pageLimit = 20;
  data.activity = Array.from({ length: 38 }, (_, i) => ({ id: i + 1, at: i + 1, actor: 'acom', what: 'Event ' + (i + 1) }));
  data.threads = data.activity.map(({ id }) => conversation([], { id, title: 'Review ' + id }));
  await manualPolling(page); await reloadPage(page);
  const activity = page.locator('#activity');
  await page.locator('[data-open=project-dialog]:visible').click();
  await scrollNearEnd(activity);
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  assert.equal(await activity.locator('.event').count(), 20);
  await page.keyboard.press('Escape');
  await scrollNearEnd(activity, 10);
  await activity.locator('.event').nth(37).waitFor();
  assert.equal(await page.locator('[data-more=activity]').isHidden(), true);
  await page.locator('[data-page=threads]').click();
  const threads = page.locator('.thread-list');
  await page.locator('[data-thread="38"]').waitFor();
  assert.equal(await threads.locator('.thread-row').count(), 20);
  await scrollNearEnd(threads);
  const position = await threads.evaluate(el => el.scrollTop);
  await page.locator('[data-thread="1"]').waitFor();
  assert.equal(await threads.locator('.thread-row').count(), 38);
  assert.equal(await threads.evaluate(el => el.scrollTop), position);
  assert.equal(await page.locator('[data-more=threads]').isHidden(), true);
  assert.equal(data.requests.length, 0);
}));

test('a lifecycle scroll during a live refresh is honored once and cannot bleed into another agent', async () => fixture(async (page, data) => {
  history(data, 65);
  data.agents.push({ id: 2, project: projectId(1), name: 'Other', state: 'idle' });
  await manualPolling(page); await reloadPage(page); await openAgentPanel(page, 'lifecycle');
  const box = page.locator('#agent-lifecycle-items');
  const poll = await holdRequest(page, url => url.pathname === '/history' && url.searchParams.has('after'), 'GET');
  try {
    await page.evaluate(() => { void refresh(); });
    await poll.started;
    await scrollNearEnd(box);
    await scrollNearEnd(box, 0);
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  } finally {
    poll.release(); await poll.remove();
  }
  await box.locator('.event').nth(59).waitFor();
  assert.equal(data.getRequests.filter(url => url.startsWith('/history?') && url.includes('before=')).length, 1);
  const next = await holdRequest(page, url => url.pathname === '/history' && url.searchParams.has('before'), 'GET');
  try {
    await scrollNearEnd(box, 0);
    await page.waitForFunction(() => document.querySelector('#lifecycle-older').disabled);
    await next.started;
    await page.locator('#agent-dialog .dialog-close').click();
    await openAgentPanel(page, 'lifecycle', 2);
  } finally {
    next.release(); await next.remove();
  }
  await box.getByText('No lifecycle changes recorded.').waitFor();
  assert.equal(await box.locator('.event').count(), 0);
}));

test('agent thread membership keeps loaded pages, focus and position when a later refresh arrives', async () => fixture(async (page, data) => {
  history(data, 0);
  data.pageLimit = 12;
  data.threads = Array.from({ length: 24 }, (_, i) => conversation([], { id: i + 1, title: 'Review ' + (i + 1) }));
  await manualPolling(page); await reloadPage(page);
  await page.locator('[data-action=details]').click();
  await (await visibleControl(page, '#agent-threads > summary')).click();
  await page.locator('#agent-threads-more').click();
  const row = page.locator('[data-agent-thread="8"]');
  await row.focus();
  const offset = () => row.evaluate(el => el.getBoundingClientRect().top - el.parentElement.getBoundingClientRect().top);
  const top = await offset();
  data.threads.push(conversation([], { id: 25, title: 'New membership' }));
  await page.evaluate(async () => { await refresh(); await refresh(); });
  await page.locator('[data-agent-thread="25"]').waitFor();
  assert.equal(await page.locator('[data-agent-thread]').count(), 24);
  assert.ok(await row.evaluate(el => document.activeElement === el));
  assert.ok(Math.abs((await offset()) - top) < 2);
  assert.equal(await page.locator('#agent-threads-more').isVisible(), true);
}));

test('the folder browser appends entries on scroll and keeps the chosen folder available after a paging error', async () => fixture(async (page, data) => {
  data.pageLimit = 14;
  data.folders['/home/example'].entries = Array.from({ length: 33 }, (_, i) => ({
    name: 'folder-' + i, path: '/home/example/folder-' + i, directory: true,
  }));
  await manualPolling(page); await reloadPage(page);
  await page.locator('[data-open=project-dialog]:visible').click();
  await page.locator('#browse-project').click();
  const box = page.locator('#folder-list');
  await box.locator('[data-folder]').nth(13).waitFor();
  const first = box.locator('[data-folder]').nth(6);
  await first.focus();
  await scrollNearEnd(box);
  await box.locator('[data-folder]').nth(27).waitFor();
  assert.ok(await first.evaluate(el => el === document.activeElement));
  await page.route(url => url.pathname === '/folders' && url.searchParams.has('after'),
    route => route.fulfill({ status: 503, json: { error: 'Page unavailable' } }), { times: 1 });
  await scrollNearEnd(box);
  await page.locator('#folder-error').filter({ hasText: 'Page unavailable' }).waitFor();
  assert.ok(await page.locator('#folder-use').isEnabled());
  assert.equal(await box.locator('[data-folder]').count(), 28);
  await page.locator('#folder-more').click();
  await box.locator('[data-folder]').nth(32).waitFor();
  assert.ok(await page.locator('#folder-more').isHidden());
}));

test('scrolling the thread member filter and the new thread picker preserves choices and the draft', async () => fixture(async (page, data) => {
  data.pageLimit = 12;
  data.agents = Array.from({ length: 35 }, (_, i) => ({ id: i + 1, project: projectId(1), name: 'Worker ' + (i + 1), state: 'idle' }));
  await manualPolling(page); await reloadPage(page); await page.locator('[data-page=threads]').click();
  await page.locator('#thread-search-filters > summary').click();
  const filter = page.locator('#thread-filter-members-picker');
  await filter.locator('[data-thread-member="35"]').check();
  await scrollNearEnd(filter);
  await filter.locator('[data-thread-member="12"]').waitFor();
  assert.ok(await filter.locator('[data-thread-member="35"]').isChecked());
  assert.equal(await page.locator('#thread-member-filter').inputValue(), '35');
  await page.locator('[data-open=thread-dialog]').click();
  const picker = page.locator('#thread-member-picker');
  await page.locator('#thread-form [name=title]').fill('Release');
  await picker.locator('[name=member][value="35"]').check();
  await picker.locator('[data-member-search]').fill('Worker');
  await scrollNearEnd(picker.locator('.member-list'));
  await picker.locator('[name=member][value="12"]').waitFor();
  assert.ok(await picker.locator('[name=member][value="35"]').isChecked());
  assert.equal(await picker.locator('[data-member-search]').inputValue(), 'Worker');
  assert.equal(await page.locator('#thread-form [name=title]').inputValue(), 'Release');
  assert.equal(data.requests.length, 0);
}));

test('paging a permission target picker keeps the draft, search, focused checkbox and scroll', async () => fixture(async (page, data) => {
  data.pageLimit = 12;
  data.agents = Array.from({ length: 35 }, (_, i) => ({ id: i + 1, project: projectId(1), name: 'Worker ' + (i + 1), state: 'idle' }));
  await manualPolling(page); await reloadPage(page); await openAgentPanel(page, 'permissions', 35);
  const group = await openGrantScope(page, 'selected');
  const picker = group.locator('.permission-picker'), box = picker.locator('.member-list');
  await picker.locator('summary').click();
  await picker.locator('[data-permission-search]').fill('Worker');
  const checked = picker.locator('[data-permission-target="31"]');
  await checked.check();
  await checked.focus();
  await scrollNearEnd(box);
  const position = await box.evaluate(el => el.scrollTop);
  await box.locator('[data-permission-target="12"]').waitFor();
  assert.equal(await group.locator('[data-permission-targets]').inputValue(), '31');
  assert.equal(await picker.locator('[data-permission-search]').inputValue(), 'Worker');
  assert.ok(await checked.evaluate(el => el.checked && el === document.activeElement));
  assert.equal(await box.evaluate(el => el.scrollTop), position);
  assert.equal(data.requests.length, 0);
}));

test('scrolling forward from a message reference extends its snapshot without marking it read on a phone', async () => fixture(async (page, data) => {
  data.pageLimit = 12;
  data.threads = [conversation(Array.from({length:60}, (_, i) => incoming(i + 1, 'Historical message ' + (i + 1))))];
  await page.setViewportSize({width:375,height:720});
  await manualPolling(page); await reloadPage(page);
  await page.evaluate(() => openThreadReference(1, {message:19}));
  const box = page.locator('#messages');
  await box.locator('[data-message="19"]').waitFor();
  const ids = () => box.locator('[data-message]').evaluateAll(nodes => nodes.map(el => Number(el.dataset.message)));
  assert.deepEqual(await ids(), Array.from({length:12}, (_, i) => i + 14));
  data.threads[0].messages.push(incoming(61, 'After the snapshot'));
  await scrollNearEnd(box);
  const top = await box.evaluate(el => el.scrollTop);
  await box.locator('[data-message="37"]').waitFor({state:'attached'});
  assert.deepEqual(await ids(), Array.from({length:24}, (_, i) => i + 14));
  assert.ok(Math.abs(await box.evaluate(el => el.scrollTop) - top) <= 1);
  // A quick flick can reach the exact bottom before more history arrives.
  const end = await box.evaluate(el => el.scrollHeight - el.clientHeight);
  await scrollNearEnd(box, 0);
  await box.locator('[data-message="49"]').waitFor({state:'attached'});
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  assert.ok(Math.abs(await box.evaluate(el => el.scrollTop) - end) <= 1, 'keep the reader on the same messages');
  assert.deepEqual(await ids(), Array.from({length:36}, (_, i) => i + 14));
  assert.ok(await page.evaluate(() => state.thread.messageWindow));
  assert.equal(data.reads[1], undefined);
  assert.equal(data.requests.length, 0);
}));

test('an Overview activity page requested during polling waits for the new cursor', async () => fixture(async (page, data) => {
  data.pageLimit = 50;
  data.activity = Array.from({ length: 79 }, (_, i) => ({ id:i+1, at:i+1, actor:'acom', what:'Event ' + (i+1) }));
  await manualPolling(page); await reloadPage(page);
  const box = page.locator('#activity');
  const pending = await holdRequest(page, url => url.pathname === '/activity' && url.searchParams.has('after'), 'GET');
  data.activity.push({id:80, at:80, actor:'acom', what:'Another event'});
  try {
    await page.evaluate(() => { window.activityPoll = refresh(); });
    await pending.started;
    await page.evaluate(() => updatePaging());
    await scrollNearEnd(box);
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    assert.equal(data.getRequests.filter(url => url.startsWith('/activity?') && url.includes('before=')).length, 0);
  } finally {
    pending.release(); await pending.remove();
  }
  await page.evaluate(() => window.activityPoll);
  await box.locator('.event').nth(79).waitFor();
  const older = data.getRequests.filter(url => url.startsWith('/activity?') && url.includes('before='));
  assert.equal(older.length, 1);
  assert.equal(new URL(older[0], 'http://fixture').searchParams.get('before'), '31');
  assert.equal(await box.locator('.event').count(), 80);
  assert.equal(data.requests.length, 0);
}));

test('paging the same folder while creating a child keeps the creation result', async () => fixture(async (page, data) => {
  data.pageLimit = 12;
  data.folders['/home/example'].entries = Array.from({length:18}, (_, i) => ({
    name:'project-' + i, path:'/home/example/project-' + i, directory:true,
  }));
  await manualPolling(page); await reloadPage(page);
  await page.locator('[data-open=project-dialog]:visible').click();
  await page.locator('#browse-project').click();
  await page.locator('#folder-more').waitFor();
  const creating = await holdRequest(page, url => url.pathname === '/folders');
  try {
    await page.locator('#folder-form [name=name]').fill('new project');
    await page.locator('#folder-form [type=submit]').click();
    await creating.started;
    await scrollNearEnd(page.locator('#folder-list'));
    await page.locator('#folder-list [data-folder]').nth(17).waitFor();
  } finally {
    creating.release(); await creating.remove();
  }
  await page.waitForFunction(() => !document.querySelector('#folder-form [type=submit]').disabled);
  assert.equal(await page.locator('#folder-path').textContent(), '/home/example/new project');
  assert.equal(await page.locator('#folder-form [name=name]').inputValue(), '');
  assert.equal(data.requests.filter(request => request.url === '/folders').length, 1);
}));

test('nested dialog feedback follows the topmost open dialog even when focus is lost', async () => fixture(async page => {
  await page.evaluate(() => {
    openDialog(document.querySelector('#permission-bulk-dialog'));
    openDialog(document.querySelector('#permission-review'));
    document.activeElement.blur();
    toast('Review is ready');
  });
  const location = () => page.locator('#toast').evaluate(el => el.closest('dialog')?.id);
  assert.equal(await location(), 'permission-review');
  await page.keyboard.press('Escape');
  await page.locator('#permission-bulk-dialog #toast').waitFor();
  assert.equal(await location(), 'permission-bulk-dialog');
  await page.keyboard.press('Escape');
  await page.locator('body > #toast').waitFor();
}));
