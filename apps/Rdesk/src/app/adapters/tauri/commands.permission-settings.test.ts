import { afterEach, describe, expect, it } from 'vitest';
import { getMockInvoke } from '@/test/mocks/tauri';
import { openSystemPermissionSettings } from './commands';

describe('system permission settings command adapter', () => {
  afterEach(() => {
    getMockInvoke().mockReset();
  });

  it.each(['screen_recording', 'accessibility'] as const)(
    'opens the native settings pane for %s',
    async (permission) => {
      const invoke = getMockInvoke();
      invoke.mockResolvedValue(undefined);

      expect(await openSystemPermissionSettings(permission)).toEqual({ ok: true, value: undefined });
      expect(invoke).toHaveBeenCalledWith('open_system_permission_settings', { permission });
    },
  );

  it('keeps native command failures as adapter errors', async () => {
    const invoke = getMockInvoke();
    invoke.mockRejectedValue(new Error('系统权限设置跳转仅支持 macOS'));

    expect(await openSystemPermissionSettings('screen_recording')).toEqual({
      ok: false,
      error: { message: '系统权限设置跳转仅支持 macOS' },
    });
  });
});
