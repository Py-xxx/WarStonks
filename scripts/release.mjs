// Pull, set the version, build and sign the installer, then tag and publish a GitHub release.
//
//   release.cmd              the real thing (asks whether to pull, and before anything is published)
//   release.cmd --dry-run    build and sign, then put the version back; nothing leaves this PC
//
// Nothing is committed, tagged or pushed until the installer has built, so a failed build can
// simply be run again.
import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import path from 'node:path';
import {
  ScriptError, ask, confirm, main, onWindows, realChanges, requireTools, root, run, step,
} from './script-utils.mjs';

const VERSION_FILES = [
  'package.json',
  'package-lock.json',
  'src-tauri/Cargo.toml',
  'src-tauri/Cargo.lock',
  'src-tauri/tauri.conf.json',
];
const KEY_FILE = path.join(homedir(), '.tauri', 'warstonks-updater.key');
const PASSWORD_FILE = path.join(homedir(), '.tauri', 'warstonks-updater-password.txt');
const TEMPLATE_MARKER = 'REPLACE THIS LINE';

const at = (file) => path.join(root, file);
const parse = (version) => version.split('.').map(Number);
const compare = (a, b) => {
  const [x, y] = [parse(a), parse(b)];
  return x[0] - y[0] || x[1] - y[1] || x[2] - y[2];
};
const isVersion = (value) => /^\d+\.\d+\.\d+$/.test(value);

/** Tracked files with changes, release notes excepted (writing those here is fine). */
function unexpectedChanges() {
  return realChanges().filter((line) => !/release-notes-[\d.]+\.md$/.test(line));
}

function releasedVersions() {
  const local = run('git', ['tag', '--list', 'v*'], { capture: true }).split('\n');
  const remote = run('git', ['ls-remote', '--tags', 'origin'], { capture: true })
    .split('\n')
    .map((line) => line.split('refs/tags/')[1]?.replace('^{}', ''));
  return [...local, ...remote]
    .map((tag) => tag?.replace(/^v/, ''))
    .filter((version) => version && isVersion(version));
}

/** Notes already written for a future version decide the default; otherwise bump the patch. */
function suggestVersion(latest) {
  const written = readdirSync(root)
    .map((name) => /^release-notes-(\d+\.\d+\.\d+)\.md$/.exec(name)?.[1])
    .filter((version) => version && compare(version, latest) > 0)
    .sort(compare);
  if (written.length > 0) return written.at(-1);
  const [major, minor, patch] = parse(latest);
  return `${major}.${minor}.${patch + 1}`;
}

function openEditor(file) {
  const editor = process.env.RELEASE_EDITOR ?? (onWindows ? 'notepad' : process.env.EDITOR);
  if (!editor) {
    console.log(`Edit this file now: ${file}`);
    return;
  }
  spawnSync(editor, [file], { stdio: 'inherit' });
}

async function prepareNotes(version) {
  const name = `release-notes-${version}.md`;
  if (!existsSync(at(name))) {
    writeFileSync(
      at(name),
      `# WarStonks — Patch Notes\n\n### ✨ New\n\n- ${TEMPLATE_MARKER}\n\n### ⚡ Improved\n\n### 🐛 Fixed\n`,
    );
    console.log(`Created ${name}. Write the notes, save, and close the editor.`);
    openEditor(at(name));
  }

  for (;;) {
    const text = readFileSync(at(name), 'utf8');
    console.log(`\n----- ${name} -----\n${text.trim()}\n-----`);
    const answer = (await ask('Are these release notes up to date? (y = yes, e = edit, n = stop) ')).toLowerCase();
    if (answer === 'y') {
      if (!text.trim() || text.includes(TEMPLATE_MARKER)) {
        console.log('The notes are still empty or contain the template line.');
        continue;
      }
      return name;
    }
    if (answer !== 'e') throw new ScriptError(`Release notes not confirmed. Edit ${name} and run again.`);
    openEditor(at(name));
    await ask('Press Enter once you have saved. ');
  }
}

