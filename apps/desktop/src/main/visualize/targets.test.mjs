// The file-access boundary of Visualize (targets.ts): only the agent tool's `open` may name a supported file anywhere (a page from any
// local folder, rooted in the project when it lies inside it, else in its own folder); a reload, restore or reopen stays inside the
// folders already recorded for the pane; outputs stay inside the working directory.
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import {
  OutsideRecordedRootError,
  OutsideWorkingDirectoryError,
  parseVisualizeRequest,
  resolveCaptureOutput,
  resolveProjectOutput,
  resolveTargetWithin,
} from './targets.ts';

function tree() {
  const base = realpathSync(mkdtempSync(join(tmpdir(), 'visualize-targets-')));
  const cwd = join(base, 'project');
  mkdirSync(join(cwd, 'site'), { recursive: true });
  mkdirSync(join(base, 'elsewhere'), { recursive: true });
  writeFileSync(join(cwd, 'site', 'index.html'), '<h1>in</h1>');
  writeFileSync(join(base, 'elsewhere', 'page.html'), '<h1>out</h1>');
  writeFileSync(join(base, 'elsewhere', 'notes.xyz'), 'x');
  return { base, cwd };
}

test('a reload, restore or reopen resolves only inside the roots recorded for the pane', async () => {
  const { base, cwd } = tree();
  try {
    const inside = await resolveTargetWithin(cwd, 'site/index.html', [cwd]);
    assert.equal(inside.root, cwd);
    await assert.rejects(resolveTargetWithin(cwd, '../elsewhere/page.html', [cwd]), OutsideRecordedRootError);
    assert.equal(
      (await resolveTargetWithin(cwd, '../elsewhere/page.html', [cwd, join(base, 'elsewhere')])).root,
      join(base, 'elsewhere')
    );
  } finally {
    rmSync(base, { recursive: true, force: true });
  }
});

test('outputs stay inside the working directory', async () => {
  const { base, cwd } = tree();
  try {
    await assert.rejects(resolveProjectOutput(cwd, '../escape.png'), OutsideWorkingDirectoryError);
    await assert.rejects(resolveProjectOutput(cwd, join(base, 'elsewhere', 'o.png')), OutsideWorkingDirectoryError);
    assert.equal(await resolveProjectOutput(cwd, 'shots/o.png'), join(cwd, 'shots', 'o.png'));
  } finally {
    rmSync(base, { recursive: true, force: true });
  }
});

test('capture allows optional output, session scratchDir, and rejects escapes outside both roots', async () => {
  const { base, cwd } = tree();
  const scratch = join(base, 'scratch', 's.session');
  try {
    const inlineReq = parseVisualizeRequest({ sessionId: 's1', cwd, action: 'capture', input: { tab: 'v1' } });
    assert.equal(inlineReq.action, 'capture');
    assert.equal(inlineReq.output, undefined);

    const scratchOut = join(scratch, 'shots', 'check.png');
    assert.equal(await resolveCaptureOutput(cwd, scratchOut, scratch), scratchOut);
    await assert.rejects(
      resolveCaptureOutput(cwd, join(base, 'elsewhere', 'o.png'), scratch),
      OutsideWorkingDirectoryError
    );
    await assert.rejects(
      resolveCaptureOutput(cwd, join(scratch, '..', 'escape.png'), scratch),
      OutsideWorkingDirectoryError
    );
  } finally {
    rmSync(base, { recursive: true, force: true });
  }
});
