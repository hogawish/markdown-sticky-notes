const fs = require('node:fs');
const vm = require('node:vm');
const assert = require('node:assert/strict');
const test = require('node:test');
const path = require('node:path');
const source = fs.readFileSync(path.join(__dirname, '../src/note.js'), 'utf8').replace(/^import .*;\r?\n/gm, '');
const tagEditor = fs.readFileSync(path.join(__dirname, '../src/tag-editor.js'), 'utf8').replace(/^import .*;\r?\n/gm, '').replaceAll('export function', 'function');
const colors = fs.readFileSync(path.join(__dirname, '../src/chip-colors.js'), 'utf8').replace(/^import .*;\r?\n/gm, '').replace(/^export /gm, '');
const appearance = fs.readFileSync(path.join(__dirname, '../src/appearance.js'), 'utf8').replace(/^export /gm, '');
const parentSource = fs.readFileSync(path.join(__dirname, '../src/note-parent.js'), 'utf8').replace(/^export /gm, '');
const placementSource = fs.readFileSync(path.join(__dirname, '../src/placement-shortcuts.js'), 'utf8').replace(/^export /gm, '');
const modifierDragSource = fs.readFileSync(path.join(__dirname, '../src/modifier-drag.js'), 'utf8').replace(/^export /gm, '');
const tick = () => new Promise(resolve => setImmediate(resolve));

async function setup(handler, {failInit = false, archived = false} = {}) {
  const elements = new Map(), intervals = [], calls = [], timers = new Map();
  let nextTimer = 0;
  let text = '', onChange, nativeClose;
  const listeners = new Map(), windowEvents = new Map(), documentEvents = new Map(), settings = new Map();
  function element() {
    const classes = new Set();
    const style = new Map();
    style.setProperty = style.set.bind(style);
    return {hidden: true, textContent: '', dataset: {}, handlers: {},
      style, append() {}, insertBefore() {}, replaceChildren() {}, setAttribute() {}, focus() {}, contains() { return false; },
      getBoundingClientRect() {return {left: 0, bottom: 0};},
      showModal() {this.open = true;}, close() {this.open = false;}, querySelectorAll: () => [],
      showPopover() {this.open = true;}, hidePopover() {this.open = false;},
      classList: {contains: s => classes.has(s), add: s => classes.add(s), remove: s => classes.delete(s), toggle(s, on) {if(on) classes.add(s);else classes.delete(s);}},
      addEventListener(type, fn) {this.handlers[type] = fn;}};
  }
  const get = id => {if(!elements.has(id)) elements.set(id, element());return elements.get(id);};
  const context = vm.createContext({console, innerWidth: 350, innerHeight: 300,
    MutationObserver: class { observe() {} disconnect() {} },
    bindMarkingMenu() {},
    createNotePanel() {
      let active;
      return {
        getElement: () => null,
        isOpen: element => !!active && (!element || active === element),
        open(element, {mount} = {}) {
          active = element;
          element.hidden = false;
          mount?.();
          element.open = true;
        },
        close(element) {
          if (active !== element) return;
          active = undefined;
          element.hidden = true;
          element.open = false;
        },
      };
    },
    noteImages: () => [],
    document: {body: element(), addEventListener: (type, fn) => documentEvents.set(type, [...(documentEvents.get(type) || []), fn]), getElementById: get, querySelectorAll: () => [], createElement: element, hasFocus: () => false},
    localStorage: {getItem: key => settings.get(key) ?? null, setItem: (key, value) => settings.set(key, value)},
    setTimeout: (fn, delay) => {timers.set(++nextTimer, {fn, delay}); return nextTimer;},
    clearTimeout: id => timers.delete(id), setInterval: fn => intervals.push(fn),
    TEXT_COLORS: [],
    createEditor: (_element, options) => {onChange = options.onChange;return {getText: () => text, setText: s => {text = s;}, focus() {}, setLive() {}, getFolds: () => [], setFolds() {}};},
    window: {addEventListener: (type, fn) => windowEvents.set(type, [...(windowEvents.get(type) || []), fn]), __TAURI__: {
      event: {listen: async (name,fn) => {listeners.set(name,fn);}},
      window: {getCurrentWindow: () => ({onCloseRequested: async fn => {nativeClose = fn;}, listen: async (name,fn) => {listeners.set(name,fn);}})},
      core: {invoke: async (command, args) => {
        calls.push({command, args});
        if(command === 'note_init') {
          if (failInit) throw new Error('cannot load fixture');
          return {path: 'fixture.md', body: 'initial', mtime: '1', color: 'yellow', pin: false, archived};
        }
        return handler(command, args);
      }},
    }},
  });
  vm.runInContext(tagEditor, context);
  vm.runInContext(appearance, context);
  vm.runInContext(colors, context);
  vm.runInContext(parentSource, context);
  vm.runInContext(placementSource, context);
  vm.runInContext(modifierDragSource, context);
  vm.runInContext(source, context, {filename: 'note.js'});
  await tick();
  return {context, elements, intervals, calls, timers, windowEvents, documentEvents, settings, edit(s) {text = s;onChange();}, getText: () => text,
    save: () => vm.runInContext('save()', context), dirty: () => vm.runInContext('dirty', context),
    nativeClose: () => nativeClose({preventDefault() {}}), archive: value => listeners.get('sticky-archive-request')({payload:value}),
    organize: trash => listeners.get('sticky-organize-selection')({payload:trash}),
    move: value => listeners.get('sticky-move-request')({payload:value}),
    linksCleared: () => listeners.get('sticky-links-cleared')()};
}

