// Windows/WebView2 smoke test of the block menu and the common transfer CLI.
const fs = require("node:fs");
const path = require("node:path");
const assert = require("node:assert/strict");
const {spawn} = require("node:child_process");
const {createHash} = require("node:crypto");
const {once} = require("node:events");
const root = path.join(process.env.STICKY_TEST_RUNS || require("node:os").tmpdir(), "block-transfer-smoke-" + Date.now());
const exe = path.resolve(process.argv[2]);
const delay = ms => new Promise(resolve => setTimeout(resolve, ms));
const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2ioAAAAASUVORK5CYII=", "base64");
const sourceBody = "# Source\n- Parent <!-- sticky-bg:blue -->\n  - Child\n  ![](attachments/test.png)\n- Second\nTail";
const block = "- Parent <!-- sticky-bg:blue -->\n  - Child\n  ![](attachments/test.png)\n- Second";
const read = file => fs.readFileSync(file, "utf8");
async function until(test, description) {
  for (let i = 0; i < 150; i++) {
    const result = await test();
    if (result) return result;
    await delay(100);
  }
  throw Error("Timed out: " + description);
}
async function tabs() {
  try { return await (await fetch("http://127.0.0.1:18294/json/list")).json(); }
  catch { return []; }
}
async function connect(target) {
  const ws = new WebSocket(target.webSocketDebuggerUrl);
  await once(ws, "open");
  let sequence = 0;
  const pending = new Map();
  ws.addEventListener("message", event => {
    const response = JSON.parse(event.data);
    const waiter = pending.get(response.id);
    if (!waiter) return;
    pending.delete(response.id);
    clearTimeout(waiter.timer);
    response.error ? waiter.reject(Error(JSON.stringify(response.error))) : waiter.resolve(response.result);
  });
  function call(method, params) {
    const id = ++sequence;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(Error("CDP timeout: " + method)), 20000);
      pending.set(id, {resolve, reject, timer});
      ws.send(JSON.stringify({id, method, params}));
    });
  }
  return {
    call, close: () => ws.close(),
    async evaluate(expression) {
      const result = await call("Runtime.evaluate", {expression, returnByValue: true, awaitPromise: true});
      if (result.exceptionDetails) throw Error(JSON.stringify(result.exceptionDetails));
      return result.result.value;
    },
  };
}
function fixture(name) {
  const dir = path.join(root, name), notes = path.join(dir, "notes"), other = path.join(dir, "other");
  const config = path.join(dir, "config");
  fs.mkdirSync(path.join(notes, "attachments"), {recursive: true});
  fs.mkdirSync(other); fs.mkdirSync(config);
  const source = path.join(notes, "source.md"), target = path.join(other, "target.md");
  fs.writeFileSync(source, "---\nid: source\n---\n" + sourceBody);
  fs.writeFileSync(target, "---\nid: target\n---\n# Target");
  fs.writeFileSync(path.join(notes, "attachments", "test.png"), png);
  fs.writeFileSync(path.join(config, "config.json"), JSON.stringify({folders: [{path: notes, label: "Source folder"}, {path: other, label: "Target folder"}]}));
  const env = {...process.env, STICKY_CONFIG_DIR: config, STICKY_NO_SINGLE: "1",
    WEBVIEW2_USER_DATA_FOLDER: path.join(dir, "webview"),
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-port=18294 --remote-debugging-address=127.0.0.1"};
  return {source, target, config, notes, other, dir, env};
}
async function click(page, point, modifiers = 0) {
  await page.call("Input.dispatchMouseEvent", {type: "mouseMoved", ...point, modifiers});
  for (const type of ["mousePressed", "mouseReleased"]) {
    await page.call("Input.dispatchMouseEvent", {type, ...point, modifiers, button: "left", clickCount: 1});
  }
}
async function handle(page, line, modifiers = 0) {
  const point = await page.evaluate(`(() => {
    const r = document.querySelectorAll(".cm-content .cm-line")[${line - 1}].getBoundingClientRect();
    return {x:r.left+10,y:(r.top+r.bottom)/2};
  })()`);
  await page.call("Input.dispatchMouseEvent", {type:"mouseMoved",...point,modifiers});
  const grip = await page.evaluate(`(() => {
    const r = document.querySelector('.cm-block-handle[data-line="${line}"]:not([hidden])').getBoundingClientRect();
    return {x:(r.left+r.right)/2,y:(r.top+r.bottom)/2};
  })()`);
  await click(page, grip, modifiers);
}
async function button(page, selector) {
  const point = await until(() => page.evaluate(`(() => {
    const el = document.querySelector(${JSON.stringify(selector)});
    if (!el) return null;
    const r = el.getBoundingClientRect();
    return {x:(r.left+r.right)/2,y:(r.top+r.bottom)/2};
  })()`), selector);
  await click(page, point);
}
async function ui() {
  const f = fixture("ui");
  const app = spawn(exe, [], {windowsHide:true,env:f.env});
  const opened = [];
  try {
    const list = await connect(await until(async () => (await tabs()).find(t => new URL(t.url).pathname === "/" || t.url.endsWith("/index.html")), "list"));
    opened.push(list);
    async function open(file, title) {
      const before = new Set((await tabs()).map(t => t.id));
      await list.evaluate(`window.__TAURI__.core.invoke("open_note_window",{path:${JSON.stringify(file)}})`);
      const page = await connect(await until(async () => (await tabs()).find(t => t.url.endsWith("/note.html") && !before.has(t.id)), title));
      opened.push(page);
      await until(() => page.evaluate(`window.__stickyEditor?.getText().startsWith(${JSON.stringify(title)})`), "editor initialized");
      return page;
    }
    const target = await open(f.target, "# Target");
    const source = await open(f.source, "# Source");
    await source.evaluate("window.__stickyEditor.view.dispatch({selection:{anchor:window.__stickyEditor.view.state.doc.line(2).from,head:window.__stickyEditor.view.state.doc.line(5).to}})");
    await handle(source, 2);
    const popup = await connect(await until(async () => (await tabs()).find(t => t.url === "about:blank"), "block menu popup"));
    opened.push(popup);
    await button(popup, '[data-transfer="copy"]');
    await until(() => popup.evaluate('!!document.querySelector("#block-transfer-targets button")'), "target picker");
    // The destination draft has not been saved yet when it is selected.
    await target.evaluate('window.__stickyEditor.view.dispatch({changes:{from:window.__stickyEditor.view.state.doc.length,insert:"\\nDraft"}})');
    await button(popup, "#block-transfer-targets button");
    await until(() => target.evaluate('window.__stickyEditor.getText().includes("![](attachments/test.png)")'), "destination editor refreshed");
    assert.equal(read(f.source), "---\nid: source\n---\n" + sourceBody);
    assert(read(f.target).includes("# Target\nDraft\n\n" + block));
    assert.deepEqual(fs.readFileSync(path.join(f.other, "attachments", "test.png")), png);
    assert.equal(await target.evaluate("document.body.inert"), false);
    // Move a parent alone: its descendants, including the image, come along.
    await list.evaluate(`window.__TAURI__.core.invoke("open_note_window",{path:${JSON.stringify(f.source)}})`);
    await source.evaluate("window.__stickyEditor.view.dispatch({selection:{anchor:0}})");
    await handle(source, 2);
    await button(popup, '[data-transfer="move"]');
    await button(popup, "#new-block-note");
    await until(() => source.evaluate('window.__stickyEditor.getText() === "# Source\\n- Second\\nTail"'), "source editor refreshed");
    const newNote = await until(() => fs.readdirSync(f.notes).find(name => name.endsWith(".md") && name !== "source.md"), "new note");
    assert(read(path.join(f.notes,newNote)).includes("- Parent <!-- sticky-bg:blue -->\n  - Child\n  ![](attachments/test.png)"));
    assert.equal(await source.evaluate("document.body.inert"), false);
    console.log("UI: range copy to open existing note, draft preserved, cross-folder PNG copied; move parent and children to new note");
    await list.evaluate('void window.__TAURI__.core.invoke("quit_app")');
  } finally {
    for (const page of opened) page.close();
    if (app.exitCode === null) {
      const exited = once(app, "exit");
      await Promise.race([exited, delay(2000)]);
      if (app.exitCode === null) { app.kill(); await exited; }
    }
  }
}
async function cli() {
  const f = fixture("cli");
  const resultPath = path.join(f.dir, "result.json");
  const revision = createHash("sha256").update(fs.readFileSync(f.source)).digest("hex");
  const app = spawn(exe, ["transfer",f.source,"--lines","2:5","--to",f.target,"--move","--revision",revision,"--result",resultPath], {windowsHide:true,env:f.env});
  try {
    const result = await until(() => fs.existsSync(resultPath) && JSON.parse(read(resultPath)), "CLI result");
    assert.equal(result.ok,true,JSON.stringify(result));
    assert.equal(result.moved,true);
    assert(read(f.target).includes(block));
    assert(read(f.source).endsWith("# Source\nTail"));
    assert.deepEqual(fs.readFileSync(path.join(f.other,"attachments","test.png")),png);
    console.log("CLI: exact revision, range move, source and destination files and PNG verified");
  } finally {
    if (app.exitCode === null) { const exited = once(app,"exit"); app.kill(); await exited; }
  }
}
async function failedCli(name, revision, missingImage) {
  const f = fixture(name);
  const resultPath = path.join(f.dir, "result.json");
  const beforeSource = read(f.source), beforeTarget = read(f.target);
  if (missingImage) fs.unlinkSync(path.join(f.notes,"attachments","test.png"));
  const args = ["transfer",f.source,"--lines","2:5","--to",f.target,"--move","--result",resultPath];
  if (revision) args.push("--revision",revision);
  const app = spawn(exe,args,{windowsHide:true,env:f.env});
  try {
    const result = await until(() => fs.existsSync(resultPath) && JSON.parse(read(resultPath)), "failed CLI result");
    assert.equal(result.ok,false,JSON.stringify(result));
    assert.equal(read(f.source),beforeSource);
    assert.equal(read(f.target),beforeTarget);
    console.log("CLI: " + name + " leaves both Markdown files unchanged");
  } finally {
    if (app.exitCode === null) { const exited = once(app,"exit"); app.kill(); await exited; }
  }
}
(async () => {
  await ui();
  await cli();
  await failedCli("stale-revision", "0".repeat(64), false);
  await failedCli("missing-image", null, true);
})().catch(error => {console.error(error);process.exitCode=1;});
