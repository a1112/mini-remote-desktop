import { createHash, createPrivateKey, createPublicKey, generateKeyPairSync, randomUUID, sign, verify } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { basename, dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const digest = bytes => createHash('sha256').update(bytes).digest('hex');
const roles = new Set([1, 2, 3, 4, 8, 16, 32, 64, 128]);

function atomicWrite(path, bytes, mode = 0o644) {
  const temp = join(dirname(path), '.' + randomUUID());
  try {
    writeFileSync(temp, bytes, { flag: 'wx', mode });
    renameSync(temp, path);
  } finally {
    rmSync(temp, { force: true });
  }
}

function withCatalogLock(output, operation) {
  const root = join(output, 'mrd-plugins');
  mkdirSync(root, { recursive: true });
  const lock = join(root, '.install-lock');
  mkdirSync(lock, { mode: 0o700 });
  try {
    return operation(root);
  } finally {
    rmSync(lock, { recursive: true });
  }
}

function buildKey(output, explicitKey) {
  if (explicitKey) return createPrivateKey(readFileSync(explicitKey));
  const dir = join(output, '.mrd-signing');
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  const dest = join(dir, 'publisher.pem');
  if (!existsSync(dest)) {
    const key = generateKeyPairSync('ed25519').privateKey.export({ type: 'pkcs8', format: 'pem' });
    atomicWrite(dest, key, 0o600);
  }
  return createPrivateKey(readFileSync(dest));
}

function publicKey(hex) {
  if (!/^[0-9a-f]{64}$/.test(hex)) throw new Error('Invalid publisher key');
  return createPublicKey({ format: 'jwk', key: { kty: 'OKP', crv: 'Ed25519', x: Buffer.from(hex, 'hex').toString('base64url') } });
}

function readCatalog(path, key) {
  const bytes = readFileSync(path);
  if (bytes.length > 1024 * 1024) throw new Error('Oversized backend catalogue');
  const envelope = JSON.parse(bytes);
  if (!verify(null, Buffer.from(envelope.manifest), key, Buffer.from(envelope.signature, 'hex'))) {
    throw new Error('Invalid backend catalogue signature');
  }
  const manifest = JSON.parse(envelope.manifest);
  const ids = new Set();
  if (manifest.abi_major !== 1 || !Array.isArray(manifest.backends)) throw new Error('Incompatible backend catalogue');
  for (const entry of manifest.backends) {
    if (!/^[a-zA-Z0-9._-]{1,128}$/.test(entry.id) || ids.has(entry.id) ||
        !/^[0-9a-f]{64}$/.test(entry.sha256) || !roles.has(entry.roles) ||
        !/^[a-zA-Z0-9._-]+$/.test(entry.file) || !entry.file.startsWith(entry.sha256 + '-')) {
      throw new Error('Invalid backend descriptor');
    }
    ids.add(entry.id);
  }
  return { bytes, manifest };
}

function writeImage(root, entry, bytes) {
  if (digest(bytes) !== entry.sha256) throw new Error('Invalid backend image digest');
  const dest = join(root, entry.file);
  if (existsSync(dest)) {
    if (digest(readFileSync(dest)) !== entry.sha256) throw new Error('Corrupt installed backend image');
    return;
  }
  atomicWrite(dest, bytes, 0o755);
}

export function installBackend({ binary, output, os, arch, keyFile, id = 'openh264', roles = 3 }) {
  return installBackends({ binaries: [{ binary, id, roles }], output, os, arch, keyFile });
}

export function installBackends({ binaries, output, os, arch, keyFile, replaceAll = false }) {
  const ids = new Set();
  for (const { id, roles: role, binary } of binaries) {
    if (!/^[a-zA-Z0-9._-]{1,128}$/.test(id) || !roles.has(role) ||
        !/^[a-zA-Z0-9._-]+$/.test(basename(binary)) || ids.has(id)) throw new Error('Invalid backend descriptor');
    ids.add(id);
  }
  if (ids.size === 0) throw new Error('Empty backend transaction');
  return withCatalogLock(output, root => {
    const key = buildKey(output, keyFile);
    if (key.asymmetricKeyType !== 'ed25519') throw new Error('Publisher key must be Ed25519');
    const pub = createPublicKey(key);
    const publicHex = Buffer.from(pub.export({ format: 'jwk' }).x, 'base64url').toString('hex');
    const keyPath = join(output, 'mrd-official.pub');
    if (existsSync(keyPath) && readFileSync(keyPath, 'utf8').trim() !== publicHex) {
      throw new Error('The installed catalogue belongs to a different publisher');
    }
    const active = join(root, 'active.json');
    let entries = [];
    let previous;
    if (existsSync(active)) {
      previous = readCatalog(active, pub);
      if (previous.manifest.os !== os || previous.manifest.arch !== arch) throw new Error('Existing catalogue platform mismatch');
      if (!replaceAll) entries = previous.manifest.backends;
    }
    const replacements = binaries.map(({ id, binary, roles }) => {
      const bytes = readFileSync(binary);
      const sha256 = digest(bytes);
      const entry = { id, file: sha256 + '-' + basename(binary), sha256, roles };
      writeImage(root, entry, bytes);
      return entry;
    });
    const backends = [...entries.filter(item => !ids.has(item.id)), ...replacements].sort((a, b) => a.id.localeCompare(b.id));
    const file = replacements[0].file;
    const manifest = JSON.stringify({ abi_major: 1, os, arch, backends });
    if (!existsSync(keyPath)) atomicWrite(keyPath, publicHex + '\n');
    if (previous && JSON.stringify(previous.manifest) === manifest) return { keyPath, root, file };
    if (previous) atomicWrite(join(root, 'previous.json'), previous.bytes);
    const signature = sign(null, Buffer.from(manifest), key).toString('hex');
    atomicWrite(active, JSON.stringify({ manifest, signature }) + '\n');
    return { keyPath, root, file };
  });
}

export function rollbackBackend(output) {
  return withCatalogLock(output, root => {
    const key = publicKey(readFileSync(join(output, 'mrd-official.pub'), 'utf8').trim());
    const previous = readCatalog(join(root, 'previous.json'), key);
    for (const entry of previous.manifest.backends) {
      if (digest(readFileSync(join(root, entry.file))) !== entry.sha256) throw new Error('Corrupt rollback image');
    }
    atomicWrite(join(root, 'active.json'), previous.bytes);
  });
}

export function copyInstalledBackend(source, destination, imageDirectory = join(destination, "mrd-plugins")) {
  const pub = readFileSync(join(source, 'mrd-official.pub'), 'utf8').trim();
  const sourceRoot = join(source, 'mrd-plugins');
  const catalog = readCatalog(join(sourceRoot, 'active.json'), publicKey(pub));
  return withCatalogLock(destination, root => {
    const keyPath = join(destination, 'mrd-official.pub');
    if (existsSync(keyPath) && readFileSync(keyPath, 'utf8').trim() !== pub) throw new Error('Destination publisher mismatch');
    mkdirSync(imageDirectory, { recursive: true });
    for (const entry of catalog.manifest.backends) writeImage(imageDirectory, entry, readFileSync(join(sourceRoot, entry.file)));
    const active = join(root, 'active.json');
    if (existsSync(active)) {
      const old = readCatalog(active, publicKey(pub));
      if (!old.bytes.equals(catalog.bytes)) atomicWrite(join(root, 'previous.json'), old.bytes);
    }
    atomicWrite(keyPath, pub + '\n');
    atomicWrite(active, catalog.bytes);
  });
}

export function nativeTarget() {
  const arch = { arm64: 'aarch64', x64: 'x86_64', ia32: 'x86' }[process.arch];
  const os = { darwin: 'macos', win32: 'windows', linux: 'linux' }[process.platform];
  if (!os || !arch) throw new Error('Unsupported native backend target');
  return { os, arch };
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const [binary, output, os, arch] = process.argv.slice(2);
  if (!binary || !output) throw new Error('Usage: backend-catalog.mjs LIBRARY|--rollback INSTALL_DIR [RUST_OS RUST_ARCH]');
  if (binary === '--rollback') rollbackBackend(output);
  else installBackend({ binary, output, ...(os && arch ? { os, arch } : nativeTarget()), keyFile: process.env.MRD_PLUGIN_SIGNING_KEY_FILE });
}
