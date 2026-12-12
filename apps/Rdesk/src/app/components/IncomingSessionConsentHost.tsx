import { useCallback, useEffect, useRef, useState } from "react";

import {
  ipcGetRemoteSession,
  ipcApproveApplicationView,
  ipcPresentIncomingConsent,
  ipcRespondToConsent,
  ipcSubscribeSessionEvents,
  showWindow,
} from "../adapters/tauri";
import type {
  ConsentResponse,
  RemoteSessionSnapshot,
} from "../adapters/tauri/types";
import { IncomingSessionDialog } from "./IncomingSessionDialog";
import { getTauriWindowLabel } from "../utils/tauriWindow";
import { isTauriRuntime } from '../utils/runtime';
import { createConnectionHistoryRecorder } from "../services/connectionHistoryService";
import { AlertDialog, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogTitle } from "./ui/alert-dialog";
import { Button } from "./ui/button";

const EVENT_PAGE_SIZE = 64;
const EVENT_WAIT_TIMEOUT_MS = 15_000;
const RETRY_AFTER_ERROR_MS = 250;
const FALLBACK_CONSENT_LIFETIME_MS = 30_000;

function deadline(session: RemoteSessionSnapshot) {
  return session.authorization_expires_at_ms ?? session.created_at_ms + FALLBACK_CONSENT_LIFETIME_MS;
}

function requestKey(session: RemoteSessionSnapshot) {
  return JSON.stringify([session.session_id, session.created_at_ms, session.policy_revision, session.peer_key_id]);
}

function isPendingAttendedAgent(session: RemoteSessionSnapshot) {
  return (
    session.role === "agent" &&
    session.access_mode === "attended" &&
    session.authorization_state === "awaiting_local_consent" &&
    deadline(session) > Date.now()
  );
}

