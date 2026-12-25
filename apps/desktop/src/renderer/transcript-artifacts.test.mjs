import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import { rowsOf } from '../../../../packages/protocol-client/src/rows.ts';
import { transcriptArtifacts } from './transcript-artifacts.ts';
import { ToolActivityGroup } from './transcript-tool-ui.tsx';
import { setLinkOpenPlace } from './link-open-place-preference.ts';
import { MarkdownOpenFileContext, MarkdownProjectContext } from './MarkdownLink.tsx';

const media = (result, args = { action: 'generate', kind: 'image' }) => ({ kind: 'tool', name: 'media', args, result });
const office = (path, extra = {}) => ({
  kind: 'tool',
  name: 'office',
  args: { action: 'create' },
  result: { ok: true, artifacts: [{ path, operation: 'create' }], ...extra },
});

test('completed media and Office outputs become deduplicated artifacts, including aggregate envelopes', () => {
  const image = media({ ok: true, assetId: 'image-a', output: 'C:/work/a.png' });
  const document = office('C:/work/report.docx');
  const items = [
    image,
    { ...image, result: { content: [{ type: 'text', text: JSON.stringify(image.result) }] } },
    {
      aggregate: true,
      toolMembers: [
        media({ ok: true, status: 'done', kind: 'video', assetId: 'video-b' }, { action: 'status' }),
        document,
      ],
    },
    media({ ok: true, assetId: 'speech-c', output: 'C:/work/speech.mp3' }, { action: 'generate', kind: 'audio' }),
    office('C:/work/form.hwp'),
    office('C:/work/form.hwpx'),
  ];
  assert.deepEqual(
    transcriptArtifacts(items).map(({ kind, name }) => ({ kind, name })),
    [
      { kind: 'image', name: 'a.png' },
      { kind: 'video', name: 'video-b' },
      { kind: 'document', name: 'report.docx' },
      { kind: 'audio', name: 'speech.mp3' },
      { kind: 'document', name: 'form.hwp' },
      { kind: 'document', name: 'form.hwpx' },
    ]
  );
  assert.deepEqual(transcriptArtifacts(JSON.parse(JSON.stringify(items))), transcriptArtifacts(items));
});

const report = (result, extra = {}) => ({
  kind: 'tool',
  name: 'task',
  args: { type: 'result', status: 'completed', task_id: 'task_call_1', surface: 'tool', tool: 'media' },
  result: JSON.stringify(result),
  ...extra,
});

test('a generation that ended in the background shows its result on the report card, as its call would have', () => {
  const failure = { ok: false, action: 'generate', error: 'generation failed on xai/grok: no' };
  assert.deepEqual(
    transcriptArtifacts([
      report({ ok: true, status: 'done', kind: 'image', output: 'C:/work/a.png', assetId: 'a' }),
      report({ ok: true, status: 'done', kind: 'video', assetId: 'b', options: { aspectRatio: '16:9' } }),
      report({ ok: true, status: 'done', kind: 'audio', assetId: 'c' }),
      report(failure, { isError: true }),
      { ...report({ ok: true, status: 'done', assetId: 'd' }), args: { type: 'result', tool: 'web_fetch' } },
    ]).map(({ kind, name, aspect }) => ({ kind, name, aspect })),
    [
      { kind: 'image', name: 'a.png', aspect: undefined },
      { kind: 'video', name: 'b', aspect: 16 / 9 },
      { kind: 'audio', name: 'c', aspect: undefined },
    ]
  );
});

test('a generation that ended while its session was unloaded shows its picture too', () => {
  const result = JSON.stringify({ ok: true, status: 'done', kind: 'image', output: 'C:/work/a.png', assetId: 'a' });
  const text = `<task-notification>\n<task-id>task_call_1</task-id>\n<status>completed</status>\n<summary>Tool call "media" completed</summary>\n<result>\n${result}\n</result>\n</task-notification>`;
  const stored = {
    type: 'userMessage',
    id: 'u1',
    content: [{ type: 'text', text }],
    details: { source: 'task-notification' },
    meta: { ext: { execution: { id: 'task_call_1', surface: 'tool', status: 'completed' } } },
  };
  assert.deepEqual(
    transcriptArtifacts(rowsOf(stored)).map(({ kind, name }) => ({ kind, name })),
    [{ kind: 'image', name: 'a.png' }]
  );
});

test('SVG files written by edit and apply_patch become image artifacts; failed, deleted and other files do not', () => {
  const edit = (file_path, extra = {}) => ({ kind: 'tool', name: 'edit', args: { file_path }, result: 'ok', ...extra });
  const patch = (text) => ({ kind: 'tool', name: 'apply_patch', args: { patch: text }, result: 'ok' });
  assert.deepEqual(
    transcriptArtifacts([
      edit('C:/work/chart.svg'),
      edit('C:/work/chart.svg'),
      edit('C:/work/app.ts'),
      edit('C:/work/failed.svg', { isError: true }),
      patch(
        [
          '*** Begin Patch',
          '*** Add File: out/new.svg',
          '+<svg/>',
          '*** Update File: old.svg',
          '*** Move to: moved.svg',
          '*** Delete File: gone.svg',
          '*** End Patch',
        ].join('\n')
      ),
    ]).map(({ kind, path }) => ({ kind, path })),
    [
      { kind: 'image', path: 'C:/work/chart.svg' },
      { kind: 'image', path: 'out/new.svg' },
      { kind: 'image', path: 'moved.svg' },
    ]
  );
});

