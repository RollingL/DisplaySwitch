"use strict";

// Settings page: choose which displays the app controls, correct or rename
// their inputs, and edit the hotkeys. The app validates what is saved,
// re-registers the hotkeys and writes config.json.

const invoke = window.__TAURI__.core.invoke;

const TEXT = {
  en: {
    displays: "Displays to control",
    displaysIntro: "Only ticked displays are read, switched and shown in the menu. The others are never touched.",
    choose: "Several displays are connected. Tick the one you want to control, then click Save.",
    noDisplays: "No display that supports DDC/CI was found.",
    notConnected: "not connected",
    inputsTitle: "Inputs",
    inputsIntro:
      "Rename an input to what is plugged into it, or correct the list if the display reports it wrongly. The number is the display's code for the input.",
    customNote: "edited list",
    pending: "This display's inputs appear here a few seconds after you click Save.",
    inputName: "Name",
    inputNumber: "Number",
    addInput: "Add Input",
    restore: "Use the Display's Own List",
    general: "General",
    autostart: "Start automatically at login",
    autostartHint: "Takes effect immediately; there is no need to click Save.",
    hotkeys: "Hotkeys",
    intro: "Press a hotkey in any app to switch input.",
    add: "Add Hotkey",
    reset: "Restore Default Hotkeys",
    save: "Save",
    remove: "Remove",
    actionToggle: "Switch between inputs",
    actionSwitch: "Switch to one input",
    action: "Action",
    display: "Display",
    allDisplays: "All controlled displays",
    input: "Input",
    inputs: "Inputs to switch between (none ticked = all)",
    record: "Click to set hotkey",
    press: "Press the keys… Esc cancels",
    needModifier: "Include a modifier key such as Ctrl, Alt or Shift.",
    duplicate: "Same key combination as hotkey {n}.",
    saved: "Saved. The changes are active now.",
    unsaved: "Unsaved changes",
    notSaved: "Not saved. Fix the marked hotkeys.",
    badInputs: "Not saved. {name}: every input needs a name and its own number from 0 to 255.",
    savedThenEdited: "Saved, but you have made changes since. Click Save again to keep them.",
    ambiguous: "cannot be told apart from an identical display",
    offlineInputs: "Not connected. Its inputs can be edited when it is.",
    resetDone: "Default hotkeys restored. Click Save to apply.",
    failed: "Could not reach the app: {e}",
    empty: "No hotkeys yet. Add one to switch inputs from the keyboard.",
  },
  zh: {
    displays: "受控显示器",
    displaysIntro: "只有勾选的显示器才会被读取、切换，并出现在菜单里。没勾选的显示器程序完全不会去碰。",
    choose: "检测到多台显示器。请勾选你想控制的那一台，然后点“保存”。",
    noDisplays: "没有找到支持 DDC/CI 的显示器。",
    notConnected: "未连接",
    inputsTitle: "输入源",
    inputsIntro: "可以把输入源改名成它接的设备；显示器自报的列表不对时，也可以在这里改。编号是显示器内部对这个输入源的代号。",
    customNote: "已手动修改",
    pending: "点“保存”后稍等几秒，这里会列出这台显示器的输入源。",
    inputName: "名称",
    inputNumber: "编号",
    addInput: "添加输入源",
    restore: "恢复为显示器自报的列表",
    general: "通用",
    autostart: "开机时自动启动",
    autostartHint: "勾选或取消后立即生效，不需要点“保存”。",
    hotkeys: "快捷键",
    intro: "在任何程序里按下快捷键，即可切换输入源。",
    add: "添加快捷键",
    reset: "恢复默认快捷键",
    save: "保存",
    remove: "删除",
    actionToggle: "在输入源之间切换",
    actionSwitch: "切到指定输入源",
    action: "动作",
    display: "显示器",
    allDisplays: "全部受控显示器",
    input: "输入源",
    inputs: "来回切换的输入源（都不选 = 全部）",
    record: "点击设置快捷键",
    press: "请按下组合键… 按 Esc 取消",
    needModifier: "快捷键必须包含修饰键，例如 Ctrl、Alt 或 Shift。",
    duplicate: "与第 {n} 条快捷键重复。",
    saved: "已保存，修改已生效。",
    unsaved: "有未保存的修改",
    notSaved: "未保存，请修改标出的快捷键。",
    badInputs: "未保存。{name}：每个输入源都要有名称，编号必须是 0 到 255 且互不相同。",
    savedThenEdited: "已保存，但之后你又做了修改。再点一次“保存”才会保留它们。",
    ambiguous: "与另一台相同的显示器无法区分",
    offlineInputs: "未连接。连接后可以编辑它的输入源。",
    resetDone: "已恢复默认快捷键，点击“保存”生效。",
    failed: "无法连接应用：{e}",
    empty: "还没有快捷键。添加一条，就能用键盘切换输入源。",
  },
};

