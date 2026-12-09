"use strict";

// Settings page: edit the hotkey bindings and hand them to the app, which
// validates them, re-registers the hotkeys and writes config.json.

const invoke = window.__TAURI__.core.invoke;

const TEXT = {
  en: {
    hotkeys: "Hotkeys",
    intro: "Press a hotkey in any app to switch a display's input.",
    add: "Add Hotkey",
    reset: "Restore Defaults",
    save: "Save",
    remove: "Remove",
    actionToggle: "Switch between inputs",
    actionSwitch: "Switch to one input",
    action: "Action",
    display: "Display",
    allDisplays: "All displays",
    notConnected: "not connected",
    input: "Input",
    inputs: "Inputs to switch between (none selected = all)",
    record: "Click to set hotkey",
    press: "Press the keys… Esc cancels",
    needModifier: "Include a modifier key such as Ctrl, Alt or Shift.",
    duplicate: "Same key combination as hotkey {n}.",
    saved: "Saved. The hotkeys are active now.",
    unsaved: "Unsaved changes",
    notSaved: "Not saved. Fix the marked hotkeys.",
    resetDone: "Defaults restored. Click Save to apply.",
    failed: "Could not reach the app: {e}",
    empty: "No hotkeys yet. Add one to switch inputs from the keyboard.",
  },
  zh: {
    hotkeys: "快捷键",
    intro: "在任何程序里按下快捷键，即可切换显示器的输入源。",
    add: "添加快捷键",
    reset: "恢复默认",
    save: "保存",
    remove: "删除",
    actionToggle: "在输入源之间切换",
    actionSwitch: "切到指定输入源",
    action: "动作",
    display: "显示器",
    allDisplays: "全部显示器",
    notConnected: "未连接",
    input: "输入源",
    inputs: "来回切换的输入源（都不选 = 全部）",
    record: "点击设置快捷键",
    press: "请按下组合键… 按 Esc 取消",
    needModifier: "快捷键必须包含修饰键，例如 Ctrl、Alt 或 Shift。",
    duplicate: "与第 {n} 条快捷键重复。",
    saved: "已保存，新的快捷键已生效。",
    unsaved: "有未保存的修改",
    notSaved: "未保存，请修改标出的快捷键。",
    resetDone: "已恢复默认，点击“保存”生效。",
    failed: "无法连接应用：{e}",
    empty: "还没有快捷键。添加一条，就能用键盘切换输入源。",
  },
};

const MODIFIERS = ["Control", "Alt", "Shift", "Super"];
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
  displays: [],
  commonInputs: [],
  errors: new Map(),
  recording: null,
};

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

/** The inputs to offer for a binding: its display's own, else everyone's. */
function inputsFor(hotkey) {
  const display = state.displays.find((d) => d.id === hotkey.display);
  let inputs = display ? display.inputs : state.displays.flatMap((d) => d.inputs);
  if (inputs.length === 0) inputs = state.commonInputs;
  const seen = new Map();
  for (const input of inputs) {
    if (!seen.has(input.value)) seen.set(input.value, input.name);
  }
  // Keep whatever the binding already uses, even if no display offers it now.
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
  setStatus(t("unsaved"));
}

function render() {
  stopRecording();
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

  const display = row.querySelector(".display");
  display.append(option("", t("allDisplays")));
  for (const d of state.displays) display.append(option(d.id, d.name));
  if (hotkey.display && !state.displays.some((d) => d.id === hotkey.display)) {
    display.append(option(hotkey.display, `${hotkey.display} (${t("notConnected")})`));
  }
  display.value = hotkey.display || "";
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
  render();
  setStatus(t("resetDone"));
});

document.getElementById("save").addEventListener("click", async () => {
  stopRecording();
  try {
    const outcome = await invoke("save_hotkeys", { hotkeys: state.hotkeys });
    state.errors = new Map(outcome.errors.map((error) => [error.index, error.message]));
    render();
    if (!outcome.saved) {
      setStatus(t("notSaved"), "bad");
    } else if (outcome.message) {
      setStatus(outcome.message, "bad");
    } else {
      setStatus(t("saved"), "good");
    }
  } catch (error) {
    setStatus(t("failed", { e: String(error) }), "bad");
  }
});

async function load() {
  try {
    const view = await invoke("get_settings");
    state.lang = view.lang;
    state.platform = view.platform;
    state.hotkeys = view.hotkeys;
    state.defaults = view.defaults;
    state.displays = view.displays;
    state.commonInputs = view.common_inputs;
    document.documentElement.lang = view.lang === "zh" ? "zh-Hans" : "en";
    applyText(document);
    render();
  } catch (error) {
    setStatus(t("failed", { e: String(error) }), "bad");
  }
}

load();
