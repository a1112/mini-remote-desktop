import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { installBackend, nativeTarget } from './backend-catalog.mjs';

test('minimal remote control stages a separate signed catalogue with no optional images',
  { skip: process.platform !== 'darwin' }, (t) => {
    const root = mkdtempSync(join(tmpdir(), 'mrd-remote-control-packager-'));
    t.after(() => rmSync(root, { recursive: true, force: true }));
    const bin = join(root, 'bin');
    const target = join(root, 'target');
    const minimalTarget = join(target, 'mrd-remote-control');
    const profile = join(minimalTarget, 'release');
    mkdirSync(bin);
    mkdirSync(profile, { recursive: true });
    writeFileSync(join(profile, 'mrd-service'), 'service');
    writeFileSync(join(profile, 'libmrd_resident.dylib'), 'resident');
    for (const name of ['openh264', 'capture', 'input', 'hardware_codec', 'transport']) {
      writeFileSync(join(profile, `libmrd_backend_${name}.dylib`), name);
    }
    const audio = join(profile, 'libmrd_backend_audio.dylib');
    writeFileSync(audio, 'stale audio');
    const previous = installBackend({ binary: audio, output: profile, ...nativeTarget(), id: 'audio', roles: 32 });
    const cargo = join(bin, 'cargo');
    writeFileSync(cargo, `#!/usr/bin/env node
require('node:fs').writeFileSync(process.env.MRD_TEST_CARGO_LOG, JSON.stringify({
  args: process.argv.slice(2), target: process.env.CARGO_TARGET_DIR,
}));
`);
    chmodSync(cargo, 0o755);
    const codesign = join(bin, 'codesign');
    writeFileSync(codesign, '#!/bin/sh\nexit 0\n');
    chmodSync(codesign, 0o755);
    const fullProfile = join(target, 'release');
    mkdirSync(join(fullProfile, 'mrd-plugins'), { recursive: true });
    const fullCatalog = join(fullProfile, 'mrd-plugins', 'active.json');
    writeFileSync(fullCatalog, 'existing full catalogue');
    const log = join(root, 'cargo.json');
    const env = { ...process.env, CARGO: cargo, CARGO_TARGET_DIR: target,
      PATH: `${bin}:${process.env.PATH}`, MRD_TEST_CARGO_LOG: log,
      MRD_MACOS_SIGNING_IDENTITY: '-', TAURI_ENV_FEATURES: 'production-vvc-software-codec' };
    delete env.CARGO_BUILD_TARGET;
    delete env.MRD_SERVICE_PREBUILT_EXE;
    delete env.MRD_PLUGIN_SIGNING_KEY_FILE;
    const script = fileURLToPath(new URL('./prepare-kernel.mjs', import.meta.url));
    const result = spawnSync(process.execPath, [script, '--remote-control', '--release'], {
      env, encoding: 'utf8',
    });
    assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);
    assert.deepEqual(JSON.parse(readFileSync(log, 'utf8')), {
      target: minimalTarget,
      args: ['build', '--locked', '-p', 'mrd-service', '-p', 'mrd-resident',
        '-p', 'mrd-backend-openh264', '-p', 'mrd-backend-capture', '-p', 'mrd-backend-input',
        '-p', 'mrd-backend-hardware-codec', '-p', 'mrd-backend-transport', '--release'],
    });
    const resources = join(profile, 'MrdService.app', 'Contents', 'Resources');
    const envelope = JSON.parse(readFileSync(join(resources, 'mrd-plugins', 'active.json'), 'utf8'));
    const manifest = JSON.parse(envelope.manifest);
    assert.deepEqual(manifest.backends.map(entry => entry.id),
      ['capture', 'hardware-codec', 'input', 'openh264', 'resident', 'transport']);
    assert.match(envelope.signature, /^[a-f0-9]{128}$/);
    assert.equal(readFileSync(fullCatalog, 'utf8'), 'existing full catalogue');
    assert.equal(existsSync(join(profile, 'MrdService.app', 'Contents', 'MacOS', 'mrd-workbench')), false);
    assert.equal(existsSync(join(profile, 'MrdService.app', 'Contents', 'Frameworks', previous.file)), false);
    assert.equal(existsSync(join(profile, 'mrd-plugins', previous.file)), true);
  });
