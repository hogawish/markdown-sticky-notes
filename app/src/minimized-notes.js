import { isDarkColor } from "./appearance.js";
import { bindMarkingMenu } from "./marking-menu.js";
import { createNotePanel } from "./note-panel.js";

const { invoke } = window.__TAURI__.core;
const notes = document.getElementById("notes");
const shelfWindow = window.__TAURI__.window.getCurrentWindow();
const menu = document.getElementById("marking-menu");
const panel = createNotePanel(invoke, console.error);
const actions = {
  restore: "restore_minimized_screen",
  list: "open_list",
  toggleStack: "toggle_minimized_stack",
};

bindMarkingMenu({
  document, window, menu, panel, storage: localStorage, shelf: true,
  canOpen: event => !!event.target.closest("#notes button"),
  available: action => Object.hasOwn(actions, action),
  execute: (action, menuClosed) => {
    void Promise.resolve(menuClosed).then(() => invoke(actions[action])).catch(console.error);
  },
  trackPointer: ({x, y}, serial, input) => invoke("track_marking_pointer", {x, y, serial, input, pixelRatio: window.devicePixelRatio}),
  listenMotion: callback => {
    void shelfWindow.listen("sticky-marking-motion", ({payload}) => callback(payload)).catch(console.error);
  },
  listenCancel: callback => {
    void shelfWindow.listen("sticky-marking-cancelled", ({payload}) => callback(payload)).catch(console.error);
  },
});
await shelfWindow.listen("sticky-dismiss-note-panel", () => void panel.dismiss().catch(console.error));

function render(chips) {
  if (!chips.length) panel.close(menu);
  notes.replaceChildren(...chips.map(chip => {
    const button = document.createElement("button");
    button.type = "button";
    const title = document.createElement("span");
    title.textContent = chip.title || "無題";
    button.title = title.textContent;
    button.append(title);
    button.style.setProperty("--paper", chip.color);
    button.classList.toggle("dark", isDarkColor(chip.color));
    button.addEventListener("click", async () => {
      button.disabled = true;
      try { await invoke("restore_minimized_note", { label: chip.label }); }
      catch (error) { button.title = String(error); button.disabled = false; }
    });
    return button;
  }));
}

notes.addEventListener("contextmenu", async event => {
  if (!event.target.closest("button")) return;
  event.preventDefault();
  try { await invoke("open_minimized_menu"); }
  catch (error) { console.error(error); }
});

function applyLayout(layout) {
  if (notes.classList.contains("vertical") !== layout.vertical) {
    notes.scrollLeft = 0;
    notes.scrollTop = 0;
  }
  notes.classList.toggle("vertical", layout.vertical);
  notes.classList.toggle("stacked", layout.stacked);
  notes.style.setProperty("--chip-width", layout.chip_width + "px");
  notes.style.setProperty("--chip-height", layout.chip_height + "px");
  notes.style.setProperty("--chip-step", layout.step + "px");
  notes.style.setProperty("--chip-font", layout.font_size + "px");
}

notes.addEventListener("wheel", event => {
  if (notes.classList.contains("vertical")) {
    if (notes.scrollHeight <= notes.clientHeight) return;
    event.preventDefault();
    notes.scrollTop += event.deltaY || event.deltaX;
  } else {
    if (notes.scrollWidth <= notes.clientWidth) return;
    event.preventDefault();
    notes.scrollLeft += event.deltaX || event.deltaY;
  }
}, { passive: false });

let revision = -1;
function renderSnapshot(snapshot) {
  if (snapshot.revision <= revision) return;
  revision = snapshot.revision;
  applyLayout(snapshot.layout);
  render(snapshot.chips);
}

// A startup reply can arrive after a newer shelf event.
await shelfWindow.listen("sticky-minimized-shelf", event => renderSnapshot(event.payload));
renderSnapshot(await invoke("minimized_shelf_snapshot"));