test('holding the link button opens tab actions and suppresses the window-link click', async () => {
  const app = await setup(command => command === 'attachment_targets' ? [] : null);
  const attach = app.elements.get('attach');
  attach.handlers.pointerdown({button: 0, isPrimary: true, pointerId: 1});
  const hold = [...app.timers.values()].find(timer => timer.delay === 500);
  assert(hold);
  hold.fn();
  assert.equal(app.elements.get('link-menu').open, true);
  const before = app.calls.length;
  await attach.handlers.click({detail: 1});
  assert.equal(app.calls.length, before);
  await app.elements.get('pick-tab').handlers.click();
  assert(app.calls.some(call => call.command === 'pick_tab_link'));
});

test('a parent-note link uses the same two-click detach and list unlink refreshes it', async () => {
  let parent={path:'parent.md',title:'Parent'};
  const app=await setup(command=>{
    if(command==='attachment_targets')return [];
    if(command==='get_note_parent')return parent;
    if(command==='detach_window'){parent=null;return null;}
    return null;
  });
  const attach=app.elements.get('attach');assert.equal(attach.dataset.parentPath,'parent.md');
  await attach.handlers.click({detail:1});assert(!app.calls.some(c=>c.command==='detach_window'));assert.equal(attach.textContent,'外す？');
  await attach.handlers.click({detail:1});assert(app.calls.some(c=>c.command==='detach_window'));assert.equal(attach.dataset.parentPath,'');
  parent={path:'parent.md',title:'Parent'};await vm.runInContext('refreshAttachment()',app.context);parent=null;app.linksCleared();await tick();
  assert.equal(attach.dataset.parentPath,'');assert.equal(app.elements.get('note-parent-link').hidden,true);assert(!app.calls.some(c=>c.command==='save_note'));
});

test('the linked tab title is a button that returns to that tab', async () => {
  const app = await setup(command => {
    if (command === 'attachment_targets') return [];
    if (command === 'get_tab_link') return {app: 'Google Chrome', tab: {label: 'Review'}};
    return null;
  });
  const tab = app.elements.get('return-tab');
  assert.equal(tab.hidden, false);
  assert.equal(tab.textContent, 'Review · Google Chrome ↗');
  app.elements.get('show-tab').handlers.change({target: {checked: false}});
  assert.equal(tab.hidden, true);
  app.elements.get('show-tab').handlers.change({target: {checked: true}});
  await tab.handlers.click();
  const activation = app.calls.findIndex(call => call.command === 'activate_tab_link');
  assert(activation >= 0);
  assert(app.calls.slice(activation + 1).some(call => call.command === 'get_attachment'));
});

