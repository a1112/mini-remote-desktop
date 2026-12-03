// The desktop distribution also ships its isolated diagnostic helper.
process.argv.push('--with-workbench');
await import('../../../scripts/packaging/prepare-kernel.mjs');
