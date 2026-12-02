import { execFileSync, spawnSync } from 'node:child_process';
import { realpathSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { readIpcRequest } from '../../../tests/browser-control-macos/preflight.mjs';

const root = fileURLToPath(new URL('../../../', import.meta.url));
const frontend = join(root, 'apps', 'Rdesk');
const env = { ...process.env, CI: 'true', GIT_TERMINAL_PROMPT: '0', MRD_DEV_AUTO_APPROVE: 'false' };

function run(command, args, cwd) {
  const result = spawnSync(command, args, { cwd, env, stdio: ['ignore', 'inherit', 'inherit'] });
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
}

function codeHash(target, arch) {
  const args = ['-d', '--verbose=4', ...(arch ? ['--arch', arch] : []), target];
  const result = spawnSync('/usr/bin/codesign', args, { encoding: 'utf8' });
  const hash = /^CDHash=([a-f0-9]+)$/m.exec(result.stderr ?? '')?.[1];
  if (result.status !== 0 || !hash) throw Error(`Cannot read code signature for ${target}`);
  return hash;
}

async function runtime(bundlePath, launch) {
  if (process.platform !== 'darwin') throw Error('Runtime verification requires macOS');
  const bundle = realpathSync(bundlePath);
  const serviceBundle = join(bundle, 'Contents/Resources/MrdService.app');
  for (const path of [serviceBundle, bundle]) {
    execFileSync('/usr/bin/codesign', ['--verify', '--strict', '--deep', path]);
  }
  const executable = execFileSync('/usr/libexec/PlistBuddy', ['-c', 'Print :CFBundleExecutable',
    join(bundle, 'Contents/Info.plist')], { encoding: 'utf8' }).trim();
  const images = [
    ['ui_pid', join(bundle, 'Contents/MacOS', executable)],
    ['service_pid', join(serviceBundle, 'Contents/MacOS/mrd-service')],
  ].map(([field, path]) => {
    const archs = execFileSync('/usr/bin/lipo', ['-archs', path], { encoding: 'utf8' }).trim().split(/\s+/);
    return { field, path, hashes: archs.map(arch => codeHash(path, arch)) };
  });
  const deadline = Date.now() + 30_000;
  let opened = false;
  while (true) {
    let shell;
    try { shell = await readIpcRequest({ type: 'GetShellStatus' }); }
    catch (error) { if (!launch || (opened && Date.now() >= deadline)) throw error; }
    if (shell && shell.type !== 'ShellStatus') throw Error('Rdesk shell status unavailable');
    const processes = {};
    for (const { field, path, hashes } of images) {
      const pid = shell?.status?.[field];
      if (!Number.isSafeInteger(pid) || pid < 1) continue;
      const running = execFileSync('/bin/ps', ['-ww', '-p', String(pid), '-o', 'comm='], { encoding: 'utf8' }).trim();
      const hash = codeHash(`+${pid}`);
      if (realpathSync(running) !== realpathSync(path) || !hashes.includes(hash)) {
        throw Error(`PID ${pid} is running a different Rdesk build: ${running}`);
      }
      processes[field] = { pid, cdhash: hash };
    }
    if (Object.keys(processes).length === images.length) {
      console.log(JSON.stringify({ bundle, ...processes }));
      return;
    }
    if (!launch || Date.now() >= deadline) throw Error('Rdesk UI or resident service is offline');
    if (!opened) {
      execFileSync('/usr/bin/open', ['-a', bundle]);
      opened = true;
    }
    await delay(500);
  }
}

async function main(args) {
  if (args.length === 2 && ['--runtime', '--launch'].includes(args[0])) return runtime(args[1], args[0] === '--launch');
  if (args.length) throw Error('Usage: pnpm debug:project [--runtime|--launch /absolute/path/Rdesk.app]');
  run(process.execPath, ['--test', 'scripts/local-remote-control.test.mjs', 'scripts/local-remote-listener.test.mjs'], frontend);
  run('pnpm', ['exec', 'vitest', 'run', '--mode', 'production', '--maxWorkers=1',
    'src/app/components/IncomingSessionConsentHost.test.tsx', 'src/app/components/IncomingSessionDialog.test.tsx',
    'src/app/adapters/tauri/commands.webBridge.test.ts'], frontend);
  run('cargo', ['test', '--locked', '-p', 'mrd-ipc', '--test', 'contracts'], root);
  run('cargo', ['test', '--locked', '-p', 'mrd-service', '--lib', 'consent', '--', '--test-threads=1'], root);
}

main(process.argv.slice(2)).catch(error => { console.error(error.message); process.exitCode = 1; });
