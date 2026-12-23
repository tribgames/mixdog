import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { makeTempDirSync } from '../../../../../../scripts/lib/scoped-temp.mjs';

/** A test's own folder. The runner deletes its whole temp folder after the last file, so a test removes nothing:
 *  removing each folder made half of these files' disk calls. A file run without the runner removes them at exit. */
export function makeTempRoot(prefix) {
  return process.env.MIXDOG_TEST_FRESH_TMP === '1' ? mkdtempSync(join(tmpdir(), prefix)) : makeTempDirSync(prefix);
}
