import {EditorSelection} from "@codemirror/state";

const labels = {cut: "切り取り", copy: "コピー", paste: "貼り付け"};

export function isClipboardAction(action) {
  return Object.hasOwn(labels, action);
}

export function canUseClipboard(action, state) {
  if (action === "paste") return !state.readOnly;
  return (action === "copy" || !state.readOnly) && state.selection.ranges.some(range => !range.empty);
}

export async function useClipboard(action, view, target, menuClosed, setStatus) {
  const win = view.contentDOM.ownerDocument.defaultView;
  const {clipboard} = win.navigator;
  const stillEditingTarget = () => view.state.doc === target.doc && !view.composing && !view.state.readOnly;
  try {
    await menuClosed;
    if (view.composing) return;
    view.focus();
    if (action === "paste") {
      if (!stillEditingTarget()) throw Error("本文が変わりました");
      const items = await clipboard.read();
      const image = items.find(item => item.types.includes("image/png"));
      const text = items.find(item => item.types.includes("text/plain"));
      if (!image && !text) return;
      const data = new win.DataTransfer();
      if (image) {
        const blob = await image.getType("image/png");
        data.items.add(new win.File([blob], "clipboard.png", {type: blob.type}));
      } else {
        data.setData("text/plain", await (await text.getType("text/plain")).text());
      }
      if (!stillEditingTarget()) throw Error("本文が変わりました");
      view.dispatch({selection: target.selection});
      // Reuse the editor's regular paste handlers for Markdown links, images
      // and text, including undo and the existing attachment save workflow.
      view.contentDOM.dispatchEvent(new win.ClipboardEvent("paste", {clipboardData: data, bubbles: true, cancelable: true}));
      return;
    }

    const text = target.selection.ranges.filter(range => !range.empty)
      .map(range => target.sliceDoc(range.from, range.to)).join(target.lineBreak);
    if (action === "cut" && !stillEditingTarget()) throw Error("本文が変わりました");
    await clipboard.writeText(text);
    if (action === "cut") {
      if (!stillEditingTarget()) throw Error("本文が変わりました");
      view.dispatch({selection: target.selection});
      const deletion = view.state.changeByRange(range => ({
        changes: {from: range.from, to: range.to},
        range: EditorSelection.cursor(range.from),
      }));
      view.dispatch({...deletion, scrollIntoView: true, userEvent: "delete.cut"});
    }
  } catch (error) {
    setStatus(labels[action] + "できません: " + error.message);
  }
}
