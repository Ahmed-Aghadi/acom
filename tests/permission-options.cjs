const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { runInNewContext } = require('node:vm');

const source = path.resolve(__dirname, '../src/permission-options.js');
const template = '  Check pagination.\nKeep the result brief.  ';
const lockName = '<img src=x onerror=window.injected=true> & release queue';
const selectedLock = { action: 'lock-enable', scope: 'selected', locks: [lockName] };
const initialGuidance = { action: 'initial-guidance', scope: 'launched', states: ['idle'] };
const ownGuidance = { action: 'self-guidance', scope: 'self', states: ['working'] };
const ownWake = { action: 'self-wake', scope: 'self', states: ['working'] };

test('advanced permission values preserve absent and empty limits without sharing grants', () => {
  const window = {};
  runInNewContext(fs.readFileSync(source, 'utf8'), { window, structuredClone, TextEncoder });
  const { create, value, isAdvanced, describe } = window.acomPermissionOptions;
  const grants = [
    initialGuidance,
    selectedLock,
    ownGuidance,
    { ...ownWake, limits: { fields: [], senders: [], tags: [], allow_clear: false } },
    { ...initialGuidance, limits: { occasions: [], templates: [template], max_bytes: 4294967295 } },
    { action: 'delegate', grant: selectedLock, depth: 'unlimited' },
    { action: 'delegate', grant: { ...ownWake, limits: { fields: ['untagged', 'senders'], senders: [14, 2] } }, depth: 64 },
  ];
  assert.deepEqual(grants.map(isAdvanced), [false, false, true, true, true, true, true]);
  const draft = create(grants);
  const expected = JSON.stringify(grants.slice(2));
  assert.equal(JSON.stringify(value(draft)), expected);
  const copy = value(draft);
  copy[2].limits.templates[0] = 'changed';
  copy[3].grant.locks.pop();
  assert.equal(JSON.stringify(value(draft)), expected);
  assert.match(describe(grants[5]), /Allow delegation · Unlimited levels · Enable project locks/);
  assert.match(describe(grants[3]), /No wake fields · No allowed senders · No allowed tags · Clearing blocked/);
});

async function fixture(run, {
  width = 960, height = 1000, theme = 'light', grants = [],
  plain = [initialGuidance, selectedLock], bulk = false, readOnly = false,
} = {}) {
  const { chromium } = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
  const browser = await chromium.launch({ executablePath: process.env.PLAYWRIGHT_CHROMIUM || undefined, headless: true });
  try {
    const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor: 1, colorScheme: theme });
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    const ui = fs.readFileSync(path.resolve(__dirname, '../src/ui.html'), 'utf8');
    const styles = ui.match(/<style>[\s\S]*?<\/style>/g).join('\n');
    await page.setContent(`<!doctype html><html data-theme="${theme}"><head>${styles}</head><body>
      <dialog id="fixture-dialog">
        <form>
          <div class="dialog-header"><h2>Agent permissions</h2></div>
          <div id="fixture-widget"></div>
          <button type="submit" class="primary">Save permissions</button>
        </form>
      </dialog>
    </body></html>`);
    await page.addScriptTag({ path: source });
    await page.evaluate(({ grants, plain, bulk, readOnly }) => {
      const api = window.acomPermissionOptions;
      const draft = api.create(grants);
      const form = document.querySelector('form');
      const submit = form.querySelector('button[type=submit]');
      const dialog = document.querySelector('dialog');
      const mock = window.permissionFixture = {
        draft, plain, bulk, readOnly, changes: 0, submits: 0,
        value: () => api.value(draft),
      };
      dialog.showModal();
      form.addEventListener('submit', event => { event.preventDefault(); mock.submits++; });
      function update() {
        try {
          submit.disabled = mock.readOnly;
          submit.dataset.status = JSON.stringify(mock.value());
        } catch (error) {
          submit.disabled = true;
          submit.dataset.status = error.message;
        }
      }
      mock.render = (remount = false) => {
        let root = document.querySelector('#fixture-widget');
        if (remount) {
          const replacement = document.createElement('div');
          replacement.id = root.id;
          root.replaceWith(replacement);
          root = replacement;
        }
        api.render(root, draft, {
          project: 'sample-project', readOnly: mock.readOnly, bulk: mock.bulk, plain: () => mock.plain,
          onPlainChange: (grant, enabled) => {
            const next = JSON.stringify(grant);
            mock.plain = mock.plain.filter(candidate => JSON.stringify(candidate) !== next);
            if (enabled) mock.plain.push(grant);
          },
          onChange: () => { mock.changes++; update(); },
        });
        update();
      };
      mock.render();
    }, { grants, plain, bulk, readOnly });
    await run(page);
    assert.deepEqual(errors, []);
  } finally {
    await browser.close();
  }
}

