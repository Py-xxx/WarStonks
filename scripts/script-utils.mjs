// Shared by build-test.mjs and release.mjs.
import { spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { createInterface } from 'node:readline/promises';
import { fileURLToPath } from 'node:url';

export const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
export const onWindows = process.platform === 'win32';

export class ScriptError extends Error {}

export function step(title) {
  console.log(`\n=== ${title} ===`);
}

/** Runs a command in the repo root and returns its trimmed output when `capture` is set. */
export function run(command, args, { capture = false, env, allowFail = false } = {}) {
  // pnpm is a .cmd shim on Windows, which only cmd.exe can start. Everything else is a real
  // executable and is started directly, so arguments containing spaces arrive intact.
  const [file, argv] =
    onWindows && command === 'pnpm'
      ? ['cmd.exe', ['/d', '/s', '/c', command, ...args]]
      : [command, args];
  const result = spawnSync(file, argv, {
    cwd: root,
    env: env ?? process.env,
    encoding: 'utf8',
    stdio: capture ? ['ignore', 'pipe', 'pipe'] : 'inherit',
  });

  if (result.error) {
    if (allowFail) return null;
    throw new ScriptError(`Could not run "${command}". Is it installed and on your PATH?`);
  }
  if (result.status !== 0) {
    if (allowFail) return null;
    const detail = capture ? `\n${result.stderr.trim()}` : '';
    throw new ScriptError(`"${command} ${args.join(' ')}" failed.${detail}`);
  }
  return capture ? result.stdout.trim() : '';
}

/**
 * Lines of `git status` for tracked files that really changed.
 *
 * Dev and build runs rewrite some files with LF endings. On Windows git then lists them as
 * modified although their content is what is committed; those are restored here. A file is only
 * restored when git itself hashes it to the committed content, so no edit can be lost.
 */
export function realChanges() {
  const hash = (args) => run('git', args, { capture: true, allowFail: true });
  return run('git', ['status', '--porcelain', '--untracked-files=no'], { capture: true })
    .split('\n')
    .filter(Boolean)
    .filter((line) => {
      const file = /^\s*M+\s+(.+)$/.exec(line)?.[1];
      if (!file) return true;
      const committed = hash(['rev-parse', `HEAD:${file}`]);
      const unchanged =
        committed !== null &&
        hash(['rev-parse', `:${file}`]) === committed &&
        hash(['hash-object', `--path=${file}`, file]) === committed;
      if (unchanged) run('git', ['checkout', '--', file]);
      return !unchanged;
    });
}

export function requireTools(tools) {
  const missing = tools.filter((tool) => run(tool, ['--version'], { capture: true, allowFail: true }) === null);
  if (missing.length > 0) {
    throw new ScriptError(
      `Not found: ${missing.join(', ')}. Install them, then open a NEW terminal so PATH updates.`,
    );
  }
}

let pipedAnswers;
export async function ask(prompt) {
  // Piped input (used to test these scripts) is read up front; a terminal is asked live.
  if (!process.stdin.isTTY) {
    pipedAnswers ??= readFileSync(0, 'utf8').split(/\r?\n/);
    const answer = (pipedAnswers.shift() ?? '').trim();
    console.log(`${prompt}${answer}`);
    return answer;
  }
  const reader = createInterface({ input: process.stdin, output: process.stdout });
  const answer = await reader.question(prompt);
  reader.close();
  return answer.trim();
}

export async function confirm(prompt) {
  return (await ask(`${prompt} (y/n) `)).toLowerCase() === 'y';
}

export function main(body) {
  body().catch((error) => {
    console.error(`\nSTOPPED: ${error instanceof ScriptError ? error.message : error.stack}`);
    process.exitCode = 1;
  });
}
