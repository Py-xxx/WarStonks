// Builds the bot kit (plan-v2 §3.4–3.6) into bot-kit/dist/:
//   dist/package/        the npm package: core/ (WASM + glue), shared.cjs, index.cjs, typings,
//                        version.json, theme.json, selfcheck.json
//   dist/golden/         the golden-fixture build of the core, for test.mjs only (never shipped)
//   dist/warstonks-bot-kit-<version>.tgz   with --pack
//
// Needs: rustup target wasm32-unknown-unknown, and the wasm-bindgen CLI at the exact version
// crates/warstonks-core-wasm pins (cargo install wasm-bindgen-cli --version <it> --locked).
// Usage: node bot-kit/build.mjs [--pack]

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const kitDir = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(kitDir, '..');
const wasmCrate = path.join(root, 'crates', 'warstonks-core-wasm');
const dist = path.join(kitDir, 'dist');
const pkgDir = path.join(dist, 'package');
const pack = process.argv.includes('--pack');
// The fixture the package carries for kit.selfCheck(): a set with a settled Buy verdict.
const SELF_CHECK_CASE = path.join(root, 'crates', 'warstonks-core', 'tests', 'fixtures', 'buy_setup');

const run = (cmd, args, options = {}) => execFileSync(cmd, args, { stdio: 'inherit', ...options });

const version = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8')).version;

// The CLI must match the crate's wasm-bindgen exactly, or the glue and the module disagree.
const pinned = fs.readFileSync(path.join(wasmCrate, 'Cargo.toml'), 'utf8').match(/wasm-bindgen = "=([^"]+)"/)[1];
let cli = '';
try {
  cli = execFileSync('wasm-bindgen', ['--version'], { encoding: 'utf8' }).trim().split(' ')[1];
} catch {
  throw new Error(`wasm-bindgen CLI not found: cargo install wasm-bindgen-cli --version ${pinned} --locked`);
}
if (cli !== pinned) {
  throw new Error(`wasm-bindgen CLI is ${cli}, the crate pins ${pinned}`);
}

fs.rmSync(dist, { recursive: true, force: true });
fs.mkdirSync(pkgDir, { recursive: true });

function buildCore(featureArgs, targetDir, outDir) {
  const args = ['build', '--target', 'wasm32-unknown-unknown', '--release', '--target-dir', targetDir, ...featureArgs];
  run('cargo', args, { cwd: wasmCrate });
  const wasm = path.join(targetDir, 'wasm32-unknown-unknown', 'release', 'warstonks_core_wasm.wasm');
  run('wasm-bindgen', ['--target', 'nodejs', '--out-dir', outDir, '--out-name', 'core', wasm]);
}

/** selfcheck.json: one golden fixture as the bot would ask for it, and what the app answered. */
function writeSelfCheck() {
  const read = (file) => JSON.parse(fs.readFileSync(path.join(SELF_CHECK_CASE, file), 'utf8'));
  const input = read('input.json');
  const expected = read('expected.json');
  // Needs the kit's history tiers to rebuild the grid's hours; the verdict doesn't read it.
  delete expected.analysis.timeOfDayLiquidity;
  const { now, itemKey, slug, variantKey, sellerMode, orders, capturedAt, itemDetails } = input;
  fs.writeFileSync(path.join(pkgDir, 'selfcheck.json'), JSON.stringify({
    orders: { body: orders, capturedAt },
    request: {
      now, itemKey, slug, variantKey, sellerMode, itemDetails,
      statistics: { body: input.statistics, fetchedAt: input.statsFetchedAt },
      supply: { setParts: [] },
    },
    snapshotHistory: input.snapshotHistory,
    expected: { analysis: expected.analysis, chart: expected.analytics['48h/1h'] },
  }));
}

// 1. The core, and its golden variant for the test.
buildCore([], path.join(wasmCrate, 'target'), path.join(pkgDir, 'core'));
// Without exact-floats: the fixtures were recorded reading their inputs with serde_json's default
// float parser (see crates/warstonks-core-wasm/Cargo.toml).
buildCore(['--no-default-features', '--features', 'golden'], path.join(wasmCrate, 'target', 'golden'), path.join(dist, 'golden'));
fs.writeFileSync(path.join(dist, 'golden', 'package.json'), '{ "type": "commonjs" }\n');

// 2. The TS libs → one CommonJS bundle. esbuild comes with Vite; resolve it from there so the
//    app needs no new dependency (pnpm doesn't hoist it to the top of node_modules).
const esbuild = createRequire(fileURLToPath(import.meta.resolve('vite')))('esbuild');
await esbuild.build({
  entryPoints: [path.join(kitDir, 'entry.ts')],
  outfile: path.join(pkgDir, 'shared.cjs'),
  bundle: true,
  format: 'cjs',
  platform: 'node',
  target: 'node22',
  logLevel: 'warning',
  banner: { js: `// @warstonks/bot-kit ${version}: the WarStonks app's TypeScript libs (src/lib), bundled.` },
});

