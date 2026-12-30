const test = require("node:test");
const assert = require("node:assert/strict");

test("four-direction layouts retain their settings and offer diagonal defaults in eight-direction mode", async () => {
  const {directionOf, readMarkingMenu} = await import("../src/marking-menu.js");
  const layout = readMarkingMenu({getItem: () => JSON.stringify({right: "color"})});
  assert.equal(layout.mode, 4);
  assert.equal(layout.trigger, "alt-right");
  assert.equal(layout.right, "color");
  assert.equal(layout["up-left"], "size");
  assert.equal(directionOf(60, -50, 4), "right");
  assert.equal(directionOf(60, -50, 8), "up-right");
  assert.equal(directionOf(-60, 50, 8), "down-left");
  assert.equal(directionOf(6, 6, 8), null);
});

test("the visible button takes priority over the angle when the preview is clamped", async () => {
  const {directionAt, directionOf} = await import("../src/marking-menu.js");
  const anchor = {x: 70, y: 100};
  const target = {
    dataset: {direction: "down"},
    getBoundingClientRect: () => ({left: 145, right: 245, top: 140, bottom: 180}),
  };
  assert.equal(directionOf(120, 55, 8), "down-right");
  assert.equal(directionAt(anchor, 120, 55, 8, [target], "down-right"), "down");
  assert.equal(directionAt(anchor, 120, 55, 8, [{...target, hidden: true}]), "down-right");
  assert.equal(directionOf(45, -100, 8), "up-right");
  assert.equal(directionOf(45, -100, 8, "up"), "up");
  assert.equal(directionOf(65, -100, 8, "up"), "up-right");
});

test("the shelf shares the trigger but keeps a separate four-direction layout", async () => {
  const {readMarkingMenu} = await import("../src/marking-menu.js");
  const values = {
    "sticky.markingMenu": {mode: 8, trigger: "middle", up: "pin"},
    "sticky.shelfMarkingMenu": {up: "list", left: "none", down: "restore", right: "pin"},
  };
  const storage = {getItem: key => JSON.stringify(values[key])};
  assert.deepEqual(readMarkingMenu(storage, true), {
    mode: 4, trigger: "middle", up: "list", right: "toggleStack", down: "restore", left: "none",
  });
  values["sticky.shelfMarkingMenu"].right = "none";
  assert.equal(readMarkingMenu(storage, true).right, "none");
  assert.equal(readMarkingMenu(storage).up, "pin");
});

