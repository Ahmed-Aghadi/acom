const {
  test, assert, holdMessageReceipt, path, fixture, manualPolling, reloadPage, openSidebar, openThreadDetails, conversation, incoming
} = require('./helpers.cjs');

async function capture(page, name) {
  if (process.env.ACOM_UI_SCREENSHOT_DIR) {
    await page.screenshot({path:path.join(process.env.ACOM_UI_SCREENSHOT_DIR, name + '.png')});
  }
}
async function openPage(page, name) {
  await openSidebar(page);
  await page.locator('[data-page="' + name + '"]').click();
  await page.locator('#page-' + name).waitFor();
}
async function openConversation(page, data, width = 375, height = 667, count = 14) {
  data.threads = [conversation(Array.from({length:count}, (_,i) => incoming(i+1,
    i%2 ? 'The two changes are ready to test. I’ll send the results when the checks finish.' : 'How is the review going?'
  )), {title:'Discussion Agent 1'})];
  data.reads[1] = count;
  await manualPolling(page);
  await page.setViewportSize({width,height});
  await reloadPage(page);
  await openPage(page, 'threads');
  await page.locator('[data-thread="1"]').click();
  await page.locator('#messages').waitFor();
  await page.waitForFunction(() => !document.querySelector('#draft-status')?.textContent);
}
const focused = page => page.evaluate(() => document.activeElement.id || document.activeElement.name);
const settle = page => page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));

test('mobile fields stay readable and the thread list has touch-sized controls', async () => fixture(async (page,data) => {
  data.threads = [conversation([])];
  await manualPolling(page); await page.setViewportSize({width:320,height:568}); await reloadPage(page);
  for (const [view,fields] of [['application','#theme-preference, #server-settings-form input'],['threads','#thread-sort,#thread-search']]) {
    await openPage(page, view);
    await capture(page, 'mobile-'+view);
    const small = await page.locator(fields).evaluateAll(nodes=>nodes.filter(x=>parseFloat(getComputedStyle(x).fontSize)<16).map(x=>x.id||x.name));
    assert.deepEqual(small, []);
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth<=innerWidth));
  }
  const small = await page.locator('#thread-sort,#thread-search,[data-thread-filter],.thread-list [data-open=thread-dialog],#thread-search-filters>summary')
    .evaluateAll(nodes => nodes.filter(x=>x.getBoundingClientRect().height<40).map(x=>x.id||x.textContent));
  assert.deepEqual(small, []);
}));

test('mobile conversations open for reading with a single header and a compact reply row', async () => fixture(async (page,data) => {
  await openConversation(page,data);
  assert.equal(await focused(page), 'messages');
  await page.evaluate(()=>refresh());
  assert.equal(await focused(page), 'messages');
  for (const [width,height] of [[375,667],[390,844],[320,568],[360,620],[700,390]]) {
    await page.setViewportSize({width,height}); await settle(page);
    const layout=await page.evaluate(()=>{
      const box = selector=>document.querySelector(selector).getBoundingClientRect();
      return {
        messages:box('#messages').height,header:box('.thread-header').height,
        form:box('#message-form').height,bottom:box('#message-form').bottom,
        line:box('#message-form textarea').height,
        dock:box('.mobile-dock').height,bar:box('.top').height,
        width:document.documentElement.scrollWidth,
      };
    });
    const info=JSON.stringify({width,height,...layout});
    assert.equal(layout.dock+layout.bar, 0, info);
    assert.ok(layout.header<=68 && layout.form<=72 && layout.line<=48, info);
    assert.ok(layout.messages>=height-140 && layout.bottom<=height+1 && layout.width<=width,info);
    await capture(page,'mobile-conversation-'+width);
  }
  await page.setViewportSize({width:375,height:667});
  await openThreadDetails(page);
  assert.ok(await page.locator('#thread-summary').isVisible());
  assert.ok(await page.locator('#add-thread-members').isVisible());
  await capture(page,'mobile-conversation-details');
  await page.locator('#thread-details > summary').click();
  await page.locator('#back-to-threads').click();
  assert.ok(await page.locator('.mobile-dock').isVisible());
  assert.ok(await page.locator('.top').isVisible());
  await page.locator('[data-thread="1"]').click();
  assert.equal(await focused(page),'messages');
}));

