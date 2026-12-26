// `node --test <glob>` exits 0 when the glob matches no file.
import { existsSync, globSync } from 'node:fs';
import { basename, resolve } from 'node:path';

// Node options whose value is the next argument, not a test file.
const VALUE_FLAGS = new Set([
  '--import',
  '--require',
  '-r',
  '--loader',
  '--experimental-loader',
  '--test-name-pattern',
  '--test-skip-pattern',
  '--test-timeout',
  '--test-concurrency',
  '--test-shard',
  '--test-reporter',
  '--test-reporter-destination',
  '--test-isolation',
  '--test-coverage-include',
  '--test-coverage-exclude',
]);
const GLOB_CHARS = /[*?[\]{}]/;
const TEST_FILE = /\.(?:m?js|cjs|m?ts)$/;

export function splitOptionArgs(argv) {
  const optionArgs = [];
  const positional = [];
  for (let index = 0; index < argv.length; index++) {
    const arg = String(argv[index]);
    if (arg === '--') {
      optionArgs.push(arg);
      for (let rest = index + 1; rest < argv.length; rest++) positional.push(String(argv[rest]));
      break;
    }
    if (arg.startsWith('-')) {
      optionArgs.push(arg);
      if (VALUE_FLAGS.has(arg) && index + 1 < argv.length) {
        optionArgs.push(String(argv[++index]));
      }
      continue;
    }
    positional.push(arg);
  }
  return { optionArgs, positional };
}

export function filePatterns(argv) {
  const patterns = [];
  for (const arg of splitOptionArgs(argv).positional) {
    if (/^file:/i.test(arg)) continue;
    if (GLOB_CHARS.test(arg) || TEST_FILE.test(arg)) patterns.push(arg);
  }
  return patterns;
}

/** An argv as its options and the files it names, globs expanded as Node's runner does; null when an argument is neither
 *  an option nor recognizably a test file, or no file is named. */
export function namedFiles(argv) {
  const { optionArgs, positional } = splitOptionArgs(argv);
  const patterns = filePatterns(argv);
  if (patterns.length === 0 || patterns.length !== positional.length || optionArgs.includes('--')) return null;
  const files = patterns.flatMap((pattern) =>
    GLOB_CHARS.test(pattern) ? globSync(pattern, { exclude: (path) => basename(path) === 'node_modules' }) : [pattern]
  );
  return { optionArgs, files: [...new Set(files)] };
}

export function unmatchedPatterns(argv, { cwd = process.cwd(), exists = existsSync, expand = globSync } = {}) {
  return filePatterns(argv).filter((pattern) =>
    GLOB_CHARS.test(pattern) ? expand(pattern, { cwd }).length === 0 : !exists(resolve(cwd, pattern))
  );
}
