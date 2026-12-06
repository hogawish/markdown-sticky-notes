const {core, window: windows} = window.__TAURI__;
const image = document.querySelector("img");
const viewport = document.querySelector("main");
const canvas = document.querySelector("canvas");
const context = canvas.getContext("2d");
const size = document.getElementById("image-size");
const dimensions = document.getElementById("dimensions");
const draw = document.getElementById("draw");
const tools = document.getElementById("drawing-tools");
const undo = document.getElementById("undo");
const save = document.getElementById("save");
const discard = document.getElementById("discard");
const color = document.getElementById("pen-color");
const types = document.getElementById("annotation-types");
const preview = document.getElementById("shape-preview");
const previewContext = preview.getContext("2d");
const textForm = document.getElementById("text-annotation");
const textInput = document.getElementById("annotation-text");
const textSize = document.getElementById("annotation-size");
const annotations = [];
const history = [];
const undone = [];
const shapeTools = ["rectangle", "ellipse", "arrow"];
const toolKeys = {v: "select", b: "pen", t: "text"};
let tool = "pen";
let shapeTool = "rectangle";
let drawingColor = color.value;
let selected = -1;
let transforming = false;
let active;
let hoverPoint;
let textAnchor;
let saving = false;
let baseImage = image;
let savedLayers;

function updateImageWidth() {
  const width = viewport.classList.contains("original")
    ? `${image.naturalWidth / window.devicePixelRatio}px` : "";
  image.style.width = width;
  canvas.style.width = width;
  if (!canvas.hidden) {
    refreshPreview();
    positionText();
  }
}

size.addEventListener("click", () => {
  const original = viewport.classList.toggle("original");
  updateImageWidth();
  size.textContent = original ? "全体表示" : "原寸";
  viewport.scrollTo(0, 0);
  if (!canvas.hidden) refreshPreview();
});
window.addEventListener("resize", updateImageWidth);
viewport.addEventListener("scroll", () => {
  if (!canvas.hidden) refreshPreview();
}, {passive: true});

function setEditing(editing, layers = []) {
  canvas.hidden = !editing;
  image.hidden = editing;
  draw.hidden = editing;
  tools.hidden = !editing;
  active = undefined;
  textAnchor = undefined;
  textForm.hidden = textInput.hidden = true;
  selected = -1;
  transforming = false;
  color.value = drawingColor;
  preview.hidden = true;
  preview.width = preview.height = 1;
  annotations.length = 0;
  for (const item of layers) annotations.push(item);
  history.length = 0;
  undone.length = 0;
  updateActions();
  canvas.width = editing ? image.naturalWidth : 1;
  canvas.height = editing ? image.naturalHeight : 1;
  if (editing) repaint();
}

function updateActions() {
  undo.disabled = saving || !!active || !!textAnchor || !history.length;
  save.disabled = saving || !!active || (!history.length && !(textAnchor && textInput.value.trim()));
  discard.disabled = saving;
}

function point(event) {
  const area = canvas.getBoundingClientRect();
  return [(event.clientX - area.left) * canvas.width / area.width,
          (event.clientY - area.top) * canvas.height / area.height];
}

function penWidth() {
  return Math.max(3, Math.min(12, canvas.width / 320));
}

function paintPen(color, from, to = from, ctx = context) {
  const width = penWidth();
  ctx.beginPath();
  if (from === to) {
    ctx.fillStyle = color;
    ctx.arc(...from, width / 2, 0, 2 * Math.PI);
    ctx.fill();
  } else {
    ctx.strokeStyle = color;
    ctx.lineWidth = width;
    ctx.lineCap = "round";
    ctx.moveTo(...from);
    ctx.lineTo(...to);
    ctx.stroke();
  }
}

