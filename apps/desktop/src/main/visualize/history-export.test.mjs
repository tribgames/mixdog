import assert from 'node:assert/strict';
import { randomBytes } from 'node:crypto';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs';
import { readdir } from 'node:fs/promises';
import { waitUntil } from '../bounded-wait.mjs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { remoteVisualizeState } from '../../shared/visualize.ts';
import { exportProblemLine, exportRequestAllowed } from './export-render.ts';
import { saveInlineToProject } from './export.ts';
import { createVisualizeService } from './service.ts';
import { parseVisualizeRequest } from './targets.ts';
import { writeExportFile } from './export.ts';
import { panePreviewUrl } from './host-pane-preview.ts';
import { filePreviewServable, resolveFilePreview } from '../file-preview.ts';

const root = realpathSync(mkdtempSync(join(tmpdir(), 'mixdog-history-')));
test.after(() => rmSync(root, { recursive: true, force: true }));

let counter = 0;
function project() {
  counter += 1;
  const cwd = join(root, `p${counter}`);
  mkdirSync(cwd, { recursive: true });
  return realpathSync(cwd);
}

function setup(cwd, extra = {}) {
  const events = [];
  const service = createVisualizeService({
    windowAvailable: () => true,
    browserAvailable: () => true,
    preparePane: async (target) => `fake://${target.label}`,
    publish: (event) => events.push(event),
    publishHost: () => {},
    watch: () => () => {},
    annotate: async () => [],
    capture: async () => Buffer.from('PNG'),
    delay: async () => {},
    reloadDebounceMs: 5,
    ...extra,
  });
  const open = (input, sessionId = 's1') => service.execute({ sessionId, cwd, action: 'open', input });
  return { service, events, open };
}

test('the remote view of the list is path-free and sessions stay separate', async () => {
  const cwd = project();
  writeFileSync(join(cwd, 'page.html'), '<p>x</p>');
  const hosts = [];
  const { service, open } = setup(cwd, { publishHost: (event) => hosts.push(event) });
  // A fixed absolute path in the label: the temp root under a test runner can
  // push a label built from this project's path past the 120-character limit.
  await open({ targets: [join(cwd, 'page.html')], label: 'Page at /home/someone/private/page.html' });
  await open({ content: { kind: 'svg', source: '<svg/>' } }, 's2');
  const host = service.hostSnapshot().find((state) => state.sessionId === 's1');
  assert.equal(host.history[0].label, 'page.html', 'a label naming a host path is replaced');
  const remote = remoteVisualizeState(host);
  assert.equal(JSON.stringify(remote).includes(cwd), false);
  assert.equal(service.snapshot().find((state) => state.sessionId === 's2').history.length, 1);
  assert.equal(service.snapshot().find((state) => state.sessionId === 's1').history.length, 1);
});

test('save to project writes design/mockups/<slug>/<slug>.<ext> and never overwrites', async () => {
  const cwd = project();
  const content = { kind: 'svg', source: '<svg xmlns="http://www.w3.org/2000/svg"/>', title: 'Logo' };
  const first = await saveInlineToProject(cwd, content, 'Logo');
  assert.equal(first.rel, 'design/mockups/logo/logo.svg');
  assert.equal(first.openable, true, 'an svg opens as an image tab');
  assert.equal(readFileSync(first.path, 'utf8'), content.source);
  const second = await saveInlineToProject(cwd, { ...content, source: '<svg>2</svg>' }, 'Logo');
  assert.equal(second.rel, 'design/mockups/logo-2/logo-2.svg');
  const third = await saveInlineToProject(cwd, { ...content, source: '<svg>3</svg>' }, 'Logo');
  assert.equal(third.rel, 'design/mockups/logo-3/logo-3.svg');
  assert.equal(readFileSync(first.path, 'utf8'), content.source, 'the first file is untouched');
  const diagram = await saveInlineToProject(cwd, { kind: 'mermaid', source: 'graph TD; A-->B' }, 'Flow');
  assert.equal(diagram.rel, 'design/mockups/flow/flow.mmd');
  assert.equal(diagram.openable, false, 'a .mmd file is not a panel kind');
});