/** Replaces the first `count` "version" values, leaving the rest of the file byte for byte. */
function setJsonVersion(file, version, count) {
  let seen = 0;
  const text = readFileSync(at(file), 'utf8').replace(
    /("version":\s*")[^"]*(")/g,
    (match, open, close) => (seen++ < count ? `${open}${version}${close}` : match),
  );
  writeFileSync(at(file), text);
}

function setVersion(version) {
  setJsonVersion('package.json', version, 1);
  // The lockfile repeats the app's version twice at the top: the root and packages[""].
  setJsonVersion('package-lock.json', version, 2);
  run('node', ['scripts/sync-version.mjs']);
}

function restoreVersionFiles() {
  run('git', ['checkout', '--', ...VERSION_FILES]);
}

function buildInstaller(version, notes) {
  const bundle = path.join('src-tauri', 'target', 'release', 'bundle', 'nsis');
  const installer = path.join(bundle, `WarStonks_${version}_x64-setup.exe`);
  const signature = `${installer}.sig`;
  const manifest = path.join(bundle, 'latest.json');
  // Never publish something left over from an earlier attempt.
  for (const file of [installer, signature, manifest]) rmSync(at(file), { force: true });

  step('Installing dependencies');
  run('pnpm', ['install', '--frozen-lockfile']);

  step('Building and signing (this takes a while)');
  // Passed to the build process only, so the key never stays in your terminal session.
  run('pnpm', ['tauri', 'build', '--bundles', 'nsis'], {
    env: {
      ...process.env,
      TAURI_SIGNING_PRIVATE_KEY: readFileSync(KEY_FILE, 'utf8').trim(),
      TAURI_SIGNING_PRIVATE_KEY_PASSWORD: readFileSync(PASSWORD_FILE, 'utf8').trim(),
    },
  });
  for (const file of [installer, signature]) {
    if (!existsSync(at(file))) throw new ScriptError(`The build did not produce ${file}.`);
  }

  step('Writing latest.json');
  run('node', [
    'scripts/create-windows-updater-manifest.mjs',
    '--version', version,
    '--installer', installer,
    '--signature', signature,
    '--output', manifest,
    '--notes-file', notes,
    '--tag', `v${version}`,
  ]);
  return [installer, signature, manifest];
}

function commitTagAndPush(version, notes) {
  const tag = `v${version}`;
  const before = run('git', ['rev-parse', 'HEAD'], { capture: true });
  try {
    run('git', ['add', '--', ...VERSION_FILES, notes]);
    // Nothing staged means this version is already committed; the tag then goes on that commit.
    if (run('git', ['diff', '--cached', '--name-only'], { capture: true })) {
      run('git', ['commit', '-m', `Release ${tag}`]);
    }
    run('git', ['tag', '-a', tag, '-m', `WarStonks ${tag}`]);
    run('git', ['push', '--atomic', 'origin', 'main', `refs/tags/${tag}`]);
  } catch (error) {
    run('git', ['tag', '-d', tag], { allowFail: true });
    run('git', ['reset', '--mixed', before]);
    restoreVersionFiles();
    throw error;
  }
}

main(async () => {
  const dryRun = process.argv.includes('--dry-run');

  step('Checking this PC');
  requireTools(dryRun ? ['git', 'pnpm', 'cargo'] : ['git', 'pnpm', 'cargo', 'gh']);
  if (!dryRun && run('gh', ['auth', 'status'], { capture: true, allowFail: true }) === null) {
    throw new ScriptError('GitHub CLI is not signed in. Run: gh auth login');
  }
  // The release makes a commit and a tag. Found out now, not after a twenty-minute build.
  for (const key of ['user.name', 'user.email']) {
    if (!dryRun && !run('git', ['config', key], { capture: true, allowFail: true })) {
      throw new ScriptError(`Git has no ${key} on this PC. Run: git config --global ${key} "..."`);
    }
  }
  for (const file of [KEY_FILE, PASSWORD_FILE]) {
    if (!existsSync(file)) throw new ScriptError(`Signing file missing: ${file}`);
  }
  if (run('git', ['rev-parse', '--abbrev-ref', 'HEAD'], { capture: true }) !== 'main') {
    throw new ScriptError('Releases are made from main. Run: git switch main');
  }
  const dirty = unexpectedChanges();
  if (dirty.length > 0) {
    throw new ScriptError(
      `A release must be exactly what is committed, but these files have changes:\n${dirty.join('\n')}\n` +
        'Commit them, or discard them with: git checkout -- <file>',
    );
  }

  if (await confirm('Pull the latest code first?')) {
    step('Pulling the latest code');
    run('git', ['pull', '--ff-only', 'origin', 'main']);
  } else {
    // The push at the end would be refused, so find out now rather than after the build.
    run('git', ['fetch', 'origin', 'main']);
    const behind = Number(run('git', ['rev-list', '--count', 'HEAD..origin/main'], { capture: true }));
    if (behind > 0) {
      throw new ScriptError(
        `GitHub has ${behind} commit(s) this PC does not, so the release could not be pushed. ` +
          'Run this again and pull first.',
      );
    }
  }
  console.log(`Releasing from: ${run('git', ['log', '-1', '--format=%h %s'], { capture: true })}`);

  step('Version');
  const released = releasedVersions().sort(compare);
  const latest = released.at(-1) ?? '0.0.0';
  const suggested = suggestVersion(latest);
  console.log(`Latest release: v${latest}`);
  const version = (await ask(`New version [${suggested}]: `)).replace(/^v/, '') || suggested;
  if (!isVersion(version)) throw new ScriptError(`"${version}" is not a version like 3.1.0.`);
  if (compare(version, latest) <= 0) {
    throw new ScriptError(`v${version} is not newer than v${latest}, so installed apps would ignore it.`);
  }

  step('Release notes');
  const notes = await prepareNotes(version);

  let assets;
  try {
    step(`Setting version ${version}`);
    setVersion(version);
    assets = buildInstaller(version, notes);
  } catch (error) {
    restoreVersionFiles();
    throw error;
  }

  step('Built');
  assets.forEach((file) => console.log(file));

  if (dryRun) {
    restoreVersionFiles();
    console.log('\nDry run: version put back. Nothing was committed, tagged, pushed or published.');
    return;
  }

  if (!(await confirm(`\nPublish v${version}? Installed apps will be offered it as an update.`))) {
    restoreVersionFiles();
    console.log('Not published. Version put back.');
    return;
  }

  step('Committing, tagging and pushing');
  commitTagAndPush(version, notes);

  step('Publishing the GitHub release');
  const release = [
    'release', 'create', `v${version}`, ...assets,
    '--title', `WarStonks v${version}`,
    '--notes-file', notes,
    '--verify-tag', '--latest',
  ];
  try {
    run('gh', release);
  } catch (error) {
    const quoted = release.map((part) => (part.includes(' ') ? `"${part}"` : part)).join(' ');
    throw new ScriptError(
      `The tag is pushed but publishing failed. Fix the problem, then run:\n  gh ${quoted}`,
    );
  }

  step(`WarStonks v${version} is released`);
});