const widget = page => page.locator('#fixture-widget');
const snapshot = page => page.evaluate(() => window.permissionFixture.value());
const card = (page, summary) => widget(page).locator('details.po-card', {
  has: page.locator('summary', { hasText: summary }),
});
const openAdvanced = page => widget(page).getByText('Advanced permissions', { exact: true }).click();

test('self controls and preference limits retain incomplete drafts, details and focus through host refresh', async () => {
  await fixture(async page => {
    const root = widget(page);
    const ownGuidanceCheck = root.getByRole('checkbox', { name: 'Edit its own guidance', exact: true });
    const ownWakeCheck = root.getByRole('checkbox', { name: 'Edit its own wake preferences', exact: true });
    assert.equal(await ownGuidanceCheck.isChecked(), false);
    assert.equal(await ownWakeCheck.isChecked(), false);
    await ownGuidanceCheck.check();
    assert.deepEqual(await snapshot(page), [ownGuidance]);
    await ownWakeCheck.check();
    assert.deepEqual(await snapshot(page), [ownGuidance, ownWake]);

    await openAdvanced(page);
    const guidance = card(page, /Edit its own guidance/);
    await guidance.locator('summary').click();
    await guidance.getByLabel('Limit this preference permission').check();
    await guidance.getByLabel('Limit guidance occasions').check();
    await guidance.getByRole('checkbox', { name: 'Wake', exact: true }).check();
    await guidance.getByRole('checkbox', { name: 'After compaction', exact: true }).check();
    await guidance.getByLabel('Cap guidance size').check();
    const size = guidance.getByLabel('Maximum UTF-8 bytes');
    await size.fill('0');
    assert.equal(await page.getByRole('button', { name: 'Save permissions' }).isDisabled(), true);
    assert.match(await guidance.getByRole('status').textContent(), /whole number from 1 to 4294967295/);
    await size.fill('2500');
    await size.press('Enter');
    await guidance.getByLabel('Allow only exact guidance texts').check();
    await guidance.getByRole('button', { name: 'Add template' }).click();
    const text = guidance.getByRole('textbox', { name: 'Template 1' });
    await text.fill(template);
    await text.evaluate(field => field.setSelectionRange(3, 12, 'backward'));
    for (const remount of [false, true]) {
      await page.evaluate(remount => window.permissionFixture.render(remount), remount);
      assert.deepEqual(await text.evaluate(field => [
        field.ownerDocument.activeElement === field, field.value,
        field.selectionStart, field.selectionEnd, field.selectionDirection,
      ]), [true, template, 3, 12, 'backward']);
      assert.equal(await guidance.getAttribute('open'), '');
    }
    assert.deepEqual(await snapshot(page), [{
      ...ownGuidance, limits: { occasions: ['wake', 'compact'], max_bytes: 2500, templates: [template] },
    }, ownWake]);

    const wake = card(page, /Edit its own wake preferences/);
    await wake.locator('summary').click();
    await wake.getByLabel('Limit this preference permission').check();
    await wake.getByLabel('Limit which wake fields can change').check();
    await wake.getByRole('checkbox', { name: 'Senders', exact: true }).check();
    await wake.getByRole('checkbox', { name: 'Untagged messages', exact: true }).check();
    await wake.getByLabel('Limit allowed senders').check();
    await wake.getByLabel('Sender IDs').fill('14, 2, ');
    await page.evaluate(() => window.permissionFixture.render());
    assert.equal(await wake.getByLabel('Sender IDs').inputValue(), '14, 2, ');
    await wake.getByLabel('Limit allowed tags').check();
    await wake.getByLabel('Message tags').fill('invalid<tag>');
    assert.equal(await page.getByRole('button', { name: 'Save permissions' }).isDisabled(), true);
    await wake.getByLabel('Message tags').fill('');
    await wake.getByLabel('Allow clearing the preference').check();
    const limitedWake = { ...ownWake, limits: {
      fields: ['senders', 'untagged'], senders: [14, 2], tags: [], allow_clear: true,
    } };
    assert.deepEqual((await snapshot(page))[1], limitedWake);
    await ownWakeCheck.uncheck();
    assert.equal((await snapshot(page)).length, 1);
    await ownWakeCheck.check();
    assert.deepEqual((await snapshot(page))[1], limitedWake);

    const permission = root.getByLabel('Permission for limits');
    await permission.selectOption({ label: 'Limit selected permission · Set initial guidance · Direct helpers · At launch' });
    await root.getByRole('button', { name: 'Add limits' }).click();
    const initial = card(page, /Set initial guidance/);
    await initial.getByLabel('Cap guidance size').check();
    await initial.getByLabel('Maximum UTF-8 bytes').fill('1024');
    assert.deepEqual((await snapshot(page))[2], { ...initialGuidance, limits: { max_bytes: 1024 } });
    assert.deepEqual(await page.evaluate(() => window.permissionFixture.plain), [selectedLock]);
    assert.deepEqual(await page.locator('form').evaluate(form => ({
      fields: [...new FormData(form).keys()], submits: window.permissionFixture.submits,
      changes: window.permissionFixture.changes > 0, ids: [...form.querySelectorAll('[id]')].map(el => el.id),
    })), { fields: [], submits: 0, changes: true, ids: ['fixture-widget'] });
  });
});