const MODIFIER_LABELS = {
  macos: { Control: "⌃", Alt: "⌥", Shift: "⇧", Super: "⌘" },
  other: { Control: "Ctrl", Alt: "Alt", Shift: "Shift", Super: "Win" },
};
const KEY_LABELS = {
  ArrowUp: "↑",
  ArrowDown: "↓",
  ArrowLeft: "←",
  ArrowRight: "→",
  Backquote: "`",
  Minus: "-",
  Equal: "=",
  BracketLeft: "[",
  BracketRight: "]",
  Backslash: "\\",
  Semicolon: ";",
  Quote: "'",
  Comma: ",",
  Period: ".",
  Slash: "/",
};

const state = {
  lang: "en",
  platform: "macos",
  hotkeys: [],
  defaults: [],
  // Every display found: { id, name }.
  available: [],
  // Ids of the ticked displays.
  controlled: new Set(),
  needsChoice: false,
  // Per display id: { inputs, reported, custom }. Only displays the app
  // already controls have an entry; a newly ticked one gets it after saving.
  lists: new Map(),
  commonInputs: [],
  errors: new Map(),
  recording: null,
  dirty: false,
  // Counts edits, so that a save can tell whether the page moved on while
  // it was under way.
  version: 0,
  saving: false,
  // The app reported new display information while a field was being typed in.
  refreshWaiting: false,
};

const logic = window.SettingsLogic;

const rows = document.getElementById("rows");
const status = document.getElementById("status");

function t(key, values = {}) {
  let text = (TEXT[state.lang] || TEXT.en)[key] || key;
  for (const [name, value] of Object.entries(values)) {
    text = text.replace(`{${name}}`, value);
  }
  return text;
}

function applyText(root) {
  for (const node of root.querySelectorAll("[data-text]")) {
    node.textContent = t(node.dataset.text);
  }
  for (const node of root.querySelectorAll("[data-label]")) {
    node.setAttribute("aria-label", t(node.dataset.label));
  }
}

/** "Control+Alt+Super+I" as the platform writes it: ⌃⌥⌘I or Ctrl+Alt+Win+I. */
function formatShortcut(shortcut) {
  const mac = state.platform === "macos";
  const labels = mac ? MODIFIER_LABELS.macos : MODIFIER_LABELS.other;
  const parts = shortcut.split("+").map((part) => part.trim());
  const pretty = parts.map((part) => labels[part] || KEY_LABELS[part] || part);
  return pretty.join(mac ? "" : "+");
}

/** The shortcut a keydown describes, or null while only modifiers are down. */
function shortcutFromEvent(event) {
  const mods = [];
  if (event.ctrlKey) mods.push("Control");
  if (event.altKey) mods.push("Alt");
  if (event.shiftKey) mods.push("Shift");
  if (event.metaKey) mods.push("Super");
  const code = event.code;
  if (!code || /^(Control|Alt|Shift|Meta|OS)(Left|Right)?$/.test(code)) {
    return null;
  }
  const letter = /^Key([A-Z])$/.exec(code);
  const digit = /^Digit([0-9])$/.exec(code);
  const key = letter ? letter[1] : digit ? digit[1] : code;
  return { mods, key, text: [...mods, key].join("+") };
}

function normalized(shortcut) {
  const parts = shortcut.split("+").map((part) => part.trim().toLowerCase());
  return parts.sort().join("+");
}

function displayName(id) {
  const found = state.available.find((d) => d.id === id);
  if (!found) return `${id} (${t("notConnected")})`;
  return found.connected ? found.name : `${found.name} (${t("notConnected")})`;
}

/** Ids of the ticked displays, connected or not. */
function controlledIds() {
  return state.available.map((d) => d.id).filter((id) => state.controlled.has(id));
}

/** The inputs to offer for a hotkey: its display's, else every controlled display's. */
function inputsFor(hotkey) {
  const ids = hotkey.display ? [hotkey.display] : controlledIds();
  let inputs = ids.flatMap((id) => (state.lists.has(id) ? state.lists.get(id).inputs : []));
  if (inputs.length === 0) inputs = state.commonInputs;
  const seen = new Map();
  for (const input of inputs) {
    if (Number.isInteger(input.value) && !seen.has(input.value)) seen.set(input.value, input.name);
  }
  // Keep whatever the hotkey already uses, even if no display offers it now.
  const used = hotkey.action === "switch" ? [hotkey.input] : hotkey.inputs || [];
  for (const value of used) {
    if (value != null && !seen.has(value)) seen.set(value, `Input ${value}`);
  }
  return [...seen].map(([value, name]) => ({ value, name }));
}