test('Shift-click selects the note directly without starting a drag', async () => {
  const app = await setup(command => command === 'attachment_targets' ? [] : null);
  const event = {
    button: 0, shiftKey: true, target: {closest: () => null, hasAttribute: () => true},
    preventDefault() {}, stopImmediatePropagation() {},
  };
  for (const handler of app.documentEvents.get('pointerdown')) handler(event);
  for (const handler of app.documentEvents.get('mousedown')) handler(event);
  assert.equal(app.calls.at(-1).command, 'select_note_for_drag');
  assert.equal(app.calls.at(-1).args.extend, true);
  for (const handler of app.documentEvents.get('mousedown')) handler({...event, shiftKey: false, stopPropagation() {}});
  assert.equal(app.calls.at(-1).command, 'drag_note');
});
test('Ctrl Shift click keeps the note in front without starting a drag or extending selection', async()=>{
 const app=await setup(command=>command==='attachment_targets'?[]:null);
 const event={button:0,ctrlKey:true,shiftKey:false,altKey:false,metaKey:false,target:{closest:()=>null,hasAttribute:()=>true},preventDefault(){throw Error('Ctrl click must remain usable');},stopImmediatePropagation(){throw Error('Ctrl click must remain usable');}};
 for(const handler of app.documentEvents.get('pointerdown'))handler(event);
 assert.equal(app.calls.filter(c=>c.command==='raise_attachment_group').at(-1).args.control,false);
 for(const handler of app.documentEvents.get('pointerup'))handler(event);
 assert(app.calls.some(c=>c.command==='end_note_hold'));
 for(const handler of app.documentEvents.get('pointerdown'))handler({...event,shiftKey:true,preventDefault(){},stopImmediatePropagation(){}});
 assert.equal(app.calls.filter(c=>c.command==='raise_attachment_group').at(-1).args.control,true);
 assert(!app.calls.some(c=>c.command==='drag_note'||c.args?.extend===true));
});

test('Ctrl Shift wheel scrolls the editor while Ctrl wheel resizes the text', async()=>{
 const app=await setup(command=>command==='attachment_targets'?[]:null);
 const scroller={scrollTop:20};
 app.elements.get('editor').querySelector=()=>scroller;
 const wheel=app.windowEvents.get('wheel')[0];
 const event={ctrlKey:true,shiftKey:true,deltaY:40,deltaMode:0,target:{closest:()=>null},preventDefault(){},stopPropagation(){}};
 const textSize=()=>vm.runInContext('noteTextSize',app.context);
 const initialSize=textSize();
 wheel(event);
 assert.equal(scroller.scrollTop,60);
 assert.equal(textSize(),initialSize);
 wheel({...event,shiftKey:false});
 assert.equal(scroller.scrollTop,60);
 assert.equal(textSize(),initialSize-1);
});

test('Ctrl Shift body drag moves the note without selecting or scrolling the body', async()=>{
 const app=await setup(command=>command==='attachment_targets'?[]:null);
 const scroller={scrollTop:100};
 const event={button:0,buttons:1,ctrlKey:true,shiftKey:true,clientX:10,clientY:50,pointerId:1,
   preventDefault(){},stopImmediatePropagation(){}};
 const body={closest:selector=>selector==='.cm-scroller'?scroller:null};
 const fire=(name,detail)=>{for(const handler of app.documentEvents.get(name))handler({...event,...detail});};
 fire('pointerdown',{target:body});
 assert(!app.calls.some(c=>c.command==='drag_note'));
 for(const type of ['mousedown','selectstart','dragstart']){
   let prevented=false;
   fire(type,{target:body,preventDefault(){prevented=true;}});
   assert(prevented,type);
 }
 fire('pointermove',{target:body,clientY:25});
 assert.equal(scroller.scrollTop,100);
 assert.equal(app.calls.filter(c=>c.command==='drag_note'&&c.args.heldOnly).length,1);
 fire('pointerup',{target:body,buttons:0});

 const title={closest:selector=>selector==='#bar'?title:null};
 fire('pointerdown',{target:title});
 fire('pointermove',{target:title,clientX:20});
 assert.equal(app.calls.filter(c=>c.command==='drag_note'&&c.args.heldOnly).length,2);
 assert.equal(scroller.scrollTop,100);
});