test('thread focus preference persists locally, resets to automatic and respects read-only threads',async()=>fixture(async(page,data)=>{
  await openConversation(page,data,1200,800);
  assert.equal(await focused(page),'text');
  await page.locator('#close-thread').click();
  await openPage(page,'application');
  const mode = page.locator('#thread-focus-preference');
  assert.equal(await mode.count(),1);
  assert.equal(await mode.inputValue(),'auto');
  await mode.selectOption('never');
  assert.equal(await page.evaluate(()=>localStorage.getItem('acom:thread-focus')),'never');
  await reloadPage(page);
  await openPage(page,'threads');await page.locator('[data-thread="1"]').click();
  await page.locator('#messages').waitFor();
  assert.equal(await focused(page),'messages');
  await page.locator('#close-thread').click();
  await page.setViewportSize({width:375,height:667});
  await openPage(page,'application');await mode.selectOption('always');
  await openPage(page,'threads');await page.locator('[data-thread="1"]').click();
  await page.locator('#messages').waitFor();
  assert.equal(await focused(page),'text');
  await page.locator('#back-to-threads').click();
  data.threads.push(conversation([],{id:2,title:'Closed',closed:true}));
  await page.evaluate(()=>refresh());
  await page.locator('[data-thread="2"]').click();await page.locator('#thread-readonly').waitFor();
  assert.equal(await focused(page),'messages');
  await page.locator('#back-to-threads').click();
  await openPage(page,'application');await page.locator('#browser-defaults').click();
  assert.equal(await mode.inputValue(),'auto');
  assert.equal(await page.evaluate(()=>localStorage.getItem('acom:thread-focus')),null);
  assert.deepEqual(data.requests.filter(item=>item.method==='POST'&&!item.url.endsWith('/read')),[]);
}));

test('a phone reply grows and shrinks, keeps tags and text and resets after a confirmed send',async()=>fixture(async(page,data)=>{
  await openConversation(page,data,375,667,0);
  await capture(page,'mobile-empty');
  const field=page.locator('#message-form textarea'), form=page.locator('#message-form');
  const height = () => field.evaluate(el=>el.getBoundingClientRect().height);
  const initial=await height();
  await field.fill('One line\nAnother line\nThird line');
  assert.ok(await height()>initial+20);
  const text='A long reply, including more than a few lines of text. '.repeat(40);
  await field.fill(text);
  await page.setViewportSize({width:375,height:375});await settle(page);
  assert.ok(await height()<=115);
  await form.locator('summary').click();
  await form.locator('[name=tags]').fill('review, next');
  await capture(page,'mobile-reply');
  assert.ok(await form.evaluate(node=>node.getBoundingClientRect().bottom<=innerHeight+1));
  assert.ok(await page.locator('#messages').evaluate(el=>el.clientHeight>=82));
  await page.locator('#back-to-threads').click();await page.locator('[data-thread="1"]').click();
  assert.equal(await field.inputValue(),text);
  assert.equal(await form.locator('[name=tags]').inputValue(),'review, next');
  await field.fill('Okay');
  assert.ok(await height()<=initial+1);
  await form.locator('button.primary').click();
  await page.locator('#messages [data-message]').waitFor();
  assert.equal(await field.inputValue(),'');
  assert.ok(await height()<=initial+1);
  assert.equal(data.requests.filter(r=>r.url==='/messages').length,1);
}));

