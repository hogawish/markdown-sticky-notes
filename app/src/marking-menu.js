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
};
const defaults = {
  mode: 4,
  up: "pin", right: "tab", down: "minimize", left: "list",
  "up-right": "color", "down-right": "duplicate", "down-left": "layers", "up-left": "size",
};
const storageKey = "sticky.markingMenu";

export function readMarkingMenu(storage) {
  let saved;
  try { saved = JSON.parse(storage.getItem(storageKey)); } catch {}
  const assignments = Object.fromEntries(eightDirections.map(direction => {
    const action = saved?.[direction];
    return [direction, typeof action === "string" && Object.hasOwn(markingActions, action) ? action : defaults[direction]];
  }));
  return {mode: saved?.mode === 8 ? 8 : 4, ...assignments};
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

export function bindMarkingSettings(section, storage) {
  const fields = [...section.querySelectorAll("select[data-direction]")];
  const mode = section.querySelector("#marking-mode");
  for (const field of fields) {
    const doc = field.ownerDocument;
    field.replaceChildren(...Object.entries(markingActions).map(([value, label]) => {
      const option = doc.createElement("option");
      option.value = value;
      option.textContent = label;
      return option;
    }));
  }
  const status = section.querySelector("[role=status]");
  const refresh = () => {
    const saved = readMarkingMenu(storage);
    mode.value = String(saved.mode);
    for (const field of fields) {
      field.value = saved[field.dataset.direction];
      field.closest("label").hidden = saved.mode === 4 && !fourDirections.includes(field.dataset.direction);
    }
    status.textContent = "";
  };
  const save = layout => {
    try {
      storage.setItem(storageKey, JSON.stringify(layout));
      refresh();
    } catch {
      refresh();
      status.textContent = "割り当てを保存できませんでした。";
    }
  };
  section.addEventListener("change", event => {
    if (event.target === mode || fields.includes(event.target)) {
      save({mode: Number(mode.value), ...Object.fromEntries(fields.map(field => [field.dataset.direction, field.value]))});
    }
  });
  section.querySelector("button").addEventListener("click", () => save(defaults));
  return refresh;
}

export function bindMarkingMenu({ document, window, menu, panel, storage, canOpen, available, execute, trackPointer, listenMotion }) {
  const buttons = [...menu.querySelectorAll("button[data-direction]")];
  let gesture;
  let suppressContext = false;
  let displayedLayout;
  let serial = 0;
  let usedAlt = false;

  function highlight(direction) {
    for (const button of buttons) button.classList.toggle("armed", button.dataset.direction === direction);
  }

  function render(current) {
    displayedLayout = current.layout;
    for (const button of buttons) {
      const direction = button.dataset.direction;
      const action = current.layout[direction];
      button.hidden = current.layout.mode === 4 && !fourDirections.includes(direction);
      button.textContent = markingActions[action];
      button.disabled = !available(action);
    }
  }

  function finish() {
    const current = gesture;
    gesture = undefined;
    window.clearTimeout(current.previewTimer);
    window.clearTimeout(current.expiry);
    menu.hidden = true;
    menu.classList.remove("marking-preview");
    highlight(null);
    return current;
  }

  function cancel() {
    if (gesture) finish();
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
    highlight(available(current.layout[direction]) ? direction : null);
  }

  function selectionAt(current, dx, dy) {
    return directionAt(current.anchor, dx, dy, current.layout.mode, menu.hidden ? [] : buttons, current.direction);
  }

  function chooseDirection(dx, dy) {
    const direction = selectionAt(gesture, dx, dy);
    const current = finish();
    const action = current.layout[direction];
    if (available(action)) execute(action);
    else void panel.open(menu, {anchor: current.anchor, width: 336, centered: true});
  }

  function showPreview(current) {
    const width = Math.min(window.innerWidth, 336);
    const height = Math.min(window.innerHeight, 176);
    menu.style.left = Math.max(0, Math.min(window.innerWidth - width, current.anchor.x - width / 2)) + "px";
    menu.style.top = Math.max(0, Math.min(window.innerHeight - height, current.anchor.y - height / 2)) + "px";
    menu.classList.add("marking-preview");
    menu.hidden = false;
    if (current.position) point(current, ...current.position);
  }

  function rightReleased(dx, dy, altDown) {
    const current = gesture;
    if (!altDown || directionOf(dx, dy, current.layout.mode)) {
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
    void trackPointer(current.anchor, current.serial, true).catch(() => null).then(release => {
      current.tracking = false;
      if (gesture !== current) return;
      if (release) chooseDirection(release[0], release[1]);
      else if (current.altEnded) chooseDirection(...current.position);
    });
  }

  listenMotion(([serial, dx, dy]) => {
    // Use the local pointer while it is delivering motion. Screen coordinates
    // keep tracking alive when the pointer has left the WebView.
    if (gesture?.serial === serial && Date.now() - (gesture.lastLocalMotion ?? 0) >= 80) point(gesture, dx, dy);
  });

  for (const button of buttons) button.addEventListener("click", () => {
    if (gesture || !displayedLayout) return;
    const action = displayedLayout[button.dataset.direction];
    if (!available(action)) return;
    panel.close(menu);
    execute(action);
  });

  const consume = event => {
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  document.addEventListener("contextmenu", event => {
    if (event.button === 2 && (suppressContext || (event.altKey && canOpen(event)))) consume(event);
  }, true);
  document.addEventListener("pointerdown", event => {
    // Windows can deliver the context menu event after the gesture is finished.
    // A new press starts a new right-click, independent of dispatch timing.
    suppressContext = false;
    if (event.button !== 2 || event.isPrimary === false || !event.altKey ||
        event.ctrlKey || event.shiftKey || event.metaKey || !canOpen(event)) return;
    cancel();
    panel.close(menu);
    suppressContext = true;
    usedAlt = true;
    consume(event);
    if (event.isTrusted) {
      try { event.target.setPointerCapture(event.pointerId); } catch {}
    }
    const current = {
      id: event.pointerId,
      serial: ++serial,
      anchor: {x: event.clientX, y: event.clientY},
      layout: readMarkingMenu(storage),
    };
    gesture = current;
    render(current);
    current.previewTimer = window.setTimeout(() => showPreview(current), 140);
    current.expiry = window.setTimeout(cancel, 31000);
    current.tracking = true;
    void trackPointer(current.anchor, current.serial).catch(() => null).then(release => {
      current.tracking = false;
      if (gesture !== current || current.altPhase) return;
      const position = release ?? current.domRelease;
      if (position) rightReleased(...position);
      else if (current.lost) cancel();
    });
  }, true);
  document.addEventListener("pointermove", event => {
    if (!gesture || event.pointerId !== gesture.id) return;
    gesture.lastLocalMotion = Date.now();
    const dx = event.clientX - gesture.anchor.x;
    const dy = event.clientY - gesture.anchor.y;
    point(gesture, dx, dy);
    if (menu.hidden && directionOf(dx, dy, gesture.layout.mode)) {
      window.clearTimeout(gesture.previewTimer);
      showPreview(gesture);
    }
  }, true);
  function releaseRightButton(event) {
    if (!gesture || gesture.altPhase || event.button !== 2 ||
        (event.type === "pointerup" && event.pointerId !== gesture.id)) return;
    consume(event);
    const position = [event.clientX - gesture.anchor.x, event.clientY - gesture.anchor.y];
    // A local directional release is definitive. Wait for Windows when the
    // WebView reports no direction, as the pointer may be outside the note.
    if (directionOf(...position, gesture.layout.mode) || !gesture.tracking) rightReleased(...position, event.altKey);
    else gesture.domRelease = [...position, event.altKey];
  }
  document.addEventListener("pointerup", releaseRightButton, true);
  document.addEventListener("mouseup", releaseRightButton, true);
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
    if (gesture.altPhase && (!gesture.tracking || directionOf(...gesture.position, gesture.layout.mode))) chooseDirection(...gesture.position);
  }, true);
  window.addEventListener("blur", cancel);
}
