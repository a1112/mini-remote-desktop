import { useEffect, useId, useRef, useState } from "react";

import type {
  ConsentResponse,
  RemotePermissionScope,
  RemoteSessionSnapshot,
} from "../adapters/tauri/types";
import {
  AlertDialog,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "./ui/alert-dialog";
import { Button } from "./ui/button";

export interface IncomingSessionDialogProps {
  session: RemoteSessionSnapshot | null;
  consentDeadlineMs: number;
  onRespond: (response: ConsentResponse) => Promise<void>;
}

const permissionLabels: Record<RemotePermissionScope, string> = {
  "screen.view": "查看本机屏幕",
  "input.pointer": "控制本机鼠标",
  "input.keyboard": "控制本机键盘",
  "clipboard.read": "读取本机剪贴板",
  "clipboard.write": "写入本机剪贴板",
  "file.read": "读取本机文件",
  "file.write": "写入本机文件",
  "audio.listen": "收听本机系统声音",
  "audio.talk": "语音通话",
  "display.switch": "切换显示器",
  "display.multi_view": "同时查看多个显示器",
  "power.restart": "重启本机",
  "power.shutdown": "关闭本机",
  "terminal.open": "打开本机终端",
  "privacy.block_local_input": "屏蔽本机键盘和鼠标操作",
  "privacy.blank_screen": "将本机屏幕置黑",
  "secure_desktop.view": "查看系统安全桌面",
  "secure_desktop.control": "控制系统安全桌面",
};

const remoteControlScopes = new Set<RemotePermissionScope>([
  "screen.view", "input.pointer", "input.keyboard",
]);

export function IncomingSessionDialog({
  session,
  ...props
}: IncomingSessionDialogProps) {
  if (!session || session.role !== "agent" || session.access_mode !== "attended" ||
      session.authorization_state !== "awaiting_local_consent") {
    return null;
  }
  // Give each displayed request its own form and pending submission, including policy updates.
  const key = JSON.stringify([
    session.session_id, session.created_at_ms, session.policy_revision,
    session.peer_device_id, session.peer_key_id, session.requested_scopes,
  ]);
  return <ConsentForm key={key} session={session} {...props} />;
}

function ConsentForm({
  session,
  consentDeadlineMs,
  onRespond,
}: IncomingSessionDialogProps & { session: RemoteSessionSnapshot }) {
  const [selectedScopes, setSelectedScopes] = useState(
    () => new Set(session.requested_scopes.filter(scope => remoteControlScopes.has(scope))),
  );
  const [isSubmitting, setIsSubmitting] = useState(false);
  const [submissionError, setSubmissionError] = useState<string | null>(null);
  const submittingRef = useRef(false);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const denyButtonId = useId();
  const browserNeedsScreen = session.peer_device_id.startsWith("browser_") && !selectedScopes.has("screen.view");

  useEffect(() => {
    const now = Date.now();
    setNowMs(now);
    const remainingMs = consentDeadlineMs - now;
    if (remainingMs <= 0) {
      return undefined;
    }

    const timeout = window.setTimeout(() => {
      setNowMs(Date.now());
    }, remainingMs);
    return () => window.clearTimeout(timeout);
  }, [consentDeadlineMs]);

  const isExpired = nowMs >= consentDeadlineMs;

  const toggleScope = (scope: RemotePermissionScope) => {
    setSelectedScopes((current) => {
      const next = new Set(current);
      if (next.has(scope)) {
        next.delete(scope);
      } else {
        next.add(scope);
      }
      return next;
    });
  };

  const submit = async (response: ConsentResponse) => {
    if (submittingRef.current) return;
    if (response.decision === "approve" && Date.now() >= consentDeadlineMs) {
      setNowMs(Date.now());
      return;
    }

    submittingRef.current = true;
    setIsSubmitting(true);
    setSubmissionError(null);
    try {
      // A recorded decision is final, including while the parent awaits its next snapshot.
      await onRespond(response);
    } catch (error) {
      setSubmissionError(error instanceof Error ? error.message : "提交连接决定失败。");
      submittingRef.current = false;
      setIsSubmitting(false);
    }
  };

  const approve = () => {
    if (selectedScopes.size === 0 || browserNeedsScreen) return;
    void submit({
      session_id: session.session_id,
      decision: "approve",
      approved_scopes: session.requested_scopes.filter((scope) =>
        selectedScopes.has(scope),
      ),
      expected_policy_revision: session.policy_revision,
    });
  };

  const deny = () => {
    void submit({
      session_id: session.session_id,
      decision: "deny",
      approved_scopes: [],
      expected_policy_revision: session.policy_revision,
    });
  };

  return (
    <AlertDialog open>
      <AlertDialogContent
        className="max-h-[calc(100dvh_-_2rem)] overflow-y-auto"
        onOpenAutoFocus={(event) => {
          event.preventDefault();
          document.getElementById(denyButtonId)?.focus();
        }}
      >
        <AlertDialogHeader>
          <AlertDialogTitle>远程连接请求</AlertDialogTitle>
          <AlertDialogDescription>
            对方申请连接这台设备。你可以调整本次允许的权限。
          </AlertDialogDescription>
        </AlertDialogHeader>

        <dl className="grid gap-2 text-sm">
          <div>
            <dt className="text-muted-foreground">对方设备标识</dt>
            <dd className="break-all font-mono">{session.peer_device_id}</dd>
          </div>
          <div>
            <dt className="text-muted-foreground">对方密钥标识</dt>
            <dd className="break-all font-mono">{session.peer_key_id}</dd>
          </div>
        </dl>

        <fieldset>
          <legend className="mb-1 text-sm font-medium">本次请求的权限</legend>
          <div className="max-h-[min(40dvh,16rem)] overflow-y-auto">
            {session.requested_scopes.map((scope) => (
              <label className="flex items-center gap-3 py-1" key={scope}>
                <input
                  checked={selectedScopes.has(scope)}
                  disabled={isSubmitting || isExpired}
                  onChange={() => toggleScope(scope)}
                  type="checkbox"
                />
                <span className="text-sm">{permissionLabels[scope] ?? scope}</span>
              </label>
            ))}
          </div>
        </fieldset>

        {browserNeedsScreen && !isExpired ? (
          <p className="text-muted-foreground text-sm" role="status">网页远控需要允许查看本机屏幕。</p>
        ) : null}

        {isExpired ? (
          <p className="text-destructive text-sm" role="status">
            本次连接请求已过期。
          </p>
        ) : null}

        {submissionError ? (
          <p className="text-destructive text-sm" role="alert">
            {submissionError}
          </p>
        ) : null}

        <AlertDialogFooter>
          <Button
            disabled={isSubmitting}
            id={denyButtonId}
            onClick={deny}
            type="button"
            variant="destructive"
          >
            拒绝
          </Button>
          <Button
            disabled={isSubmitting || isExpired || selectedScopes.size === 0 || browserNeedsScreen}
            onClick={approve}
            type="button"
          >
            同意本次连接
          </Button>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