test('clearing links from the list removes the tab button in an open note without saving its text', async () => {
  let link = {tab: {label: 'Review'}};
  const app = await setup(command => {
    if (command === 'attachment_targets') return [];
    if (command === 'get_tab_link') return link;
    return null;
  });
  app.edit('unsaved text');
  link = null;
  app.linksCleared();
  await tick();
  assert.equal(app.elements.get('return-tab').hidden, true);
  assert.equal(app.getText(), 'unsaved text');
  assert.equal(app.dirty(), true);
  assert(!app.calls.some(call => call.command === 'save_note'));
});

test('frame color can be reverted before leaving and is saved on return to the note', async () => {
  const app = await setup(command => command === 'set_color' ? '2' : null);
  const palette = app.elements.get('palette');
  const color = app.elements.get('quick-frame-color');
  const reset = app.elements.get('reset-frame-color');
  app.elements.get('color').handlers.click();
  app.elements.get('edit-frame-color').handlers.click();
  color.value = '#123456';
  color.handlers.input();
  assert.equal(reset.disabled, false);
  assert(!app.calls.some(call => call.command === 'set_color'));
  reset.handlers.click();
  assert.equal(reset.disabled, true);
  assert.equal(color.value, '#555555');
  color.value = '#112233';
  color.handlers.input();
  await app.elements.get('finish-appearance').handlers.click();
  assert.equal(app.calls.find(call => call.command === 'set_color').args.borderColor, '#112233');
  assert.equal(palette.hidden, true);
});

test('Ctrl+wheel resizes note text and Ctrl+0 restores the default', async () => {
  const app = await setup(command => command === 'attachment_targets' ? [] : null);
  const style = app.elements.get('editor').style;
  const wheel = app.windowEvents.get('wheel')[0];
  let consumed = 0;
  const event = {target: {}, deltaY: -100, preventDefault() {consumed++;}, stopPropagation() {}};
  wheel(event);
  assert.equal(consumed, 0);
  wheel({...event, ctrlKey: true});
  assert.equal(style.get('--note-text-size'), '15px');
  assert.equal(app.settings.get('sticky.textSize.fixture.md'), '15');
  wheel({...event, ctrlKey: true, deltaY: 100});
  assert.equal(style.get('--note-text-size'), '14px');
  wheel({...event, ctrlKey: true});
  for (const handler of app.documentEvents.get('keydown')) {
    handler({key: '0', ctrlKey: true, preventDefault() {}});
  }
  assert.equal(style.get('--note-text-size'), '14px');
  assert.equal(app.settings.get('sticky.textSize.fixture.md'), '14');
});

test('edits arriving during a save are saved serially before closing', async () => {
  let complete, active = 0, maximum = 0, disk = 'initial';
  const app = await setup(async (command, args) => {
    if(command !== 'save_note') return;
    active++; maximum = Math.max(maximum, active);
    if(args.body === 'first edit') await new Promise(resolve => {complete = resolve;});
    disk = args.body; active--;
    return args.body === 'first edit' ? '2' : '3';
  });
  app.edit('first edit');
  const saving = app.save();
  app.edit('second edit');
  const closing = app.elements.get('close').handlers.click();
  assert.equal(app.calls.filter(c => c.command === 'save_note').length, 1);
  complete(); await saving; await closing;
  assert.equal(disk, 'second edit');
  assert.equal(app.dirty(), false);
  assert.equal(maximum, 1);
  assert.deepEqual(app.calls.filter(c => c.command === 'save_note').map(c => c.args.baseMtime), ['1', '2']);
  assert.equal(app.calls.at(-1).command, 'close_note');
});

