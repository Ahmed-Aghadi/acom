// Shared browser actions and fixtures. Each test gets an isolated page.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { createHash } = require('node:crypto');
const playwright = require(process.env.PLAYWRIGHT_MODULE || 'playwright');
const browserName = process.env.ACOM_UI_BROWSER || 'chromium';
if (!['chromium','webkit'].includes(browserName)) throw new Error('ACOM_UI_BROWSER must be chromium or webkit');
// WebKit permits writes from a click and only exposes the read grant.
const clipboardPermissions = browserName === 'webkit' ? ['clipboard-read'] : ['clipboard-read', 'clipboard-write'];
const {createFixture,projectId,configId,catalog,settings,agentQueryFixture} = require('../ui-fixture.cjs');
const fixture = createFixture({playwright,browserName});
const markdownAsset = '/assets/markdown-it-15.0.3.min.js';
const tokenFieldReport=(tokens,awaiting_update=false,at=1720000000)=>({last_known:tokens==null?null:{tokens,at},observed_at:tokens==null?null:at,state_at:at,awaiting_update});


const reloadPage = async page => {
  await page.reload();
  await page.waitForFunction(() => document.querySelector('#live-text').textContent === 'live');
};

async function visibleControl(page,selector) {
  const control=typeof selector==='string'?page.locator(selector):selector;
  await control.first().waitFor({state:'attached'});
  const route=await control.first().evaluate(node=>{
    const ancestors=[];
    for(let parent=node;parent;parent=parent.parentElement) {
      if(parent.matches('[role=tabpanel]'))ancestors.unshift({tab:parent.getAttribute('aria-labelledby')});
      if(parent.matches('.page'))ancestors.unshift({page:parent.id.replace('page-','')});
    }
    return ancestors;
  });
  for(const entry of route) {
    if(entry.page&&!await page.locator('#page-'+entry.page).evaluate(node=>node.classList.contains('active'))) {
      await openSidebar(page);await page.locator(`[data-page="${entry.page}"]`).click();
    } else if(entry.tab&&await page.locator('#'+entry.tab).getAttribute('aria-selected')!=='true')await page.locator('#'+entry.tab).click();
  }
  return control;
}
const openLaunch = page => page.locator('[data-open="launch-dialog"]').click();
const openSidebar = async page => { if(await page.locator('#sidebar-toggle').getAttribute('aria-expanded')==='false')await page.locator('#sidebar-toggle').click(); };
const openProjectManagement = async page => { await openSidebar(page); if(!await page.locator('#project-management').evaluate(node=>node.open))await page.locator('#project-management > summary').click(); };
const openProjectBulk = async page => { await openSidebar(page); if(!await page.locator('#project-bulk').evaluate(node=>node.open))await page.locator('#project-bulk > summary').click(); };
const openGlobalActions = async page => { await openSidebar(page); if (!await page.locator('#system-menu').evaluate(menu=>menu.open)) await page.locator('#system-menu > summary').click(); };
const openThreadDetails = async page => {
  await page.locator('#thread-details').waitFor({state:'attached'});
  if (!await page.locator('#thread-details').evaluate(details=>details.open)) await page.locator('#thread-details > summary').click();
};
const saveSettings = async page => {
  await (await visibleControl(page,'[form="settings-form"]')).click();
  await page.waitForFunction(() => document.querySelector('#toast').textContent === 'Settings saved');
};

function grantScope(page,scope,launch=false) {
  return page.locator((launch?'#launch-permission-rules':'#permission-rules')+' [data-scope="'+scope+'"]').first();
}
async function openGrantScope(page,scope,launch=false) {
  const group=grantScope(page,scope,launch);
  if(!await group.evaluate(node=>node.open))await group.locator(':scope > summary').click();
  return group;
}
function grantState(group,action,state) {
  return group.locator('[data-action-row="'+action+'"] [data-permission-state="'+state+'"]');
}

