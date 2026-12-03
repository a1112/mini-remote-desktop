import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { resolveMacOSSigningIdentity } from '../../../scripts/packaging/macos-signing-identity.mjs';
export { resolveMacOSSigningIdentity };

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  try {
    if (process.argv.length !== 3) throw new Error('Expected the workspace root.');
    process.stdout.write(resolveMacOSSigningIdentity(resolve(process.argv[2])));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