export function IncomingSessionConsentHost() {
  const [pendingSessions, setPendingSessions] = useState<
    RemoteSessionSnapshot[]
  >([]);
  const seenSessionIds = useRef(new Set<string>());
  const dismissedUntil = useRef(new Map<string, number>());

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let stopped = false;
    let timer: number | undefined;
    let cursor: string | null = null;
    const history = createConnectionHistoryRecorder(async (sessionId) => {
      const current = await ipcGetRemoteSession(sessionId);
      return current.ok ? current.value : undefined;
    }, () => stopped);

    const schedule = (delayMs: number) => {
      if (stopped) {
        return;
      }
      timer = window.setTimeout(() => {
        void poll();
      }, delayMs);
    };

    const enqueuePendingSession = (snapshot: RemoteSessionSnapshot) => {
      if (
        !isPendingAttendedAgent(snapshot) || dismissedUntil.current.has(requestKey(snapshot)) ||
        seenSessionIds.current.has(snapshot.session_id)
      ) {
        return;
      }
      seenSessionIds.current.add(snapshot.session_id);
      setPendingSessions((current) => [...current, snapshot]);
    };

    const poll = async (): Promise<void> => {
      let result: Awaited<ReturnType<typeof ipcSubscribeSessionEvents>>;
      try {
        result = await ipcSubscribeSessionEvents({
          session_id: null,
          after_sequence: cursor,
          limit: EVENT_PAGE_SIZE,
          wait_timeout_ms: EVENT_WAIT_TIMEOUT_MS,
        });
      } catch {
        schedule(RETRY_AFTER_ERROR_MS);
        return;
      }
      if (stopped) {
        return;
      }
      if (!result.ok) {
        schedule(RETRY_AFTER_ERROR_MS);
        return;
      }

      const page = result.value;
      const now = Date.now();
      for (const [key, expires] of dismissedUntil.current) {
        if (expires <= now) dismissedUntil.current.delete(key);
      }
      if (page.cursor_state === "reset_required") {
        history.resetCursor();
        const authoritativePending = (page.pending_sessions ?? []).filter(
          snapshot => isPendingAttendedAgent(snapshot) && !dismissedUntil.current.has(requestKey(snapshot)),
        );
        seenSessionIds.current = new Set(
          authoritativePending.map((snapshot) => snapshot.session_id),
        );
        setPendingSessions(authoritativePending);
        cursor = page.next_after_sequence ?? cursor;
        schedule(page.poll_after_ms);
        return;
      }
      for (const snapshot of page.pending_sessions ?? []) {
        enqueuePendingSession(snapshot);
      }

      let snapshotLookupFailed = false;
      for (const envelope of page.events) {
        if (stopped) {
          continue;
        }
        if (
          envelope.event.kind === "consent_resolved" ||
          envelope.event.kind === "authorization_changed" ||
          envelope.event.kind === "session_closed"
        ) {
          setPendingSessions((current) =>
            current.filter(
              (session) => session.session_id !== envelope.session_id,
            ),
          );
          seenSessionIds.current.delete(envelope.session_id);
          continue;
        }
        if (envelope.event.kind !== "consent_requested") {
          continue;
        }
        if (seenSessionIds.current.has(envelope.session_id)) {
          continue;
        }
        let snapshotResult: Awaited<ReturnType<typeof ipcGetRemoteSession>>;
        try {
          snapshotResult = await ipcGetRemoteSession(envelope.session_id);
        } catch {
          snapshotLookupFailed = true;
          continue;
        }
        if (stopped) {
          continue;
        }
        if (!snapshotResult.ok) {
          if (snapshotResult.error.code !== "E_REMOTE_SESSION_NOT_FOUND") {
            snapshotLookupFailed = true;
          }
          continue;
        }
        enqueuePendingSession(snapshotResult.value);
      }

      // History keeps its own bounded metadata retries while authorization advances its cursor.
      void history.recordPage(page.events);
      if (stopped) return;
      if (snapshotLookupFailed) {
        schedule(RETRY_AFTER_ERROR_MS);
        return;
      }
      cursor = page.next_after_sequence ?? cursor;
      schedule(page.has_more ? 0 : page.poll_after_ms);
    };

    const start = async () => {
      const label = await getTauriWindowLabel().catch(() => null);
      if (stopped) return;
      if (!label) {
        timer = window.setTimeout(() => void start(), RETRY_AFTER_ERROR_MS);
        return;
      }
      if (label === "main") await poll();
    };
    void start();
    return () => {
      stopped = true;
      history.dispose();
      if (timer !== undefined) {
        window.clearTimeout(timer);
      }
    };
  }, []);

  const dismiss = useCallback((session: RemoteSessionSnapshot) => {
    const key = requestKey(session);
    // A subscription reply already in flight may still contain the request just answered.
    dismissedUntil.current.set(key, deadline(session));
    setPendingSessions((queue) => queue.filter(entry => requestKey(entry) !== key));
    seenSessionIds.current.delete(session.session_id);
  }, []);

  const current = pendingSessions[0] ?? null;
  useEffect(() => {
    if (!current) return;
    const timer = window.setTimeout(() => dismiss(current), Math.max(0, deadline(current) - Date.now()));
    return () => window.clearTimeout(timer);
  }, [current, dismiss]);

  if (!current || !isPendingAttendedAgent(current)) return null;
  return <IncomingConsentPrompt key={requestKey(current)}
    session={current} onDismiss={dismiss} />;
}