for(const error of ['disk full', 'conflict', 'gone']) {
  test(`failed save keeps input and blocks native close: ${error}`, async () => {
    const app = await setup(command => {if(command === 'save_note') throw error;});
    app.edit('unsaved text'); await app.nativeClose();
    assert.equal(app.getText(), 'unsaved text');
    assert.equal(app.dirty(), true);
    assert(!app.calls.some(c => c.command === 'close_note'));
    assert.equal(app.elements.get('close-dialog').open, true);
  });
}

test('a failed save can be canceled or explicitly discarded', async () => {
  const app = await setup(command => {if (command === 'save_note') throw 'disk full';});
  app.edit('unsaved text');
  await app.nativeClose();
  const dialog = app.elements.get('close-dialog');
  dialog.close();
  await dialog.handlers.close();
  assert.equal(app.calls.at(-1).command, 'cancel_quit');
  assert.equal(app.getText(), 'unsaved text');
  await app.nativeClose();
  await app.elements.get('discard-close').handlers.click();
  assert.equal(app.calls.at(-1).command, 'close_note');
});

test('a note that failed to initialize can close without saving', async () => {
  const app = await setup(() => {}, {failInit: true});
  assert.equal(app.elements.get('editor').inert, true);
  await app.nativeClose();
  assert.equal(app.calls.at(-1).command, 'close_note');
  assert(!app.calls.some(c => c.command === 'save_note'));
});

test('poll response does not overwrite input typed while it was in flight', async () => {
  let complete;
  const app = await setup(command => {
    if(command === 'note_mtime') return '2';
    if(command === 'read_note') return new Promise(resolve => {complete = resolve;});
  });
  const polling = app.intervals[0](); await tick();
  app.edit('human input');
  complete({body: 'external', mtime: '2', color: 'yellow'}); await polling;
  assert.equal(app.getText(), 'human input');
  assert.equal(app.dirty(), true);
});

test('poll refreshes a clean note after an external edit', async () => {
  const app = await setup(command => {
    if (command === 'note_mtime') return '2';
    if (command === 'read_note') return {body: 'external', mtime: '2', color: 'yellow'};
  });
  await app.intervals[0]();
  assert.equal(app.getText(), 'external');
});

test('trash menu saves latest input and moves on the first click', async () => {
  const app = await setup(command => command === 'save_note' ? '2' : undefined, {archived: true});
  app.edit('last edit');
  const click = app.elements.get('trash').handlers.click;
  await click();
  assert.deepEqual(app.calls.slice(-2).map(c => c.command), ['save_note', 'trash_note']);
  assert.equal(app.calls.at(-1).args.baseMtime, '2');
});

test('failed save does not move the note to trash', async () => {
  const app = await setup(command => {if(command === 'save_note') throw 'disk full';}, {archived: true});
  app.edit('last edit');
  const click = app.elements.get('trash').handlers.click;
  await click();
  assert(!app.calls.some(c => c.command === 'trash_note'));
  assert.equal(app.getText(), 'last edit');
});

test('an active note can be moved directly to trash on one click', async () => {
  const app = await setup(() => {});
  const button = app.elements.get('trash');
  await button.handlers.click();
  assert(app.calls.some(c => c.command === 'trash_note'));
});

test('archive request saves current input before updating metadata and closing', async () => {
  const app = await setup(command => command === 'save_note' ? '2' : command === 'archive_note' ? '3' : undefined);
  app.edit('draft from open window'); await app.archive(true);
  assert.deepEqual(app.calls.slice(-3).map(c => c.command), ['save_note','archive_note','close_note']);
  assert.equal(app.calls.find(c => c.command === 'archive_note').args.baseMtime,'2');
});