const incoming = (id, text = `Message ${id}`) => ({ id, sender: 1, text, at: 1 });
const conversation = (messages, extra = {}) => ({ id: 1, project:projectId(1), title: 'Review', members: [0, 1], messages, ...extra });

const submitMessageSearch = async (page,{query,mode='text',scope,sender,from,to,threads}={}) => {
  const form=page.locator('#message-search-form');
  await (await visibleControl(page,form.locator('[name=mode]'))).selectOption(mode);
  if(scope)await (await visibleControl(page,form.locator('[name=scope]'))).selectOption(scope);
  await (await visibleControl(page,form.locator('[name=query]'))).fill(query);
  for(const [name,value] of Object.entries({sender,from,to,threads}))if(value!==undefined) {
    const input=form.locator(`[name=${name}]`);
    if(!await input.isVisible())await input.evaluate(input=>{let parent=input.parentElement;while(parent){if(parent.tagName==='DETAILS')parent.open=true;parent=parent.parentElement;}});
    await (await visibleControl(page,input)).fill(value);
  }
  const response=page.waitForResponse(response=>new URL(response.url()).pathname.endsWith('/messages/search'));
  await form.evaluate(form=>form.requestSubmit());
  await response;
};

const selectText = async (page, selector) => {
  await visibleControl(page,selector);
  return page.evaluate(selector => {
  const node = document.querySelector(selector);
  const range = document.createRange(); range.selectNodeContents(node);
  const selection = getSelection(); selection.removeAllRanges(); selection.addRange(range);
  window.selectedNode = node;
  return selection.toString();
}, selector);
};

async function holdRequest(page, pattern, method = 'POST') {
  let release, entered;
  const gate = new Promise(resolve => { release = resolve; });
  const started = new Promise(resolve => { entered = resolve; });
  const handler = async route => {
    if (route.request().method() !== method) return route.continue();
    entered(); await gate;
    await route.continue().catch(() => {}); // A bounded GET may already be aborted.
  };
  const matcher=typeof pattern==='function' ? url=>{
    const normalized=new URL(url),scope=/^\/p\/([^/]+)(\/.*)$/.exec(normalized.pathname);
    if(scope){normalized.pathname=scope[2];normalized.searchParams.set('project',decodeURIComponent(scope[1]));}
    return pattern(normalized);
  } : pattern;
  await page.route(matcher, handler);
  return { started, release, remove: () => page.unroute(matcher, handler) };
}

const manualPolling = async page => page.addInitScript(() => { window.setInterval = () => 0; });
const messageIds = page => page.locator('[data-message]').evaluateAll(nodes => nodes.map(node => Number(node.dataset.message)));

async function loadEarlierPage(page) {
  const older = page.locator('#thread-older');
  const first = await page.locator('#messages [data-message]').first().getAttribute('data-message');
  const atTop = await page.locator('#messages').evaluate(box => {
    const atTop = box.scrollTop <= 0;
    box.scrollTop = 0;
    return atTop;
  });
  if (atTop) await older.click();
  await page.waitForFunction(id => document.querySelector('#thread-older').hidden ||
    document.querySelector('#messages [data-message]').dataset.message !== id, first);
}

async function loadAllActivity(page) {
  const older=page.locator('#log-older');
  while(await older.isVisible()) {
    // Scrolling a button into view can load the last page before a pointer click lands.
    await older.evaluate(button=>button.focus({preventScroll:true}));
    await page.keyboard.press('Enter');
    await page.waitForFunction(()=>!logLoading);
  }
}