test('input paths, lookup, pending, failed and executable outputs never become result cards', () => {
  assert.deepEqual(
    transcriptArtifacts([
      media({ ok: true, lanes: [] }, { action: 'list', path: 'a.png' }),
      { ...media(null), args: { action: 'generate', path: 'a.png' } },
      media({ ok: true, status: 'running', assetId: 'pending' }),
      media({ ok: false, assetId: 'failed', output: 'a.png' }),
      { ...office('bad.docx'), isError: true },
      office('bad.pptx', { ok: false }),
      office('danger.exe'),
      office('danger.docm'),
      { ...office('input.docx'), name: 'read' },
    ]),
    []
  );
});

test('artifact images open in the shared lightbox and navigate within the strip', async () => {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><div id="root"></div>',
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator'],
  });
  dom.window.HTMLDialogElement.prototype.showModal = function showModal() {
    this.open = true;
  };
  dom.window.mixdogDesktop = {
    statProjectFile: async () => ({ mtimeMs: 0, size: 1 }),
    resolveLocalPaths: async ([absolutePath]) => [
      { absolutePath, dir: false, projectPath: 'C:/work', relPath: absolutePath.slice('C:/work/'.length) },
    ],
    previewProjectFile: async (_project, relPath) => ({
      url: `mixdog-media://preview/token/${relPath}`,
      kind: 'image',
    }),
  };
  const root = createRoot(dom.window.document.getElementById('root'));
  try {
    await act(async () =>
      root.render(
        React.createElement(
          MarkdownProjectContext.Provider,
          { value: 'C:/work' },
          React.createElement(ToolActivityGroup, {
            items: ['one.svg', 'two.svg'].map((name) => ({
              kind: 'tool',
              name: 'edit',
              args: { file_path: `C:/work/${name}` },
              result: 'ok',
            })),
          })
        )
      )
    );
    await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
    const doc = dom.window.document;
    await act(async () => doc.querySelector('.transcript-artifact-frame').click());
    assert.equal(doc.querySelector('dialog img').getAttribute('src'), 'mixdog-media://preview/token/one.svg');
    await act(async () => doc.querySelector('dialog button[aria-label="Next image"]').click());
    assert.equal(doc.querySelector('dialog img').getAttribute('src'), 'mixdog-media://preview/token/two.svg');
  } finally {
    await act(async () => root.unmount());
    restore();
  }
});

async function renderCollapsedActivity(t) {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><div id="root"></div>',
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator'],
  });
  const opened = [];
  const launched = [];
  // jsdom has no modal dialogs; the card only needs the dialog to open.
  dom.window.HTMLDialogElement.prototype.showModal = function showModal() {
    this.open = true;
  };
  dom.window.mixdogDesktop = {
    mediaUrl: (id, variant) => `http://localhost/media/${id}/${variant}`,
    openLocalFileLink: async (...args) => {
      launched.push(args);
    },
    statProjectFile: async (_project, path) => {
      if (/gone/.test(path)) throw Object.assign(new Error('ENOENT: no such file'), { code: 'ENOENT' });
      return { mtimeMs: 0, size: 1 };
    },
    resolveLocalPaths: async ([absolutePath]) => {
      if (/gone/.test(absolutePath)) throw Object.assign(new Error('ENOENT: no such file'), { code: 'ENOENT' });
      return [{ absolutePath, dir: false, projectPath: 'C:/work', relPath: absolutePath.slice('C:/work/'.length) }];
    },
    previewProjectFile: async (_project, relPath) => ({
      url: `mixdog-media://preview/token/${relPath}`,
      kind: 'image',
      mime: 'image/svg+xml',
    }),
  };
  const root = createRoot(dom.window.document.getElementById('root'));
  t.after(async () => {
    await act(async () => root.unmount());
    restore();
  });
  await act(async () =>
    root.render(
      React.createElement(
        MarkdownOpenFileContext.Provider,
        { value: (...args) => opened.push(args) },
        React.createElement(
          MarkdownProjectContext.Provider,
          { value: 'C:/work' },
          React.createElement(ToolActivityGroup, {
            items: [
              media({ ok: true, assetId: 'a', output: 'C:/work/a.png' }),
              media({ ok: true, assetId: 'b', output: 'C:/work/b.mp4' }, { action: 'generate', kind: 'video' }),
              office('C:/work/report #1.docx'),
              office('C:/work/gone.xlsx'),
              { kind: 'tool', name: 'edit', args: { file_path: 'C:/work/chart.svg' }, result: 'ok' },
            ],
          })
        )
      )
    )
  );
  await act(async () => new Promise((resolve) => setTimeout(resolve, 0)));
  return { dom, opened, launched };
}

