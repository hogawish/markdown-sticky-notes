const test = require("node:test");
const assert = require("node:assert/strict");
const {EditorState} = require("@codemirror/state");

function note(clipboard) {
  const win = {
    navigator: {clipboard},
    File,
    DataTransfer: class {
      items = {add: file => { this.files = [file]; }};
      setData(type, value) { this[type] = value; }
    },
    ClipboardEvent: class {
      constructor(type, options) { Object.assign(this, {type}, options); }
    },
  };
  const events = [];
  const statuses = [];
  const view = {
    state: EditorState.create({doc: "first second", selection: {anchor: 6, head: 12}}),
    contentDOM: {
      ownerDocument: {defaultView: win},
      dispatchEvent(event) { events.push({event, selection: view.state.selection}); },
    },
    focus() {},
    dispatch(spec) { this.state = this.state.update(spec).state; },
  };
  return {view, events, statuses, setStatus: message => statuses.push(message)};
}

test("cut deletes the saved selection only after it is on the clipboard", async () => {
  const {useClipboard} = await import("../src/note-clipboard.js");
  const writes = [];
  const {view, setStatus, statuses} = note({
    async writeText(text) {
      if (!writes.length) { writes.push(text); throw Error("denied"); }
      writes.push(text);
    },
  });
  const target = view.state;
  await useClipboard("cut", view, target, undefined, setStatus);
  assert.equal(view.state.doc.toString(), "first second");
  assert.match(statuses[0], /denied/);
  view.dispatch({selection: {anchor: 0}});
  await useClipboard("copy", view, target, undefined, setStatus);
  assert.equal(view.state.doc.toString(), "first second");
  await useClipboard("cut", view, target, undefined, setStatus);
  assert.equal(view.state.doc.toString(), "first ");
  assert.deepEqual(writes, ["second", "second", "second"]);
});

test("paste sends link text or a PNG to the regular paste handlers at the saved selection", async () => {
  const {useClipboard} = await import("../src/note-clipboard.js");
  const url = "https://example.slack.com/archives/C123/p123";
  let type = "text/plain";
  const {view, events, setStatus, statuses} = note({
    async read() { return [{types: [type], getType: async () => new Blob([url], {type})}]; },
  });
  const target = view.state;
  view.dispatch({selection: {anchor: 0}});
  await useClipboard("paste", view, target, undefined, setStatus);
  assert(events[0].selection.eq(target.selection));
  assert.equal(events[0].event.clipboardData["text/plain"], url);
  type = "image/png";
  await useClipboard("paste", view, target, undefined, setStatus);
  assert.equal(events[1].event.clipboardData.files[0].type, "image/png");
  assert.deepEqual(statuses, []);
});

test("paste does not overwrite a newer edit while the clipboard read is in flight", async () => {
  const {useClipboard} = await import("../src/note-clipboard.js");
  const {view, events, setStatus, statuses} = note({
    async read() {
      view.dispatch({changes: {from: 0, insert: "new "}});
      return [{types: ["text/plain"], getType: async () => new Blob(["paste"])}];
    },
  });
  await useClipboard("paste", view, view.state, undefined, setStatus);
  assert.equal(view.state.doc.toString(), "new first second");
  assert.deepEqual(events, []);
  assert.match(statuses[0], /本文が変わりました/);
});