function shapePath({type, start: [x, y], end: [a, b]}) {
  const dx = a - x, dy = b - y;
  const width = Math.abs(dx), height = Math.abs(dy);
  if (type === "arrow") {
    const length = Math.hypot(dx, dy);
    if (length < 2) return "";
    const head = Math.min(length * 0.4, penWidth() * 4);
    const backX = dx / length * head;
    const backY = dy / length * head;
    return `M ${x} ${y} L ${a} ${b} M ${a - backX + backY / 2} ${b - backY - backX / 2} L ${a} ${b} L ${a - backX - backY / 2} ${b - backY + backX / 2}`;
  }
  if (width < 2 || height < 2) return "";
  if (type === "rectangle") return `M ${x} ${y} H ${a} V ${b} H ${x} Z`;
  const left = Math.min(x, a), right = Math.max(x, a), centerY = (y + b) / 2;
  const arc = `A ${width / 2} ${height / 2} 0 1 0`;
  return `M ${left} ${centerY} ${arc} ${right} ${centerY} ${arc} ${left} ${centerY} Z`;
}

const font = item => `600 ${item.size}px system-ui, sans-serif`;

function textLayout(item, ctx = context) {
  const lines = item.text.split("\n");
  const leading = item.size * 1.25;
  ctx.font = font(item);
  const stretchX = item.stretchX ?? 1, stretchY = item.stretchY ?? 1;
  const width = Math.min(canvas.width, Math.max(...lines.map(line => ctx.measureText(line).width)) * stretchX);
  const height = lines.length * leading * stretchY;
  const x = Math.max(0, Math.min(item.start[0], canvas.width - width));
  const y = Math.max(0, Math.min(item.start[1], canvas.height - height));
  return {lines, leading, x, y, width, height, stretchX, stretchY};
}

function paintAnnotation(item, ctx = context) {
  if (item.type === "pen") {
    const {points, color} = item;
    paintPen(color, points[0], points[0], ctx);
    for (let i = 1; i < points.length; i++) paintPen(color, points[i - 1], points[i], ctx);
    return;
  }
  if (item.type === "text") {
    ctx.save();
    const {lines, leading, x, y, stretchX, stretchY} = textLayout(item, ctx);
    ctx.translate(x, y);
    ctx.scale(stretchX, stretchY);
    ctx.textBaseline = "top";
    ctx.fillStyle = item.color;
    lines.forEach((line, i) => ctx.fillText(line, 0, leading * i, (canvas.width - x) / stretchX));
    ctx.restore();
    return;
  }
  ctx.strokeStyle = item.color;
  ctx.lineWidth = penWidth();
  ctx.lineCap = ctx.lineJoin = "round";
  ctx.stroke(new Path2D(shapePath(item)));
}

function repaint(skip = -1, recolored) {
  context.clearRect(0, 0, canvas.width, canvas.height);
  context.drawImage(baseImage, 0, 0);
  annotations.forEach((item, index) => {
    if (index !== skip) paintAnnotation(index === selected && recolored ? recolored : item);
  });
}

function boundsOf(item) {
  if (item.type === "text") return textLayout(item);
  const points = item.type === "pen" ? item.points : [item.start, item.end];
  let [left, top] = points[0];
  let right = left, bottom = top;
  for (const [x, y] of points) {
    left = Math.min(left, x);
    right = Math.max(right, x);
    top = Math.min(top, y);
    bottom = Math.max(bottom, y);
  }
  return {x: left, y: top, width: right - left, height: bottom - top};
}

function hitAnnotation(item, x, y, tolerance) {
  const bounds = boundsOf(item);
  if (item.type !== "arrow" && (x < bounds.x - tolerance || x > bounds.x + bounds.width + tolerance ||
      y < bounds.y - tolerance || y > bounds.y + bounds.height + tolerance)) return false;
  if (item.type === "text") return true;
  let path;
  if (item.type === "pen") {
    const [first] = item.points;
    if (!bounds.width && !bounds.height) return Math.hypot(x - first[0], y - first[1]) <= tolerance;
    path = new Path2D();
    path.moveTo(...first);
    for (let i = 1; i < item.points.length; i++) path.lineTo(...item.points[i]);
  } else {
    path = new Path2D(shapePath(item));
  }
  context.save();
  context.lineWidth = tolerance * 2;
  context.lineCap = context.lineJoin = "round";
  const interior = item.type === "ellipse" || item.type === "rectangle";
  const hit = context.isPointInStroke(path, x, y) || (interior && context.isPointInPath(path, x, y));
  context.restore();
  return hit;
}

