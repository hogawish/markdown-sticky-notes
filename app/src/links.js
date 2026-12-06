// リンクの操作。文字を選んで右クリック →「リンクを貼る…」、リンクの上で右クリック → 開く・編集・外す・URLをコピー。
// 書き込むのは、Markdownの [文字](URL) だけ。
import { EditorView, ViewPlugin } from "@codemirror/view";
import { syntaxTree } from "@codemirror/language";
import { Facet } from "@codemirror/state";
import { editorMenuPanel } from "./note-panel.js";

const URL_RE = /\b(?:https?|codex|claude|slack|sticky-note):\/\/[^\s<>"'`)\]]*[^\s<>"'`)\].,;:!?]/gi;
const FILE_URL_RE = /\bfile:\/\/\/[a-z]:\/[^\s<>"'`)\]]*/gi;
const IS_URL = /^(?:https?|codex|claude|slack|sticky-note):\/\/\S+$/i;
const APP_LINK = /^(codex|claude|slack):/i;
const FILE_URL = /^file:\/\/\/[a-z]:\//i;
const DRIVE_PATH = /^[a-z]:[\\/][^\u0000-\u001f<>:"|?*]*$/i;
export const linkError = Facet.define({ combine: handlers => handlers[0] || (() => {}) });
export const linkSource = Facet.define({ combine: paths => paths[0] || null });

function fileUrl(text) {
  const path = text.trim().replace(/^"([^"]+)"$/, "$1");
  if (FILE_URL.test(path)) return path;
  if (!DRIVE_PATH.test(path)) return null;
  const segments = path.slice(3).split(/[\\/]/).map(segment =>
    encodeURIComponent(segment).replace(/[!'()]/g, char => "%" + char.charCodeAt(0).toString(16).toUpperCase()));
  return `file:///${path.slice(0, 2)}/${segments.join("/")}`;
}

export function* bareLinks(text) {
  const prefix = /^(?:[ \t]*)(?:(?:[-*+]|\d+[.)]|#{1,6}|>)\s+(?:\[(?: |x|X|>)\]\s+)?)?/.exec(text)[0];
  const rest = text.slice(prefix.length).trimEnd();
  if (DRIVE_PATH.test(rest)) {
    yield { index: prefix.length, label: rest, url: fileUrl(rest) };
    return;
  }
  for (const m of text.matchAll(/"([a-z]:[\\/][^"\r\n]*)"/gi)) {
    const url = fileUrl(m[1]);
    if (url) yield { index: m.index + 1, label: m[1], url };
  }
  for (const m of text.matchAll(URL_RE)) yield { index: m.index, label: m[0], url: m[0] };
  for (const m of text.matchAll(FILE_URL_RE)) yield { index: m.index, label: m[0], url: m[0] };
}

/** pos にあるリンク。[文字](URL) なら kind="md"、素のURLなら kind="bare"。無ければ null。 */
export function linkAt(state, pos) {
  for (const side of [1, -1]) {
    for (let n = syntaxTree(state).resolveInner(pos, side); n; n = n.parent) {
      if (n.name !== "Link") continue;
      const url = n.getChild("URL");
      const marks = n.getChildren("LinkMark");
      if (!url || marks.length < 2) break;
      return {
        kind: "md", from: n.from, to: n.to,
        label: state.sliceDoc(marks[0].to, marks[1].from).replace(/\\([\[\]])/g, "$1"),
        url: state.sliceDoc(url.from, url.to),
      };
    }
  }
  const line = state.doc.lineAt(pos);
  for (const m of bareLinks(line.text)) {
    const from = line.from + m.index;
    const to = from + m.label.length;
    if (pos >= from && pos <= to) return { kind: "bare", from, to, label: m.label, url: m.url };
  }
  return null;
}

/** 入力されたURLを整える。空なら null。スキームが無ければ https:// を付ける。 */
export function normalizeUrl(raw) {
  let s = String(raw || "").trim();
  if (!s) return null;
  s = fileUrl(s) ?? s;
  if (!/^[a-z][a-z0-9+.-]*:/i.test(s) && !/^(?:\.\/)?[^/\\]+\.md$/i.test(s)) s = "https://" + s;
  return s.replace(/\s/g, "%20").replace(/\(/g, "%28").replace(/\)/g, "%29");
}

export const mdLink = (label, url) => `[${label.replace(/([\[\]])/g, "\\$1")}](${url})`;

export async function openExternal(view, url) {
  try {
    if (fileUrl(url)) {
      await window.__TAURI__.core.invoke("reveal_file_link", { uri: normalizeUrl(url) });
    } else if (url.startsWith('sticky-note://') || /^(?:\.\/)?[^/\\:]+\.md$/i.test(url)) {
      await window.__TAURI__.core.invoke('open_note_link',{uri:url,source:view.state.facet(linkSource)});
    } else if (APP_LINK.test(url)) {
      await window.__TAURI__.core.invoke("open_app_link", { uri: url });
    } else if (/^https?:\/\//i.test(url)) {
      const opener = window.__TAURI__?.opener;
      if (opener) await opener.openUrl(url);
      else window.open(url, "_blank");
    } else {
      throw new Error("対応していないリンク形式です");
    }
  } catch (error) {
    view.state.facet(linkError)(`リンクを開けません: ${error.message || error}`);
  }
}

export const linkUI = ViewPlugin.fromClass(
  class {
    constructor(view) {
      this.view = view;
      this.menu = null;
      this.pop = null;
      this.onContext = (e) => this.contextMenu(e);
      this.onDocDown = (e) => {
        if (this.menu && !this.menu.contains(e.target)) this.closeMenu();
        if (this.pop && !this.pop.contains(e.target)) this.closePop(false);
      };
      this.onKey = (e) => {
        if (e.key !== "Escape") return;
        if (this.menu) { e.preventDefault(); this.closeMenu(); }
        else if (this.pop) { e.preventDefault(); this.closePop(true); }
      };
      view.dom.addEventListener("contextmenu", this.onContext);
      document.addEventListener("mousedown", this.onDocDown, true);
      document.addEventListener("keydown", this.onKey, true);
    }

    /** 右クリック: 文字を選んでいるか、リンクの上なら、専用のメニューを出す(それ以外は、標準のメニューのまま)。 */
    contextMenu(e) {
      if (e.shiftKey) return;
      const view = this.view;
      if ((this.menu && this.menu.contains(e.target)) || (this.pop && this.pop.contains(e.target))) return;
      const pos = view.posAtCoords({ x: e.clientX, y: e.clientY });
      if (pos == null) return;
      const sel = view.state.selection.main;
      const inSel = !sel.empty && pos >= sel.from && pos <= sel.to;
      const link = linkAt(view.state, pos);
      if (!inSel && !link) return;
      e.preventDefault();
      const items = [];
      if (link) {
        items.push(["open", "↗ リンクを開く", () => openExternal(view, link.url)]);
        items.push(["edit", "✎ リンクを編集…", () => this.openPop({ from: link.from, to: link.to, label: link.label, url: link.url })]);
        if (link.kind === "md") items.push(["unlink", "✕ リンクを外す", () => this.replace(link.from, link.to, link.label)]);
        items.push(["copy-url", "⧉ URLをコピー", button => button.ownerDocument.defaultView.navigator.clipboard.writeText(link.url)]);
      } else {
        const text = view.state.sliceDoc(sel.from, sel.to);
        if (!text.includes("\n")) items.push(["link", "🔗 リンクを貼る…", () => this.openPop({ from: sel.from, to: sel.to, label: text, url: "" })]);
      }
      if (inSel) {
        const snapshot = view.state.doc;
        const copy = button => button.ownerDocument.defaultView.navigator.clipboard.writeText(snapshot.sliceString(sel.from, sel.to));
        items.push(["cut", "切り取り", async button => {
          await copy(button);
          if (view.state.doc === snapshot) this.replace(sel.from, sel.to, "");
        }]);
        items.push(["copy", "コピー", copy]);
      }
      this.showMenu(items, e.clientX, e.clientY);
    }

    showMenu(items, x, y) {
      this.closeMenu();
      this.closePop(false);
      const view = this.view;
      const m = document.createElement("div");
      m.className = "cm-block-menu cm-ctx-menu";
      m.setAttribute("role", "menu");
      for (const [id, label, run] of items) {
        const b = document.createElement("button");
        b.type = "button";
        b.dataset.act = id;
        b.setAttribute("role", "menuitem");
        b.textContent = label;
        b.addEventListener("mousedown", (e) => e.preventDefault()); // 選択範囲を外さない
        b.addEventListener("click", async () => {
          try {
            if (id === "edit" || id === "link") {
              run(b);
            } else {
              await run(b);
              this.closeMenu();
            }
          } catch (error) {
            view.state.facet(linkError)(String(error));
          }
        });
        m.appendChild(b);
      }
      view.dom.appendChild(m);
      this.menu = m;
      const panel = view.state.facet(editorMenuPanel);
      if (panel) {
        void panel.open(m, {anchor: {x, y}, onClose: () => {
          this.menu = null;
          m.remove();
        }});
      } else this.place(m, x, y);
    }

    /** 入力欄の中に収まるように、(x, y) の近くへ置く。 */
    place(el, x, y) {
      const host = this.view.dom.getBoundingClientRect();
      el.style.maxHeight = `${Math.max(60, host.height - 8)}px`;
      const w = el.offsetWidth;
      const h = el.offsetHeight;
      const left = Math.max(2, Math.min(x - host.left, host.width - w - 4));
      let top = y - host.top + 2;
      if (top + h > host.height) top = Math.max(2, y - host.top - h - 2);
      el.style.left = `${left}px`;
      el.style.top = `${top}px`;
    }

    closeMenu() {
      const menu = this.menu;
      if (!menu) return;
      this.view.state.facet(editorMenuPanel)?.close(menu);
      menu.remove();
      this.menu = null;
    }

    replace(from, to, insert) {
      this.view.dispatch({ changes: { from, to, insert }, selection: { anchor: from + insert.length } });
      this.view.focus();
    }

    /** URLの入力欄を出す。target = { from, to, label, url }(from〜to を、[label](URL) に置き換える)。 */
    openPop(target) {
      this.closeMenu();
      this.closePop(false);
      const view = this.view;
      const pop = document.createElement("form");
      pop.className = "cm-link-pop";
      const input = document.createElement("input");
      input.type = "text";
      input.placeholder = "URL またはファイルパス";
      input.setAttribute("aria-label", "リンク先");
      input.spellcheck = false;
      input.value = target.url || "";
      const okBtn = document.createElement("button");
      okBtn.type = "submit";
      okBtn.textContent = "OK";
      const cancel = document.createElement("button");
      cancel.type = "button";
      cancel.textContent = "取消";
      cancel.addEventListener("click", () => this.closePop(true));
      pop.append(input, okBtn, cancel);
      pop.addEventListener("submit", (e) => {
        e.preventDefault();
        // 途中で文字が変わっていたら(外部の更新など)、貼らない
        if (view.state.sliceDoc(target.from, target.to) !== this.popSnapshot) { this.closePop(true); return; }
        const url = normalizeUrl(input.value);
        this.closePop(false);
        if (url) this.replace(target.from, target.to, mdLink(target.label, url));
        else view.focus();
      });
      this.popSnapshot = view.state.sliceDoc(target.from, target.to);
      view.dom.appendChild(pop);
      const c = view.coordsAtPos(target.from) || view.dom.getBoundingClientRect();
      this.pop = pop;
      const focusInput = () => { input.focus(); input.select(); };
      const panel = view.state.facet(editorMenuPanel);
      if (panel) {
        void panel.open(pop, {anchor: {x: c.left, y: c.bottom}, width: 324, mount: focusInput, onClose: () => {
          this.pop = null;
          pop.remove();
        }});
      } else {
        this.place(pop, c.left, c.bottom);
        focusInput();
      }
    }

    closePop(refocus) {
      if (!this.pop) return;
      const pop = this.pop;
      this.view.state.facet(editorMenuPanel)?.close(pop);
      pop.remove();
      this.pop = null;
      if (refocus) this.view.focus();
    }

    update(u) {
      if (u.docChanged) { this.closeMenu(); }
    }

    destroy() {
      this.closeMenu();
      this.closePop(false);
      this.view.dom.removeEventListener("contextmenu", this.onContext);
      document.removeEventListener("mousedown", this.onDocDown, true);
      document.removeEventListener("keydown", this.onKey, true);
    }
  },
);

/** Ctrl+K: 文字を選んでいれば、URLの入力欄を出す。リンクの中なら、編集。どちらでもなければ false(従来の動き)。 */
export function linkCommandUI(view) {
  const ui = view.plugin(linkUI);
  if (!ui) return false;
  const sel = view.state.selection.main;
  const link = linkAt(view.state, sel.head);
  if (link && sel.from >= link.from && sel.to <= link.to) {
    ui.openPop({ from: link.from, to: link.to, label: link.label, url: link.url });
    return true;
  }
  if (sel.empty) return false;
  const text = view.state.sliceDoc(sel.from, sel.to);
  if (text.includes("\n") || IS_URL.test(text.trim())) return false;
  ui.openPop({ from: sel.from, to: sel.to, label: text, url: "" });
  return true;
}

/** 文字を選んだ状態でURLを貼り付けると、その文字のリンクにする(Obsidian・Notionと同じ)。 */
export const pasteUrlAsLink = EditorView.domEventHandlers({
  paste(e, view) {
    const sel = view.state.selection.main;
    if (sel.empty || !e.clipboardData) return false;
    const url = e.clipboardData.getData("text/plain").trim();
    if (!IS_URL.test(url) && !fileUrl(url)) return false;
    const text = view.state.sliceDoc(sel.from, sel.to);
    if (text.includes("\n") || IS_URL.test(text.trim()) || linkAt(view.state, sel.from)) return false; // URLの置き換え・リンクの中は、普通の貼り付け
    e.preventDefault();
    const insert = mdLink(text, normalizeUrl(url));
    view.dispatch({ changes: { from: sel.from, to: sel.to, insert }, selection: { anchor: sel.from + insert.length }, userEvent: "input.paste" });
    return true;
  },
});
