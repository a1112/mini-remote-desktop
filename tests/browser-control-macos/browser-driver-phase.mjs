export const TERMINAL_GUEST_PHASES = Object.freeze(["failed", "denied", "closed"]);
const TERMINAL_GUEST_PHASE_SET = new Set(TERMINAL_GUEST_PHASES);

export function isTerminalGuestPhase(phase) {
  return typeof phase === "string" && TERMINAL_GUEST_PHASE_SET.has(phase);
}