function movedAnnotation(item, dx, dy) {
  const {x, y, width, height} = boundsOf(item);
  // A drag can extend outside the canvas, but leave the annotation reachable.
  dx = Math.max(-x - width / 2, Math.min(canvas.width - 1 - x - width / 2, dx));
  dy = Math.max(-y - height / 2, Math.min(canvas.height - 1 - y - height / 2, dy));
  const move = ([x, y]) => [x + dx, y + dy];
  if (item.type === "pen") return {...item, points: item.points.map(move)};
  if (item.type === "text") {
    return {...item, start: move([x, y])};
  }
  return {...item, start: move(item.start), end: move(item.end)};
}

function resizeHandles(item) {
  if (item.type === "arrow") return [["start", item.start], ["end", item.end]];
  if (transforming) {
    const {x, y, width, height} = transformBounds(item);
    return [
      ["nw", [x, y]], ["ne", [x + width, y]],
      ["sw", [x, y + height]], ["se", [x + width, y + height]],
      ["n", [x + width / 2, y]], ["s", [x + width / 2, y + height]],
      ["w", [x, y + height / 2]], ["e", [x + width, y + height / 2]],
    ];
  }
  if (item.type === "rectangle" || item.type === "ellipse") {
    const {x, y, width, height} = boundsOf(item);
    return [["corner", [x + width, y + height]]];
  }
  return [];
}

function transformBounds(item) {
  const {x, y, width, height} = boundsOf(item);
  const minimum = 16 * canvas.width / canvas.clientWidth;
  const w = Math.max(minimum, width), h = Math.max(minimum, height);
  return {x: x - (w - width) / 2, y: y - (h - height) / 2, width: w, height: h};
}

function selectionBounds(item) {
  return transforming && item.type !== "arrow" ? transformBounds(item) : boundsOf(item);
}

function insideTransform([x, y]) {
  const item = annotations[selected];
  if (!transforming || !item) return false;
  const box = selectionBounds(item);
  return x >= box.x && x <= box.x + box.width && y >= box.y && y <= box.y + box.height;
}

const resizeCursors = {
  nw: "nwse-resize", se: "nwse-resize", corner: "nwse-resize",
  ne: "nesw-resize", sw: "nesw-resize",
  n: "ns-resize", s: "ns-resize", w: "ew-resize", e: "ew-resize",
};

function gripAt([x, y]) {
  const item = annotations[selected];
  if (!item) return;
  const tolerance = 6 * canvas.width / canvas.clientWidth;
  const handles = resizeHandles(item);
  if (!transforming || item.type === "arrow") {
    return handles.find(([, [hx, hy]]) => Math.hypot(hx - x, hy - y) <= tolerance);
  }
  const box = transformBounds(item);
  return handles.find(([handle, [hx, hy]]) => {
    if (handle.length === 2) return Math.abs(hx - x) <= tolerance && Math.abs(hy - y) <= tolerance;
    if (handle === "n" || handle === "s") {
      return Math.abs(hy - y) <= tolerance && x >= box.x && x <= box.x + box.width;
    }
    return Math.abs(hx - x) <= tolerance && y >= box.y && y <= box.y + box.height;
  });
}

function dragOffset(next, start, handle) {
  const dx = handle === "n" || handle === "s" ? 0 : next[0] - start[0];
  const dy = handle === "w" || handle === "e" ? 0 : next[1] - start[1];
  return [dx, dy];
}

