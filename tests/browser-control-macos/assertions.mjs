const validParse = state => !state.missing && state.malformed === 0;
const nonzeroWheel = event => event.type === "scroll_wheel"
  && [event.deltaY, event.deltaX].some(value => Number.isFinite(value) && value !== 0);
const pointerMovement = event => ["mouse_moved", "left_mouse_dragged", "right_mouse_dragged", "other_mouse_dragged"].includes(event.type);
const result = rows => {
  const assertions = rows.map(([name, passed, detail]) => ({ name, passed: Boolean(passed), detail }));
  return { assertions, passed: assertions.every(assertion => assertion.passed) };
};

// Track the entire stream, including the second press left held for cleanup.
// An earlier normal pair cannot hide a later stuck key or mouse button.
function pressedState(events) {
  const keys = new Set();
  const buttons = new Set();
  let keyPairs = 0;
  let buttonPairs = 0;
  let ordered = true;
  for (const event of events) {
    if (event.type === "key_down") {
      if (!Number.isInteger(event.keyCode)) ordered = false;
      else keys.add(event.keyCode);
    } else if (event.type === "key_up") {
      if (keys.delete(event.keyCode)) keyPairs++;
      else ordered = false;
    }
    const button = typeof event.type === "string" ? event.type.match(/^(left|right|other)_mouse_(down|up)$/) : null;
    if (button) {
      const id = button[1] === "other" ? "other:" + event.button : button[1];
      if (button[2] === "down") buttons.add(id);
      else if (buttons.delete(id)) buttonPairs++;
      else ordered = false;
    }
  }
  return { keyPairs, buttonPairs, ordered, released: keys.size === 0 && buttons.size === 0 };
}

export function eventAssertions(events, servicePid, parseState = { missing: false, malformed: 0 }) {
  const input = pressedState(events);
  return result([
    ["observer_output_present", !parseState.missing, "the observer produced JSONL evidence"],
    ["observer_output_valid", validParse(parseState), "all observer evidence lines are valid"],
    ["service_pid_filter", events.length > 0 && events.every(event => event.sourcePid === servicePid), "events originate from the running local service"],
    ["pointer_move", events.some(pointerMovement), "the service posted pointer movement"],
    ["pointer_button_down", events.some(event => /_mouse_down$/.test(event.type)), "the service posted a mouse press"],
    ["pointer_button_up", input.buttonPairs > 0, "the same button was released after its press"],
    ["keyboard_down", events.some(event => event.type === "key_down"), "the service posted a key press"],
    ["keyboard_up", input.keyPairs > 0, "the same key was released after its press"],
    ["input_order", input.ordered, "release events follow matching press events"],
    ["all_inputs_released", input.released, "no observed key or button remains held"],
    ["cleanup_releases_observed", input.keyPairs >= 2 && input.buttonPairs >= 2, "ordinary and cleanup key/button releases both reached macOS"],
    ["wheel", events.some(nonzeroWheel), "a finite non-zero wheel delta reached macOS"],
  ]);
}

export function targetAssertions(records, targetEvidence, servicePid, parseState = { missing: false, malformed: 0 }) {
  const accepted = records.filter(event => event?.accepted === true);
  const input = pressedState(accepted);
  return result([
    ["target_output_present", !parseState.missing, "the AppKit target produced evidence"],
    ["target_output_valid", validParse(parseState) && targetEvidence, "the AppKit target evidence is valid"],
    ["target_service_pid_binding", targetEvidence?.servicePid === servicePid && accepted.every(event => event.sourcePid === servicePid), "the receiver checks the local service PID"],
    ["foreground_target_received", accepted.length > 0, "WindowServer delivered service input to the test window"],
    ["foreground_pointer_move", accepted.some(pointerMovement), "the test window received pointer movement"],
    ["foreground_pointer_button", input.buttonPairs >= 2, "the window received normal and cleanup button releases"],
    ["foreground_keyboard", input.keyPairs >= 2, "the window received normal and cleanup key releases"],
    ["foreground_input_order", input.ordered && input.released, "the window has complete ordered press/release pairs"],
    ["foreground_wheel", accepted.some(nonzeroWheel), "the window received a non-zero wheel event"],
    ["received_text", typeof targetEvidence?.receivedText === "string" && targetEvidence.receivedText.includes("a"), "service input produced text in the AppKit window"],
    ["target_focus_confirmed", targetEvidence?.isKeyWindow === true && targetEvidence?.isFirstResponder === true && targetEvidence?.activationCount > 0, "the fixture confirmed foreground focus after consent"],
    ["target_stopped", targetEvidence?.stopped === true && targetEvidence?.timedOut === false, "the fixture stopped cleanly after browser cleanup"],
  ]);
}

export function browserAssertions(evidence, parseState = { missing: false, malformed: 0 }) {
  const video = evidence?.video;
  const states = Array.isArray(evidence?.state_timeline) ? evidence.state_timeline : [];
  const scopes = ["screen.view", "input.pointer", "input.keyboard"];
  return result([
    ["browser_evidence_valid", validParse(parseState) && evidence?.schema_version === 1, "the real browser driver produced valid evidence"],
    ["browser_driver_passed", evidence?.status === "passed", "the browser completed the production guest flow"],
    ["decoded_video", video?.decoded_frame === true && Number.isInteger(video.width) && video.width > 0 && Number.isInteger(video.height) && video.height > 0 && Number.isInteger(video.frame_count) && video.frame_count >= 2, "at least two real WebRTC frames were decoded"],
    ["verified_route_and_scopes", states.some(state => state?.phase === "streaming" && ["direct", "relay"].includes(state.route) && Array.isArray(state.grantedScopes) && scopes.every(scope => state.grantedScopes.includes(scope))), "streaming has a verified route and all approved scopes"],
    ["release_ack", evidence?.cleanup?.release_acknowledged === true, "the target acknowledged input cleanup"],
    ["session_closed", evidence?.cleanup?.close_completed === true && evidence.cleanup.final_phase === "closed", "browser session closure completed"],
  ]);
}
