// Build WarStonks for testing: an unsigned installer you can install over whatever is installed.
//
//   build.cmd            asks whether to pull, builds, then offers to install it
//   build.cmd --perf     same, and starts it with WARSTONKS_PERF_LOG=1
//
// Every run deletes the previous installers first, so the one left in the folder is always
// this build's.
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import {
  ScriptError, confirm, main, onWindows, realChanges, requireTools, root, run, step,
} from './script-utils.mjs';

const BUNDLE_DIR = path.join(root, 'src-tauri', 'target', 'release', 'bundle', 'nsis');
// Merged over tauri.conf.json for this build only: updater artifacts need the signing key,
// which a test build does not use.
const TEST_CONFIG = path.join(root, 'src-tauri', 'target', 'build-test.conf.json');

/** The installed app, found where the installer puts it for the current user. */
function installedExe() {
  const dir = path.join(process.env.LOCALAPPDATA ?? '', 'WarStonks');
  if (!existsSync(dir)) return null;
  const name = readdirSync(dir).find(
    (file) => file.toLowerCase().endsWith('.exe') && file.toLowerCase() !== 'uninstall.exe',
  );
  return name ? path.join(dir, name) : null;
}

function start(exe, perf) {
  const env = perf ? { ...process.env, WARSTONKS_PERF_LOG: '1' } : process.env;
  spawn(exe, [], { detached: true, stdio: 'ignore', env }).unref();
}

main(async () => {
  const perf = process.argv.includes('--perf');
  requireTools(['git', 'pnpm', 'cargo']);

  // A running copy holds the .exe open (the build fails at the very end) and shares the dev
  // build's app data.
  if (onWindows) {
    const running = run('tasklist', ['/FI', 'IMAGENAME eq warstonks.exe', '/NH'], { capture: true });
    if (running.toLowerCase().includes('warstonks.exe')) {
      throw new ScriptError('WarStonks is running. Close it (also from the tray), then run this again.');
    }
  }

  if (await confirm('Pull the latest code first?')) {
    step('Pulling the latest code');
    // Clears line-ending-only noise from the last build, which would otherwise block the pull.
    realChanges();
    // --autostash: files a previous build touched are set aside and put back, never discarded.
    run('git', ['pull', '--ff-only', '--autostash']);
  }
  console.log(`Building: ${run('git', ['log', '-1', '--format=%h %s'], { capture: true })}`);

  step('Installing dependencies');
  run('pnpm', ['install', '--frozen-lockfile']);

  const exe = path.join(root, 'src-tauri', 'target', 'release', onWindows ? 'warstonks.exe' : 'warstonks');
  let installer = null;

  if (onWindows) {
    // Never leave an older installer (a test build or a release) where this one should be.
    rmSync(BUNDLE_DIR, { recursive: true, force: true });
    mkdirSync(path.dirname(TEST_CONFIG), { recursive: true });
    writeFileSync(TEST_CONFIG, `${JSON.stringify({ bundle: { createUpdaterArtifacts: false } })}\n`);

    step('Building the installer (the first build takes several minutes)');
    run('pnpm', ['tauri', 'build', '--bundles', 'nsis', '--config', TEST_CONFIG]);

    const name = existsSync(BUNDLE_DIR)
      ? readdirSync(BUNDLE_DIR).find((file) => file.endsWith('-setup.exe'))
      : undefined;
    if (!name) throw new ScriptError(`The build finished but no installer is in ${BUNDLE_DIR}.`);
    installer = path.join(BUNDLE_DIR, name);
  } else {
    step('Building (the first build takes several minutes)');
    run('pnpm', ['tauri', 'build', '--no-bundle']);
  }

  if (!existsSync(exe)) {
    throw new ScriptError(`The build finished but ${exe} is missing.`);
  }

  step('Done');
  console.log(installer ?? exe);

  if (installer && (await confirm('Install it now? It replaces the installed WarStonks.'))) {
    step('Installing');
    // /P is the installer's passive mode: a progress bar only, and it installs over the same
    // version instead of asking whether to reinstall.
    const result = spawnSync(installer, ['/P'], { stdio: 'inherit' });
    if (result.error || result.status !== 0) {
      throw new ScriptError(`The installer did not finish. Run it yourself: ${installer}`);
    }
    const installed = installedExe();
    if (!installed) {
      console.log('Installed. Start WarStonks from the Start menu.');
      return;
    }
    if (await confirm('Installed. Start it now?')) start(installed, perf);
    return;
  }

  if (await confirm('Start it without installing?')) start(exe, perf);
});
