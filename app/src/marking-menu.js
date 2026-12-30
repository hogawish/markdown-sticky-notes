const fourDirections = ["up", "right", "down", "left"];
const eightDirections = ["up", "up-right", "right", "down-right", "down", "down-left", "left", "up-left"];
const markingActions = {
  pin: "前面に固定／解除",
  tab: "リンクしたタブへ",
  minimize: "最小化",
  list: "付箋一覧",
  color: "付箋の色",
  duplicate: "複製",
  layers: "重なり順",
  size: "標準サイズ",
  selectBranch: "子孫ごと選択",
  minimizeSelection: "選択を一括最小化",
  minimizeAll: "すべて最小化",
  minimizeBranch: "子孫ごと最小化",
  archive: "アーカイブ",
  trash: "ゴミ箱へ移動",
  shortcuts: "ショートカット一覧",
  capture: "スクショを貼る",
  cut: "切り取り",
  copy: "コピー",
  copyNoteLinks: "付箋へのリンクをコピー",
  paste: "貼り付け",
};
const defaults = {
  mode: 4,
  trigger: "alt-right",
  up: "pin", right: "tab", down: "minimize", left: "list",
  "up-right": "color", "down-right": "duplicate", "down-left": "layers", "up-left": "size",
};
const storageKey = "sticky.markingMenu";
const shelfActions = {
  none: "なし", restore: "この画面の付箋をすべて戻す", list: "付箋一覧", toggleStack: "重ねる／並べる",
};
const shelfDefaults = {up: "restore", right: "toggleStack", down: "none", left: "list"};
const shelfKey = "sticky.shelfMarkingMenu";

export function readMarkingMenu(storage, shelf = false) {
  let saved;
  try { saved = JSON.parse(storage.getItem(storageKey)); } catch {}
  const trigger = ["alt-right", "middle", "both"].includes(saved?.trigger) ? saved.trigger : defaults.trigger;
  if (shelf) {
    try { saved = JSON.parse(storage.getItem(shelfKey)); } catch { saved = null; }
    const assignments = Object.fromEntries(fourDirections.map(direction => [
      direction, Object.hasOwn(shelfActions, saved?.[direction]) ? saved[direction] : shelfDefaults[direction],
    ]));
    return {mode: 4, trigger, ...assignments};
  }
  const assignments = Object.fromEntries(eightDirections.map(direction => {
    const action = saved?.[direction];
    return [direction, typeof action === "string" && Object.hasOwn(markingActions, action) ? action : defaults[direction]];
  }));
  return {mode: saved?.mode === 8 ? 8 : 4, trigger, ...assignments};
}

export function directionOf(dx, dy, mode, previous) {
  if (Math.hypot(dx, dy) < 16) return null;
  const directions = mode === 8 ? eightDirections : fourDirections;
  const step = 2 * Math.PI / directions.length;
  const angle = Math.atan2(dx, -dy);
  const previousIndex = directions.indexOf(previous);
  if (previousIndex >= 0) {
    const offset = angle - previousIndex * step;
    const distance = Math.abs(Math.atan2(Math.sin(offset), Math.cos(offset)));
    if (distance <= step / 2 + Math.PI / 30) return previous;
  }
  const sector = Math.round(angle / step);
  return directions[(sector + directions.length) % directions.length];
}

export function directionAt(anchor, dx, dy, mode, visibleTargets, previous) {
  if (Math.hypot(dx, dy) < 16) return null;
  const x = anchor.x + dx;
  const y = anchor.y + dy;
  for (const button of visibleTargets) {
    if (button.hidden) continue;
    const {left, right, top, bottom} = button.getBoundingClientRect();
    if (x >= left && x < right && y >= top && y < bottom) return button.dataset.direction;
  }
  return directionOf(dx, dy, mode, previous);
}

export function bindMarkingSettings(section, storage, shelf = false) {
  const fields = [...section.querySelectorAll(":scope > .marking-assignments select[data-direction]")];
  const mode = section.querySelector("#marking-mode");
  const trigger = section.querySelector("#marking-trigger");
  const captions = new Map();
  for (const field of fields) {
    const doc = field.ownerDocument;
    const caption = doc.createElement("span");
    caption.className = "marking-assignment-caption";
    caption.setAttribute("aria-hidden", "true");
    field.before(caption);
    captions.set(field, caption);
    field.replaceChildren(...Object.entries(shelf ? shelfActions : markingActions).map(([value, label]) => {
      const option = doc.createElement("option");
      option.value = value;
      option.textContent = label;
      return option;
    }));
  }
  const status = section.querySelector("[role=status]");
  const refresh = () => {
    const saved = readMarkingMenu(storage, shelf);
    if (mode) mode.value = String(saved.mode);
    if (trigger) trigger.value = saved.trigger;
    for (const field of fields) {
      field.value = saved[field.dataset.direction];
      field.title = field.selectedOptions[0]?.textContent ?? "";
      captions.get(field).textContent = field.title;
      field.closest("label").hidden = saved.mode === 4 && !fourDirections.includes(field.dataset.direction);
    }
    status.textContent = "";
  };
  const save = layout => {
    try {
      storage.setItem(shelf ? shelfKey : storageKey, JSON.stringify(layout));
      refresh();
    } catch {
      refresh();
      status.textContent = "割り当てを保存できませんでした。";
    }
  };
  section.addEventListener("change", event => {
    if (event.target === mode || event.target === trigger || fields.includes(event.target)) {
      const assignments = Object.fromEntries(fields.map(field => [field.dataset.direction, field.value]));
      save(shelf ? assignments : {mode: Number(mode.value), trigger: trigger.value, ...assignments});
    }
  });
  section.querySelector("button").addEventListener("click", () => save(shelf ? shelfDefaults : defaults));
  return refresh;
}