const detailPanels = {
  subscriptions: {root:'#agent-subscription-items',rows:'[data-subscription]',empty:/No subscriptions or deferred waits/},
  lifecycle: {root:'#agent-lifecycle-items',rows:'.event',empty:/No lifecycle changes recorded/},
  diagnostics: {root:'#agent-diagnostics-items',rows:'.event',empty:/No coordination warnings recorded/},
  permissions: {root:'#permission-rules',rows:'[data-permission-state]:checked',empty:/No delegated permissions/},
};
function seedDetailPanels(data,populated=true) {
  data.agents=[{id:1,project:projectId(1),name:'Coordinator',state:'idle'}];
  data.subscriptions=populated?[1,2,3].map(id=>({id,agent:1,mode:'persistent',state:'active',created_at:100+id,watch:{agents:'all',states:['crashed']}})):[];
  data.history=populated?[
    {id:1,agent:1,at:100,kind:'agent.state',details:{from:'working',to:'idle'}},
    {id:2,agent:1,at:101,kind:'coordination.suspected-loop',details:{summary:'Repeated wake pattern',agents:[1,2]}},
  ]:[];
  data.permissionGrants={[`${projectId(1)}:1`]:populated?[{action:'pause',scope:'project',states:['idle']}]:[]};
}
async function openAgentPanel(page,panel,id=1) {
  await page.locator(`[data-action=details][data-id="${id}"]`).click();
  await page.waitForFunction(id=>selectedAgent===id&&!agentLoading,id);
  await (await visibleControl(page,`#agent-${panel} > summary`)).click();
  await page.waitForFunction(panel=>panel==='subscriptions'?agentSubscriptions&&!subscriptionsLoading:panel==='lifecycle'?agentLifecycle&&!lifecycleLoading:panel==='diagnostics'?agentDiagnostics&&!diagnosticsLoading:permissionEntry()?.loaded&&!permissionEntry().loading,panel);
}

async function openVisualFilters(page) {
  if(!await page.locator('#agent-filters').evaluate(el=>el.open))await page.locator('#agent-filters > summary').click();
  await page.waitForFunction(()=>!!currentAgentQuery()?.value);
}
async function addVisualCondition(page,parent,field,values) {
  const ids=await page.locator('.filter-condition[data-filter-node]').evaluateAll(nodes=>nodes.map(node=>node.dataset.filterNode));
  await parent.locator(':scope > .filter-editor-actions > [data-add-filter-condition]').click();
  const id=await page.locator('.filter-condition[data-filter-node]').evaluateAll((nodes,ids)=>nodes.find(node=>!ids.includes(node.dataset.filterNode)).dataset.filterNode,ids);
  const node=page.locator(`[data-filter-node="${id}"]`);
  await setVisualCondition(node,field,values);
  return node;
}
async function setVisualCondition(node,field,values) {
  await node.locator('[data-filter-field]').selectOption(field);
  while(await node.locator('[data-filter-value]').count()>1)await node.locator('[data-remove-filter-alternative]').last().click();
  for(let i=0;i<values.length;i++) {
    if(i)await node.locator('[data-add-filter-alternative]').click();
    const input=node.locator('[data-filter-value]').nth(i);
    const ungrouped=input.locator('xpath=ancestor::*[@data-filter-value-row][1]').locator('[data-filter-ungrouped]');
    if(values[i]===''&&field==='group') {if(await ungrouped.getAttribute('aria-pressed')!=='true')await ungrouped.click();}
    else {if(await ungrouped.count()&&await ungrouped.getAttribute('aria-pressed')==='true')await ungrouped.click();await input.fill(values[i]);}
  }
}
async function addVisualGroup(page,parent,op='and',exclude=false) {
  const ids=await page.locator('[data-filter-node]').evaluateAll(nodes=>nodes.map(node=>node.dataset.filterNode));
  await parent.locator(':scope > .filter-editor-actions > [data-add-filter-group]').click();
  const id=await page.locator('[data-filter-node]').evaluateAll((nodes,ids)=>nodes.find(node=>!ids.includes(node.dataset.filterNode)).dataset.filterNode,ids);
  const node=page.locator(`[data-filter-node="${id}"]`);
  await node.locator('[data-filter-op]').first().selectOption(op);
  if(exclude)await node.locator('[data-filter-exclude]').first().check();
  return node;
}
async function applyVisualFilters(page) {
  await page.locator('#apply-agent-filter').click();
  await page.waitForFunction(()=>!state.agentFilterDraft.pending&&!state.agentFilterDraft.dirty&&!agentSearchTimer&&!state.pages.agentBrowser.pending&&!!state.pages.agentBrowser.revision&&state.pages.agentBrowser.scope===collectionPath('agentBrowser')&&!!currentAgentQuery()?.value);
  assert.equal(await page.locator('#agent-filter-draft-error').isVisible(),false);
}
async function pickAgentFilter(page,field,values) {
  await openVisualFilters(page);
  const id=await page.locator('[data-filter-field]').evaluateAll((selects,field)=>selects.find(select=>select.value===field)?.closest('[data-filter-node]').dataset.filterNode,field);
  if(id)await setVisualCondition(page.locator(`[data-filter-node="${id}"]`),field,values);
  else await addVisualCondition(page,page.locator('[data-filter-root]'),field,values);
  await applyVisualFilters(page);
}