function resizedAnnotation(item, handle, next) {
  if (handle === "start" || handle === "end") return {...item, [handle]: next};
  if (handle === "corner") {
    const {x, y} = boundsOf(item);
    return {...item, start: [x, y], end: next};
  }
  const {x, y, width, height} = transformBounds(item);
  const horizontal = handle.endsWith("e") || handle.endsWith("w");
  const vertical = handle.startsWith("s") || handle.startsWith("n");
  const east = handle.endsWith("e"), south = handle.startsWith("s");
  const anchorX = east ? x : x + width;
  const anchorY = south ? y : y + height;
  const dx = east ? width : -width;
  const dy = south ? height : -height;
  let sx = horizontal ? Math.max(2 / width, (next[0] - anchorX) / dx) : 1;
  let sy = vertical ? Math.max(2 / height, (next[1] - anchorY) / dy) : 1;
  const scale = ([px, py]) => [anchorX + (px - anchorX) * sx, anchorY + (py - anchorY) * sy];
  if (item.type === "text") {
    const {x, y, stretchX, stretchY} = textLayout(item);
    if (handle.length === 1) {
      const newX = Math.max(0.05, Math.min(64, stretchX * sx));
      const newY = Math.max(0.05, Math.min(64, stretchY * sy));
      sx = newX / stretchX;
      sy = newY / stretchY;
      return {...item, stretchX: newX, stretchY: newY, start: scale([x, y])};
    }
    // Keep the font proportional; project the pointer onto the diagonal.
    const ratio = ((next[0] - anchorX) * dx + (next[1] - anchorY) * dy) / (dx * dx + dy * dy);
    const size = Math.max(8, Math.min(512, Math.round(item.size * ratio)));
    sx = sy = size / item.size;
    return {...item, size, start: scale([x, y])};
  }
  if (item.type === "pen") return {...item, points: item.points.map(scale)};
  return {...item, start: scale(item.start), end: scale(item.end)};
}

function refreshPreview() {
  if (!active) updateGripCursor(hoverPoint);
  const drawingShape = active?.item?.end && active.index === undefined;
  const moving = active?.moved;
  const selection = moving ?? annotations[selected];
  preview.hidden = !drawingShape && !selection;
  if (preview.hidden) return;

  // Keep the transient bitmap limited to the visible part of the image.
  const imageBox = canvas.getBoundingClientRect();
  const viewBox = viewport.getBoundingClientRect();
  const left = Math.max(viewBox.left, imageBox.left);
  const top = Math.max(viewBox.top, imageBox.top);
  const width = Math.min(viewBox.left + viewport.clientWidth, imageBox.right) - left;
  const height = Math.min(viewBox.top + viewport.clientHeight, imageBox.bottom) - top;
  if (width <= 0 || height <= 0) {
    preview.hidden = true;
    return;
  }
  const dpr = window.devicePixelRatio;
  const pixelWidth = Math.ceil(width * dpr), pixelHeight = Math.ceil(height * dpr);
  if (preview.width !== pixelWidth) preview.width = pixelWidth;
  if (preview.height !== pixelHeight) preview.height = pixelHeight;
  Object.assign(preview.style, {
    left: `${left - viewBox.left + viewport.scrollLeft}px`,
    top: `${top - viewBox.top + viewport.scrollTop}px`,
    width: `${width}px`, height: `${height}px`,
  });
  const ctx = previewContext;
  ctx.resetTransform();
  ctx.clearRect(0, 0, preview.width, preview.height);
  const sx = imageBox.width / canvas.width, sy = imageBox.height / canvas.height;
  ctx.setTransform(sx * dpr, 0, 0, sy * dpr, (imageBox.left - left) * dpr, (imageBox.top - top) * dpr);
  if (drawingShape && shapePath(active.item)) paintAnnotation(active.item, ctx);
  if (moving) paintAnnotation(moving, ctx);
  if (!selection) return;
  const box = selectionBounds(selection);
  const {x, y, width: w, height: h} = box;
  const gap = transforming ? 0 : Math.max(penWidth() * 2, 4 / sx);
  ctx.setLineDash([]);
  ctx.strokeStyle = "#fff";
  ctx.lineWidth = 2 / sx;
  ctx.strokeRect(x - gap, y - gap, w + gap * 2, h + gap * 2);
  if (!transforming) ctx.setLineDash([4 / sx, 3 / sx]);
  ctx.strokeStyle = "#186bcc";
  ctx.lineWidth = 1 / sx;
  ctx.strokeRect(x - gap, y - gap, w + gap * 2, h + gap * 2);
  ctx.setLineDash([]);
  for (const [, [hx, hy]] of tool === "select" ? resizeHandles(selection) : []) {
    const radius = 4 / sx;
    ctx.fillStyle = "#fff";
    ctx.fillRect(hx - radius, hy - radius, radius * 2, radius * 2);
    ctx.strokeRect(hx - radius, hy - radius, radius * 2, radius * 2);
  }
}

function commitAnnotation(item) {
  selected = annotations.length;
  history.push({index: selected, after: item});
  annotations.push(item);
  undone.length = 0;
  if (item.type !== "pen") paintAnnotation(item);
  updateActions();
}

