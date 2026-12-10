import { Decoration, EditorView, ViewPlugin } from "@codemirror/view";
import { keymap } from "@codemirror/view";
import { EditorState, Prec, Transaction } from "@codemirror/state";
import { isolateHistory } from "@codemirror/commands";
import { livePreviewFlag } from "./live-preview.js";
import { fenceRange, fenceRanges } from "./block-model.js";

export const BLOCK_BACKGROUNDS = [
  ["none", "なし", "transparent"], ["gray", "グレー", "#e8e7e4"],
  ["brown", "ブラウン", "#eee0d5"], ["orange", "オレンジ", "#ffe4ca"],
  ["yellow", "黄色", "#fff0b3"], ["green", "緑", "#dcebdc"],
  ["blue", "青", "#dce9f7"], ["purple", "紫", "#eadff4"],
  ["pink", "ピンク", "#f5ddea"], ["red", "赤", "#f7dcd8"],
];
const colors = new Map(BLOCK_BACKGROUNDS);
const marker = / ?<!-- sticky-bg:([a-z]+) -->$/;
export function blockBackground(text) {
  const m = marker.exec(text);
  return m && colors.has(m[1]) && m[1] !== "none" ? { name: m[1], from: m.index } : null;
}
export function withBlockBackground(text, name) {
  if (!colors.has(name)) return text;
  const old = blockBackground(text);
  const body = old ? text.slice(0, old.from) : text;
  return body + (name === "none" ? "" : ` <!-- sticky-bg:${name} -->`);
}
function* colorableLines(lines, first = 0, last = lines.length - 1) {
  for (const [start, end] of fenceRanges(lines)) {
    if (start > last) break;
    while (first < start) yield first++;
    first = Math.max(first, end + 1);
  }
  while (first <= last) yield first++;
}

function* backgroundTargets(doc, first, last) {
  const lines = doc.toString().split("\n");
  for (const i of colorableLines(lines, first - 1, last - 1)) {
    if (first === last || lines[i].trim()) yield doc.line(i + 1);
  }
}

export function selectedBlockBackground(doc, first, last) {
  let common;
  for (const line of backgroundTargets(doc, first, last)) {
    const color = blockBackground(line.text)?.name ?? "none";
    if (common !== undefined && common !== color) return null;
    common = color;
  }
  return common ?? null;
}

export function setBlockBackground(view, first, name, last = first) {
  if (!colors.has(name)) return;
  const {state} = view;
  const changes = [];
  for (const line of backgroundTargets(state.doc, first, last)) {
    const bg = blockBackground(line.text);
    if ((bg?.name ?? "none") === name) continue;
    changes.push({
      from: line.from + (bg?.from ?? line.length),
      to: line.to,
      insert: name === "none" ? "" : ` <!-- sticky-bg:${name} -->`,
    });
  }
  if (!changes.length) return;
  const selection = first === last
    ? {anchor: Math.min(state.selection.main.head, changes[0].from)}
    : undefined;
  view.dispatch({changes, selection, annotations: isolateHistory.of("full"), userEvent: "input.background"});
}
function decorate(view) {
  const ranges = [], hidden = [];
  const lines = view.state.doc.toString().split("\n");
  for (const i of colorableLines(lines)) {
    const bg=blockBackground(lines[i]);
    if (!bg) continue;
    const line=view.state.doc.line(i+1);
    const hex=BLOCK_BACKGROUNDS.find(c=>c[0]===bg.name)[2];
    ranges.push(Decoration.line({attributes:{style:`background-color:${hex};color:#222;border-radius:3px`}}).range(line.from));
    if (view.state.facet(livePreviewFlag)) hidden.push(Decoration.replace({}).range(line.from+bg.from,line.to));
  }
  return {all:Decoration.set([...ranges,...hidden],true), hidden:Decoration.set(hidden,true)};
}
const plugin=ViewPlugin.fromClass(class {
  constructor(view){Object.assign(this,decorate(view));}
  update(u){if(u.docChanged || u.state.facet(livePreviewFlag)!==u.startState.facet(livePreviewFlag)) Object.assign(this,decorate(u.view));}
},{decorations:v=>v.all,provide:p=>EditorView.atomicRanges.of(v=>v.plugin(p)?.hidden ?? Decoration.none)});

// Enter splits the visible text; the stored suffix stays on the original block.
export const keepBackgroundOnSplit = EditorState.transactionFilter.of(tr => {
  if (!tr.docChanged || tr.annotation(Transaction.userEvent) !== "input") return tr;
  const {doc} = tr.startState;
  const changes = [];
  tr.changes.iterChanges((from, to, nextFrom, _nextTo, inserted) => {
    if (inserted.lines === 1) return;
    const line = doc.lineAt(from);
    const bg = blockBackground(line.text);
    if (!bg) return;
    const suffix = line.text.slice(bg.from);
    // CodeMirror may trim the delimiter space while inserting the newline.
    if (to > line.to - suffix.trimStart().length) return;
    if (fenceRange(doc.toString().split("\n"), line.number - 1)) return;
    const original = tr.newDoc.lineAt(nextFrom);
    const survivingFrom = Math.max(to, line.from + bg.from);
    const suffixFrom = tr.changes.mapPos(survivingFrom, 1);
    const suffixTo = tr.changes.mapPos(line.to, -1);
    if (!original.text.trim() || suffixFrom <= original.to
        || tr.newDoc.sliceString(suffixFrom, suffixTo) !== doc.sliceString(survivingFrom, line.to)) return;
    changes.push({from: original.to, insert: suffix}, {from: suffixFrom, to: suffixTo});
  });
  return changes.length ? [tr, {changes, sequential: true}] : tr;
});

// Joining lines with Backspace/Delete must not strand a hidden suffix in the body.
export const normalizeBackgrounds=EditorState.transactionFilter.of(tr=>{
  if(!tr.docChanged) return tr;
  const lines=tr.newDoc.toString().split("\n"), changes=[];
  for (const i of colorableLines(lines)) {
    if(!lines[i].includes('<!-- sticky-bg:')) continue;
    let color=null;
    const body=lines[i].replace(/ ?<!-- sticky-bg:([a-z]+) -->/g,(text,name)=>{
      if(!colors.has(name) || name==='none')return text;
      color=name;return '';
    });
    if(!color)continue;
    const insert=withBlockBackground(body,color),line=tr.newDoc.line(i+1);
    if(insert!==line.text){
      for(const m of line.text.matchAll(/ ?<!-- sticky-bg:([a-z]+) -->/g)){
        if(colors.has(m[1]) && m[1]!=='none')changes.push({from:line.from+m.index,to:line.from+m.index+m[0].length,insert:''});
      }
      changes.push({from:line.to,insert:` <!-- sticky-bg:${color} -->`});
    }
  }
  return changes.length ? [tr,{changes,sequential:true}] : tr;
});
export const blockBackgrounds=[plugin,normalizeBackgrounds,keepBackgroundOnSplit,Prec.highest(keymap.of([{key:"Enter",run(view){
  const sel=view.state.selection.main;
  if(!sel.empty || !view.state.facet(livePreviewFlag)) return false;
  const line=view.state.doc.lineAt(sel.head),bg=blockBackground(line.text);
  // At the visible end, the new line starts after the hidden suffix.
  if(bg && sel.head===line.from+bg.from) view.dispatch({selection:{anchor:line.to}});
  return false;
}}]))];