function option(value, label) {
  const node = document.createElement("option");
  node.value = value;
  node.textContent = label;
  return node;
}

function setStatus(text, kind = "") {
  status.textContent = text;
  status.className = kind;
}

function changed() {
  state.dirty = true;
  state.version += 1;
  setStatus(t("unsaved"));
}

function render() {
  stopRecording();
  renderAvailable();
  renderInputLists();
  renderHotkeys();
}

// Displays to control.

function renderAvailable() {
  const list = document.getElementById("available");
  list.replaceChildren();
  for (const display of state.available) {
    const item = document.createElement("li");
    const label = document.createElement("label");
    const box = document.createElement("input");
    box.type = "checkbox";
    box.checked = state.controlled.has(display.id) && !display.ambiguous;
    // Two identical displays that cannot be told apart are never controlled.
    box.disabled = display.ambiguous;
    box.addEventListener("change", () => {
      if (box.checked) state.controlled.add(display.id);
      else state.controlled.delete(display.id);
      changed();
      render();
    });
    const id = document.createElement("span");
    id.className = "hint id";
    id.textContent = display.id;
    label.append(box, document.createTextNode(` ${display.name} `), id);
    const note = display.ambiguous ? t("ambiguous") : display.connected ? "" : t("notConnected");
    if (note) {
      const tag = document.createElement("span");
      tag.className = "hint tag";
      tag.textContent = ` ${note}`;
      label.append(tag);
    }
    item.append(label);
    list.append(item);
  }
  document.getElementById("none").hidden = state.available.length > 0;
  document.getElementById("choose").hidden = !(state.needsChoice && state.controlled.size === 0);
}

// Input lists.

function renderInputLists() {
  const host = document.getElementById("input-lists");
  host.replaceChildren();
  const ids = controlledIds();
  document.getElementById("inputs-section").hidden = ids.length === 0;
  for (const id of ids) host.append(buildInputList(id));
}

function buildInputList(id) {
  const card = document.getElementById("input-list").content.firstElementChild.cloneNode(true);
  applyText(card);
  card.querySelector(".name").textContent = displayName(id);
  const list = state.lists.get(id);
  const table = card.querySelector("table");
  const actions = card.querySelector(".actions");
  if (!list || (!list.custom && list.reported.length === 0)) {
    // Ticked just now, still being read, or not connected: nothing to edit yet.
    const display = state.available.find((d) => d.id === id);
    const pending = card.querySelector(".pending");
    if (display && !display.connected) pending.textContent = t("offlineInputs");
    pending.hidden = false;
    table.hidden = true;
    actions.hidden = true;
    return card;
  }
  card.querySelector(".custom-note").hidden = !list.custom;
  // Nothing to go back to while the display is not there to report its own list.
  card.querySelector(".restore").hidden = !list.custom || list.reported.length === 0;
  const edited = () => {
    list.custom = true;
    changed();
  };
  const body = card.querySelector("tbody");
  list.inputs.forEach((input, index) => {
    const row = document.createElement("tr");
    const name = document.createElement("input");
    name.type = "text";
    name.value = input.name;
    name.maxLength = 40;
    name.addEventListener("input", () => {
      input.name = name.value;
      edited();
    });
    // Other parts of the page show the name: redraw them once editing ends.
    name.addEventListener("change", render);
    const number = document.createElement("input");
    number.type = "number";
    number.min = "0";
    number.max = "255";
    number.value = String(input.value);
    number.addEventListener("input", () => {
      const value = Number(number.value);
      input.value = number.value !== "" && Number.isInteger(value) && value >= 0 && value <= 255 ? value : null;
      number.classList.toggle("bad", input.value === null);
      edited();
    });
    number.addEventListener("change", render);
    const remove = document.createElement("button");
    remove.type = "button";
    remove.className = "danger";
    remove.textContent = t("remove");
    remove.addEventListener("click", () => {
      list.inputs.splice(index, 1);
      edited();
      render();
    });
    for (const control of [name, number, remove]) {
      const cell = document.createElement("td");
      cell.append(control);
      row.append(cell);
    }
    body.append(row);
  });
  card.querySelector(".add-input").addEventListener("click", () => {
    const used = new Set(list.inputs.map((input) => input.value));
    const free = [15, 16, 17, 18, 27, ...Array(256).keys()].find((value) => !used.has(value));
    list.inputs.push({ value: free, name: `Input ${free}` });
    edited();
    render();
  });
  card.querySelector(".restore").addEventListener("click", () => {
    list.inputs = structuredClone(list.reported);
    list.custom = false;
    changed();
    render();
  });
  return card;
}

