const test = require("node:test");
const assert = require("node:assert/strict");

test("four-direction layouts retain their settings and offer diagonal defaults in eight-direction mode", async () => {
  const {directionOf, readMarkingMenu} = await import("../src/marking-menu.js");
  const layout = readMarkingMenu({getItem: () => JSON.stringify({right: "color"})});
  assert.equal(layout.mode, 4);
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
  let release, preview, motion, opened = 0;
  const menu = {hidden: true, style: {}, classList: {add() {}, remove() {}}, querySelectorAll: () => buttons};
  bindMarkingMenu({
    document: {addEventListener: (type, listener) => listeners.set(type, listener)},
    window: {
      addEventListener: (type, listener) => listeners.set(type, listener),
      setTimeout: (callback, ms) => { if (ms === 140) preview = callback; },
      clearTimeout() {},
      innerWidth: 400, innerHeight: 300,
    },
    menu,
    panel: {open: async () => { opened++; }, close() {}},
    storage: {getItem: () => JSON.stringify({mode: 8, "up-right": "list"})},
    canOpen: () => true,
    available: action => !!action,
    execute: action => actions.push(action),
    trackPointer: () => new Promise(resolve => { release = resolve; }),
    listenMotion: callback => { motion = callback; },
  });
  listeners.get("pointerdown")({button: 2, altKey: true, pointerId: 3, clientX: 120, clientY: 60,
    preventDefault() {}, stopImmediatePropagation() {}});
  preview();
  assert.equal(menu.hidden, false);
  assert.equal(opened, 0);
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
  assert.equal(opened, 0);

  const eventMethods = {preventDefault() {}, stopImmediatePropagation() {}};
  listeners.get("pointerdown")({...eventMethods, button: 2, altKey: true, pointerId: 3, clientX: 120, clientY: 60});
  listeners.get("mouseup")({...eventMethods, type: "mouseup", button: 2, altKey: true, clientX: 185, clientY: 0});
  assert.deepEqual(actions, ["list", "list"]);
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
  assert.deepEqual(actions, ["list", "list", "list"]);
  assert.equal(menu.hidden, true);
  release([65, -60, false]);
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(actions, ["list", "list", "list"]);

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
});