function IncomingConsentPrompt({ session, onDismiss }: {
  session: RemoteSessionSnapshot;
  onDismiss: (session: RemoteSessionSnapshot) => void;
}) {
  const consentDeadlineMs = deadline(session);
  const [surface, setSurface] = useState<"native" | "shell" | "error">(() => {
    const windows = /Windows/i.test(navigator.userAgent);
    const usesDesktop = session.requested_scopes.some(
      scope => scope === "screen.view" || scope === "input.pointer" || scope === "input.keyboard",
    );
    return windows && usesDesktop ? "native" : "shell";
  });
  const [error, setError] = useState("");
  const [denying, setDenying] = useState(false);
  const respond = async (response: ConsentResponse, applicationSourceId?: string) => {
    const result = applicationSourceId !== undefined && response.decision === "approve"
      ? await ipcApproveApplicationView(session, applicationSourceId)
      : await ipcRespondToConsent(response);
    if (!result.ok) {
      throw new Error(result.error.message);
    }
    onDismiss(session);
  };

  // Keep a single native prompt for this request even when React replays an effect or a
  // subscription reset delivers a new snapshot of the same pending request.
  const nativePrompt = useRef<ReturnType<typeof ipcPresentIncomingConsent> | null>(null);
  const [nativeAttempt, setNativeAttempt] = useState(0);
  useEffect(() => {
    if (surface !== "native" || Date.now() >= consentDeadlineMs) return;
    let active = true;
    let busyTimer: number | undefined;
    nativePrompt.current ??= ipcPresentIncomingConsent(session.session_id, session.policy_revision);
    void nativePrompt.current.then(result => {
      if (!active) return;
      if (result.ok && result.value.session_id === session.session_id &&
          result.value.peer_key_id === session.peer_key_id && result.value.created_at_ms === session.created_at_ms &&
          ["authorizing", "granted", "denied"].includes(result.value.authorization_state)) {
        onDismiss(session);
      } else if (!result.ok && result.error.code === "E_NATIVE_CONSENT_RESOLVED") {
        // The resident can present to the same desktop while the shell is starting.
        onDismiss(session);
      } else if (!result.ok && result.error.code === "E_NATIVE_CONSENT_UNSUPPORTED") {
        setSurface("shell");
      } else if (!result.ok && result.error.code === "E_NATIVE_CONSENT_BUSY") {
        busyTimer = window.setTimeout(() => {
          nativePrompt.current = null;
          setNativeAttempt(value => value + 1);
        }, 500);
      } else {
        setError(result.ok ? "未收到本次请求的授权结果。" : result.error.message);
        setSurface("error");
      }
    }).catch(() => {
      if (active) {
        setError("无法连接本机授权服务。");
        setSurface("error");
      }
    });
    return () => {
      active = false;
      window.clearTimeout(busyTimer);
    };
  }, [surface, consentDeadlineMs, session, onDismiss, nativeAttempt]);

  useEffect(() => {
    if (surface === "native") return;

    let cancelled = false;
    let retryTimer: number | undefined;

    const reveal = async (): Promise<void> => {
      if (cancelled || Date.now() >= consentDeadlineMs) {
        return;
      }

      let shown = false;
      try {
        shown = (await showWindow()).ok;
      } catch {
        shown = false;
      }
      if (cancelled || shown || Date.now() >= consentDeadlineMs) {
        return;
      }

      retryTimer = window.setTimeout(() => {
        retryTimer = undefined;
        void reveal();
      }, RETRY_AFTER_ERROR_MS);
    };

    void reveal();
    return () => {
      cancelled = true;
      if (retryTimer !== undefined) {
        window.clearTimeout(retryTimer);
      }
    };
  }, [consentDeadlineMs, surface]);

  if (surface === "native") return null;
  if (surface === "error") {
    return <AlertDialog open>
      <AlertDialogContent>
        <AlertDialogTitle>未能完成本机授权</AlertDialogTitle>
        <AlertDialogDescription>来自 {session.peer_device_id} 的请求。{error}</AlertDialogDescription>
        <AlertDialogFooter>
          <Button variant="destructive" disabled={denying} onClick={async () => {
            setDenying(true);
            try {
              await respond({ session_id: session.session_id, decision: "deny", approved_scopes: [],
                expected_policy_revision: session.policy_revision });
            } catch (failure) {
              setError(failure instanceof Error ? failure.message : "未能提交拒绝决定。");
              setDenying(false);
            }
          }}>拒绝</Button>
          <Button disabled={denying} onClick={() => {
            nativePrompt.current = null;
            setSurface("native");
          }}>重新显示系统授权窗口</Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>;
  }

  return (
    <IncomingSessionDialog
      consentDeadlineMs={consentDeadlineMs}
      onRespond={respond}
      session={session}
    />
  );
}