test("a Windows release still selects once after the editor loses pointer capture", async () => {
  const {bindMarkingMenu} = await import("../src/marking-menu.js");
  const listeners = new Map();
  const actions = [];
  const armed = new Map();
  const buttons = ["up", "right", "down", "left", "up-right"].map(direction => ({
    dataset: {direction}, addEventListener() {},
    getBoundingClientRect: () => ({left: 0, right: 0, top: 0, bottom: 0}),
    classList: {toggle: (_, active) => armed.set(direction, active)},
  }));
  let release, preview, motion, trigger, cancelUntracked, nativeCancel;
  const opened = [];
  const openedSerial = [];
  const menu = {hidden: true, style: {}, classList: {add() {}, remove() {}}, querySelectorAll: () => buttons};
  bindMarkingMenu({
    document: {addEventListener: (type, listener) => listeners.set(type, listener)},
    window: {
      addEventListener: (type, listener) => listeners.set(type, listener),
      setTimeout: (callback, ms) => {
        if (ms === 140) preview = callback;
        if (ms === 60) cancelUntracked = callback;
      },
      clearTimeout() {},
      innerWidth: 400, innerHeight: 300,
    },
    menu,
    panel: {
      open: async (_menu, options) => {
        opened.push(options.preview);
        openedSerial.push(options.markingSerial);
        menu.hidden = false;
      },
      close: () => { menu.hidden = true; },
    },
    storage: {getItem: () => JSON.stringify({mode: 8, trigger, "up-right": "list"})},
    canOpen: () => true,
    available: action => !!action,
    execute: action => actions.push(action),
    trackPointer: () => new Promise(resolve => {
      release = result => resolve(Array.isArray(result) ? {released: result} : result);
    }),
    listenMotion: callback => { motion = callback; },
    listenCancel: callback => { nativeCancel = callback; },
  });
  listeners.get("pointerdown")({button: 2, altKey: true, pointerId: 3, clientX: 120, clientY: 60,
    preventDefault() {}, stopImmediatePropagation() {}});
  preview();
  assert.equal(menu.hidden, false);
  assert.deepEqual(opened, [true]);
  listeners.get("lostpointercapture")();
  motion([1, 65, -60]);
  assert.equal(armed.get("up-right"), true);
  listeners.get("pointerup")({button: 2, pointerId: 3, clientX: 120, clientY: 60,
    preventDefault() {}, stopImmediatePropagation() {}});
  assert.deepEqual(actions, []);
  release([65, -60]);
  await new Promise(resolve => setImmediate(resolve));
  listeners.get("pointerup")({button: 2, pointerId: 3});
  assert.deepEqual(actions, ["list"]);
  assert.equal(menu.hidden, true);
  assert.deepEqual(opened, [true]);

  const eventMethods = {preventDefault() {}, stopImmediatePropagation() {}};
  listeners.get("pointerdown")({...eventMethods, button: 2, altKey: true, pointerId: 3, clientX: 120, clientY: 60});
  listeners.get("mouseup")({...eventMethods, type: "mouseup", button: 2, altKey: true, clientX: 185, clientY: 0});
  assert.deepEqual(actions, ["list"]);
  listeners.get("keyup")({...eventMethods, key: "Alt"});
  release([65, -60]);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(actions, ["list", "list"]);

  listeners.get("pointerdown")({...eventMethods, button: 2, altKey: true, pointerId: 3, clientX: 120, clientY: 60});
  listeners.get("pointerup")({...eventMethods, type: "pointerup", button: 2, altKey: true, pointerId: 3, clientX: 120, clientY: 60});
  release(null);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(menu.hidden, false);
  assert.deepEqual(actions, ["list", "list"]);
  listeners.get("pointermove")({pointerId: 3, buttons: 0, clientX: 185, clientY: 0});
  assert.equal(armed.get("up-right"), true);
  listeners.get("keyup")({...eventMethods, key: "Alt"});
  assert.deepEqual(actions, ["list", "list"]);
  release([65, -60, false]);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(actions, ["list", "list", "list"]);
  assert.equal(menu.hidden, true);

  let consumed = false;
  const context = {button: 2, altKey: false, preventDefault() { consumed = true; }, stopImmediatePropagation() {}};
  listeners.get("contextmenu")(context);
  assert.equal(consumed, true, "the contextmenu for the gesture is swallowed even after Alt release");
  consumed = false;
  listeners.get("pointerdown")({button: 2, altKey: false});
  listeners.get("contextmenu")(context);
  assert.equal(consumed, false, "an ordinary right-click is independent of the previous gesture");

  listeners.get("pointerdown")({...eventMethods, button: 2, altKey: true, pointerId: 3, clientX: 120, clientY: 60});
  listeners.get("blur")();
  release([65, -60, true]);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(menu.hidden, true);
  assert.deepEqual(actions, ["list", "list", "list"], "switching windows cancels the gesture");

  const middle = {button: 1, pointerId: 4, clientX: 120, clientY: 60, ...eventMethods};
  consumed = false;
  listeners.get("pointerdown")({...middle, preventDefault() {consumed = true;}});
  assert.equal(consumed, false, "default mode keeps ordinary middle click");
  trigger = "middle";
  listeners.get("pointerdown")({...middle, preventDefault() {consumed = true;}});
  assert.equal(consumed, true);
  listeners.get("pointerup")({...middle, type: "pointerup", clientX: 185, clientY: 0});
  assert.deepEqual(actions, ["list", "list", "list", "list"]);
  consumed = false;
  listeners.get("auxclick")({...middle, preventDefault() {consumed = true;}});
  assert.equal(consumed, true, "no browser middle-click action after a marking gesture");

  listeners.get("pointerdown")(middle);
  preview();
  assert.equal(menu.hidden, false, "the preview remains visible during the hold");
  listeners.get("pointerup")({...middle, type: "pointerup", isTrusted: true});
  assert.equal(menu.hidden, false, "wait for the native release");
  release([0, 0, false]);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(opened.at(-1), true, "a stationary middle release does not open a clickable menu");
  assert.equal(menu.hidden, true);
  assert.deepEqual(actions, ["list", "list", "list", "list"]);

  listeners.get("pointerdown")(middle);
  listeners.get("pointerup")({...middle, type: "pointerup", isTrusted: true, clientX: 185, clientY: 0});
  release([0, 0, false]);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(actions, ["list", "list", "list", "list", "list"], "a captured flick wins over the late native anchor");

  listeners.get("pointerdown")(middle);
  preview();
  release(null);
  await new Promise(resolve => setImmediate(resolve));
  cancelUntracked();
  assert.equal(menu.hidden, true, "an untracked hold cannot leave a preview behind");

  listeners.get("pointerdown")(middle);
  release([0, 0, false]);
  await new Promise(resolve => setImmediate(resolve));
  listeners.get("pointerup")({...middle, type: "pointerup", isTrusted: true, clientX: 185, clientY: 0});
  assert.deepEqual(actions, ["list", "list", "list", "list", "list", "list"], "late DOM motion survives a stationary native release");

  trigger = "alt-right";
  const right = {...middle, button: 2, altKey: true};
  listeners.get("pointerdown")(right);
  preview();
  listeners.get("keyup")({...eventMethods, key: "Alt"});
  assert.equal(menu.hidden, false, "Alt alone can be released while right remains held");
  listeners.get("pointerup")({...right, type: "pointerup", altKey: false});
  release([0, 0, false]);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(menu.hidden, true, "releasing both closes the preview without a clickable popup");
  assert(opened.every(Boolean));

  listeners.get("pointerdown")(right);
  preview();
  listeners.get("pointermove")({pointerId: right.pointerId, clientX: 185, clientY: 0});
  listeners.get("keydown")({...eventMethods, key: "Escape", altKey: true});
  assert.equal(menu.hidden, true, "Escape closes the preview even with Alt held");
  release([65, -60, true]);
  listeners.get("pointerup")({...right, type: "pointerup", clientX: 185, clientY: 0});
  listeners.get("keyup")({...eventMethods, key: "Alt"});
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(actions.length, 6, "releasing after Escape cannot run the action");

  trigger = "middle";
  listeners.get("pointerdown")(middle);
  preview();
  release("cancelled");
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(menu.hidden, true, "Windows can cancel without a DOM keydown");
  listeners.get("pointerup")({...middle, type: "pointerup", clientX: 185, clientY: 0});
  assert.equal(actions.length, 6);

  trigger = "alt-right";
  listeners.get("pointerdown")(right);
  preview();
  const activeSerial = openedSerial.at(-1);
  nativeCancel(activeSerial - 1);
  assert.equal(menu.hidden, false, "an older Escape notification cannot close a new preview");
  nativeCancel(activeSerial);
  assert.equal(menu.hidden, true, "the native Escape notification dismisses the active preview");
  listeners.get("pointerup")({...right, type: "pointerup", clientX: 185, clientY: 0});
  release([65, -60, true]);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(actions.length, 6);

  const trustedRight = {...right, isTrusted: true};
  listeners.get("pointerdown")(trustedRight);
  preview();
  listeners.get("pointerup")({...trustedRight, type: "pointerup", clientX: 185, clientY: 0});
  listeners.get("keyup")({...eventMethods, key: "Alt"});
  assert.equal(actions.length, 6, "trusted right release waits for native validation");
  release("cancelled");
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(menu.hidden, true);
  assert.equal(actions.length, 6, "focus loss wins over a queued DOM release");

  listeners.get("pointerdown")(trustedRight);
  preview();
  release([65, -60, true]);
  await new Promise(resolve => setImmediate(resolve));
  listeners.get("keyup")({...eventMethods, key: "Alt"});
  assert.equal(actions.length, 6, "trusted Alt release waits for native validation");
  release("cancelled");
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(menu.hidden, true);
  assert.equal(actions.length, 6);
});
