#!/usr/bin/env node
// That a mixdog and the mixdogd beside it are one release's pair, told by mixdog itself. mixdog hands a line that names a helper
// subcommand to the mixdogd beside it only when that one's `--version` is mixdog's own (mixdog-entry main.rs and handoff.rs
// `daemon_beside`); the run is then mixdogd's, with mixdog's streams and exit status, and anything else is mixdog's refusal: exit 1,
// a line on stderr, nothing on stdout. `search-worker --help` is answered by mixdogd's argument parser, which prints the
// subcommand's help on stdout and exits 0 before anything starts.
//
// The signal is mixdog's answer equal to the answer of the mixdogd beside it to the same line, run directly: exit 0 both, the same
// stdout, not empty. It holds whatever either program's words are, and stderr is not read (a container under emulation adds its
// own lines there); a mixdogd of another version, or none, leaves mixdog's refusal, which has neither the status nor the stdout.
//
// Usage: node scripts/ci/check-program-pair.mjs -- <mixdog> | <wrapper...> <mixdog>   (the wrapper: a container that runs both)
import { spawnSync } from 'node:child_process';
import { pathToFileURL } from 'node:url';

/** The line run on both programs: a helper subcommand's help. */
export const PAIR_CHECK_ARGS = ['search-worker', '--help'];

/** The mixdogd beside the mixdog at `path`, in the form the path is given (a container's path stays one). */
export function daemonBeside(path) {
  if (!/(?:^|[\\/])mixdog(?:\.exe)?$/.test(path)) throw new Error(`${path} is not a mixdog program`);
  return path.replace(/mixdog(\.exe)?$/, 'mixdogd$1');
}

/**
 * The problem with the pair, from what `mixdog` and `mixdogd` (spawnSync results of PAIR_CHECK_ARGS) ended with, or null when
 * mixdog's answer is the mixdogd's.
 */
export function pairProblem({ mixdog, mixdogd }) {
  if (mixdogd.error) return `the mixdogd beside mixdog did not end: ${mixdogd.error.code ?? mixdogd.error.message}`;
  if (mixdogd.status !== 0 || !String(mixdogd.stdout ?? '').trim())
    return `the mixdogd beside mixdog answers ${PAIR_CHECK_ARGS.join(' ')} with exit ${mixdogd.status} and no help, so mixdog's hand-off cannot be told: ${String(mixdogd.stderr ?? '').trim() || 'nothing on stderr'}`;
  if (mixdog.error) return `mixdog did not end: ${mixdog.error.code ?? mixdog.error.message}`;
  if (mixdog.status === 0 && mixdog.stdout === mixdogd.stdout) return null;
  return `mixdog did not hand ${PAIR_CHECK_ARGS.join(' ')} to the mixdogd beside it (exit ${mixdog.status}): ${String(mixdog.stderr ?? '').trim() || 'nothing on stderr'}`;
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  const command = process.argv.slice(process.argv.indexOf('--') + 1);
  if (!process.argv.includes('--') || !command.length)
    throw new Error('usage: check-program-pair.mjs -- [<wrapper...>] <mixdog>');
  const wrapper = command.slice(0, -1);
  const ran = (program) =>
    spawnSync(wrapper[0] ?? program, [...wrapper.slice(1), ...(wrapper.length ? [program] : []), ...PAIR_CHECK_ARGS], {
      encoding: 'utf8',
      timeout: 120_000,
      windowsHide: true,
    });
  const problem = pairProblem({ mixdogd: ran(daemonBeside(command.at(-1))), mixdog: ran(command.at(-1)) });
  if (problem) {
    console.error(problem);
    process.exit(1);
  }
  console.log(`${command.at(-1)} handed ${PAIR_CHECK_ARGS.join(' ')} to the mixdogd of its own version`);
}