// Hotkeys.

function renderHotkeys() {
  rows.replaceChildren();
  state.hotkeys.forEach((hotkey, index) => rows.append(buildRow(hotkey, index)));
  document.getElementById("empty").hidden = state.hotkeys.length > 0;
}

function buildRow(hotkey, index) {
  const row = document.getElementById("row").content.firstElementChild.cloneNode(true);
  applyText(row);

  const recorder = row.querySelector(".recorder");
  recorder.textContent = hotkey.shortcut ? formatShortcut(hotkey.shortcut) : t("record");
  recorder.classList.toggle("unset", !hotkey.shortcut);
  recorder.addEventListener("click", () => startRecording(index, recorder));

  const action = row.querySelector(".action");
  action.value = hotkey.action;
  action.addEventListener("change", () => {
    const inputs = inputsFor(hotkey);
    if (action.value === "switch") {
      const first = (hotkey.inputs || [])[0];
      state.hotkeys[index] = {
        shortcut: hotkey.shortcut,
        display: hotkey.display,
        action: "switch",
        input: first != null ? first : inputs.length ? inputs[0].value : 15,
      };
    } else {
      state.hotkeys[index] = {
        shortcut: hotkey.shortcut,
        display: hotkey.display,
        action: "toggle",
        inputs: [],
      };
    }
    changed();
    render();
  });

  // Which display: only worth asking when more than one is controlled, or
  // when the hotkey already names one.
  const ids = controlledIds();
  const display = row.querySelector(".display");
  display.append(option("", t("allDisplays")));
  for (const id of ids) display.append(option(id, displayName(id)));
  if (hotkey.display && !ids.includes(hotkey.display)) {
    display.append(option(hotkey.display, displayName(hotkey.display)));
  }
  display.value = hotkey.display || "";
  row.querySelector(".display-field").hidden = ids.length < 2 && !hotkey.display;
  display.addEventListener("change", () => {
    hotkey.display = display.value || null;
    changed();
    render();
  });

  const inputs = inputsFor(hotkey);
  row.querySelector(".target-switch").hidden = hotkey.action !== "switch";
  row.querySelector(".target-toggle").hidden = hotkey.action !== "toggle";
  if (hotkey.action === "switch") {
    const select = row.querySelector(".input");
    for (const input of inputs) select.append(option(String(input.value), input.name));
    select.value = String(hotkey.input);
    select.addEventListener("change", () => {
      hotkey.input = Number(select.value);
      changed();
    });
  } else {
    const checks = row.querySelector(".checks");
    for (const input of inputs) {
      const label = document.createElement("label");
      const box = document.createElement("input");
      box.type = "checkbox";
      box.value = String(input.value);
      box.checked = (hotkey.inputs || []).includes(input.value);
      box.addEventListener("change", () => {
        hotkey.inputs = [...checks.querySelectorAll("input:checked")].map((b) => Number(b.value));
        changed();
      });
      label.append(box, document.createTextNode(` ${input.name}`));
      checks.append(label);
    }
  }

  row.querySelector(".remove").addEventListener("click", () => {
    state.hotkeys.splice(index, 1);
    state.errors.clear();
    changed();
    render();
  });

  showError(row, state.errors.get(index));
  return row;
}

function showError(row, message) {
  const node = row.querySelector(".error");
  node.textContent = message || "";
  node.hidden = !message;
  row.classList.toggle("invalid", Boolean(message));
}

// Recording. The app's global hotkeys are switched off meanwhile: otherwise
// the system would swallow a combination that is already bound, and pressing
// it would switch an input.

function startRecording(index, button) {
  if (state.recording && state.recording.index === index) return;
  stopRecording();
  state.recording = { index, button, previous: button.textContent };
  button.classList.add("recording");
  button.textContent = t("press");
  invoke("set_recording", { recording: true });
}

function stopRecording() {
  const recording = state.recording;
  if (!recording) return;
  state.recording = null;
  recording.button.classList.remove("recording");
  recording.button.textContent = recording.previous;
  invoke("set_recording", { recording: false });
  if (state.refreshWaiting) setTimeout(() => window.__modelChanged(), 0);
}

