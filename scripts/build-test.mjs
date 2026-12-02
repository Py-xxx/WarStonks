// Pull the latest code and build a runnable (not installed, not signed) app for testing.
//
//   build.cmd            build, then offer to start it
//   build.cmd --perf     same, and start it with WARSTONKS_PERF_LOG=1
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import path from 'node:path';
import {
  ScriptError, confirm, main, onWindows, realChanges, requireTools, root, run, step,
} from './script-utils.mjs';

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

  step('Pulling the latest code');
  // Clears line-ending-only noise from the last build, which would otherwise block the pull.
  realChanges();
  // --autostash: files a previous build touched are set aside and put back, never discarded.
  run('git', ['pull', '--ff-only', '--autostash']);
  console.log(`Now at: ${run('git', ['log', '-1', '--format=%h %s'], { capture: true })}`);

  step('Installing dependencies');
  run('pnpm', ['install', '--frozen-lockfile']);

  step('Building (the first build takes several minutes)');
  run('pnpm', ['tauri', 'build', '--no-bundle']);

  const exe = path.join(root, 'src-tauri', 'target', 'release', onWindows ? 'warstonks.exe' : 'warstonks');
  if (!existsSync(exe)) {
    throw new ScriptError(`The build finished but ${exe} is missing.`);
  }

  step('Done');
  console.log(exe);
  if (await confirm('Start it now?')) {
    const env = perf ? { ...process.env, WARSTONKS_PERF_LOG: '1' } : process.env;
    spawn(exe, [], { detached: true, stdio: 'ignore', env }).unref();
  }
});