test('save to project refuses to leave the working directory through a link', async (t) => {
  const cwd = project();
  const outside = join(root, `outside-${counter}`);
  mkdirSync(outside, { recursive: true });
  mkdirSync(join(cwd, 'design'), { recursive: true });
  try {
    symlinkSync(outside, join(cwd, 'design', 'mockups'), 'junction');
  } catch {
    t.skip('symlinks are unavailable here');
    return;
  }
  await assert.rejects(
    saveInlineToProject(cwd, { kind: 'html', source: '<p/>', title: 'Page' }, 'Page'),
    /outside the working directory/
  );
  assert.equal(existsSync(join(outside, 'page')), false);
});

test('a folder swapped for a link between validation and the write puts no file outside cwd', async (t) => {
  const cwd = project();
  const outside = join(root, `swap-outside-${counter}`);
  mkdirSync(outside, { recursive: true });
  const folder = join(cwd, 'design', 'mockups', 'page');
  let swapped = false;
  const result = await saveInlineToProject(cwd, { kind: 'html', source: '<p/>', title: 'Page' }, 'Page', {
    beforeOpen() {
      try {
        renameSync(folder, `${folder}-moved`);
        symlinkSync(outside, folder, 'junction');
        swapped = true;
      } catch {
        // links unavailable: the save simply succeeds below
      }
    },
  }).catch((error) => error);
  if (!swapped) {
    t.skip('symlinks are unavailable here');
    return;
  }
  assert.ok(result instanceof Error, 'the swapped write is refused');
  assert.match(result.message, /changed while it was restored|outside the working directory/);
  assert.deepEqual(readdirSync(outside), [], 'nothing was left outside the working directory');
});

test('a parent already replaced by a link is refused before anything is created', async (t) => {
  const cwd = project();
  const outside = join(root, `pre-outside-${counter}`);
  mkdirSync(outside, { recursive: true });
  mkdirSync(join(cwd, 'design'), { recursive: true });
  try {
    symlinkSync(outside, join(cwd, 'design', 'mockups'), 'junction');
  } catch {
    t.skip('symlinks are unavailable here');
    return;
  }
  await assert.rejects(
    saveInlineToProject(cwd, { kind: 'svg', source: '<svg/>' }, 'x'),
    /outside the working directory/
  );
  assert.deepEqual(readdirSync(outside), []);
});

test('an existing file is never overwritten, even one that appears after the check', async () => {
  const cwd = project();
  const content = { kind: 'markdown', source: 'new', title: 'Doc' };
  const first = await saveInlineToProject(cwd, content, 'Doc');
  const second = await saveInlineToProject(cwd, { ...content, source: 'later' }, 'Doc', {
    beforeOpen() {
      writeFileSync(join(cwd, 'design', 'mockups', 'doc-2', 'doc-2.md'), 'raced');
    },
  });
  assert.equal(readFileSync(first.path, 'utf8'), 'new');
  assert.equal(second.rel, 'design/mockups/doc-3/doc-3.md');
  assert.equal(readFileSync(join(cwd, 'design/mockups/doc-2/doc-2.md'), 'utf8'), 'raced');
});

test('a failed render rejects the export with its reason and writes no file', async () => {
  const cwd = project();
  const { service, open } = setup(cwd, {
    chooseExportPath: async () => join(cwd, 'broken.png'),
    exportBytes: async () => {
      throw new Error('the page took too long to render for the export');
    },
  });
  await open({ content: { kind: 'html', source: '<p>x</p>', title: 'Slow' } });
  await assert.rejects(
    service.command({ sessionId: 's1', tabId: 'v1', action: 'export', format: 'png' }),
    /took too long to render/
  );
  assert.equal(existsSync(join(cwd, 'broken.png')), false);
});

/** Presses "Save file as…" on a tab's pane; the save dialog answers `chosen`. */
const saving = (cwd, chosen) => {
  const asked = [];
  const harness = setup(cwd, {
    chooseExportPath: async (request) => {
      asked.push(request);
      return typeof chosen === 'function' ? chosen() : chosen;
    },
  });
  const save = (pane = 0) =>
    harness.service.command({ sessionId: 's1', tabId: 'v1', action: 'export', format: 'file', pane });
  return { ...harness, asked, save };
};