test('delegation copies permissions independently, enforces depth, and supports an explicit direct grant', async () => {
  await fixture(async page => {
    const root = widget(page);
    await openAdvanced(page);
    const picker = root.getByLabel('Permission to delegate');
    await picker.selectOption({ label: 'Selected permission · Enable project locks · ' + lockName });
    await root.getByRole('button', { name: 'Allow delegation', exact: true }).click();
    const locks = card(page, /Enable project locks/);
    const depth = locks.getByLabel('Delegation depth (1–64)');
    assert.deepEqual(await snapshot(page), [{ action: 'delegate', grant: selectedLock, depth: 1 }]);
    assert.equal(await root.locator('img').count(), 0);
    assert.equal(await locks.getByRole('button', { name: 'Direct use selected' }).isDisabled(), true);

    await depth.fill('65');
    assert.equal(await page.getByRole('button', { name: 'Save permissions' }).isDisabled(), true);
    await depth.fill('64');
    assert.deepEqual(await snapshot(page), [{ action: 'delegate', grant: selectedLock, depth: 64 }]);
    await locks.getByLabel('Unlimited depth').check();
    assert.deepEqual(await snapshot(page), [{ action: 'delegate', grant: selectedLock, depth: 'unlimited' }]);
    await locks.getByLabel('Unlimited depth').uncheck();
    assert.deepEqual(await snapshot(page), [{ action: 'delegate', grant: selectedLock, depth: 64 }]);

    await page.evaluate(() => {
      window.permissionFixture.plain = [];
      window.permissionFixture.render();
    });
    assert.deepEqual(await snapshot(page), [{ action: 'delegate', grant: selectedLock, depth: 64 }]);
    await locks.getByRole('button', { name: 'Also give direct use' }).click();
    assert.deepEqual(await page.evaluate(() => window.permissionFixture.plain), [selectedLock]);

    await picker.selectOption({ label: 'Edit its own wake preferences · New authority' });
    await root.getByRole('button', { name: 'Allow delegation', exact: true }).click();
    const selfAuthority = card(page, /Allow delegation · 1 level · Edit its own wake/);
    await selfAuthority.getByRole('button', { name: 'Also give direct use' }).click();
    assert.equal(await root.getByRole('checkbox', { name: 'Edit its own wake preferences', exact: true }).isChecked(), true);
    assert.deepEqual(await snapshot(page), [
      { action: 'delegate', grant: selectedLock, depth: 64 },
      { action: 'delegate', grant: ownWake, depth: 1 },
      ownWake,
    ]);
    await selfAuthority.getByRole('button', { name: 'Remove authority' }).click();
    assert.deepEqual(await snapshot(page), [{ action: 'delegate', grant: selectedLock, depth: 64 }, ownWake]);

    await picker.selectOption({ label: 'Pause agents · New authority' });
    await root.getByRole('button', { name: 'Allow delegation', exact: true }).click();
    const pause = card(page, /Pause agents/);
    await pause.getByLabel('Applies to').selectOption('selected');
    await pause.getByLabel('Agent IDs').fill('abc');
    await pause.getByRole('checkbox', { name: 'idle', exact: true }).check();
    assert.equal(await page.getByRole('button', { name: 'Save permissions' }).isDisabled(), true);
    await pause.getByLabel('Agent IDs').fill('12, 8');
    assert.deepEqual((await snapshot(page))[2], {
      action: 'delegate', depth: 1,
      grant: { action: 'pause', scope: 'selected', agents: [8, 12], states: ['idle'] },
    });

    await page.evaluate(() => {
      window.permissionFixture.readOnly = true;
      window.permissionFixture.render();
    });
    assert.equal(await pause.getByLabel('Agent IDs').getAttribute('readonly'), '');
    assert.equal(await pause.getByLabel('Applies to').isDisabled(), true);
    assert.equal(await root.getByRole('button', { name: 'Remove authority' }).count(), 0);
    assert.equal(await root.getByRole('button', { name: 'Allow delegation', exact: true }).count(), 0);
  });
});

