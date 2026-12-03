import { spawnSync } from 'node:child_process';
import { chmodSync, copyFileSync, existsSync, mkdirSync, rmSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { installBackends, copyInstalledBackend, nativeTarget } from './backend-catalog.mjs';
import { resolveMacOSSigningIdentity } from './macos-signing-identity.mjs';

const scriptDir = dirname(fileURLToPath(import.meta.url));
const workspaceRoot = resolve(scriptDir, '../..');
const withWorkbench = process.argv.includes('--with-workbench');
const withSdk = process.argv.includes('--sdk');
const remoteControl = process.argv.includes('--remote-control');
const release = process.argv.includes('--release') || process.argv.includes('--profile=release');
const profile = release ? 'release' : 'debug';
const cargoTarget = process.env.CARGO_BUILD_TARGET;
function runtimeTarget(triple) {
  if (!triple) return nativeTarget();
  const cpu = triple.split('-')[0];
  const arch = /^i[3-6]86$/.test(cpu) ? 'x86' : cpu.startsWith('armv') ? 'arm' : cpu;
  const os = triple.includes('windows') ? 'windows' : triple.includes('darwin') ? 'macos'
    : triple.includes('linux') ? 'linux' : undefined;
  if (!os) throw new Error('Unsupported kernel target ' + triple);
  return { os, arch };
}
const target = runtimeTarget(cargoTarget);
const exeName = target.os === 'windows' ? 'mrd-service.exe' : 'mrd-service';

function prebuiltServiceExe() {
  const path = process.env.MRD_SERVICE_PREBUILT_EXE;
  if (!path || !path.trim()) {
    return undefined;
  }

  return resolve(path.trim());
}

function cargoCommand() {
  if (process.env.CARGO) {
    return process.env.CARGO;
  }

  if (process.platform === 'win32') {
    const home = process.env.USERPROFILE;
    if (home) {
      const localCargo = join(home, '.cargo', 'bin', 'cargo.exe');
      if (existsSync(localCargo)) {
        return localCargo;
      }
    }
  }

  return 'cargo';
}

function currentGitCommit() {
  const result = spawnSync('git', ['rev-parse', '--short=12', 'HEAD'], {
    cwd: workspaceRoot,
    encoding: 'utf8',
  });

  if (result.status !== 0) {
    return undefined;
  }

  const commit = result.stdout.trim();
  return commit.length > 0 ? commit : undefined;
}

const prebuiltExe = prebuiltServiceExe();
if (remoteControl && (withWorkbench || prebuiltExe)) {
  throw new Error('--remote-control requires a fresh signed service build without --with-workbench');
}
if (prebuiltExe) {
  if (!existsSync(prebuiltExe)) {
    throw new Error(`MRD_SERVICE_PREBUILT_EXE was set, but ${prebuiltExe} was not found`);
  }

  console.log(`mrd-service ready: ${prebuiltExe}`);
  process.exit(0);
}

const capabilities = [
  ['openh264', 3, 'mrd-backend-openh264'],
  ['capture', 8, 'mrd-backend-capture'],
  ['input', 16, 'mrd-backend-input'],
  ['audio', 32, 'mrd-backend-audio'],
  ['hardware-codec', 64, 'mrd-backend-hardware-codec'],
  ['transport', 128, 'mrd-backend-transport'],
].filter(([id]) => !remoteControl || id !== 'audio');
const args = ['build', '--locked', '-p', 'mrd-service', '-p', 'mrd-resident',
  ...capabilities.flatMap(([, , name]) => ['-p', name])];
if (withWorkbench) args.push('-p', 'mrd-workbench');
if (withSdk) args.push('-p', 'mrd-sdk');
if (cargoTarget) args.push('--target', cargoTarget);
if (release) args.push('--release');
const codecFeatures = (process.env.TAURI_ENV_FEATURES ?? '').split(/[ ,]+/)
  .filter(feature => ['production-software-codecs', 'production-vvc-software-codec'].includes(feature));
if (!remoteControl && codecFeatures.length) {
  const consumers = ['mrd-service', 'mrd-backend-hardware-codec'];
  if (withWorkbench) consumers.push('mrd-workbench');
  args.push('--features', codecFeatures.flatMap(feature => consumers.map(name => name + '/' + feature)).join(','));
}
if (target.os === 'windows') {
  args.push('-p', 'mrd-session-agent');
}

const buildEnv = { ...process.env };
const targetRoot = buildEnv.CARGO_TARGET_DIR ? resolve(buildEnv.CARGO_TARGET_DIR) : join(workspaceRoot, 'target');
const selectedTargetRoot = remoteControl ? join(targetRoot, 'mrd-remote-control') : targetRoot;
if (remoteControl || buildEnv.CARGO_TARGET_DIR) buildEnv.CARGO_TARGET_DIR = selectedTargetRoot;
if (remoteControl && target.os === 'macos') buildEnv.MACOSX_DEPLOYMENT_TARGET ??= '13.0';
// Rust's older Mach-O stripping can leave a dylib string table misaligned for
// dyld. Keep release optimization while retaining the linker's symbol layout.
// https://github.com/rust-lang/rust/issues/157750
if (release && target.os === 'macos') {
  buildEnv.CARGO_PROFILE_RELEASE_STRIP ??= 'none';
}
if (!buildEnv.GIT_COMMIT) {
  const commit = currentGitCommit();
  if (commit) {
    buildEnv.GIT_COMMIT = commit;
  }
}

const result = spawnSync(cargoCommand(), args, {
  cwd: workspaceRoot,
  env: buildEnv,
  stdio: 'inherit',
});

if (result.error) {
  throw result.error;
}

if (result.status !== 0) {
  process.exit(result.status ?? 1);
}

const profileDir = cargoTarget ? join(selectedTargetRoot, cargoTarget, profile) : join(selectedTargetRoot, profile);
const serviceExe = join(profileDir, exeName);

if (!existsSync(serviceExe)) {
  throw new Error(`mrd-service build completed, but ${serviceExe} was not found`);
}

const backendFile = name => ({
  windows: name + '.dll', macos: 'lib' + name + '.dylib', linux: 'lib' + name + '.so',
})[target.os];
const binaries = [
  { id: 'resident', roles: 4, binary: join(profileDir, backendFile('mrd_resident')) },
  ...capabilities.map(([id, roles, name]) => ({
    id,
    roles,
    binary: join(profileDir, backendFile(name.replaceAll('-', '_'))),
  })),
];
if (target.os === 'macos' && process.platform === 'darwin') {
  const identity = resolveMacOSSigningIdentity(workspaceRoot, process.env);
  for (const { binary } of binaries) {
    const result = spawnSync('codesign', ['--force', '--sign', identity, binary], { stdio: 'inherit' });
    if (result.status !== 0) throw new Error('Failed to sign ' + binary);
  }
}
installBackends({ binaries, output: profileDir, ...target, keyFile: process.env.MRD_PLUGIN_SIGNING_KEY_FILE,
  replaceAll: remoteControl });

if (target.os === 'macos' && process.platform === 'darwin') {
  const signingIdentity = resolveMacOSSigningIdentity(workspaceRoot, process.env);
  const serviceBundle = join(profileDir, 'MrdService.app');
  const contentsDir = join(serviceBundle, 'Contents');
  const executableDir = join(contentsDir, 'MacOS');
  const bundledServiceExe = join(executableDir, exeName);
  const sourceInfoPlist = join(workspaceRoot, 'apps', 'mrd-service', 'macos', 'Info.plist');

  rmSync(serviceBundle, { recursive: true, force: true });
  mkdirSync(executableDir, { recursive: true });
  copyFileSync(sourceInfoPlist, join(contentsDir, 'Info.plist'));
  copyFileSync(serviceExe, bundledServiceExe);
  chmodSync(bundledServiceExe, 0o755);
  copyInstalledBackend(profileDir, join(contentsDir, 'Resources'), join(contentsDir, 'Frameworks'));
  if (withWorkbench) {
    const companion = join(executableDir, 'mrd-workbench');
    copyFileSync(join(profileDir, 'mrd-workbench'), companion);
    chmodSync(companion, 0o755);
    const signCompanion = spawnSync('codesign', ['--force', '--sign', signingIdentity, companion], { stdio: 'inherit' });
    if (signCompanion.status !== 0) throw new Error('Failed to sign the diagnostic helper');
  }

  const codesign = spawnSync(
    'codesign',
    [
      '--force',
      '--sign',
      signingIdentity,
      '--identifier',
      'com.a1112.rdesk.service',
      serviceBundle,
    ],
    { stdio: 'inherit' },
  );
  if (codesign.error) {
    throw codesign.error;
  }
  if (codesign.status !== 0) {
    throw new Error(`failed to sign ${serviceBundle}`);
  }

  console.log(`mrd-service macOS bundle ready: ${serviceBundle}`);
}

console.log(`mrd-service ready: ${serviceExe}`);