export function bindMarkingMenu({ document, window, menu, panel, storage, canOpen, available, execute, rememberTarget, trackPointer, listenMotion, listenCancel, shelf = false }) {
  const buttons = [...menu.querySelectorAll("button[data-direction]")];
  let gesture;
  let consumedButton;
  let serial = 0;
  let usedAlt = false;

  function highlight(direction) {
    for (const button of buttons) button.classList.toggle("armed", button.dataset.direction === direction);
  }

  function render(current) {
    for (const button of buttons) {
      const direction = button.dataset.direction;
      const action = current.layout[direction];
      button.hidden = action === "none" || (current.layout.mode === 4 && !fourDirections.includes(direction));
      button.textContent = (shelf ? shelfActions : markingActions)[action];
      button.disabled = !available(action, current.target);
    }
  }

  function finish() {
    const current = gesture;
    gesture = undefined;
    window.clearTimeout(current.previewTimer);
    window.clearTimeout(current.expiry);
    window.clearTimeout(current.releaseTimer);
    highlight(null);
    return current;
  }

  function cancel() {
    if (gesture) {
      finish();
      panel.close(menu);
    }
  }

  function pointerLost() {
    if (!gesture) return;
    if (gesture.altPhase) return;
    if (gesture.tracking) gesture.lost = true;
    else cancel();
  }

  function point(current, dx, dy) {
    current.position = [dx, dy];
    const direction = selectionAt(current, dx, dy);
    current.direction = direction;
    highlight(available(current.layout[direction], current.target) ? direction : null);
  }

  function selectionAt(current, dx, dy) {
    const geometry = current.geometry;
    if (!geometry) return directionOf(dx, dy, current.layout.mode, current.direction);
    const [x, y, scale] = geometry;
    return directionAt({x, y}, dx * scale, dy * scale, current.layout.mode, buttons, current.direction);
  }

  function chooseDirection(dx, dy) {
    const direction = selectionAt(gesture, dx, dy);
    const current = finish();
    const action = current.layout[direction];
    const menuClosed = panel.close(menu);
    if (available(action, current.target)) execute(action, menuClosed, current.target);
  }

  function showPreview(current) {
    if (current.previewRequested) return;
    current.previewRequested = true;
    void panel.open(menu, {
      anchor: current.anchor, width: 336, centered: true, preview: true,
      markingSerial: current.serial, markingAlt: current.button === 2,
      isCurrent: () => gesture === current,
    }).then(geometry => {
      if (gesture !== current) return;
      current.geometry = geometry;
      if (current.position) point(current, ...current.position);
    });
  }

  function buttonReleased(dx, dy, altDown) {
    const current = gesture;
    if (!altDown) {
      chooseDirection(dx, dy);
      return;
    }
    if (current.altEnded) {
      chooseDirection(...(current.position ?? [dx, dy]));
      return;
    }
    current.altPhase = true;
    point(current, dx, dy);
    window.clearTimeout(current.previewTimer);
    showPreview(current);
    current.tracking = true;
    void trackPointer(current.anchor, current.serial, "alt").catch(() => "cancelled").then(result => {
      current.tracking = false;
      if (gesture !== current) return;
      if (result === "cancelled") { cancel(); return; }
      const release = result?.released;
      if (release) chooseDirection(release[0], release[1]);
      else if (current.altEnded) chooseDirection(...current.position);
    });
  }

  function completeMiddle(current) {
    if (gesture !== current) return;
    const dom = current.domRelease;
    const position = dom && directionOf(dom[0], dom[1], current.layout.mode) ? dom : current.nativeRelease ?? dom;
    if (position) buttonReleased(position[0], position[1], false);
    else cancel();
  }

  listenMotion(([serial, dx, dy]) => {
    // Use the local pointer while it is delivering motion. Screen coordinates
    // keep tracking alive when the pointer has left the WebView.
    if (gesture?.serial === serial && Date.now() - (gesture.lastLocalMotion ?? 0) >= 80) point(gesture, dx, dy);
  });
  listenCancel(serial => {
    if (gesture?.serial === serial) cancel();
  });

  const consume = event => {
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  document.addEventListener("contextmenu", event => {
    if (event.button === 2 && consumedButton === 2) consume(event);
  }, true);
  for (const type of ["mousedown", "auxclick"]) document.addEventListener(type, event => {
    // Prevent Chromium's middle-button autoscroll and middle-click link actions.
    if (event.button === 1 && consumedButton === 1) consume(event);
  }, true);
  document.addEventListener("pointerdown", event => {
    // Windows can deliver the context menu event after the gesture is finished.
    // A new press starts a new right-click, independent of dispatch timing.
    consumedButton = undefined;
    const altRight = event.button === 2 && event.altKey;
    const middle = event.button === 1 && !event.altKey;
    if ((!altRight && !middle) || event.isPrimary === false ||
        event.ctrlKey || event.shiftKey || event.metaKey || !canOpen(event)) return;
    const layout = readMarkingMenu(storage, shelf);
    if (altRight ? layout.trigger === "middle" : layout.trigger === "alt-right") return;
    cancel();
    panel.close(menu);
    consumedButton = event.button;
    usedAlt = altRight;
    consume(event);
    if (event.isTrusted) {
      try { event.target.setPointerCapture(event.pointerId); } catch {}
    }
    const current = {
      id: event.pointerId,
      button: event.button,
      trusted: event.isTrusted,
      serial: ++serial,
      anchor: {x: event.clientX, y: event.clientY},
      layout,
      target: rememberTarget?.(),
    };
    gesture = current;
    render(current);
    current.previewTimer = window.setTimeout(() => showPreview(current), 140);
    if (altRight) current.expiry = window.setTimeout(cancel, 31000);
    current.tracking = true;
    void trackPointer(current.anchor, current.serial, altRight ? "right" : "middle").catch(() => "cancelled").then(result => {
      if (gesture !== current) return;
      if (result === "cancelled") { cancel(); return; }
      if (current.altPhase) return;
      current.tracking = false;
      const release = result?.released;
      if (current.button === 1) {
        current.nativeRelease = release;
        if (current.domRelease || (current.lost && release)) completeMiddle(current);
        // Windows can report release before WebView2 delivers its queued event.
        else current.releaseTimer = window.setTimeout(() => completeMiddle(current), 60);
        return;
      }
      const dom = current.domRelease;
      const position = release && dom && directionOf(dom[0], dom[1], current.layout.mode)
        ? [dom[0], dom[1], release[2]] : release ?? dom;
      if (position) buttonReleased(position[0], position[1], position[2]);
      else if (current.lost) cancel();
    });
  }, true);
  document.addEventListener("pointermove", event => {
    if (!gesture || event.pointerId !== gesture.id) return;
    gesture.lastLocalMotion = Date.now();
    const dx = event.clientX - gesture.anchor.x;
    const dy = event.clientY - gesture.anchor.y;
    point(gesture, dx, dy);
    if (!gesture.previewRequested && directionOf(dx, dy, gesture.layout.mode)) {
      window.clearTimeout(gesture.previewTimer);
      showPreview(gesture);
    }
  }, true);
  function releaseButton(event) {
    if (!gesture || gesture.altPhase || event.button !== gesture.button ||
        (event.type === "pointerup" && event.pointerId !== gesture.id)) return;
    consume(event);
    const position = [event.clientX - gesture.anchor.x, event.clientY - gesture.anchor.y];
    if (gesture.button === 2 && gesture.trusted && gesture.tracking) {
      gesture.domRelease = [...position, event.altKey];
      return;
    }
    // For real middle-button input, keep the preview up until Windows
    // observes the physical release, even if WebView2 drops pointer capture.
    if (gesture.button === 1 && event.isTrusted && (gesture.tracking || gesture.releaseTimer !== undefined)) {
      gesture.domRelease = [...position, false];
      if (!gesture.tracking) completeMiddle(gesture);
      return;
    }
    // A local directional release is definitive. Wait for Windows when the
    // WebView reports no direction, as the pointer may be outside the note.
    if (directionOf(...position, gesture.layout.mode) || !gesture.tracking) {
      buttonReleased(...position, gesture.button === 2 && event.altKey);
    } else {
      gesture.domRelease = [...position, event.altKey];
    }
  }
  document.addEventListener("pointerup", releaseButton, true);
  document.addEventListener("mouseup", releaseButton, true);
  document.addEventListener("pointercancel", pointerLost, true);
  document.addEventListener("lostpointercapture", pointerLost, true);
  document.addEventListener("keydown", event => {
    if (event.key === "Alt" && !event.repeat && !gesture) usedAlt = false;
    if (gesture && event.key === "Escape") { consume(event); cancel(); }
  }, true);
  document.addEventListener("keyup", event => {
    if (event.key !== "Alt" || !usedAlt) return;
    usedAlt = false;
    consume(event);
    if (!gesture) return;
    gesture.altEnded = true;
    if (gesture.altPhase) {
      const current = gesture;
      if (!current.tracking) chooseDirection(...current.position);
      else if (!current.trusted) current.releaseTimer = window.setTimeout(() => {
        if (gesture === current) chooseDirection(...current.position);
      }, 60);
    }
  }, true);
  window.addEventListener("blur", cancel);
}
