import { Facet } from "@codemirror/state";

export const editorMenuPanel = Facet.define({ combine: panels => panels[0] });

export function createNotePanel(invoke, onError) {
  let popup;
  let active;
  let opening;
  let closing;
  let operations = Promise.resolve();

  function native(command, args, shouldRun = () => true) {
    operations = operations.catch(() => {}).then(() => shouldRun() ? invoke(command, args) : undefined);
    return operations;
  }

  function isOpen(element) {
    return !!active && (!element || active.element === element);
  }

  function hasFocus() {
    return invoke("note_panel_has_focus");
  }

  function close(element, { hide = true, focusNote } = {}) {
    if (!isOpen(element)) return;
    const current = active;
    active = null;
    current.observer?.disconnect();
    const wasInert = current.element.inert;
    if (current.keepFocus) current.element.inert = true;
    const restore = () => {
      current.home.replaceWith(current.element);
      for (const [extra, home] of current.extras) home.replaceWith(extra);
      current.element.hidden = current.hidden;
      if (current.keepFocus) current.element.inert = wasInert;
      if (current.popover !== null) current.element.setAttribute("popover", current.popover);
      current.onClose?.();
    };
    if ((current.centered || current.keepFocus) && hide) {
      // A queued native show may still be in flight. Keep its contents until
      // Windows confirms the window is hidden so it cannot flash empty.
      closing = native("hide_note_panel", {markingSerial: current.markingSerial}).catch(onError).finally(() => {
        closing = undefined;
        restore();
      });
      return closing;
    }
    restore();
    if (hide) return native("hide_note_panel", {focusNote}).catch(onError);
  }

  async function dismiss({ hide = true } = {}) {
    if (!active || active.dismissing) return false;
    const current = active;
    current.dismissing = true;
    try {
      if (current.onDismiss && await current.onDismiss() === false) {
        if (active === current) await current.focus();
        return false;
      }
      if (active === current) close(current.element, {hide});
      return true;
    } finally {
      current.dismissing = false;
    }
  }

  async function childDocument() {
    if (popup && !popup.closed) return popup.document;
    popup = window.open("about:blank", "sticky-note-panel", "popup");
    if (!popup) throw Error("メニューを開けませんでした");
    const doc = popup.document;
    doc.documentElement.lang = "ja";
    doc.title = "付箋メニュー";
    doc.body.className = "note-menu-panel";
    const sheet = doc.createElement("link");
    sheet.rel = "stylesheet";
    sheet.href = document.querySelector("link[rel=stylesheet]").href;
    await new Promise((resolve, reject) => {
      sheet.onload = resolve;
      sheet.onerror = () => reject(Error("メニューのスタイルを読み込めませんでした"));
      doc.head.append(sheet);
    });
    popup.addEventListener("blur", () => {
      const current = active;
      if (!current || current.preview) return;
      // Chromium's own select/color picker may briefly hold focus.
      setTimeout(async () => {
        if (active === current && !current.preview && performance.now() >= (current.dismissAfter ?? 0) &&
            !doc.hasFocus() && !doc.querySelector("select:open, input:open")) {
          if (current.keepFocus && await hasFocus().catch(() => false)) return;
          if (active !== current) return;
          void dismiss().catch(onError);
        }
      }, Math.max(40, (current.dismissAfter ?? 0) - performance.now() + 16));
    });
    doc.addEventListener("keydown", event => {
      if (event.key !== "Escape" || event.isComposing || event.keyCode === 229 ||
        doc.querySelector("select:open, input:open")) return;
      event.preventDefault();
      const confirmation = active?.extras.find(([extra]) => extra.open)?.[0];
      if (confirmation) confirmation.close();
      else void dismiss().catch(onError);
    });
    doc.addEventListener("contextmenu", event => {
      if (!event.target.closest("input, textarea")) event.preventDefault();
    });
    return doc;
  }

  function open(element, options) {
    if (closing) return closing.then(() => open(element, options));
    if (opening) return opening.then(() => open(element, options));
    if (!element.isConnected || options.isCurrent?.() === false) return Promise.resolve();
    if (isOpen(element)) {
      active.anchor = options.anchor;
      active.preview = !!options.preview;
      active.keepFocus = !!options.keepFocus;
      active.isCurrent = options.isCurrent;
      const current = active;
      return current.focus().then(geometry => {
        if (!geometry && active === current) close(element);
        return geometry;
      }).catch(onError);
    }
    opening = mountPanel(element, options).finally(() => { opening = undefined; });
    return opening;
  }

  async function mountPanel(element, { anchor, width = 252, extras = [], mount, onDismiss, onClose, centered, preview, keepFocus, isCurrent, markingSerial, markingAlt }) {
    try {
      if (active && !(await dismiss({hide: active.markingSerial !== undefined}))) return;
      if (closing) await closing;
      const doc = await childDocument();
      if (isCurrent?.() === false) return;
      const home = document.createComment("付箋メニュー");
      element.before(home);
      const popover = element.getAttribute("popover");
      if (popover !== null) element.removeAttribute("popover");
      const current = {
        element, home, popover, hidden: element.hidden, anchor, onDismiss, onClose, centered, isCurrent,
        preview: !!preview, keepFocus: !!keepFocus, markingSerial,
        extras: extras.map(extra => {
          const marker = document.createComment("確認");
          extra.before(marker);
          return [extra, marker];
        }),
      };
      active = current;
      element.hidden = false;
      doc.body.append(element, ...extras);
      mount?.();

      const position = focus => {
        if (active !== current) return Promise.resolve();
        const height = Math.ceil(element.getBoundingClientRect().height);
        return native("show_note_panel", {
          x: Math.round(current.anchor.x), y: Math.round(current.anchor.y), width, height, focus, centered, preview: current.preview,
          pixelRatio: window.devicePixelRatio, keepFocus: current.keepFocus, markingSerial, markingAlt,
        }, () => active === current && current.isCurrent?.() !== false);
      };
      current.focus = () => {
        // WebView2 can briefly return focus to the source window as the
        // opening button and its capture are released.
        if (centered && !current.preview) current.dismissAfter = performance.now() + 200;
        return position(!current.preview && !current.keepFocus);
      };
      // Size the wrapping controls at the final width before the first paint.
      doc.body.style.width = width + "px";
      const geometry = await current.focus();
      doc.body.style.width = "";
      if (active !== current) return;
      if (!geometry) {
        close(element);
        return;
      }
      // Marking menus have fixed bounds. Resizing a shown preview can re-raise it
      // while the release is promoting or closing it.
      if (!centered) {
        current.observer = new ResizeObserver(() => { void position(false).catch(onError); });
        current.observer.observe(element);
      }
      return geometry;
    } catch (error) {
      close(element);
      onError(error);
      if (!active) void native("hide_note_panel").catch(onError);
    }
  }

  return { open, close, isOpen, dismiss, hasFocus, getElement: id => popup && !popup.closed ? popup.document.getElementById(id) : null };
}
