"use strict";

// The parts of the settings page that decide what gets saved and what a
// fresh look at the displays may overwrite. No DOM here, so that Node can
// test it: `node --test ui/tests/settings-logic.test.js`.

(function (root) {
  /** An input list the app will accept: non-empty, named, numbers 0-255 and unique. */
  function listIsValid(inputs) {
    const numbers = inputs.map((input) => input.value);
    return (
      inputs.length > 0 &&
      inputs.every(
        (input) =>
          Number.isInteger(input.value) && input.value >= 0 && input.value <= 255 && input.name.trim() !== "",
      ) &&
      new Set(numbers).size === numbers.length
    );
  }

  /**
   * What a click on Save sends. Every ticked display is sent, connected or
   * not, with its edited input list if it has one, and the hotkeys go as
   * they are: a display that happens to be switched off must not lose its
   * place, its inputs or its hotkeys. Returns `{ invalid: id }` instead if
   * an input list cannot be saved.
   */
  function buildSavePayload(state) {
    const controlled = state.available.map((d) => d.id).filter((id) => state.controlled.has(id));
    const displays = {};
    for (const id of controlled) {
      const list = state.lists.get(id);
      if (!list || !list.custom) continue;
      if (!listIsValid(list.inputs)) return { invalid: id };
      displays[id] = list.inputs.map((input) => ({ value: input.value, name: input.name }));
    }
    return { payload: { hotkeys: structuredClone(state.hotkeys), controlled, displays } };
  }

  function listsFrom(view) {
    return new Map(view.displays.map((d) => [d.id, { inputs: d.inputs, reported: d.reported, custom: d.custom }]));
  }

  function availableFrom(view) {
    return view.available.map((d) => ({ id: d.id, name: d.name, connected: d.connected, ambiguous: d.ambiguous }));
  }

  /** Takes everything from the app: for the first load and after a clean save. */
  function applyView(state, view) {
    state.lang = view.lang;
    state.platform = view.platform;
    state.hotkeys = view.hotkeys;
    state.defaults = view.defaults;
    state.available = availableFrom(view);
    state.controlled = new Set(view.available.filter((d) => d.controlled).map((d) => d.id));
    state.needsChoice = view.needs_choice;
    state.lists = listsFrom(view);
    state.commonInputs = view.common_inputs;
    state.autostart = view.autostart;
  }

  /**
   * Takes only what the app has newly learned about the displays, and keeps
   * every edit: for when displays come, go or finish reporting their inputs
   * while the page has unsaved changes.
   */
  function mergeDevices(state, view) {
    const known = new Set(state.available.map((d) => d.id));
    state.available = availableFrom(view);
    for (const display of view.available) {
      // A display the page has not offered before starts as the app has it.
      if (!known.has(display.id) && display.controlled) state.controlled.add(display.id);
    }
    state.needsChoice = view.needs_choice;
    for (const [id, fresh] of listsFrom(view)) {
      const mine = state.lists.get(id);
      if (!mine) {
        state.lists.set(id, fresh);
      } else {
        mine.reported = fresh.reported;
        // An unedited list follows the display; an edited one is the user's.
        if (!mine.custom) mine.inputs = fresh.inputs;
      }
    }
  }

  /**
   * Whether a save that was sent at `sentVersion` still describes the page.
   * If the user went on editing while it was under way, the page must not
   * be marked saved, nor reloaded over those edits.
   */
  function saveCoversPage(sentVersion, currentVersion) {
    return sentVersion === currentVersion;
  }

  const api = { listIsValid, buildSavePayload, applyView, mergeDevices, saveCoversPage };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  else root.SettingsLogic = api;
})(typeof window !== "undefined" ? window : globalThis);
