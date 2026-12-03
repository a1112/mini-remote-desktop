import assert from 'node:assert/strict';
import test from 'node:test';
import { tauriInvocation } from './tauri.mjs';

test('independent UI build and dev use only frontend hooks', () => {
  for (const command of ['build', 'dev']) {
    const { args, env } = tauriInvocation([command, '--ui-only'], 'darwin', {});
    const config = JSON.parse(args[2]);
    assert.equal(config.build.beforeBuildCommand, 'npm run build');
    assert.match(config.build.beforeDevCommand, /^npm run dev /);
    assert.equal(config.bundle, undefined);
    assert.equal(env.MRD_SERVICE_BOOTSTRAP_DISABLED, '1');
    assert.equal(env.CARGO_PROFILE_RELEASE_STRIP, command === 'build' ? 'none' : undefined);
  }
});
test('native macOS distribution embeds the resident bundle from the selected Cargo target', () => {
  const { args } = tauriInvocation(['build', '--target', 'aarch64-apple-darwin'], 'darwin', { CARGO_TARGET_DIR: '/build' });
  assert.deepEqual(JSON.parse(args[2]).bundle.resources, { '/build/aarch64-apple-darwin/release/MrdService.app': 'MrdService.app' });
});

test('minimal distribution embeds the kernel from its independent Cargo target', () => {
  const { args, env } = tauriInvocation(['build'], 'darwin', {
    CARGO_TARGET_DIR: '/build/mrd-remote-control-ui',
    MRD_SERVICE_BUNDLE_PATH: '/build/mrd-remote-control/release/MrdService.app',
  });
  assert.equal(env.CARGO_TARGET_DIR, '/build/mrd-remote-control-ui');
  assert.equal(env.CARGO_PROFILE_RELEASE_STRIP, 'none');
  assert.deepEqual(JSON.parse(args[2]).bundle.resources, {
    '/build/mrd-remote-control/release/MrdService.app': 'MrdService.app',
  });
});

test('keeps explicit and native non-macOS release-strip settings', () => {
  assert.equal(tauriInvocation(['build'], 'darwin', { CARGO_PROFILE_RELEASE_STRIP: 'debuginfo' })
    .env.CARGO_PROFILE_RELEASE_STRIP, 'debuginfo');
  assert.equal(tauriInvocation(['build'], 'linux', {}).env.CARGO_PROFILE_RELEASE_STRIP, undefined);
});
