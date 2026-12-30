import assert from 'node:assert/strict';
import test from 'node:test';

import { daemonBeside, pairProblem } from './check-program-pair.mjs';

const HELP = 'The search helper ...\n\nUsage: mixdogd search-worker\n\nOptions:\n  -h, --help  Print help\n';
const answered = { status: 0, stdout: HELP, stderr: '' };
const refused = (line) => ({ status: 1, stdout: '', stderr: `mixdog: ${line}\n` });

// What mixdog answers beside the mixdogd of its version, beside another version's (run 46204864593) or none, as mixdogd answers
// the same line itself.
test("the pair passes only when mixdog's answer is the mixdogd's, whatever either says on stderr", () => {
  assert.equal(pairProblem({ mixdog: answered, mixdogd: answered }), null);
  // a container under emulation: the lines it adds are not the signal
  const warned = {
    ...answered,
    stderr: "WARNING: The requested image's platform (linux/arm64) does not match the detected host platform\n",
  };
  assert.equal(
    pairProblem({
      mixdog: warned,
      mixdogd: { ...answered, stderr: '[mixdog-spawn] the warden ended before its owner\n' },
    }),
    null
  );
  assert.match(
    pairProblem({
      mixdog: refused(
        'D:\\npm\\mixdogd.exe reports "mixdogd 1.5.0", not mixdogd 1.5.1: it is not the mixdogd of this program\'s version'
      ),
      mixdogd: answered,
    }),
    /did not hand search-worker --help .*\(exit 1\): mixdog: .*reports "mixdogd 1\.5\.0", not mixdogd 1\.5\.1/
  );
  // reworded, mixdog's refusal is still not the mixdogd's answer
  assert.match(
    pairProblem({ mixdog: refused('the core beside this program is of another release'), mixdogd: answered }),
    /did not hand/
  );
  assert.match(pairProblem({ mixdog: { ...answered, stdout: `${HELP}more` }, mixdogd: answered }), /did not hand/);
  assert.match(
    pairProblem({
      mixdog: refused('x'),
      mixdogd: { status: null, error: Object.assign(new Error('spawnSync ENOENT'), { code: 'ENOENT' }) },
    }),
    /mixdogd beside mixdog did not end: ENOENT/
  );
  assert.match(
    pairProblem({
      mixdog: answered,
      mixdogd: { status: 2, stdout: '', stderr: "error: unrecognized subcommand 'search-worker'\n" },
    }),
    /cannot be told/
  );
  assert.match(
    pairProblem({
      mixdog: { status: null, error: Object.assign(new Error('spawnSync ETIMEDOUT'), { code: 'ETIMEDOUT' }) },
      mixdogd: answered,
    }),
    /mixdog did not end: ETIMEDOUT/
  );
});

test('the mixdogd checked is the one beside the mixdog given, in the form its path is given', () => {
  assert.equal(daemonBeside('out/mixdog'), 'out/mixdogd');
  assert.equal(daemonBeside('out/mixdog.exe'), 'out/mixdogd.exe');
  assert.equal(daemonBeside('D:\\a\\out\\mixdog.exe'), 'D:\\a\\out\\mixdogd.exe');
  assert.throws(() => daemonBeside('out/mixdogd'), /not a mixdog program/);
});