test('desktop sidebars resize with a mouse or keyboard and remember width independently of visibility', async()=>fixture(async(page,data)=>{
  await openConversation(page,data,1440,900);
  const directory=page.locator('.thread-list'), toggle=page.locator('#thread-list-toggle');
  const sidebar=page.locator('#workspace-sidebar'), sidebarToggle=page.locator('#sidebar-toggle');
  assert.equal(await toggle.count(),1);
  assert.equal(await toggle.getAttribute('aria-label'),'Hide thread list');
  const width = locator => locator.evaluate(node=>Math.round(node.getBoundingClientRect().width));
  const rail=page.locator('#sidebar-resizer'), divider=page.locator('#thread-list-resizer');
  const initialRail=await width(sidebar), initialDirectory=await width(directory);
  const drag=async(handle,dx)=>{
    const rect=await handle.boundingBox();
    const x=rect.x+rect.width/2,y=rect.y+rect.height/2;
    await page.mouse.move(x,y); await page.mouse.down();
    await page.mouse.move(x+dx,y,{steps:5}); await page.mouse.up(); await settle(page);
  };
  await drag(divider,53);
  assert.ok(Math.abs(await width(directory)-initialDirectory-53)<=1);
  const wantedDirectory=await width(directory);
  await rail.focus();await page.keyboard.press('ArrowRight');
  assert.equal(await width(sidebar),initialRail+16);
  await drag(rail,28);
  assert.ok(Math.abs(await width(sidebar)-initialRail-44)<=1);
  const wantedRail=await width(sidebar);
  for(const [handle,pane] of [[rail,sidebar],[divider,directory]]) {
    assert.equal(await handle.getAttribute('role'),'separator');
    assert.equal(await handle.getAttribute('aria-orientation'),'vertical');
    assert.equal(Number(await handle.getAttribute('aria-valuenow')),await width(pane));
  }
  await capture(page,'resized-panels');
  await reloadPage(page);await openPage(page,'threads');
  assert.equal(await width(sidebar),wantedRail);assert.equal(await width(directory),wantedDirectory);
  await page.locator('[data-thread="1"]').click();
  await page.setViewportSize({width:801,height:800});await settle(page);
  assert.ok(await width(page.locator('#thread-main'))>=320);
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false);
  await capture(page,'narrow-desktop');
  await page.setViewportSize({width:1440,height:900});await settle(page);
  assert.equal(await width(sidebar),wantedRail);assert.equal(await width(directory),wantedDirectory);
  await rail.dblclick();await divider.press('Enter');await settle(page);
  assert.equal(await width(sidebar),initialRail);assert.equal(await width(directory),initialDirectory);
  const field=page.locator('#message-form textarea');
  await field.fill('A draft kept across layouts');
  await toggle.click();await sidebarToggle.click();
  assert.equal(await toggle.getAttribute('aria-expanded'),'false');
  assert.equal(await toggle.getAttribute('aria-label'),'Show thread list');
  assert.equal(await directory.isHidden() && await sidebar.isHidden() && await divider.isHidden() && await rail.isHidden(),true);
  assert.ok(await width(field)>1300);
  assert.equal(await field.inputValue(),'A draft kept across layouts');
  await capture(page,'full-width-thread');
  await page.setViewportSize({width:375,height:667});await settle(page);
  assert.equal(await toggle.isHidden() && await divider.isHidden() && await rail.isHidden(),true);
  await page.locator('#back-to-threads').click();
  assert.equal(await directory.isVisible(),true);
  await page.locator('[data-thread="1"]').click();
  await page.setViewportSize({width:1440,height:900});await settle(page);
  assert.equal(await directory.isHidden(),true);
  await page.locator('#close-thread').click();
  assert.equal(await directory.isVisible() && await divider.isVisible(),true);
  await reloadPage(page);
  await openPage(page,'threads');await page.locator('[data-thread="1"]').click();
  await toggle.waitFor();
  assert.equal(await directory.isHidden(),true);
  await toggle.click();assert.equal(await directory.isVisible(),true);
  await page.locator('#close-thread').click();await capture(page,'desktop-no-conversation');
}));

