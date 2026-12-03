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
  }
});
test('native macOS distribution embeds the resident bundle from the selected Cargo target', () => {
  const { args } = tauriInvocation(['build', '--target', 'aarch64-apple-darwin'], 'darwin', { CARGO_TARGET_DIR: '/build' });
  assert.deepEqual(JSON.parse(args[2]).bundle.resources, { '/build/aarch64-apple-darwin/release/MrdService.app': 'MrdService.app' });
});