function replaceAnnotation(index, after) {
  history.push({index, before: annotations[index], after});
  annotations[index] = after;
  undone.length = 0;
}

function refreshSelection() {
  color.value = annotations[selected]?.color ?? drawingColor;
  repaint();
  refreshPreview();
  updateActions();
}

color.addEventListener("input", () => {
  if (textAnchor) positionText();
  else if (selected < 0) drawingColor = color.value;
  else if (!active && !saving) repaint(-1, {...annotations[selected], color: color.value});
});
color.addEventListener("change", () => {
  if (saving || active || textAnchor || selected < 0) return;
  const item = annotations[selected];
  if (item.color !== color.value) {
    replaceAnnotation(selected, {...item, color: color.value});
  }
  refreshSelection();
});

function positionText() {
  if (!textAnchor) return;
  const box = canvas.getBoundingClientRect();
  const view = viewport.getBoundingClientRect();
  const sx = box.width / canvas.width;
  const sy = box.height / canvas.height;
  const size = textSize.validity.valid ? textSize.valueAsNumber : textAnchor.item.size;
  const item = {...textAnchor.item, start: textAnchor.start, size, text: textInput.value || "　"};
  const {x, y, width, height, stretchX, stretchY} = textLayout(item);
  Object.assign(textInput.style, {
    left: `${box.left - view.left + viewport.scrollLeft + x * sx}px`,
    top: `${box.top - view.top + viewport.scrollTop + y * sy}px`,
    width: `${Math.min((box.width - x * sx) / stretchX, Math.max(24, width * sx / stretchX + 8))}px`,
    height: `${Math.max(size * sy * 1.25, height * sy / stretchY)}px`,
    transform: `scale(${stretchX}, ${stretchY})`,
    transformOrigin: "top left",
    font: `600 ${size * sy}px / 1.25 system-ui, sans-serif`,
    color: color.value,
  });
  return [x, y];
}

function editText(item, index) {
  selected = -1;
  transforming = false;
  textAnchor = {item, index, start: item.start};
  textInput.classList.remove("move-text");
  textForm.hidden = textInput.hidden = false;
  textInput.value = item.text ?? "";
  textSize.value = item.size;
  color.value = item.color;
  repaint(index);
  refreshPreview();
  positionText();
  textInput.focus({preventScroll: true});
  textInput.setSelectionRange(textInput.value.length, textInput.value.length);
  updateActions();
}

function defaultTextSize() {
  const current = textSize.valueAsNumber;
  if (Number.isInteger(current) && current >= 8 && current <= 512) return current;
  return Math.max(12, Math.min(512, Math.round(18 * canvas.width / canvas.clientWidth)));
}

function finishText(commit) {
  if (!textAnchor) return true;
  if (commit && !textForm.reportValidity()) return false;
  const {item, index, start} = textAnchor;
  const text = textInput.value.trim();
  const size = textSize.valueAsNumber;
  const nextColor = color.value;
  textAnchor = undefined;
  textInput.hidden = textForm.hidden = true;
  const moved = start.some((coordinate, axis) => coordinate !== item.start[axis]);
  if (commit && text && (moved || text !== item.text || size !== item.size || nextColor !== item.color)) {
    const updated = {...item, start, text, size, color: nextColor};
    if (index === undefined) commitAnnotation(updated);
    else replaceAnnotation(index, updated);
  }
  if (index !== undefined) selected = index;
  refreshSelection();
  return true;
}

function switchTool(next) {
  if (saving || active || tool === next) return;
  if (!finishText(true)) return;
  tool = next;
  if (shapeTools.includes(next)) shapeTool = next;
  viewport.dataset.tool = tool;
  if (next !== "select") selected = -1;
  transforming = false;
  color.value = annotations[selected]?.color ?? drawingColor;
  refreshPreview();
  for (const option of types.querySelectorAll("button")) {
    option.setAttribute("aria-pressed", String(option.dataset.tool === tool));
  }
}
types.addEventListener("click", event => {
  const button = event.target.closest("[data-tool]");
  if (button) switchTool(button.dataset.tool);
});
textForm.addEventListener("submit", event => {
  event.preventDefault();
  finishText(true);
});
textInput.addEventListener("input", () => {
  positionText();
  updateActions();
});
textSize.addEventListener("input", positionText);