test('the expanded reply editor preserves one draft, selection, tags and keyboard submission on desktop and mobile',async()=>fixture(async(page,data)=>{
  await openConversation(page,data,1280,860);
  const field=page.locator('#message-form textarea'), expand=page.locator('#expand-reply'), editor=page.locator('#reply-editor');
  assert.equal(await expand.count(),1);
  const text=Array.from({length:35},(_,i)=>'Line '+(i+1)+' of the draft, ready for review.').join('\n');
  await field.fill(text);
  for (const [width,height] of [[1280,860],[320,568],[390,844],[700,390]]) {
    await page.setViewportSize({width,height});await settle(page);
    await field.evaluate(el=>{window.originalField=el;el.setSelectionRange(3,14);});
    await expand.click();await editor.waitFor();
    const form=editor.locator('#message-form');
    await page.evaluate(()=>refresh());
    assert.equal(await page.locator('#message-form').count(),1);
    assert.equal(await field.evaluate(el=>el===window.originalField && el===document.activeElement),true);
    assert.deepEqual(await field.evaluate(el=>[el.selectionStart,el.selectionEnd]),[3,14]);
    assert.equal(await field.inputValue(),text);
    const box=await field.boundingBox(), send=await form.locator('.primary').boundingBox();
    assert.ok(box.height>=height*.54 && box.width>=width*.78,JSON.stringify({width,height,box}));
    assert.ok(send.y+send.height<=height && send.x+send.width<=width);
    await capture(page,'expanded-reply-'+width);
    await page.keyboard.press('Escape');await editor.waitFor({state:'hidden'});
    await page.locator('#thread-main #message-form').waitFor();
    assert.equal(await field.inputValue(),text);
    assert.equal(await page.locator('#messages').isVisible(),true);
  }
  await page.setViewportSize({width:375,height:667});
  await expand.click();
  await editor.locator('summary').click();await editor.locator('[name=tags]').fill('review, update');
  await field.fill('Edited in the larger view');
  await editor.locator('.dialog-close').click();await expand.waitFor();
  assert.equal(await field.inputValue(),'Edited in the larger view');
  await expand.click();await field.press('Control+Enter');
  await editor.waitFor({state:'hidden'});await expand.waitFor();
  assert.equal(await field.inputValue(),'');
  assert.equal(await page.locator('#message-form [name=tags]').inputValue(),'');
  const sends=data.requests.filter(r=>r.url==='/messages');
  assert.equal(sends.length,1);assert.deepEqual(sends[0].body.tags,['review','update']);
  assert.equal(sends[0].body.text,'Edited in the larger view');
}));

test('an expanded draft survives errors and late receipts and returns to the thread if it closes',async()=>fixture(async(page,data)=>{
  await openConversation(page,data);
  const expand=page.locator('#expand-reply'), editor=page.locator('#reply-editor');
  assert.equal(await expand.count(),1);
  await expand.click();
  const field=editor.locator('textarea'),send=editor.locator('button.primary');
  data.messageFailureStatus=400;data.messageFailure=true;await field.fill('A message to retry');await send.click();
  await page.waitForFunction(()=>!pendingSends.size);
  const status=editor.locator('#reply-delivery');
  assert.equal(await status.isVisible(),true);
  assert.match(await status.innerText(),/not sent.*Message send failed/i);
  assert.equal(await field.inputValue(),'A message to retry');
  data.messageFailure=false;
  const gate=await holdMessageReceipt(page);
  try {
    await send.click();await gate.started;
    assert.equal(await send.isDisabled(),true);
    assert.equal(await status.innerText(),'Sending…');
    await field.fill('A newer draft');
  } finally {gate.release();await gate.remove();}
  await page.waitForFunction(()=>pendingSends.size===0);
  assert.equal(await field.inputValue(),'A newer draft');
  assert.match(await status.innerText(),/Message sent/);
  data.threads[0].closed=true;await page.evaluate(()=>refresh());
  assert.equal(await editor.isHidden() && await expand.isHidden(),true);
  assert.equal(await page.locator('#copy-closed-draft').isVisible(),true);
  assert.equal(await page.locator('#thread-main #message-form textarea').inputValue(),'A newer draft');
  data.threads[0].closed=false;await page.evaluate(()=>refresh());
  await expand.click();await page.evaluate(()=>dismissConversation());
  assert.equal(await editor.isHidden(),true);
  assert.equal(await page.locator('#message-form').count(),0);
}));