test('collapsed activity shows a document whose file is gone as deleted', async (t) => {
  const { dom } = await renderCollapsedActivity(t);
  const gone = dom.window.document.querySelector('.transcript-artifact-file[aria-disabled="true"]');
  assert.equal(gone.tagName, 'SPAN');
  assert.equal(gone.querySelector('.file-type-word').textContent, 'XLSX');
  assert.equal(gone.querySelector('.transcript-artifact-body > span').textContent, 'gone.xlsx');
  assert.equal(gone.querySelector('small > span:last-child').textContent, 'Deleted');
  assert.ok(gone.querySelector('.transcript-artifact-thumb svg.file-sheet'));
  assert.equal(gone.querySelector('.transcript-artifact-open'), null);
  assert.equal(dom.window.document.querySelector('.tool-activity-header').getAttribute('aria-expanded'), 'false');
});

test('collapsed activity renders a written SVG as an image through the file preview lane', async (t) => {
  const { dom } = await renderCollapsedActivity(t);
  assert.ok(dom.window.document.querySelector('.transcript-artifacts img'));
  const svg = dom.window.document.querySelector('img[src="mixdog-media://preview/token/chart.svg"]');
  assert.equal(svg?.closest('figure')?.querySelector('figcaption > span')?.textContent, 'chart.svg');
});

test('collapsed activity plays a video only in the dialog the user opens', async (t) => {
  const { dom } = await renderCollapsedActivity(t);
  assert.equal(dom.window.document.querySelector('.transcript-artifacts video'), null);
  const videoCard = dom.window.document.querySelector('.transcript-artifact-frame[aria-label="b.mp4"]');
  await act(async () => videoCard.click());
  const video = dom.window.document.querySelector('.transcript-artifact-preview video');
  assert.equal(video.controls, true);
  assert.equal(video.autoplay, false);
  assert.equal(video.preload, 'none');
});

test('a document card opens in its conversation Project preview tab, never the OS app', async (t) => {
  const { dom, opened, launched } = await renderCollapsedActivity(t);
  setLinkOpenPlace('inside');
  const link = dom.window.document.querySelector('a.transcript-artifact-file');
  await act(async () => link.dispatchEvent(new dom.window.MouseEvent('click', { bubbles: true, cancelable: true })));
  assert.deepEqual(opened, [['C:/work', 'report #1.docx', undefined]]);
  assert.deepEqual(launched, []);
});

test('remote transcript video and audio cards without a byte lane never request original clips over readMediaAsset', async (t) => {
  const { dom, restore } = installTestDom(null, {
    html: '<!doctype html><div id="root"></div>',
    jsdom: { url: 'https://relay.test/' },
    expose: ['navigator'],
  });
  const reads = [];
  dom.window.mixdogRemoteServer = 'https://relay.test';
  dom.window.mixdogDesktop = {
    mediaUrl: () => '',
    invokeCapability: async ({ capability, args = [] }) => {
      reads.push([capability, args]);
      if (capability === 'readMediaAsset') {
        return { value: { base64: '', mime: 'video/mp4', available: false }, snapshot: null };
      }
      return { value: null, snapshot: null };
    },
  };
  const root = createRoot(dom.window.document.getElementById('root'));
  t.after(async () => {
    await act(async () => root.unmount());
    delete dom.window.mixdogRemoteServer;
    restore();
  });

  await act(async () => {
    root.render(
      React.createElement(ToolActivityGroup, {
        items: [
          media({ ok: true, assetId: 'vid-card', output: 'C:/work/clip.mp4' }, { action: 'generate', kind: 'video' }),
          media({ ok: true, assetId: 'aud-card', output: 'C:/work/voice.mp3' }, { action: 'generate', kind: 'audio' }),
        ],
      })
    );
    await new Promise((resolve) => setTimeout(resolve, 10));
  });

  const videoButton = dom.window.document.querySelector('.transcript-artifact-frame[aria-label="clip.mp4"]');
  const audioButton = dom.window.document.querySelector('.transcript-artifact-audio-load');
  assert.ok(videoButton);
  assert.ok(audioButton);
  assert.equal(videoButton.disabled, true, 'video card cannot play inline without a byte lane');
  assert.equal(audioButton.disabled, true, 'audio card cannot play inline without a byte lane');

  await act(async () => {
    videoButton.click();
    audioButton.click();
    await new Promise((resolve) => setTimeout(resolve, 10));
  });

  assert.deepEqual(
    reads,
    [['readMediaAsset', ['vid-card', { variant: 'thumb', allowOriginal: false }]]],
    'transcript cards only ask for a non-original video thumb and never read original video or audio over RPC'
  );
  assert.equal(
    dom.window.document.querySelectorAll('button[aria-label="Download / Share"]').length,
    2,
    'both cards keep the chunked download action'
  );
});
