import { spawnSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const app = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const workspace = resolve(app, '../..');

export function tauriInvocation(input, platform = process.platform, env = process.env) {
  const args = [...input];
  const flag = args.indexOf('--ui-only');
  const uiOnly = flag !== -1;
  if (uiOnly) args.splice(flag, 1);
  const command = args[0];
  const targetArg = args.findIndex(arg => arg === '--target' || arg === '-t');
  const triple = args.find(arg => arg.startsWith('--target='))?.slice('--target='.length)
    || (targetArg >= 0 ? args[targetArg + 1] : undefined) || env.CARGO_BUILD_TARGET;
  const childEnv = { ...env };
  if (triple) childEnv.CARGO_BUILD_TARGET = triple;
  if (platform === 'darwin' && command === 'build' && (!triple || triple.includes('darwin'))) {
    // Tauri's release stripping can corrupt Mach-O string pools on older Rust.
    // https://github.com/rust-lang/rust/issues/157750
    childEnv.CARGO_PROFILE_RELEASE_STRIP ??= 'none';
  }
  const config = {};
  if (uiOnly) {
    if (!['dev', 'build'].includes(command)) throw new Error('--ui-only requires dev or build');
    config.build = {
      beforeDevCommand: 'npm run dev -- --host 127.0.0.1 --port 9531 --strictPort',
      beforeBuildCommand: 'npm run build',
    };
  } else if (platform === 'darwin' && command === 'build') {
    if (!triple || triple.includes('darwin')) {
      const root = env.CARGO_TARGET_DIR ? resolve(app, env.CARGO_TARGET_DIR) : join(workspace, 'target');
      const path = env.MRD_SERVICE_BUNDLE_PATH
        ? resolve(app, env.MRD_SERVICE_BUNDLE_PATH)
        : join(root, triple || '', 'release', 'MrdService.app');
      config.bundle = { resources: { [path]: 'MrdService.app' } };
    }
  }
  if (Object.keys(config).length) args.splice(1, 0, '--config', JSON.stringify(config));
  if (uiOnly) childEnv.MRD_SERVICE_BOOTSTRAP_DISABLED = '1';
  return { args, env: childEnv };
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  const require = createRequire(import.meta.url);
  const cli = join(dirname(require.resolve('@tauri-apps/cli/package.json')), 'tauri.js');
  const { args, env } = tauriInvocation(process.argv.slice(2));
  const child = spawnSync(process.execPath, [cli, ...args], { cwd: app, stdio: 'inherit', env });
  if (child.error) throw child.error;
  process.exitCode = child.status ?? 1;
}