async function selectExactState(page, state) {
  const trigger = page.locator('#agent-states summary');
  await trigger.click();
  await page.locator(`[data-agent-filter=${state}]`).click();
  assert.equal(await page.locator('#agent-states').evaluate(node=>node.open),false);
  assert.equal(await trigger.evaluate(node=>document.activeElement===node),true);
}

const designAgents=()=>['working','idle','paused','crashed'].map((state,index)=>({id:index+1,project:projectId(1),name:['Boundary review','Interface checks','Release notes','Recovery review'][index],state,pause_reason:state==='paused'?'limit':null,harness:index%2?'codex':'claude',model:index%2?'gpt-6.1-sol':'claude-sonnet-5-5',effort:'medium',group:index<2?'Review':'Delivery',task:'Review pagination boundaries and report any missing or duplicated messages.',status:state==='working'?'Checking the pagination boundaries':null,problem:state==='crashed'?'Connection interrupted before the turn completed.':null,context:12000,turns:4,launched_by:0,launched_at:1720000000,total_tokens:42000,token_usage_state:'final'}));

async function holdMessageReceipt(page) {
  let release, saved, finished;
  const gate = new Promise(resolve => { release = resolve; });
  const started = new Promise(resolve => { saved = resolve; });
  const completed = new Promise(resolve => { finished = resolve; });
  const handler = async route => {
    const response = await route.fetch(); saved();
    await gate;
    await route.fulfill({response}).catch(() => {});
    finished();
  };
  await page.route('**/messages', handler);
  return {started,release,remove:async() => {await completed; await page.unroute('**/messages',handler);}};
}

async function addLaunchGrant(page,scope='launched') {
  if(!await page.locator('#launch-permissions').evaluate(node=>node.open))await page.locator('#launch-permissions > summary').click();
  await grantState(await openGrantScope(page,scope,true),'close','idle').check();
}

module.exports = {
  test, assert, fs, path, createHash, playwright, browserName, clipboardPermissions, projectId,
  configId, catalog, settings, agentQueryFixture, fixture, markdownAsset, tokenFieldReport,
  reloadPage, visibleControl, openLaunch, openSidebar, openProjectManagement, openProjectBulk,
  openGlobalActions, openThreadDetails, saveSettings, grantScope, openGrantScope, grantState,
  incoming, conversation, submitMessageSearch, selectText, holdRequest, manualPolling, messageIds,
  loadEarlierPage, loadAllActivity, detailPanels, seedDetailPanels, openAgentPanel, openVisualFilters,
  addVisualCondition, setVisualCondition, addVisualGroup, applyVisualFilters, pickAgentFilter,
  selectExactState, designAgents, holdMessageReceipt, addLaunchGrant
};
