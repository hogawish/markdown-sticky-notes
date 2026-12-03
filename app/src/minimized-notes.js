import { isDarkColor } from "./appearance.js";
import { bindMarkingMenu } from "./marking-menu.js";
import { createNotePanel } from "./note-panel.js";

const { invoke } = window.__TAURI__.core;
const notes = document.getElementById("notes");
const shelfWindow = window.__TAURI__.window.getCurrentWindow();
const menu = document.getElementById("marking-menu");
const panel = createNotePanel(invoke, console.error);

bindMarkingMenu({
  document, window, menu, panel, storage: localStorage, shelf: true,
  canOpen: event => !!event.target.closest("#notes button"),
  available: action => action === "restore" || action === "list",
  execute: action => void invoke(action === "restore" ? "restore_minimized_screen" : "open_list").catch(console.error),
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
    button.textContent = chip.title || "無題";
    button.title = button.textContent;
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

notes.addEventListener("wheel", event => {
  if (notes.scrollWidth <= notes.clientWidth) return;
  event.preventDefault();
  notes.scrollLeft += event.deltaX || event.deltaY;
}, { passive: false });

await shelfWindow.listen("sticky-minimized-notes", event => render(event.payload));
render(await invoke("minimized_notes"));