textInput.addEventListener("pointerdown", event => {
  if (!textAnchor || event.button !== 0 || !event.ctrlKey || event.altKey || event.metaKey) return;
  event.preventDefault();
  const origin = positionText();
  textAnchor.drag = {id: event.pointerId, origin, pointer: point(event)};
  textInput.setPointerCapture(event.pointerId);
  textInput.classList.add("move-text");
});
textInput.addEventListener("pointermove", event => {
  const drag = textAnchor?.drag;
  textInput.classList.toggle("move-text", !!drag || event.ctrlKey);
  if (drag?.id !== event.pointerId) return;
  const [x, y] = point(event);
  textAnchor.start = [drag.origin[0] + x - drag.pointer[0], drag.origin[1] + y - drag.pointer[1]];
  textAnchor.start = positionText();
});
for (const type of ["pointerup", "pointercancel", "lostpointercapture"]) {
  textInput.addEventListener(type, event => {
    if (textAnchor?.drag?.id !== event.pointerId) return;
    textAnchor.drag = undefined;
    textInput.classList.toggle("move-text", event.ctrlKey);
  });
}
for (const type of ["keydown", "keyup"]) {
  document.addEventListener(type, event => {
    if (textAnchor) textInput.classList.toggle("move-text", !!textAnchor.drag || event.ctrlKey);
  });
}
window.addEventListener("blur", () => textInput.classList.remove("move-text"));

draw.addEventListener("click", async () => {
  draw.disabled = true;
  try {
    if (savedLayers === undefined) {
      const metadata = await core.invoke("read_viewer_overlay");
      if (metadata) {
        const layers = parseLayers(metadata);
        const original = new Image();
        await loadImage(original, true);
        if (original.naturalWidth !== image.naturalWidth || original.naturalHeight !== image.naturalHeight) {
          throw Error("元画像のサイズが一致しません");
        }
        baseImage = original;
        savedLayers = layers;
      } else savedLayers = [];
    }
    setEditing(true, savedLayers);
  } catch (error) {
    dimensions.textContent = "書き込みを開けません: " + error;
  } finally {
    draw.disabled = false;
  }
});
discard.addEventListener("click", () => { if (!saving) setEditing(false); });
canvas.addEventListener("pointerdown", event => {
  if (saving || active || event.button !== 0) return;
  if (textAnchor) {
    finishText(true);
    return;
  }
  const start = point(event);
  if (tool === "select") {
    const tolerance = penWidth() / 2 + 5 * canvas.width / canvas.clientWidth;
    const grip = gripAt(start);
    if (!grip && !insideTransform(start)) {
      const index = annotations.findLastIndex(item => hitAnnotation(item, ...start, tolerance));
      if (index !== selected) transforming = false;
      selected = index;
    }
    color.value = annotations[selected]?.color ?? drawingColor;
    if (selected >= 0) {
      active = {id: event.pointerId, index: selected, start, item: annotations[selected], grip};
      canvas.setPointerCapture(event.pointerId);
    }
    refreshPreview();
    updateActions();
    return;
  }
  selected = -1;
  color.value = drawingColor;
  refreshPreview();
  const item = {type: tool, color: drawingColor, start};
  if (tool === "text") {
    event.preventDefault();
    const tolerance = 4 * canvas.width / canvas.clientWidth;
    const index = annotations.findLastIndex(item => item.type === "text" && hitAnnotation(item, ...start, tolerance));
    if (index >= 0) {
      editText(annotations[index], index);
    } else {
      item.size = defaultTextSize();
      editText(item);
    }
    return;
  }
  active = {id: event.pointerId, item};
  canvas.setPointerCapture(event.pointerId);
  if (tool === "pen") {
    item.points = [start];
    paintPen(item.color, start);
  }
  updateActions();
});
canvas.addEventListener("dblclick", event => {
  const item = annotations[selected];
  if (!saving && !active && !textAnchor && tool === "select" && item?.type === "text") {
    event.preventDefault();
    editText(item, selected);
  }
});
function extendAnnotation(event) {
  if (active?.id !== event.pointerId || saving) return;
  const item = active.item;
  const next = point(event);
  if (active.index !== undefined) {
    const [dx, dy] = dragOffset(next, active.start, active.grip?.[0]);
    if (!active.moved && Math.hypot(dx, dy) < 2 * canvas.width / canvas.clientWidth) return;
    if (!active.moved) repaint(active.index);
    if (active.grip) {
      const [handle, [x, y]] = active.grip;
      active.moved = resizedAnnotation(item, handle, [x + dx, y + dy]);
    } else {
      active.moved = movedAnnotation(item, dx, dy);
    }
    refreshPreview();
  } else if (item.type === "pen") {
    paintPen(item.color, item.points.at(-1), next);
    item.points.push(next);
  } else {
    item.end = next;
    refreshPreview();
  }
}
function updateGripCursor(event) {
  const handle = tool === "select" && (active ? active.grip?.[0] : event && gripAt(point(event))?.[0]);
  canvas.style.cursor = resizeCursors[handle] ?? "";
}

