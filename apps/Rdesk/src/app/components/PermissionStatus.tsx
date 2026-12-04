import { useEffect, useRef, useState } from 'react';
import { ArrowUpRight, ChevronDown, Monitor, MousePointer2, RefreshCw, ShieldCheck, X } from 'lucide-react';
import { ipcCapabilitySnapshot, openSystemPermissionSettings, shellGetStatus } from '../adapters/tauri/commands';
import type { CapabilitySnapshot, SystemPermission } from '../adapters/tauri/types';
import { Popover, PopoverContent, PopoverTrigger } from './ui/popover';

const MAX_REFRESH_READS = 3;
const REFRESH_DELAY_MS = 1_000;
const MAX_SNAPSHOT_AGE_MS = 30_000;
const hasNativeIpc = () => typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

type PermissionLabel = '可用' | '待授权' | '待检查' | '受限' | '暂不支持' | '未能确认';
type PermissionRow = { permission: SystemPermission; name: string; label: PermissionLabel };

const permissionDetails = {
  screen_recording: { name: '录屏', title: '屏幕录制', pane: '屏幕与系统音频录制', Icon: Monitor },
  accessibility: { name: '键鼠', title: '键鼠控制', pane: '辅助功能', Icon: MousePointer2 },
} as const;

function permissionColor(label: PermissionLabel) {
  if (label === '可用') return 'text-emerald-700 dark:text-emerald-300';
  if (label === '待授权' || label === '受限') return 'text-amber-800 dark:text-amber-300';
  return 'text-neutral-600 dark:text-neutral-300';
}

function validSnapshot(value: unknown): value is CapabilitySnapshot {
  if (!value || typeof value !== 'object') return false;
  const candidate = value as CapabilitySnapshot;
  return candidate.schema_version === 1 && ['windows', 'macos', 'linux', 'android', 'ios'].includes(candidate.platform)
    && Number.isSafeInteger(candidate.updated_at_ms) && candidate.updated_at_ms > 0
    && Array.isArray(candidate.capabilities)
    && candidate.capabilities.every(item => item && typeof item.id === 'string' && typeof item.status === 'string');
}

function permissionRows(snapshot: CapabilitySnapshot | null, now: number): PermissionRow[] {
  const fresh = snapshot && now - snapshot.updated_at_ms < MAX_SNAPSHOT_AGE_MS && snapshot.updated_at_ms <= now + 5_000;
  const captureId = snapshot?.platform === 'macos' ? 'capture.macos'
    : snapshot?.platform === 'windows' ? (snapshot.capabilities.some(item => item.id === 'capture.dxgi') ? 'capture.dxgi' : 'capture.winrt')
      : snapshot?.platform === 'linux' ? 'capture.linux' : null;
  const entries = [
    { permission: 'screen_recording', id: captureId, domain: 'capture' },
    { permission: 'accessibility', id: 'control.keyboard_mouse', domain: 'control' },
  ] as const;
  return entries.map(({ permission, id, domain }) => {
    const matches = fresh && id ? snapshot.capabilities.filter(item => item.id === id) : [];
    const item = matches.length === 1 ? matches[0] : undefined;
    const status = item?.platform === snapshot?.platform && item?.domain === domain ? item.status : 'unknown';
    const label: PermissionLabel = status === 'available' || status === 'usable' ? '可用'
      : status === 'permission_missing' ? '待授权' : status === 'supported' ? '待检查'
        : status === 'degraded' ? '受限' : status === 'unsupported' || status === 'unimplemented' ? '暂不支持' : '未能确认';
    return { permission, name: permissionDetails[permission].name, label };
  });
}

export function PermissionStatus() {
  // Browser controllers have no local service requirement, including pages with a bridge configured.
  if (!hasNativeIpc()) return null;
  return <NativePermissionStatus />;
}