test('the expanded editor distinguishes an uncertain send and requires a deliberate retry',async()=>fixture(async(page,data)=>{
  await openConversation(page,data);
  data.messageFailure=true;
  await page.locator('#expand-reply').click();
  const field=page.locator('#reply-editor textarea'), send=page.locator('#reply-editor .primary');
  await field.fill('Did this reach you?');await send.click();
  await page.waitForFunction(()=>pendingSends.size===0);
  assert.match(await page.locator('#reply-delivery').innerText(),/Delivery unconfirmed.*check the conversation/i);
  assert.equal(await field.inputValue(),'Did this reach you?');
  page.once('dialog',dialog=>dialog.dismiss());
  await send.click();
  assert.equal(data.requests.filter(r=>r.url==='/messages').length,1);
  await page.keyboard.press('Escape');await page.locator('#expand-reply').waitFor();
  assert.equal(await page.locator('.message.unconfirmed').count(),1);
}));

test('a phone keyboard that only resizes the visual viewport leaves the active reply and Send visible',async()=>fixture(async(page,data)=>{
  await openConversation(page,data);
  const field=page.locator('#message-form textarea');
  const shrink=height=>page.evaluate(value=>{
    Object.defineProperty(visualViewport,'height',{value,configurable:true});
    visualViewport.dispatchEvent(new Event('resize'));
  },height);
  const sendBottom=()=>page.locator('#message-form .primary').evaluate(el=>el.getBoundingClientRect().bottom);
  await field.fill('One\nTwo\nThree\nFour\nFive\nSix\nSeven');await shrink(340);await settle(page);
  assert.ok(await sendBottom()<=340);
  assert.ok(await page.locator('#messages').evaluate(el=>el.clientHeight>64 && el.scrollHeight-el.scrollTop-el.clientHeight<2));
  await page.locator('#expand-reply').click();
  await shrink(320);await settle(page);
  assert.ok(await sendBottom()<=320);
  assert.ok(await field.evaluate(el=>el.clientHeight>=135));
  await capture(page,'keyboard-expanded');
  await page.keyboard.press('Escape');
  await shrink(667);await settle(page);
  assert.ok(await sendBottom()>600);
}));

test('a touch phone in landscape keeps the single conversation pane and opens for reading',async()=>fixture(async(page,data)=>{
  const context=await page.context().browser().newContext({hasTouch:true,isMobile:true,viewport:{width:844,height:390}});
  try {
    const phone=await context.newPage();
    data.threads=[conversation([incoming(1,'A short reply')])];data.reads[1]=1;
    await phone.goto(page.url());
    await phone.waitForFunction(()=>document.querySelector('#live-text').textContent==='live');
    await capture(phone,'landscape-overview');
    assert.equal(await phone.locator('.mobile-dock').isVisible(),true);
    await phone.locator('[data-dock-page=threads]').tap();await phone.locator('[data-thread="1"]').tap();
    await phone.locator('#messages').waitFor();await settle(phone);
    assert.equal(await focused(phone),'messages');
    assert.equal(await phone.locator('#workspace-sidebar,#thread-directory,.column-resizer').filter({visible:true}).count(),0);
    assert.ok(await phone.locator('#messages').evaluate(el=>el.clientHeight>=245 && el.clientWidth>=800));
    await capture(phone,'landscape-conversation');
    await phone.locator('#expand-reply').tap();await phone.locator('#reply-editor textarea').fill('Typed in landscape');
    await phone.setViewportSize({width:390,height:844});await settle(phone);
    assert.equal(await phone.locator('#reply-editor textarea').inputValue(),'Typed in landscape');
    await phone.locator('#reply-editor .dialog-close').tap();await phone.locator('#back-to-threads').tap();
    assert.equal(await phone.locator('#thread-directory').isVisible(),true);
    assert.equal(await phone.evaluate(()=>localStorage.getItem('acom:sidebar-collapsed')),null);
  } finally {await context.close();}
}));