test('a video is saved as the same bytes under its own name, in place of what the user chose to replace', async () => {
  const cwd = project();
  const out = project();
  const bytes = randomBytes(3 * 1024 * 1024 + 7);
  writeFileSync(join(cwd, 'clip.mp4'), bytes);
  const target = join(out, 'kept.mp4');
  writeFileSync(target, 'an older file');
  const { open, save, asked } = saving(cwd, target);
  await open({ targets: ['clip.mp4'] });
  assert.deepEqual(await save(), { path: target });
  assert.deepEqual(asked, [{ sessionId: 's1', name: 'clip.mp4' }]);
  assert.ok(readFileSync(target).equals(bytes));
  assert.deepEqual(readdirSync(out), ['kept.mp4']);
});

test('a cancelled or failed save leaves no part of a file, and a chosen file that is the video itself stays', async () => {
  const cwd = project();
  const out = project();
  writeFileSync(join(cwd, 'clip.mp4'), 'video');
  let chosen = null;
  const { open, save } = saving(cwd, () => chosen);
  await open({ targets: ['clip.mp4'] });
  assert.deepEqual(await save(), { canceled: true });
  // A folder stands where the file should go: the copy is made, and cannot be put there.
  chosen = join(out, 'taken');
  mkdirSync(join(chosen, 'inside'), { recursive: true });
  await assert.rejects(save());
  assert.deepEqual(readdirSync(out), ['taken']);
  chosen = join(cwd, 'clip.mp4');
  await save();
  assert.equal(readFileSync(chosen, 'utf8'), 'video');
  rmSync(chosen);
  chosen = join(out, 'gone.mp4');
  await assert.rejects(save(), { message: 'target not found: clip.mp4' });
  assert.deepEqual(readdirSync(out), ['taken']);
});

for (const [where, folders] of [
  ['a folder of the project now a link out of it', (cwd, other) => [join(cwd, 'media'), other]],
  ['a folder of the project now a link to another in it', (cwd) => [join(cwd, 'media'), join(cwd, 'private')]],
  [
    'a folder outside the project now a link elsewhere',
    (_cwd, other) => [join(other, 'media'), join(other, 'private')],
  ],
]) {
  test(`${where}: its panes are not saved, opened, served or read`, async (t) => {
    const cwd = project();
    const out = project();
    const [media, elsewhere] = folders(cwd, project());
    for (const folder of [media, elsewhere]) {
      mkdirSync(folder, { recursive: true });
      for (const name of ['clip.mp4', 'page.html']) writeFileSync(join(folder, name), folder);
    }
    const { service, open, save } = saving(cwd, join(out, 'clip.mp4'));
    await open({ targets: [join(media, 'clip.mp4'), join(media, 'page.html')] });
    const clip = service.hostSnapshot()[0].tabs[0].panes[0];
    const url = await panePreviewUrl({ ...clip, label: 'clip.mp4' }, {});
    const served = () => filePreviewServable(resolveFilePreview(new URL(url).pathname.split('/')[1]));
    assert.equal(await service.paneFile('s1', 'v1', 0), join(media, 'clip.mp4'));
    assert.equal(await served(), true);
    rmSync(media, { recursive: true });
    try {
      symlinkSync(elsewhere, media, 'junction');
    } catch {
      t.skip('symlinks are unavailable here');
      return;
    }
    const refused = /leads to another file/;
    await assert.rejects(save(), refused);
    assert.deepEqual(readdirSync(out), []);
    await assert.rejects(service.paneFile('s1', 'v1', 0), refused);
    await assert.rejects(service.paneText('s1', 'v1', 1), refused);
    assert.equal(await served(), false);
  });
}

