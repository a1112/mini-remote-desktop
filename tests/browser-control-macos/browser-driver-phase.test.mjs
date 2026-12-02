import test from "node:test";
import assert from "node:assert/strict";
import { isTerminalGuestPhase } from "./browser-driver-phase.mjs";

test("terminal guest phases fail fast, including a remote close before streaming", () => {
  for (const phase of ["failed", "denied", "closed"]) {
    assert.equal(isTerminalGuestPhase(phase), true, phase);
  }
});

test("non-terminal guest phases remain eligible for streaming/frame progress", () => {
  for (const phase of ["waiting_consent", "negotiating", "streaming", "unknown", null, undefined]) {
    assert.equal(isTerminalGuestPhase(phase), false, String(phase));
  }
});
