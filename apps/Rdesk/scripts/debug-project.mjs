import { execFileSync, spawnSync } from 'node:child_process';
import { realpathSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { join } from 'node:path';
import { readIpcRequest } from '../../../tests/browser-control-macos/preflight.mjs';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const frontend = join(root, 'apps', 'Rdesk');
const env = { ...process.env, CI: 'true', GIT_TERMINAL_PROMPT: '0', MRD_DEV_AUTO_APPROVE: 'false' };

function run(command, args, cwd) {
  const result = spawnSync(command, args, { cwd, env, stdio: ['ignore', 'inherit', 'inherit'] });
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
}

async function runtime(bundlePath) {
  if (process.platform !== 'darwin') throw Error('Runtime verification requires macOS');
  const bundle = realpathSync(bundlePath);
  const serviceBundle = join(bundle, 'Contents/Resources/MrdService.app');
  for (const path of [serviceBundle, bundle]) {
    execFileSync('/usr/bin/codesign', ['--verify', '--strict', '--deep', path]);
  }
  const executable = execFileSync('/usr/libexec/PlistBuddy', ['-c', 'Print :CFBundleExecutable',
    join(bundle, 'Contents/Info.plist')], { encoding: 'utf8' }).trim();
  const shell = await readIpcRequest({ type: 'GetShellStatus' });
  if (shell.type !== 'ShellStatus') throw Error('Rdesk shell status unavailable');
  for (const [pid, expected] of [
    [shell.status?.service_pid, join(serviceBundle, 'Contents/MacOS/mrd-service')],
    [shell.status?.ui_pid, join(bundle, 'Contents/MacOS', executable)],
  ]) {
    if (!Number.isSafeInteger(pid) || pid < 1) throw Error('Rdesk UI or resident service is offline');
    const running = execFileSync('/bin/ps', ['-ww', '-p', String(pid), '-o', 'comm='], { encoding: 'utf8' }).trim();
    if (realpathSync(running) !== realpathSync(expected)) throw Error(`PID ${pid} is running a different Rdesk bundle: ${running}`);
  }
  console.log(JSON.stringify({ bundle, uiPid: shell.status.ui_pid, servicePid: shell.status.service_pid }));
}

async function main(args) {
  if (args.length === 2 && args[0] === '--runtime') return runtime(args[1]);
  if (args.length) throw Error('Usage: pnpm debug:project [--runtime /absolute/path/Rdesk.app]');
  run(process.execPath, ['--test', 'scripts/local-remote-control.test.mjs', 'scripts/local-remote-listener.test.mjs'], frontend);
  run('pnpm', ['exec', 'vitest', 'run', '--mode', 'production', '--maxWorkers=1',
    'src/app/components/IncomingSessionConsentHost.test.tsx', 'src/app/components/IncomingSessionDialog.test.tsx',
    'src/app/adapters/tauri/commands.webBridge.test.ts'], frontend);
  run('cargo', ['test', '--locked', '-p', 'mrd-ipc', '--test', 'contracts'], root);
  run('cargo', ['test', '--locked', '-p', 'mrd-service', '--lib', 'consent', '--', '--test-threads=1'], root);
}

main(process.argv.slice(2)).catch(error => { console.error(error.message); process.exitCode = 1; });