canvas.addEventListener("pointermove", event => {
  hoverPoint = event;
  updateGripCursor(event);
  extendAnnotation(event);
});
canvas.addEventListener("pointerleave", () => {
  hoverPoint = undefined;
  if (!active) canvas.style.cursor = "";
});
canvas.addEventListener("pointerup", event => {
  if (active?.id !== event.pointerId) return;
  extendAnnotation(event);
  const {item, index, moved, start, grip} = active;
  active = undefined;
  if (index !== undefined) {
    if (moved) {
      if (Math.hypot(...dragOffset(point(event), start, grip?.[0])) >= 2 * canvas.width / canvas.clientWidth &&
          (moved.type === "pen" || moved.type === "text" || shapePath(moved))) {
        replaceAnnotation(index, moved);
      }
      repaint();
    }
    updateActions();
  } else if (item.type === "pen" || shapePath(item)) commitAnnotation(item);
  else updateActions();
  refreshPreview();
  updateGripCursor(event);
});
for (const event of ["pointercancel", "lostpointercapture"]) {
  canvas.addEventListener(event, event => {
    if (active?.id !== event.pointerId) return;
    const {item, moved} = active;
    active = undefined;
    if (item.type === "pen" || moved) repaint();
    refreshPreview();
    updateActions();
  });
}

function undoAnnotation() {
  if (saving || active || textAnchor || !history.length) return;
  const action = history.pop();
  undone.push(action);
  if (action.before) annotations[action.index] = action.before;
  else annotations.pop();
  if (!annotations[selected]) {
    selected = -1;
    transforming = false;
  }
  refreshSelection();
}

function redoAnnotation() {
  if (saving || active || textAnchor || !undone.length) return;
  const action = undone.pop();
  history.push(action);
  annotations[action.index] = action.after;
  refreshSelection();
}

undo.addEventListener("click", undoAnnotation);
save.addEventListener("click", async () => {
  if (saving || active || !finishText(true) || !history.length) return;
  saving = true;
  updateActions();
  try {
    repaint();
    const blob = await new Promise(resolve => canvas.toBlob(resolve, "image/png"));
    if (!blob || blob.size > 16 * 1024 * 1024) throw Error("画像は16 MiBまでです");
    const data = await new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(reader.result.split(",")[1]);
      reader.onerror = () => reject(reader.error);
      reader.readAsDataURL(blob);
    });
    await core.invoke("save_viewer_annotation", {data, layers: JSON.stringify(annotations)});
    await windows.getCurrentWindow().close();
  } catch (error) {
    dimensions.textContent = "書き込みを保存できません: " + error;
  } finally {
    saving = false;
    updateActions();
  }
});

