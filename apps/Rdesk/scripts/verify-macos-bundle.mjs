import { spawnSync } from 'node:child_process';
import { lstat, readdir } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

async function verifyExecutableDirectory(directory, ...expected) {
  if (!(await lstat(directory)).isDirectory()) {
    throw new Error('The bundle executable directory must be a real directory.');
  }
  const entries = await readdir(directory);
  if (entries.length !== expected.length || entries.some(entry => !expected.includes(entry))) {
    throw new Error(`The executable directory must contain only ${expected.join(', ')}; unexpected or missing entries found.`);
  }
  for (const name of expected) {
    if (!(await lstat(join(directory, name))).isFile()) {
      throw new Error(`The declared executable ${name} must be a regular file.`);
    }
  }
}

export async function verifyMacOSBundleLayout(bundlePath, clientExecutable, { remoteControl = false } = {}) {
  if (typeof clientExecutable !== 'string' || !/^[a-zA-Z0-9][a-zA-Z0-9._-]*$/.test(clientExecutable)) {
    throw new Error('Invalid CFBundleExecutable metadata.');
  }
  await verifyExecutableDirectory(join(bundlePath, 'Contents', 'MacOS'), clientExecutable);
  const serviceExecutables = remoteControl ? ['mrd-service'] : ['mrd-service', 'mrd-workbench'];
  await verifyExecutableDirectory(
    join(bundlePath, 'Contents', 'Resources', 'MrdService.app', 'Contents', 'MacOS'),
    ...serviceExecutables,
  );
}

function bundleExecutable(infoPlist) {
  const result = spawnSync('/usr/libexec/PlistBuddy', ['-c', 'Print :CFBundleExecutable', infoPlist], {
    encoding: 'utf8',
    timeout: 10_000,
  });
  if (result.error || result.status !== 0) {
    throw new Error('Cannot read the actual bundle executable metadata.');
  }
  return result.stdout.trim();
}

async function main() {
  const [path, mode, ...extra] = process.argv.slice(2);
  if (process.platform !== 'darwin' || !path || (mode && mode !== '--remote-control') || extra.length) {
    throw new Error('Usage on native macOS: node verify-macos-bundle.mjs <Rdesk.app> [--remote-control]');
  }
  const bundle = resolve(path);
  const remoteControl = mode === '--remote-control';
  const clientExecutable = bundleExecutable(join(bundle, 'Contents', 'Info.plist'));
  const serviceExecutable = bundleExecutable(join(bundle, 'Contents', 'Resources', 'MrdService.app', 'Contents', 'Info.plist'));
  if (serviceExecutable !== 'mrd-service') {
    throw new Error('Unexpected resident service CFBundleExecutable metadata.');
  }
  await verifyMacOSBundleLayout(bundle, clientExecutable, { remoteControl });
  const label = remoteControl ? 'remote-control' : 'production';
  console.log(`Verified macOS ${label} bundle executable layout.`);
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  await main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