test('the archive button waits for a second click, and expiry cancels it', async () => {
  const app = await setup(command => command === 'archive_note' ? '2' : undefined);
  const archive = app.elements.get('archive');
  await archive.handlers.click();
  assert.equal(archive.classList.contains('armed'), true);
  assert(!app.calls.some(c => c.command === 'archive_note'));
  [...app.timers.values()].find(timer => timer.delay === 3000).fn();
  assert.equal(archive.classList.contains('armed'), false);
  await archive.handlers.click();
  assert(!app.calls.some(c => c.command === 'archive_note'));
  await archive.handlers.click();
  assert.equal(app.calls.filter(c => c.command === 'archive_note').length, 1);
  assert.equal(app.calls.at(-1).command, 'close_note');
});

test('selected archive requires confirmation and a hold only reveals trash', async () => {
  const app = await setup(() => {});
  const archive = app.elements.get('archive-selected');
  const trash = app.elements.get('trash-selected');
  const requests = () => app.calls.filter(call => call.command === 'organize_drag_selection');
  await archive.handlers.click();
  assert.equal(requests().length, 0);
  archive.handlers.pointerdown({button: 0, isPrimary: true, pointerId: 2});
  [...app.timers.values()].find(timer => timer.delay === 500).fn();
  await archive.handlers.click({detail: 1});
  assert.equal(trash.hidden, false);
  assert.equal(requests().length, 0);
  await trash.handlers.click();
  assert.equal(requests().at(-1).args.trash, true);
  await archive.handlers.click();
  assert.equal(requests().length, 1);
  await archive.handlers.click();
  assert.equal(requests().at(-1).args.trash, false);
});

test('a selected note saves its draft before archive or trash', async () => {
  for (const trash of [false, true]) {
    const app = await setup(command => command === 'save_note' ? '2' : command === 'archive_note' ? '3' : undefined);
    app.edit('draft from selected window');
    await app.organize(trash);
    const action = trash ? 'trash_note' : 'archive_note';
    assert.deepEqual(app.calls.filter(c => ['save_note', action].includes(c.command)).map(c => c.command), ['save_note', action]);
    assert.equal(app.calls.find(c => c.command === action).args.baseMtime, '2');
  }
});

test('archive does not change metadata or close if saving fails', async () => {
  const app = await setup(command => {if(command === 'save_note') throw 'conflict';});
  app.edit('draft'); await app.archive(true);
  assert(!app.calls.some(c => ['archive_note','close_note'].includes(c.command)));
  assert.equal(app.getText(),'draft');
});

test('move request flushes the open draft before moving and closing', async () => {
  const app = await setup(command => command === 'save_note' ? '2' : command === 'move_note' ? {path:'new/fixture.md',mtime:'2'} : undefined);
  app.edit('draft before moving'); await app.move('new');
  assert.deepEqual(app.calls.slice(-3).map(c=>c.command),['save_note','move_note','close_note']);
  assert.equal(app.calls.find(c=>c.command === 'move_note').args.baseMtime,'2');
});

test('failed save leaves the note in place and blocks a move', async () => {
  const app = await setup(command => {if(command === 'save_note') throw 'disk full';});
  app.edit('keep me'); await app.move('new');
  assert(!app.calls.some(c=>['move_note','close_note'].includes(c.command)));
  assert.equal(app.getText(),'keep me');
});

test('saving tags flushes body edits before writing metadata', async () => {
  const app = await setup(command => {
    if (command === 'save_note') return '2';
    if (command === 'set_tags') return '3';
  });
  app.edit('body draft');
  app.elements.get('tags').handlers.click();
  app.elements.get('tag-input').value = 'look #1, 日本語';
  app.elements.get('tag-input').handlers.input();
  app.elements.get('tag-add').handlers.submit({preventDefault() {}});
  await app.elements.get('tags-save').handlers.click();
  const writes = app.calls.filter(call => ['save_note', 'set_tags'].includes(call.command));
  assert.deepEqual(writes.map(call => [call.command, call.args.baseMtime]), [
    ['save_note', '1'], ['set_tags', '2'],
  ]);
  assert.deepEqual([...writes[1].args.tags], ['look #1, 日本語']);
  assert.equal(app.elements.get('tags-dialog').open, false);
  assert.equal(app.getText(), 'body draft');
});