document.addEventListener("keydown", event => {
  if (event.isComposing || event.keyCode === 229) return;
  const key = event.key.toLowerCase();
  if (!canvas.hidden && !saving && !active && event.ctrlKey && !event.altKey && !event.metaKey) {
    const smaller = event.code === "Comma" || key === "<" || key === ",";
    const larger = event.code === "Period" || key === ">" || key === ".";
    const item = annotations[selected];
    if ((smaller || larger) && (textAnchor || item?.type === "text" || tool === "text")) {
      event.preventDefault();
      const size = textAnchor ? Number(textSize.value) || textAnchor.item.size : item?.size || defaultTextSize();
      const next = Math.max(8, Math.min(512, size + (larger ? 2 : -2)));
      if (textAnchor || item?.type !== "text") {
        textSize.value = next;
        positionText();
      } else if (size !== next) {
        replaceAnnotation(selected, {...item, size: next});
        refreshSelection();
      }
      return;
    }
  }
  if (textAnchor) {
    if (event.key === "Escape" || (event.ctrlKey && event.key === "Enter")) {
      event.preventDefault();
      finishText(event.key !== "Escape");
    }
    return;
  }
  const typing = event.target.closest?.("input:not([type=color]), textarea, [contenteditable]");
  if (!canvas.hidden && !typing && !saving && !active && selected >= 0 &&
      event.ctrlKey && !event.altKey && !event.metaKey && !event.shiftKey && key === "t") {
    event.preventDefault();
    if (!event.repeat) {
      switchTool("select");
      transforming = !transforming;
      refreshPreview();
    }
    return;
  }
  if (transforming && (key === "escape" || key === "enter") && !typing && !saving) {
    event.preventDefault();
    if (active) {
      const {id, moved} = active;
      active = undefined;
      if (canvas.hasPointerCapture(id)) canvas.releasePointerCapture(id);
      if (moved) repaint();
      updateActions();
    }
    transforming = false;
    refreshPreview();
    return;
  }
  if (!canvas.hidden && !typing && !event.ctrlKey && !event.altKey && !event.metaKey && !event.repeat) {
    const currentShape = shapeTools.indexOf(shapeTool);
    const next = key === "u"
      ? shapeTools[(currentShape + Number(event.shiftKey)) % shapeTools.length]
      : Object.hasOwn(toolKeys, key) && toolKeys[key];
    if (next) {
      event.preventDefault();
      switchTool(next);
      return;
    }
  }
  if (!canvas.hidden && event.ctrlKey && !event.altKey && !event.metaKey &&
      key === "z" && !typing) {
    event.preventDefault();
    if (event.shiftKey) redoAnnotation();
    else undoAnnotation();
    return;
  }
  if (event.key !== "Escape" || saving) return;
  if (!canvas.hidden) setEditing(false);
  else windows.getCurrentWindow().close();
});

function parseLayers(metadata) {
  const layers = JSON.parse(metadata);
  const point = value => Array.isArray(value) && value.length === 2 &&
    value.every(n => Number.isFinite(n) && Math.abs(n) <= 1e7);
  const stretch = value => value === undefined || (Number.isFinite(value) && value >= 0.05 && value <= 64);
  const valid = item => {
    if (!item || !/^#[\da-f]{6}$/i.test(item.color) || !point(item.start)) return false;
    switch (item.type) {
      case "pen": return Array.isArray(item.points) && item.points.length > 0 && item.points.every(point);
      case "text": return typeof item.text === "string" && item.text.length <= 500 &&
        Number.isInteger(item.size) && item.size >= 8 && item.size <= 512 &&
        stretch(item.stretchX) && stretch(item.stretchY);
      case "rectangle":
      case "ellipse":
      case "arrow": return point(item.end) && !!shapePath(item);
      default: return false;
    }
  };
  if (!Array.isArray(layers) || !layers.every(valid)) throw Error("書き込みデータを読み取れません");
  return layers;
}

async function loadImage(element, original) {
  const bytes = await core.invoke("read_viewer_image", {original});
  const url = URL.createObjectURL(new Blob([bytes], {type: "image/png"}));
  window.addEventListener("pagehide", () => URL.revokeObjectURL(url), {once: true});
  element.src = url;
  await element.decode();
}

try {
  await loadImage(image, false);
  image.hidden = false;
  dimensions.textContent = `${image.naturalWidth} × ${image.naturalHeight} px`;
  size.disabled = false;
  draw.disabled = image.naturalWidth * image.naturalHeight > 24 * 1024 * 1024;
  if (draw.disabled) draw.title = "書き込める画像は約2500万画素までです";
} catch {
  dimensions.textContent = "画像を開けませんでした";
}