test('resizing the conversation keeps an older message in view and never reads a hidden arrival',async()=>fixture(async(page,data)=>{
  await openConversation(page,data,1280,720,65);
  const messages=page.locator('#messages');
  const anchor=()=>messages.evaluate(el=>{
    const start=el.getBoundingClientRect().top;
    const node=[...el.querySelectorAll('[data-message]')].find(row=>row.getBoundingClientRect().bottom>start);
    return [node.dataset.message,Math.round(node.getBoundingClientRect().top-start)];
  });
  await messages.evaluate(el=>el.scrollTop=el.scrollHeight/2);
  await settle(page);const original=await anchor();
  const assertAnchor=async()=>{
    const current=await anchor();
    assert.equal(current[0],original[0]);
    assert.ok(Math.abs(current[1]-original[1])<=2,JSON.stringify({current,original}));
  };
  const divider=page.locator('#thread-list-resizer');
  for (const key of ['ArrowRight','End','Home']) {
    await divider.press(key);await settle(page);
    assert.equal(await page.locator('html').getAttribute('data-message-layout'),key==='End'?'header':'side');
    await assertAnchor();
  }
  await page.locator('#thread-list-toggle').click();await settle(page);
  await assertAnchor();
  await page.locator('#expand-reply').click();await page.locator('#reply-editor textarea').fill('draft');
  data.threads[0].messages.push(incoming(66,'Arrived during editing'));await page.evaluate(()=>refresh());
  assert.equal(data.reads[1],65);
  await page.keyboard.press('Escape');await page.locator('#expand-reply').waitFor();await settle(page);
  await assertAnchor();
  await page.locator('#thread-list-toggle').click();await settle(page);
  await assertAnchor();
  assert.equal(data.reads[1],65);
}));

test('focus changes from another tab apply on next open and malformed preferences use automatic defaults',async()=>fixture(async(page,data)=>{
  await page.evaluate(()=>{
    localStorage.setItem('acom:thread-focus','unrecognized');
    localStorage.setItem('acom:thread-list-width','-5');localStorage.setItem('acom:sidebar-width','9999999');
  });
  await openConversation(page,data,1280,800);
  assert.equal(await focused(page),'text');
  assert.equal(await page.locator('#workspace-sidebar').evaluate(el=>el.clientWidth<300),true);
  const other=await page.context().newPage();
  try {
    await other.goto(page.url());
    await other.evaluate(()=>localStorage.setItem('acom:thread-focus','never'));
    await page.waitForFunction(()=>document.querySelector('#thread-focus-preference').value==='never');
    assert.equal(await focused(page),'text');
    await page.locator('#close-thread').click();await page.locator('[data-thread="1"]').click();
    await page.locator('#messages').waitFor();assert.equal(await focused(page),'messages');
  } finally {await other.close();}
  await page.evaluate(()=>{Storage.prototype.setItem=()=>{throw Error('storage disabled')};});
  await page.locator('#thread-list-toggle').click();
  assert.equal(await page.locator('#thread-directory').isHidden(),true);
  assert.match(await page.locator('#toast').textContent(),/storage is unavailable/);
  await openPage(page,'application');
  await page.locator('#thread-focus-preference').selectOption('always');
  assert.match(await page.locator('#preferences-status').textContent(),/storage is unavailable/);
  assert.equal(await page.locator('#thread-focus-preference').inputValue(),'always');
}));

