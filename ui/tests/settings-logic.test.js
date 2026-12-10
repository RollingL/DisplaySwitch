"use strict";

const test = require("node:test");
const assert = require("node:assert/strict");
const logic = require("../settings-logic.js");

const inputs = () => [
  { value: 15, name: "DisplayPort 1" },
  { value: 17, name: "HDMI 1" },
];

/** What the app reports: A and B controlled, a hotkey bound to B, B's inputs renamed. */
function view({ bConnected = true, extra = [] } = {}) {
  const a = { id: "A", name: "Display A", controlled: true, connected: true, ambiguous: false };
  const b = { id: "B", name: "Display B", controlled: true, connected: bConnected, ambiguous: false };
  return {
    lang: "en",
    platform: "windows",
    hotkeys: [{ shortcut: "Control+Alt+B", display: "B", action: "switch", input: 17 }],
    defaults: [],
    available: [a, b, ...extra],
    needs_choice: false,
    displays: [
      { id: "A", name: "Display A", inputs: inputs(), reported: inputs(), custom: false },
      {
        id: "B",
        name: "Display B",
        inputs: [
          { value: 16, name: "PC" },
          { value: 17, name: "Mac mini" },
        ],
        reported: bConnected ? inputs() : [],
        custom: true,
      },
    ],
    common_inputs: inputs(),
    autostart: false,
  };
}

function page(v = view()) {
  const state = {};
  logic.applyView(state, v);
  return state;
}

test("a display that is switched off is saved back unchanged", () => {
  const state = page(view({ bConnected: false }));
  // The user changes something unrelated.
  state.hotkeys.push({ shortcut: "Control+Alt+K", display: null, action: "toggle", inputs: [] });

  const { payload } = logic.buildSavePayload(state);
  assert.deepEqual(payload.controlled, ["A", "B"]);
  assert.deepEqual(payload.displays.B, [
    { value: 16, name: "PC" },
    { value: 17, name: "Mac mini" },
  ]);
  // The hotkey still belongs to B; it is never turned into "all displays".
  assert.equal(payload.hotkeys[0].display, "B");
});

test("only a display the user unticks is dropped, and its hotkey is left for the app to refuse", () => {
  const state = page();
  state.controlled.delete("B");
  const { payload } = logic.buildSavePayload(state);
  assert.deepEqual(payload.controlled, ["A"]);
  assert.equal(payload.displays.B, undefined);
  assert.equal(payload.hotkeys[0].display, "B");
});

test("an unusable input list stops the save", () => {
  for (const bad of [
    [],
    [{ value: 16, name: "  " }],
    [
      { value: 16, name: "PC" },
      { value: 16, name: "Again" },
    ],
    [{ value: null, name: "PC" }],
    [{ value: 256, name: "PC" }],
  ]) {
    const state = page();
    state.lists.get("B").inputs = bad;
    assert.deepEqual(logic.buildSavePayload(state), { invalid: "B" });
  }
  assert.equal(logic.listIsValid(inputs()), true);
});

test("a display found after the page opened appears, and edits survive", () => {
  const state = page();
  // Unsaved edits: a renamed input and an extra hotkey.
  state.lists.get("A").inputs[0].name = "Work laptop";
  state.lists.get("A").custom = true;
  state.hotkeys.push({ shortcut: "Control+Alt+K", display: null, action: "toggle", inputs: [] });
  state.controlled.delete("B");

  const c = { id: "C", name: "Display C", controlled: false, connected: true, ambiguous: false };
  logic.mergeDevices(state, view({ extra: [c] }));

  assert.deepEqual(
    state.available.map((d) => d.id),
    ["A", "B", "C"],
  );
  assert.equal(state.lists.get("A").inputs[0].name, "Work laptop");
  assert.equal(state.hotkeys.length, 2);
  // The user's unticking of B is kept, and C is not ticked for them.
  assert.equal(state.controlled.has("B"), false);
  assert.equal(state.controlled.has("C"), false);
});

test("a newly controlled display brings its inputs once they are read", () => {
  const state = page();
  state.lists.delete("B");
  const before = view();
  before.displays[1] = { id: "B", name: "Display B", inputs: [], reported: [], custom: false };
  logic.mergeDevices(state, before);
  assert.deepEqual(state.lists.get("B").inputs, []);

  const after = view();
  after.displays[1] = { id: "B", name: "Display B", inputs: inputs(), reported: inputs(), custom: false };
  logic.mergeDevices(state, after);
  assert.deepEqual(state.lists.get("B").inputs, inputs());
  assert.deepEqual(state.lists.get("B").reported, inputs());
});

test("a display that goes away is shown as not connected, still ticked", () => {
  const state = page();
  logic.mergeDevices(state, view({ bConnected: false }));
  assert.equal(state.available.find((d) => d.id === "B").connected, false);
  assert.equal(state.controlled.has("B"), true);
  assert.equal(state.lists.get("B").inputs[0].name, "PC");
});

test("a save does not cover edits made while it was under way", () => {
  assert.equal(logic.saveCoversPage(3, 3), true);
  assert.equal(logic.saveCoversPage(3, 4), false);
});