// 2b. The app's colours: every `--color-*` token in src/index.css as a literal, so the bot's charts
//     are drawn in the app's palette (`kit.theme['chart-lowest']`, or kit.color('var(--color-…)')).
const tokens = Object.fromEntries(
  [...fs.readFileSync(path.join(root, 'src', 'index.css'), 'utf8').matchAll(/^\s*--color-([\w-]+):\s*([^;]+);/gm)]
    .map(([, name, value]) => [name, value.trim()]),
);
const literal = (value, depth = 0) => {
  const ref = value.match(/^var\(--color-([\w-]+)\)$/);
  if (!ref) return value;
  if (depth > 8 || !tokens[ref[1]]) throw new Error(`index.css: ${value} does not resolve`);
  return literal(tokens[ref[1]], depth + 1);
};
const theme = Object.fromEntries(Object.entries(tokens).map(([name, value]) => [name, literal(value)]));
if (!theme['chart-lowest']) throw new Error('index.css: no --color-chart-* tokens found');
fs.writeFileSync(path.join(pkgDir, 'theme.json'), JSON.stringify(theme, null, 2) + '\n');

// 3. Typings for the libs, from the sources (best effort: the kit still works without them).
const typesDir = path.join(pkgDir, 'types');
try {
  run(
    process.execPath,
    [
      path.join(root, 'node_modules', 'typescript', 'bin', 'tsc'),
      path.join(kitDir, 'entry.ts'),
      '--declaration', '--emitDeclarationOnly', '--allowImportingTsExtensions',
      '--target', 'ES2020', '--module', 'ESNext', '--moduleResolution', 'bundler',
      '--skipLibCheck', '--strict', '--jsx', 'react-jsx', '--types', 'vite/client',
      '--rootDir', root, '--outDir', typesDir,
    ],
    { cwd: root },
  );
  fs.writeFileSync(path.join(pkgDir, 'shared.d.ts'), "export * from './types/bot-kit/entry';\n");
} catch {
  console.warn('bot-kit: lib typings failed; shared is typed as any');
  fs.rmSync(typesDir, { recursive: true, force: true });
  fs.writeFileSync(path.join(pkgDir, 'shared.d.ts'), 'declare const shared: Record<string, any>;\nexport = shared;\n');
}

// 4. The wrapper, its typings, the version, the package manifest.
for (const file of ['index.cjs', 'index.d.ts']) {
  fs.copyFileSync(path.join(kitDir, file), path.join(pkgDir, file));
}
fs.writeFileSync(path.join(pkgDir, 'version.json'), JSON.stringify({ CORE_VERSION: version }, null, 2) + '\n');
writeSelfCheck();
fs.copyFileSync(path.join(kitDir, 'README.md'), path.join(pkgDir, 'README.md'));
fs.writeFileSync(
  path.join(pkgDir, 'package.json'),
  JSON.stringify(
    {
      name: '@warstonks/bot-kit',
      version,
      description: "The WarStonks app's market maths (warstonks-core as WebAssembly) and TypeScript libs, for the Pulse bot.",
      license: 'GPL-3.0-only',
      // core/core.js is CommonJS; say so, or a parent "type": "module" (the app's) claims it.
      type: 'commonjs',
      main: 'index.cjs',
      types: 'index.d.ts',
      engines: { node: '>=22' },
      files: ['index.cjs', 'index.d.ts', 'shared.cjs', 'shared.d.ts', 'types', 'core', 'version.json', 'theme.json', 'selfcheck.json', 'README.md'],
    },
    null,
    2,
  ) + '\n',
);
// wasm-bindgen writes its own package.json and .gitignore into core/; the kit's manifest is the
// only one.
for (const file of ['package.json', '.gitignore']) {
  fs.rmSync(path.join(pkgDir, 'core', file), { force: true });
}

const wasmBytes = fs.statSync(path.join(pkgDir, 'core', 'core_bg.wasm')).size;
console.log(`bot-kit ${version}: core_bg.wasm ${(wasmBytes / 1024).toFixed(0)} KB`);

if (pack) {
  const npm = process.platform === 'win32' ? 'npm.cmd' : 'npm';
  run(npm, ['pack', '--pack-destination', dist], { cwd: pkgDir });
  const packed = path.join(dist, `warstonks-bot-kit-${version}.tgz`);
  if (!fs.existsSync(packed)) throw new Error(`npm pack did not write ${packed}`);
  console.log(`bot-kit: ${path.relative(root, packed)}`);
}