test('expanding or returning from a long reply keeps the part being reviewed in view', async()=>fixture(async(page,data)=>{
  await openConversation(page,data);
  const field=page.locator('#message-form textarea'),expand=page.locator('#expand-reply');
  const move=async fraction=>{
    await field.evaluate((el,value)=>{el.scrollTop=value*(el.scrollHeight-el.clientHeight);},fraction);
    await settle(page);
  };
  const position=()=>field.evaluate(el=>el.scrollTop/(el.scrollHeight-el.clientHeight));
  const text=Array.from({length:150},(_,index)=>'Paragraph '+index).join('\n');
  await field.fill(text);await move(1);
  await expand.click();await settle(page);
  assert.ok(await position()>.95,'the last line stays visible');
  await move(.35);
  await page.keyboard.press('Escape');await expand.waitFor();await settle(page);
  assert.ok(Math.abs(await position()-.35)<.08,'reviewing an earlier passage survives Escape');
  await expand.click();await settle(page);
  assert.ok(Math.abs(await position()-.35)<.08,'expanding preserves an earlier passage');
  await field.press('Control+End');await field.press('Enter');await field.press('A');await settle(page);
  await page.locator('#reply-editor .dialog-close').click();await expand.waitFor();await settle(page);
  assert.ok(await position()>.95,'edits to the last line stay visible after closing');
  assert.equal(await field.inputValue(),text+'\nA');
}));

test('manual desktop textarea height survives a round trip through the expanded editor and never holds it small',async()=>fixture(async(page,data)=>{
  await openConversation(page,data,1280,860);
  const field=page.locator('#message-form textarea');
  await field.evaluate(el=>el.style.height='164px');
  await page.locator('#expand-reply').click();
  assert.ok((await field.boundingBox()).height>=600);
  await page.locator('#reply-editor .dialog-close').click();await page.locator('#expand-reply').waitFor();
  assert.equal((await field.boundingBox()).height,164);
  await page.setViewportSize({width:375,height:667});await settle(page);
  assert.ok((await field.boundingBox()).height<=48);
}));

test('cancelled divider drags roll back and desktop widths survive a narrow window without saving the constrained value',async()=>fixture(async(page,data)=>{
  await openConversation(page,data,1280,860);
  const divider=page.locator('#thread-list-resizer');
  await divider.press('End');
  const saved=()=>page.evaluate(()=>localStorage.getItem('acom:thread-list-width'));
  const width=()=>page.locator('.thread-list').evaluate(el=>el.getBoundingClientRect().width);
  const preferred=await width();
  assert.equal(Number(await saved()),preferred);
  await divider.evaluate(el=>el.addEventListener('pointerdown',e=>el.pointer=e.pointerId,{once:true}));
  const box=await divider.boundingBox();await page.mouse.move(box.x+5,box.y+42);await page.mouse.down();
  await page.mouse.move(box.x-70,box.y+42,{steps:3});await settle(page);
  assert.ok(await width()<preferred);assert.equal(Number(await saved()),preferred);
  await divider.evaluate(el=>el.releasePointerCapture(el.pointer));await page.mouse.move(box.x-72,box.y+42);await page.mouse.up();await settle(page);
  assert.equal(await width(),preferred);
  assert.equal(Number(await saved()),preferred);
  await page.setViewportSize({width:830,height:720});await settle(page);
  assert.ok(await width()<preferred);
  await page.setViewportSize({width:1280,height:860});await settle(page);
  assert.equal(await width(),preferred);
  assert.equal(Number(await saved()),preferred);
}));