function NativePermissionStatus() {
  const isMac = /^Mac/i.test(navigator.platform);
  const [serviceIdentity, setServiceIdentity] = useState<string | null>(null);
  const [detailsOpen, setDetailsOpen] = useState(false);
  const [opening, setOpening] = useState<SystemPermission | null>(null);
  const [failedPermission, setFailedPermission] = useState<SystemPermission | null>(null);
  const openingRef = useRef(false);
  const [snapshot, setSnapshot] = useState<CapabilitySnapshot | null>(null);
  const [readFailed, setReadFailed] = useState(false);
  const [checking, setChecking] = useState(true);
  const [now, setNow] = useState(Date.now());
  const refreshRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    let stopped = false;
    let running = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let finishDelay: (() => void) | undefined;
    const refresh = async () => {
      if (stopped || running || !hasNativeIpc()) return;
      running = true;
      setChecking(true); setReadFailed(false);
      let firstUpdatedAt: number | undefined;
      try {
        for (let attempt = 0; attempt < MAX_REFRESH_READS; attempt += 1) {
          if (stopped || !hasNativeIpc()) return;
          const result = await ipcCapabilitySnapshot();
          if (stopped) return;
          if (!result.ok || !validSnapshot(result.value)) {
            setSnapshot(null); setReadFailed(true); break;
          }
          setNow(Date.now()); setSnapshot(result.value);
          firstUpdatedAt ??= result.value.updated_at_ms;
          // The first read returns a cache and triggers the service's background probe.
          const hasPending = permissionRows(result.value, Date.now()).some(row => row.label === '待检查');
          if (attempt > 0 && result.value.updated_at_ms > firstUpdatedAt && !hasPending) break;
          if (attempt === MAX_REFRESH_READS - 1) break;
          await new Promise<void>(resolve => {
            finishDelay = resolve;
            timer = setTimeout(() => { timer = undefined; finishDelay = undefined; resolve(); }, REFRESH_DELAY_MS);
          });
        }
      } catch {
        if (!stopped) { setSnapshot(null); setReadFailed(true); }
      } finally {
        running = false;
        if (!stopped) setChecking(false);
      }
    };
    const requestRefresh = () => { void refresh(); };
    const visible = () => { if (!document.hidden) requestRefresh(); };
    refreshRef.current = requestRefresh;
    window.addEventListener('focus', requestRefresh);
    document.addEventListener('visibilitychange', visible);
    requestRefresh();
    return () => {
      stopped = true;
      if (timer !== undefined) clearTimeout(timer);
      finishDelay?.();
      refreshRef.current = null;
      window.removeEventListener('focus', requestRefresh);
      document.removeEventListener('visibilitychange', visible);
    };
  }, []);

  useEffect(() => {
    if (!snapshot) return;
    const delay = snapshot.updated_at_ms + MAX_SNAPSHOT_AGE_MS - Date.now();
    if (delay <= 0) { setNow(Date.now()); return; }
    const timer = setTimeout(() => setNow(Date.now()), delay);
    return () => clearTimeout(timer);
  }, [snapshot]);

  const rows = permissionRows(snapshot, now);
  const summary = rows.some(row => row.label === '待授权') ? '待授权'
    : rows.every(row => row.label === '可用') ? '可用'
      : rows.some(row => row.label === '待检查') ? '待检查'
        : rows.some(row => row.label === '受限') ? '受限'
          : rows.every(row => row.label === '暂不支持') ? '暂不支持' : '未能确认';
  const accessibleName = `本机系统权限：${rows.map(row => row.name + row.label).join('，')}`;
  const shortcuts = isMac ? rows.filter(row => row.label !== '可用' && row.label !== '暂不支持') : [];

  async function openSettings(permission: SystemPermission) {
    if (openingRef.current) return;
    openingRef.current = true;
    setOpening(permission);
    setFailedPermission(null);
    try {
      const result = await openSystemPermissionSettings(permission);
      if (result.ok) return;
    } catch {
      // Show the same local settings path for launch and IPC failures.
    } finally {
      openingRef.current = false;
      setOpening(null);
    }
    setFailedPermission(permission);
    setDetailsOpen(true);
  }

  useEffect(() => {
    if (!detailsOpen || !isMac) return;
    let active = true;
    setServiceIdentity(null);
    void shellGetStatus().then(result => {
      if (!active || !result.ok) return;
      const { service_pid: pid, service_executable_path: path } = result.value;
      if (Number.isSafeInteger(pid) && pid > 0 && path?.startsWith('/')) {
        setServiceIdentity(`${path}（PID ${pid}）`);
      }
    }).catch(() => {});
    return () => { active = false; };
  }, [detailsOpen, isMac]);

  function changeDetails(open: boolean) {
    setDetailsOpen(open);
    if (open) refreshRef.current?.();
    else setFailedPermission(null);
  }

  return <Popover open={detailsOpen} onOpenChange={changeDetails}>
    <div data-no-drag="true" className="flex shrink-0 items-center gap-0.5" style={{ WebkitAppRegion: 'no-drag' } as React.CSSProperties}>
      {shortcuts.length > 0 && <div className={shortcuts.length > 1
        ? 'flex gap-0.5 @max-[640px]/titlebar:grid @max-[640px]/titlebar:gap-0 @max-[640px]/titlebar:[&_button]:h-[22px]'
        : 'flex'}>
        {shortcuts.map(row => {
          const { Icon, pane } = permissionDetails[row.permission];
          const action = row.label === '待授权' ? `授权${row.name}` : `${row.name}设置`;
          return <button key={row.permission} type="button" title={`在系统设置的「${pane}」中允许 Rdesk Service`}
            aria-label={`${action}，打开系统设置中的${pane}`} aria-busy={opening === row.permission}
            disabled={opening !== null} onClick={() => void openSettings(row.permission)}
            className={`flex h-7 items-center gap-1 whitespace-nowrap rounded-md px-1.5 text-xs font-medium hover:bg-black/5 disabled:opacity-60 dark:hover:bg-white/10 ${permissionColor(row.label)}`}>
            <Icon aria-hidden="true" size={14} className="@max-[640px]/titlebar:hidden" /><span>{action}</span>
          </button>;
        })}
      </div>}
      <PopoverTrigger asChild>
        <button type="button" aria-label={accessibleName} title="查看本机系统权限" data-no-drag="true"
          className="flex h-7 min-w-6 items-center justify-center gap-1 rounded-md px-1 text-xs text-neutral-600 hover:bg-black/5 data-[state=open]:bg-black/5 dark:text-neutral-300 dark:hover:bg-white/10 dark:data-[state=open]:bg-white/10">
          {!shortcuts.length && <><ShieldCheck aria-hidden="true" size={14} className={permissionColor(summary)} /><span>权限{summary}</span></>}
          <ChevronDown aria-hidden="true" size={12} />
        </button>
      </PopoverTrigger>
    </div>

    <PopoverContent align="end" sideOffset={8} collisionPadding={10} aria-label="本机系统权限详情" data-no-drag="true"
      className="w-72 max-w-[calc(100vw-20px)] overflow-y-auto rounded-xl border-black/10 bg-white/95 p-0 text-neutral-900 shadow-[0_12px_36px_-8px_rgb(0_0_0/30%),0_2px_8px_rgb(0_0_0/12%)] backdrop-blur-xl dark:border-white/15 dark:bg-neutral-800/95 dark:text-neutral-50 dark:shadow-[0_14px_38px_-6px_rgb(0_0_0/65%)]"
      style={{ maxHeight: 'var(--radix-popover-content-available-height)', WebkitAppRegion: 'no-drag' } as React.CSSProperties}>
      <div className="flex items-center justify-between px-3.5 pt-2.5">
        <h2 className="text-sm font-semibold">本机系统权限</h2>
        <button type="button" aria-label="关闭权限详情" onClick={() => changeDetails(false)}
          className="grid size-6 place-items-center rounded-full text-neutral-500 hover:bg-black/5 focus-visible:outline-neutral-400 dark:text-neutral-400 dark:hover:bg-white/10">
          <X aria-hidden="true" size={14} />
        </button>
      </div>
      <ul className="mx-3.5 mt-2 divide-y divide-black/[.06] rounded-lg border border-black/[.06] bg-black/[.025] px-2.5 dark:divide-white/10 dark:border-white/10 dark:bg-white/[.035]">
        {rows.map(row => {
          const { Icon, title, pane } = permissionDetails[row.permission];
          return <li key={row.permission} className="flex items-center gap-2.5 py-2">
            <Icon aria-hidden="true" size={17} className="shrink-0 text-neutral-500 dark:text-neutral-300" />
            <div className="min-w-0 flex-1">
              <div className="text-[13px] font-medium">{title}</div>
              <div className={`text-[11px] ${permissionColor(row.label)}`}>{row.label}</div>
            </div>
            {isMac && row.label !== '暂不支持' &&
              <button type="button" aria-label={`打开${pane}设置`} disabled={opening !== null} onClick={() => void openSettings(row.permission)}
                className="flex h-6 items-center gap-0.5 rounded-md px-1.5 text-xs text-neutral-700 hover:bg-black/5 focus-visible:outline-neutral-400 disabled:opacity-60 dark:text-neutral-200 dark:hover:bg-white/10">
                {row.label === '待授权' ? '去授权' : '设置'}<ArrowUpRight aria-hidden="true" size={12} />
              </button>}
          </li>;
        })}
      </ul>
      <p className="mx-3.5 mt-2 text-[11px] leading-relaxed text-neutral-600 dark:text-neutral-300">
        {isMac && summary === '待授权' && '请在系统设置中允许 Rdesk Service（mrd-service）。'}远程连接仍遵循本机的授权策略。
      </p>
      {isMac && <p className="mx-3.5 mt-2 break-all text-[11px] text-neutral-600 dark:text-neutral-300">
        {serviceIdentity ? `服务程序：${serviceIdentity}` : '未能确认当前服务程序的路径。'}
      </p>}
      {failedPermission && <p role="alert" className="mx-3.5 mt-2 text-xs leading-relaxed text-amber-800 dark:text-amber-300">
        无法打开系统设置。请前往「系统设置」→「隐私与安全性」→「{permissionDetails[failedPermission].pane}」。
      </p>}
      {readFailed && <p role="status" className="mx-3.5 mt-2 text-xs text-amber-800 dark:text-amber-300">未能读取本机权限状态，请重新检查。</p>}
      <div className="flex min-h-9 items-center justify-between gap-2 px-3.5 text-[11px] text-neutral-600 dark:text-neutral-300">
        {snapshot && <span>更新于 {new Date(snapshot.updated_at_ms).toLocaleTimeString('zh-CN')}</span>}
        <button type="button" aria-label="重新检查本机权限" disabled={checking} onClick={() => refreshRef.current?.()}
          className="ml-auto flex items-center gap-1 rounded px-1 py-1 text-[11px] hover:bg-black/5 focus-visible:outline-neutral-400 disabled:opacity-65 dark:hover:bg-white/10">
          <RefreshCw aria-hidden="true" size={12} className={checking ? 'motion-safe:animate-spin' : ''} />{checking ? '正在检查' : '重新检查'}
        </button>
      </div>
    </PopoverContent>
  </Popover>;
}