window.addEventListener(
  "keydown",
  (event) => {
    const recording = state.recording;
    if (!recording) return;
    event.preventDefault();
    event.stopPropagation();
    const pressed = shortcutFromEvent(event);
    if (!pressed) return;
    const row = recording.button.closest(".row");
    if (pressed.key === "Escape" && pressed.mods.length === 0) {
      stopRecording();
      return;
    }
    if (pressed.mods.length === 0) {
      showError(row, t("needModifier"));
      return;
    }
    const index = recording.index;
    state.hotkeys[index].shortcut = pressed.text;
    state.errors.delete(index);
    const same = state.hotkeys.findIndex(
      (other, i) => i !== index && other.shortcut && normalized(other.shortcut) === normalized(pressed.text),
    );
    if (same >= 0) state.errors.set(index, t("duplicate", { n: same + 1 }));
    changed();
    render();
  },
  true,
);

window.addEventListener("blur", stopRecording);
document.addEventListener("mousedown", (event) => {
  if (state.recording && event.target !== state.recording.button) stopRecording();
});

document.getElementById("add").addEventListener("click", () => {
  state.hotkeys.push({ shortcut: "", display: null, action: "toggle", inputs: [] });
  changed();
  render();
  const recorders = rows.querySelectorAll(".recorder");
  recorders[recorders.length - 1].focus();
});

document.getElementById("reset").addEventListener("click", () => {
  state.hotkeys = structuredClone(state.defaults);
  state.errors.clear();
  state.dirty = true;
  state.version += 1;
  render();
  setStatus(t("resetDone"));
});

document.getElementById("save").addEventListener("click", async () => {
  if (state.saving) return;
  stopRecording();
  const built = logic.buildSavePayload(state);
  if (built.invalid) {
    setStatus(t("badInputs", { name: displayName(built.invalid) }), "bad");
    return;
  }
  // Edits made while the request is under way are not part of it.
  const sent = state.version;
  const save = document.getElementById("save");
  state.saving = true;
  save.disabled = true;
  try {
    const outcome = await invoke("save_settings", built.payload);
    const covered = logic.saveCoversPage(sent, state.version);
    if (!outcome.saved) {
      state.errors = new Map(outcome.errors.map((error) => [error.index, error.message]));
      renderHotkeys();
      setStatus(outcome.message || t("notSaved"), "bad");
    } else if (covered) {
      state.errors.clear();
      state.dirty = false;
      // Take the app's view of what was saved. Anything it learns later
      // about the displays arrives through `__modelChanged`.
      await load(true);
      setStatus(t("saved"), "good");
    } else {
      state.errors.clear();
      setStatus(t("savedThenEdited"));
    }
  } catch (error) {
    setStatus(t("failed", { e: String(error) }), "bad");
  } finally {
    state.saving = false;
    save.disabled = false;
  }
});

// Start at login is applied the moment the box is ticked. Afterwards the box
// shows what the system has actually registered.
const autostart = document.getElementById("autostart");
autostart.addEventListener("change", async () => {
  const wanted = autostart.checked;
  try {
    autostart.checked = await invoke("set_autostart", { enabled: wanted });
  } catch (error) {
    autostart.checked = !wanted;
    setStatus(String(error), "bad");
  }
});

async function load(quiet = false) {
  try {
    // Only the first load makes the app look at the displays again.
    const view = await invoke("get_settings", { refresh: !quiet });
    logic.applyView(state, view);
    autostart.checked = view.autostart;
    document.documentElement.lang = view.lang === "zh" ? "zh-Hans" : "en";
    applyText(document);
    render();
  } catch (error) {
    if (!quiet) setStatus(t("failed", { e: String(error) }), "bad");
  }
}

/** Whether the user is in the middle of typing into a field. */
function typing() {
  const active = document.activeElement;
  return Boolean(active && active.tagName === "INPUT" && (active.type === "text" || active.type === "number"));
}

// The app calls this when displays come or go, or when a display's inputs
// have been read. Without unsaved changes the page simply follows the app.
// With them, only the display information is taken and every edit stays.
// Redrawing would take the cursor out of a field, so that waits.
window.__modelChanged = async () => {
  if (state.recording || state.saving || typing()) {
    state.refreshWaiting = true;
    return;
  }
  state.refreshWaiting = false;
  try {
    const view = await invoke("get_settings", { refresh: false });
    if (state.dirty) logic.mergeDevices(state, view);
    else logic.applyView(state, view);
    render();
  } catch (error) {
    // The next change will bring the page up to date.
  }
};

document.addEventListener("focusout", () => {
  // Let the field's own change handler run first.
  setTimeout(() => {
    if (state.refreshWaiting) window.__modelChanged();
  }, 0);
});

load();
