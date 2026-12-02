import test from "node:test";
import assert from "node:assert/strict";
import { browserAssertions, eventAssertions, targetAssertions } from "./assertions.mjs";

const pid = 4242;
const observerEvents = [
  { type: "mouse_moved", sourcePid: pid },
  { type: "left_mouse_down", sourcePid: pid },
  { type: "left_mouse_up", sourcePid: pid },
  { type: "key_down", keyCode: 0, sourcePid: pid },
  { type: "key_up", keyCode: 0, sourcePid: pid },
  { type: "scroll_wheel", deltaY: 120, deltaX: 0, sourcePid: pid },
  { type: "key_down", keyCode: 0, sourcePid: pid },
  { type: "left_mouse_down", sourcePid: pid },
  { type: "key_up", keyCode: 0, sourcePid: pid },
  { type: "left_mouse_up", sourcePid: pid },
];

test("complete PID-bound input sequence passes observer assertions", () => {
  const result = eventAssertions(observerEvents, pid, { missing: false, malformed: 0 });
  assert.equal(result.passed, true);
  assert.ok(result.assertions.every(assertion => assertion.passed));
});

test("an unrelated source PID cannot satisfy native observer evidence", () => {
  const result = eventAssertions(observerEvents.map(event => ({ ...event, sourcePid: pid + 1 })), pid, { missing: false, malformed: 0 });
  assert.equal(result.passed, false);
  assert.equal(result.assertions.find(assertion => assertion.name === "service_pid_filter")?.passed, false);
});

test("missing or mismatched releases fail instead of looking like a successful input", () => {
  const missingUp = eventAssertions(observerEvents.filter(event => event.type !== "left_mouse_up"), pid, { missing: false, malformed: 0 });
  assert.equal(missingUp.assertions.find(assertion => assertion.name === "pointer_button_up")?.passed, false);
  const mismatchedKey = eventAssertions(observerEvents.map(event => event.type === "key_up" ? { ...event, keyCode: 66 } : event), pid, { missing: false, malformed: 0 });
  assert.equal(mismatchedKey.assertions.find(assertion => assertion.name === "keyboard_up")?.passed, false);
});

test("malformed observer evidence is a failed assertion, not silently discarded", () => {
  const result = eventAssertions(observerEvents, pid, { missing: false, malformed: 1 });
  assert.equal(result.assertions.find(assertion => assertion.name === "observer_output_valid")?.passed, false);
  assert.equal(result.passed, false);
});

test("driver exit alone cannot pass without accepted foreground events", () => {
  const target = targetAssertions([], { servicePid: pid, records: [] }, pid, { missing: false, malformed: 0 });
  assert.equal(target.passed, false);
  assert.equal(target.assertions.find(assertion => assertion.name === "foreground_target_received")?.passed, false);
});

test("a release before a press or for a different button cannot pass", () => {
  const reversedKeys = eventAssertions([
    { type: "key_up", keyCode: 0, sourcePid: pid }, ...observerEvents,
  ], pid);
  assert.equal(reversedKeys.passed, false);
  const differentButton = eventAssertions(observerEvents.map(event => event.type === "left_mouse_up" ? { ...event, type: "right_mouse_up" } : event), pid);
  assert.equal(differentButton.passed, false);
});

test("a later held key or button fails despite earlier complete pairs", () => {
  for (const held of [{ type: "key_down", keyCode: 0, sourcePid: pid }, { type: "left_mouse_down", sourcePid: pid }]) {
    const evidence = eventAssertions([...observerEvents, held], pid);
    assert.equal(evidence.assertions.find(assertion => assertion.name === "all_inputs_released").passed, false);
  }
});

test("an absent, non-numeric or zero wheel delta is not wheel evidence", () => {
  for (const deltaY of [undefined, NaN, "120", 0]) {
    const evidence = eventAssertions(observerEvents.map(event => event.type === "scroll_wheel" ? { ...event, deltaY } : event), pid);
    assert.equal(evidence.assertions.find(assertion => assertion.name === "wheel").passed, false);
  }
});

const targetEvidence = {
  servicePid: pid, receivedText: "aa", isKeyWindow: true, isFirstResponder: true,
  activationCount: 1, stopped: true, timedOut: false,
  records: observerEvents.map(event => ({ ...event, accepted: true })),
};

test("foreground evidence requires actual text, confirmed focus and clean shutdown", () => {
  assert.equal(targetAssertions(targetEvidence.records, targetEvidence, pid).passed, true);
  for (const changed of [{ receivedText: "" }, { activationCount: 0 }, { isFirstResponder: false }, { stopped: false }, { timedOut: true }]) {
    assert.equal(targetAssertions(targetEvidence.records, { ...targetEvidence, ...changed }, pid).passed, false);
  }
});

const browserEvidence = {
  schema_version: 1, status: "passed", video: { decoded_frame: true, width: 1280, height: 720, frame_count: 2 },
  state_timeline: [{ phase: "streaming", route: "direct", grantedScopes: ["screen.view", "input.pointer", "input.keyboard"] }],
  cleanup: { release_acknowledged: true, close_completed: true, final_phase: "closed" },
};

test("browser evidence requires decoded frames, a verified route and completed cleanup", () => {
  assert.equal(browserAssertions(browserEvidence).passed, true);
  for (const changed of [{ status: "blocked" }, { video: { ...browserEvidence.video, frame_count: 1 } }, { video: { ...browserEvidence.video, frame_count: "2" } }, { state_timeline: [] }, { cleanup: { ...browserEvidence.cleanup, close_completed: false } }]) {
    assert.equal(browserAssertions({ ...browserEvidence, ...changed }).passed, false);
  }
});
