import {EditorView, WidgetType} from "@codemirror/view";
import {Annotation} from "@codemirror/state";
import {ensureSyntaxTree} from "@codemirror/language";
import {isolateHistory} from "@codemirror/commands";
import {imagePreview} from "./live-preview.js";

function pngData(blob) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result.split(",")[1]);
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(blob);
  });
}

export function noteImages({invoke, setStatus, canPaste, pasteImage, readImage = relative => invoke("read_image", {relative})}) {
  const openLinks = new Set();
  const viewerUpdate = Annotation.define();

  function linkedImage(state, {from, to, markdown, removed}) {
    if (removed || state.sliceDoc(from, to) !== markdown) return false;
    const tree = ensureSyntaxTree(state, to, 100);
    for (let node = tree?.resolveInner(from, 1); node; node = node.parent) {
      if (node.name === "Image" && node.from === from && node.to === to) return true;
    }
    return false;
  }

  async function saveViewerLink(view, link, alt, {viewer, attempt, relative}) {
    let error = null;
    try {
      if (!canPaste()) throw Error("付箋が別の操作中です。もう一度保存してください");
      if (!linkedImage(view.state, link)) {
        throw Error("元の画像リンクが変更されました");
      }
      const result = await pasteImage(() => {
        const {from, to, markdown} = link;
        const insert = `![${alt}](${relative})`;
        if (insert === markdown) return;
        view.dispatch({
          changes: {from, to, insert},
          annotations: [isolateHistory.of("full"), viewerUpdate.of(link)],
          userEvent: "input",
        });
        link.to = from + insert.length;
        link.markdown = insert;
      });
      if (!result) throw Error("付箋への保存を確認できません。付箋のメッセージを確認してください");
      if (!linkedImage(view.state, link)) throw Error("保存中に画像リンクが変更されました");
    } catch (cause) {
      error = cause.message ?? String(cause);
    }
    await invoke("finish_viewer_annotation", {viewer, attempt, error});
  }

  class Thumbnail extends WidgetType {
    constructor(relative, alt, from) {
      super();
      this.relative = relative;
      this.alt = alt;
      this.from = from;
      this.markdown = `![${alt}](${relative})`;
    }
    eq(other) {
      return this.relative === other.relative && this.alt === other.alt && this.from === other.from;
    }
    toDOM(view) {
      const wrapper = document.createElement("span");
      wrapper.className = "note-image";
      const thumbnail = document.createElement("img");
      thumbnail.alt = this.alt || "添付画像";
      readImage(this.relative).then(bytes => {
        if (wrapper.dataset.disposed) return;
        const src = URL.createObjectURL(new Blob([bytes], {type: "image/png"}));
        wrapper.dataset.imageUrl = src;
        thumbnail.src = src;
      }).catch(() => {
        if (!wrapper.dataset.disposed && view.state.readOnly) wrapper.textContent = "画像を読み込めません";
      });
      if (view.state.readOnly) {
        thumbnail.addEventListener("load", () => view.requestMeasure());
        wrapper.append(thumbnail);
        return wrapper;
      }
      const enlarge = document.createElement("button");
      enlarge.type = "button";
      enlarge.textContent = this.alt || this.relative.split("/").at(-1);
      enlarge.title = "画像を拡大";
      enlarge.disabled = true;
      const edit = document.createElement("button");
      edit.type = "button";
      edit.textContent = "✎";
      edit.title = "画像リンクを編集";
      edit.addEventListener("click", () => {
        view.dispatch({selection: {anchor: this.from}});
        view.focus();
      });
      const remove = document.createElement("button");
      remove.type = "button";
      remove.textContent = "×";
      remove.title = "付箋から画像を外す";
      remove.setAttribute("aria-label", remove.title);
      remove.addEventListener("click", () => {
        if (!canPaste()) return;
        const to = this.from + this.markdown.length;
        if (view.state.sliceDoc(this.from, to) !== this.markdown) return;
        const line = view.state.doc.lineAt(this.from);
        const wholeLine = line.text.trim() === this.markdown;
        const from = wholeLine ? line.from : this.from;
        const end = wholeLine ? Math.min(line.to + 1, view.state.doc.length) : to;
        view.dispatch({
          changes: {from, to: end}, selection: {anchor: from},
          userEvent: "delete", annotations: isolateHistory.of("full"),
        });
        view.focus();
      });
      wrapper.append(enlarge, edit, remove);
      thumbnail.addEventListener("load", () => {
        enlarge.replaceChildren(thumbnail);
        enlarge.disabled = false;
        view.requestMeasure();
      });
      enlarge.addEventListener("click", async () => {
        const link = {from: this.from, to: this.from + this.markdown.length, markdown: this.markdown};
        if (view.state.sliceDoc(link.from, link.to) !== link.markdown) return;
        enlarge.disabled = true;
        openLinks.add(link);
        try {
          const channel = new window.__TAURI__.core.Channel();
          channel.onmessage = request => {
            void saveViewerLink(view, link, this.alt, request).catch(error => setStatus(String(error)));
          };
          await invoke("open_image_viewer", {relative: this.relative, onSave: channel});
        } catch (error) {
          setStatus("画像を開けません: " + error);
        } finally {
          openLinks.delete(link);
          enlarge.disabled = false;
        }
      });
      return wrapper;
    }
    destroy(wrapper) {
      wrapper.dataset.disposed = "true";
      if (wrapper.dataset.imageUrl) URL.revokeObjectURL(wrapper.dataset.imageUrl);
    }
  }

  return [
    imagePreview.of((relative, alt, from) => new Thumbnail(relative, alt, from)),
    EditorView.updateListener.of(update => {
      if (!update.docChanged || !openLinks.size) return;
      for (const transaction of update.transactions) {
        const {changes} = transaction;
        if (changes.empty) continue;
        const own = transaction.annotation(viewerUpdate);
        for (const link of openLinks) {
          if (link.removed || link === own) continue;
          changes.iterChangedRanges((from, to) => {
            if (from < link.to && to > link.from) link.removed = true;
          });
          link.from = changes.mapPos(link.from, 1);
          link.to = changes.mapPos(link.to, -1);
        }
      }
    }),
    EditorView.domEventHandlers({
      paste(event, view) {
        const file = Array.from(event.clipboardData?.files ?? []).find(item => item.type === "image/png");
        if (!file || view.state.readOnly) return false;
        if (!canPaste()) return true;
        const {from, to} = view.state.selection.main;
        const originalDoc = view.state.doc;
        pasteImage(async () => {
          if (file.size > 16 * 1024 * 1024) throw Error("画像は16 MiBまでです");
          const relative = await invoke("save_image", {data: await pngData(file)});
          if (view.state.doc !== originalDoc) throw Error("貼り付け中に本文が変わりました。もう一度貼り付けてください");
          const insert = `![添付画像](${relative})\n`;
          view.dispatch({changes: {from, to, insert}, selection: {anchor: from + insert.length}, userEvent: "input.paste"});
          setStatus("画像を貼り付けました");
        });
        return true;
      },
    }),
  ];
}