test('export page requests stay on the page lease unless the tab allowed network', () => {
  const lease = 'http://127.0.0.1:5555/token/';
  assert.equal(exportRequestAllowed(lease, 'http://127.0.0.1:5555/token/app.js', false), true);
  assert.equal(exportRequestAllowed(lease, 'data:text/plain,hi', false), true);
  assert.equal(exportRequestAllowed(lease, 'https://example.com/x.js', false), false);
  assert.equal(exportRequestAllowed(lease, 'ws://127.0.0.1:9999/', false), false);
  assert.equal(exportRequestAllowed(lease, 'file:///etc/passwd', true), false);
  assert.equal(exportRequestAllowed(lease, 'https://example.com/x.js', true), true);
  assert.equal(exportRequestAllowed(lease, 'not a url', true), false);
});

// ---- the agent's `export` action ----

/** A minimal PNG header: 1264×835. */
const pngBytes = () => {
  const data = Buffer.alloc(40);
  data.write('\x89PNG', 0, 'latin1');
  data.writeUInt32BE(1264, 16);
  data.writeUInt32BE(835, 20);
  return data;
};

function exportSetup(cwd, extra = {}) {
  const rendered = [];
  const captured = [];
  const harness = setup(cwd, {
    prepareInlinePage: async (content) => `fake://inline/${content.source}`,
    renderExport: async (pane, format, allowNetwork) => {
      rendered.push({ url: pane.url, format, allowNetwork });
      return { data: format === 'png' ? pngBytes() : Buffer.from('%PDF-1.7 x'), problems: ['error: boom (line 3)'] };
    },
    capture: async () => {
      captured.push(1);
      return Buffer.from('CAPTURED');
    },
    ...extra,
  });
  const run = (input, sessionId = 's1') => harness.service.execute({ sessionId, cwd, action: 'export', input });
  return { ...harness, rendered, captured, run };
}

test('export requests are validated', () => {
  const cwd = project();
  const parse = (input) => parseVisualizeRequest({ sessionId: 's1', cwd, action: 'export', input });
  assert.deepEqual(parse({ tab: 'v1', format: 'pdf', output: 'a.pdf', version: 2, overwrite: true }), {
    sessionId: 's1',
    cwd,
    action: 'export',
    tab: 'v1',
    format: 'pdf',
    output: 'a.pdf',
    version: 2,
    overwrite: true,
  });
  assert.throws(() => parse({ tab: 'v1', format: 'gif', output: 'a.gif' }), /format must be png or pdf/);
  assert.throws(() => parse({ format: 'png', output: 'a.png' }), /tab/);
  assert.throws(() => parse({ tab: 'v1', format: 'png', output: 'a.png', version: 0 }), /version/);
  assert.throws(() => parse({ tab: 'v1', format: 'png', output: 'a.png', overwrite: 'yes' }), /overwrite/);
});