test('bulk includes preference options while excluding delegation controls', async () => {
  await fixture(async page => {
    const root = widget(page);
    await root.getByRole('checkbox', { name: 'Edit its own guidance', exact: true }).check();
    const section = root.getByText('Advanced permissions', { exact: true });
    await section.click();
    assert.equal(await root.getByRole('heading', { name: 'Delegation', exact: true }).count(), 0);
    assert.equal(await root.getByLabel('Permission to delegate').count(), 0);
    assert.equal(await root.getByRole('button', { name: 'Add limits' }).isVisible(), true);
    assert.deepEqual(await snapshot(page), [ownGuidance]);
  }, { bulk: true });
});

test('widget fits narrow and wide dialogs in both themes', async () => {
  const directory = process.env.ACOM_PERMISSION_SCREENSHOTS;
  if (directory) fs.mkdirSync(directory, { recursive: true });
  for (const theme of ['light', 'dark']) {
    for (const width of [390, 960]) {
      const screen = `${width === 390 ? 'mobile' : 'desktop'}-${theme}`;
      await fixture(async page => {
        const root = widget(page);
        const fits = () => root.evaluate(root => {
          const dialog = root.closest('dialog');
          return root.scrollWidth <= root.clientWidth + 1 && dialog.scrollWidth <= dialog.clientWidth + 1;
        });
        assert.equal(await fits(), true, screen + ' empty');
        if (directory) await page.screenshot({ path: path.join(directory, screen + '-empty.png'), animations: 'disabled' });
        await root.getByRole('checkbox', { name: 'Edit its own guidance', exact: true }).check();
        await openAdvanced(page);
        const guidance = card(page, /Edit its own guidance/);
        await guidance.locator('summary').click();
        await guidance.getByLabel('Limit this preference permission').check();
        await guidance.getByLabel('Limit guidance occasions').check();
        await guidance.getByRole('checkbox', { name: 'Wake', exact: true }).check();
        await guidance.getByLabel('Cap guidance size').check();
        await guidance.getByLabel('Maximum UTF-8 bytes').fill('1400');
        assert.equal(await fits(), true, screen + ' expanded');
        await root.getByText('Advanced permissions', { exact: true }).scrollIntoViewIfNeeded();
        if (directory) await page.screenshot({ path: path.join(directory, screen + '-expanded.png'), animations: 'disabled' });
        await guidance.locator('summary').click();
        await root.getByLabel('Permission to delegate').selectOption({ label: 'Selected permission · Enable project locks · ' + lockName });
        await root.getByRole('button', { name: 'Allow delegation', exact: true }).click();
        assert.equal(await fits(), true, screen + ' delegation');
        await root.getByLabel('Delegation depth (1–64)').scrollIntoViewIfNeeded();
        if (directory) await page.screenshot({ path: path.join(directory, screen + '-delegation.png'), animations: 'disabled' });
      }, { width, height: width === 390 ? 844 : 1000, theme });
    }
  }
});

test('one explicit choice delegates selected permissions together, with their latest limits', async () => {
  const restricted = {...ownGuidance,limits:{max_bytes:700}};
  await fixture(async page=>{
    const root=widget(page), picker=root.getByLabel('Permission to delegate');
    const guidance=card(page,/Edit its own guidance/);
    await guidance.locator('summary').click();
    await guidance.getByLabel('Maximum UTF-8 bytes').fill('320');
    assert.match(await picker.innerText(),/320 bytes/);
    assert.doesNotMatch(await picker.innerText(),/700 bytes/);
    const option=picker.locator('option').filter({hasText:'All 3 selected permissions · Unlimited levels'});
    await picker.selectOption(await option.getAttribute('value'));
    assert.equal((await snapshot(page)).length,1,'the picker alone cannot grant access');
    await root.getByRole('button',{name:'Allow delegation',exact:true}).click();
    const current={...restricted,limits:{max_bytes:320}};
    assert.deepEqual(await snapshot(page),[current,...[initialGuidance,selectedLock,current].map(grant=>({action:'delegate',grant,depth:'unlimited'}))]);
    assert.doesNotMatch(await picker.innerText(),/All 3 selected permissions/);
    assert.equal(await root.locator('details.po-card').count(),4);
  },{grants:[restricted]});
});
