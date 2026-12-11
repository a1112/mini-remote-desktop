import { useEffect, useId, useRef, useState } from "react";

import type {
  CaptureSource,
  ConsentResponse,
  RemotePermissionScope,
  RemoteSessionSnapshot,
} from "../adapters/tauri/types";
import { ipcListApplicationShareSources } from "../adapters/tauri";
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
  onRespond: (response: ConsentResponse, applicationSourceId?: string) => Promise<void>;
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
  const [applicationOnly, setApplicationOnly] = useState(false);
  const [applications, setApplications] = useState<CaptureSource[]>([]);
  const [sourceId, setSourceId] = useState("");
  const [listError, setListError] = useState("");
  const [loading, setLoading] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const canShareApplication = /^Mac/i.test(navigator.platform) && session.requested_scopes.includes("screen.view")
    && !session.peer_device_id.startsWith("browser_");
  useEffect(() => {
    if (!applicationOnly) return;
    let current = true;
    setLoading(true);
    setListError("");
    setSourceId("");
    setApplications([]);
    void ipcListApplicationShareSources().then(result => {
      if (!current) return;
      if (result.ok) {
        setApplications(result.value);
        if (!result.value.length) setListError("此显示器上没有可共享的应用窗口。");
      } else setListError(result.error.message);
    }).catch(() => {
      if (current) setListError("无法读取应用列表。");
    }).finally(() => { if (current) setLoading(false); });
    return () => { current = false; };
  }, [applicationOnly, refresh]);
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
      if (applicationOnly && response.decision === "approve") {
        await onRespond(response, sourceId);
      } else {
        await onRespond(response);
      }
    } catch (error) {
      setSubmissionError(error instanceof Error ? error.message : "提交连接决定失败。");
      submittingRef.current = false;
      setIsSubmitting(false);
    }
  };

  const approve = () => {
    if (applicationOnly ? !sourceId || loading : selectedScopes.size === 0 || browserNeedsScreen) return;
    void submit({
      session_id: session.session_id,
      decision: "approve",
      approved_scopes: applicationOnly ? ["screen.view"] : session.requested_scopes.filter((scope) =>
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

        {canShareApplication && <div className="grid gap-2 text-sm">
          <label className="flex items-center gap-2">
            <input type="checkbox" checked={applicationOnly} disabled={isSubmitting || isExpired}
              onChange={event => { setSourceId(""); setApplicationOnly(event.target.checked); }} />
            仅查看一个应用
          </label>
          {applicationOnly && <>
            <label>共享的应用和显示器
              <select className="ml-2 max-w-full" value={sourceId} disabled={loading || isSubmitting || isExpired}
                onChange={event => setSourceId(event.target.value)}>
                <option value="">{loading ? "正在读取应用…" : "请选择应用"}</option>
                {applications.map(app => <option key={app.id} value={app.id}>{app.title}</option>)}
              </select>
            </label>
            <p>对方只能查看该应用在所选显示器上的窗口。退出应用即停止共享。</p>
            {listError && <p role="alert">{listError}</p>}
            <Button type="button" variant="outline" disabled={loading || isSubmitting || isExpired}
              onClick={() => { setSourceId(""); setRefresh(n => n + 1); }}>刷新应用列表</Button>
          </>}
        </div>}
        {!applicationOnly && <fieldset>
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
        </fieldset>}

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
            disabled={isSubmitting || isExpired || (applicationOnly ? !sourceId || loading : selectedScopes.size === 0 || browserNeedsScreen)}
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