test('export renders an HTML page off screen into the project and reports path, size and page problems', async () => {
  const cwd = project();
  writeFileSync(join(cwd, 'page.html'), '<h1>x</h1>');
  const { open, run, rendered, captured } = exportSetup(cwd);
  await open({ targets: ['page.html'] });
  const result = await run({ tab: 'v1', format: 'png', output: 'design/shots/page.png' });
  assert.equal(result.path, 'design/shots/page.png', 'project-relative, never a host path');
  assert.match(result.text, /Exported tab v1 to design\/shots\/page\.png \(png, 1264×835 px, 40 B; /);
  assert.match(result.text, /rendered off screen: the tab did not need to be on screen/);
  assert.match(result.text, /Page problems during the render:\n- error: boom \(line 3\)/);
  assert.doesNotMatch(result.text, new RegExp(cwd.replace(/[\\^$.*+?()[\]{}|]/g, '\\$&')));
  assert.deepEqual(readFileSync(join(cwd, 'design/shots/page.png')), pngBytes());
  assert.deepEqual(captured, [], 'no screen capture was needed');
  assert.deepEqual(rendered, [{ url: 'fake://page.html', format: 'png', allowNetwork: true }]);

  const pdf = await run({ tab: 'v1', format: 'pdf', output: 'design/shots/page.pdf' });
  assert.match(pdf.text, /\(pdf, 10 B; rendered off screen/);
  assert.equal(readFileSync(join(cwd, 'design/shots/page.pdf'), 'latin1'), '%PDF-1.7 x');
});

test('export refuses to overwrite unless the path is under design/ and overwrite is true', async () => {
  const cwd = project();
  writeFileSync(join(cwd, 'page.html'), '<h1>x</h1>');
  const { open, run } = exportSetup(cwd);
  await open({ targets: ['page.html'] });
  await run({ tab: 'v1', format: 'png', output: 'out/a.png' });
  writeFileSync(join(cwd, 'out/a.png'), 'KEEP');
  await assert.rejects(run({ tab: 'v1', format: 'png', output: 'out/a.png' }), /already exists/);
  await assert.rejects(run({ tab: 'v1', format: 'png', output: 'out/a.png', overwrite: true }), /already exists/);
  assert.equal(readFileSync(join(cwd, 'out/a.png'), 'utf8'), 'KEEP');

  await run({ tab: 'v1', format: 'png', output: 'design/a.png' });
  await assert.rejects(run({ tab: 'v1', format: 'png', output: 'design/a.png' }), /already exists/);
  await run({ tab: 'v1', format: 'png', output: 'design/a.png', overwrite: true });
  assert.deepEqual(readFileSync(join(cwd, 'design/a.png')), pngBytes());
});

test('export keeps to the project: outside paths, links and wrong extensions are refused', async (t) => {
  const cwd = project();
  writeFileSync(join(cwd, 'page.html'), '<h1>x</h1>');
  const outside = join(root, `export-outside-${counter}`);
  mkdirSync(outside, { recursive: true });
  const { open, run } = exportSetup(cwd);
  await open({ targets: ['page.html'] });
  await assert.rejects(run({ tab: 'v1', format: 'png', output: '../escape.png' }), /outside the working directory/);
  await assert.rejects(
    run({ tab: 'v1', format: 'png', output: join(outside, 'abs.png') }),
    /outside the working directory/
  );
  await assert.rejects(run({ tab: 'v1', format: 'png', output: 'shot.pdf' }), /output must be a \.png path/);
  await assert.rejects(run({ tab: 'v1', format: 'pdf', output: 'shot.png' }), /output must be a \.pdf path/);
  try {
    symlinkSync(outside, join(cwd, 'link'), 'junction');
  } catch {
    t.skip('symlinks are unavailable here');
    return;
  }
  await assert.rejects(run({ tab: 'v1', format: 'png', output: 'link/shot.png' }), /outside the working directory/);
  assert.deepEqual(readdirSync(outside), []);
});

test('an export folder swapped for a link between validation and the write puts no file outside cwd', async (t) => {
  const cwd = project();
  const outside = join(root, `export-swap-${counter}`);
  mkdirSync(outside, { recursive: true });
  mkdirSync(join(cwd, 'design', 'shots'), { recursive: true });
  const folder = join(cwd, 'design', 'shots');
  let swapped = false;
  const result = await writeExportFile(cwd, 'design/shots/a.png', Buffer.from('x'), {
    beforeOpen() {
      try {
        renameSync(folder, `${folder}-moved`);
        symlinkSync(outside, folder, 'junction');
        swapped = true;
      } catch {
        // links unavailable
      }
    },
  }).catch((error) => error);
  if (!swapped) {
    t.skip('symlinks are unavailable here');
    return;
  }
  assert.ok(result instanceof Error);
  assert.deepEqual(readdirSync(outside), []);
});

test('export problem lines carry no host path and no page-server lease URL', () => {
  const token = 'a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6';
  const cwd = join(root, 'secret-project');
  const lines = [
    exportProblemLine('error', `Uncaught Error at http://127.0.0.1:51234/${token}/app.js (line 3)`, 3, [cwd]),
    exportProblemLine('load failed', `could not open http://127.0.0.1:51234/${token}`, 0, [cwd]),
    exportProblemLine('error', `bad http://localhost:80/${token} and [http://127.0.0.1:9]`, 0, [cwd]),
    exportProblemLine('error', `read ${join(cwd, 'design', 'a.png')} failed`, 0, [cwd]),
    exportProblemLine('error', 'read C:\\Users\\someone\\private\\data.json failed', 0, [cwd]),
    exportProblemLine('error', 'read /home/someone/private/data.json failed'),
    // An off-screen render's own origin.
    exportProblemLine('error', `at http://${'0f'.repeat(16)}.localhost/${token}/app.js`, 0, [cwd]),
  ];
  for (const line of lines) {
    assert.doesNotMatch(
      line,
      new RegExp(`${token}|127\\.0\\.0\\.1|localhost|secret-project|someone|C:\\\\|/home/`),
      line
    );
  }
  assert.equal(lines[0], 'error: Uncaught Error at app.js (line 3) (line 3)');
  assert.match(lines[3], /read design[\\/]a\.png failed/);
});

test('an export result and its errors carry no host path', async () => {
  const cwd = project();
  mkdirSync(join(cwd, 'site'));
  const absolute = join(cwd, 'site', 'index.html');
  writeFileSync(absolute, '<h1>x</h1>');
  let fail = false;
  const { open, run } = exportSetup(cwd, {
    renderExport: async () => {
      if (fail) throw new Error(`cannot render ${absolute} at ${cwd}`);
      return { data: pngBytes(), problems: [] };
    },
  });
  // A label naming any absolute path stays on the host. The label carries a
  // fixed one rather than this project's: the temp root under a test runner
  // can push a real path past the 120-character label limit.
  const labelPath = '/home/someone/private/index.html';
  await open({ targets: [absolute], label: `Mockup of ${labelPath}` });
  const result = await run({ tab: 'v1', format: 'png', output: 'design/a.png' });
  const everything = JSON.stringify(result);
  assert.equal(result.tabs[0].target, 'site/index.html');
  assert.equal(everything.includes(labelPath), false, everything);
  assert.equal(everything.includes(cwd), false, everything);
  assert.equal(everything.includes(cwd.replaceAll('\\', '\\\\')), false, everything);
  fail = true;
  const error = await run({ tab: 'v1', format: 'png', output: 'design/b.png' }).catch((caught) => caught);
  assert.ok(error instanceof Error);
  assert.equal(error.message.includes(cwd), false, error.message);
  assert.match(error.message, /cannot render/);
});

test('an export past the host deadline aborts the render and writes no file', async (t) => {
  const cwd = project();
  writeFileSync(join(cwd, 'page.html'), '<h1>x</h1>');
  const turn = () => new Promise((resolve) => setImmediate(resolve));
  const until = (ready) => waitUntil(ready, 'the export render to start');

  // A render that honours the abort (the real one destroys its window).
  let signalSeen;
  const honouring = exportSetup(cwd, {
    exportDeadlineMs: 30,
    renderExport: (_pane, _format, _network, options) =>
      new Promise((_resolve, reject) => {
        signalSeen = options.signal;
        options.signal.addEventListener('abort', () => reject(new Error('cancelled')));
      }),
  });
  // A render that ignores the abort and finishes only when released, after the deadline.
  let release;
  const stubborn = exportSetup(cwd, {
    exportDeadlineMs: 30,
    renderExport: () =>
      new Promise((resolve) => {
        release = () => resolve({ data: pngBytes(), problems: [] });
      }),
  });
  await honouring.open({ targets: ['page.html'] });
  await stubborn.open({ targets: ['page.html'] });

  // The deadline is the export's own timer: fake time passes it exactly.
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const slow = assert.rejects(
    honouring.run({ tab: 'v1', format: 'png', output: 'design/slow.png' }),
    /export timed out after 0s; no file was written/
  );
  await until(() => signalSeen);
  t.mock.timers.tick(30);
  await slow;
  assert.equal(signalSeen.aborted, true);
  assert.equal(existsSync(join(cwd, 'design', 'slow.png')), false);

  const late = assert.rejects(stubborn.run({ tab: 'v1', format: 'png', output: 'design/late.png' }), /timed out/);
  await until(() => release);
  t.mock.timers.tick(30);
  await late;
  release();
  await turn();
  await readdir(cwd); // a real I/O round trip: a late write would have started by now
  assert.equal(existsSync(join(cwd, 'design', 'late.png')), false);
  assert.deepEqual(existsSync(join(cwd, 'design')) ? readdirSync(join(cwd, 'design')) : [], []);
});
