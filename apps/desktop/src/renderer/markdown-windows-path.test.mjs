import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';

import { cpuMsEach } from './test-support/cpu-time.mjs';
import { installTestDom } from './test-support/test-dom.mjs';
import { parseMarkdownToHast } from './markdown-ast';
import { linkedLocalPaths } from './markdown-plugins';
import { maskWindowsPaths, windowsPathEnd } from './markdown-windows-path';
import { preloadSyncMarkdownParser } from './markdown-worker-client';
import { setLinkOpenPlace } from './link-open-place-preference';
import MarkdownBody from './MarkdownBody';
import { MarkdownOpenFileContext } from './MarkdownLink';
import { healStreamingMarkdownTail } from './streaming-markdown';

const raw = String.raw;

/** A desktop API that records every call, answering as for a file that exists. */
function recordingApi() {
  const calls = [];
  const answers = {
    resolveLocalPaths: ([absolutePath]) => {
      const at = absolutePath.lastIndexOf('/');
      return [
        { absolutePath, dir: false, projectPath: absolutePath.slice(0, at), relPath: absolutePath.slice(at + 1) },
      ];
    },
    statProjectFile: () => ({ size: 1, mtimeMs: 1 }),
    listProjects: () => [],
    searchProjectFiles: () => [],
    previewProjectFile: () => ({ url: 'mixdog-media://preview/a', kind: 'image' }),
    previewDocumentPages: () => ({ pages: [], pageCount: 0 }),
  };
  const api = Object.fromEntries(
    Object.entries(answers).map(([name, answer]) => [
      name,
      async (...args) => {
        calls.push([name, ...args]);
        return answer(...args);
      },
    ])
  );
  return { api, calls };
}

for (const [surface, relay] of [
  ['desktop', undefined],
  ['phone', 'wss://relay.example'],
]) {
  test(`${surface}: a reply that names a server never makes the PC contact it; a click opens it`, async (t) => {
    await preloadSyncMarkdownParser();
    const { dom, root } = installTestDom(t, { rootId: 'root' });
    if (relay) dom.window.mixdogRemoteServer = relay;
    setLinkOpenPlace('inside');
    const { api, calls } = recordingApi();
    dom.window.mixdogDesktop = api;
    const opened = [];
    const text = [
      raw`plain \\evil\share\.x\a.txt here`,
      raw`code ${'`'}\\evil\share\a.txt${'`'} here`,
      raw`[link](\\evil\share\a.docx) and [url](file://evil/share/a.docx) and [bs](file:\\evil\share\a.txt)`,
      raw`[enc](%5C%5Cevil%5Cshare%5Ca.docx) and [mixed](/\evil/share/a.docx) and [four](file:////evil/share/a.docx)`,
      raw`![picture](\\evil\share\a.png) and ![bare](//evil/share/b.png)`,
    ].join('\n\n');
    await act(async () =>
      root.render(
        React.createElement(
          MarkdownOpenFileContext.Provider,
          { value: (...args) => opened.push(args.slice(0, 2)) },
          React.createElement(MarkdownBody, { text, copyControl: () => null })
        )
      )
    );
    const { document } = dom.window;
    const shownLinks = [...document.querySelectorAll('a')];
    assert.deepEqual(
      shownLinks.map((a) => decodeURIComponent(a.textContent.replace(/[\ue000-\uf8ff]/g, ''))),
      [
        raw`\\evil\share\.x\a.txt`,
        raw`\\evil\share\a.txt`,
        'link',
        'url',
        'bs',
        'enc',
        'mixed',
        'four',
        raw`\\evil\share\a.png`,
      ]
    );
    for (const link of shownLinks) {
      await act(async () => {
        link.dispatchEvent(new dom.window.MouseEvent('mouseover', { bubbles: true }));
        const enter = new dom.window.MouseEvent('pointerover', { bubbles: true });
        Object.defineProperty(enter, 'pointerType', { value: 'mouse' });
        link.dispatchEvent(enter);
        link.focus();
      });
    }
    assert.deepEqual(calls, [], 'nothing was looked up');
    for (const image of document.querySelectorAll('img')) assert.doesNotMatch(image.getAttribute('src') ?? '', /evil/);
    await act(async () => shownLinks[0].click());
    assert.deepEqual(
      calls.filter(([name]) => name === 'resolveLocalPaths').map(([, paths, , options]) => [paths, options]),
      [[['//evil/share/.x/a.txt'], { chatLink: true, allowNetwork: true }]]
    );
    assert.deepEqual(opened, [['//evil/share/.x', 'a.txt']]);
  });
}

test('long lines read in time that grows with their length', async () => {
  const repeated = (unit) => (length) => unit.repeat(Math.ceil(length / unit.length));
  const lines = {
    'open TeX': repeated(raw`\( C:\a\.b `),
    'open TeX, no path': repeated(raw`\(`),
    escapes: repeated(raw`\_x `),
    paths: repeated(raw`C:\a\.b `),
    'share paths': repeated(raw`\\srv\share\.b `),
    stars: repeated(raw`C:\a\*.b `),
    'stars in one path': (length) => `C:${repeated(raw`\*.b`)(length)}`,
    'spaces in one path': (length) => `C:${repeated(raw`\a b`)(length)}\\c.txt`,
    underscores: (length) => `C:\\${'_'.repeat(length)}x`,
    'spaced words': repeated(raw`C:\a bbbbbbbb `),
    links: repeated(raw`[t](C:\a\.b) `),
  };
  const work = {
    mask: maskWindowsPaths,
    end: (text) => windowsPathEnd(text, text.length),
    mentions: linkedLocalPaths,
    parse: parseMarkdownToHast,
    heal: healStreamingMarkdownTail,
  };
  // Micromark's merging of text around escapes and GFM's e-mail search are quadratic here without a path too.
  const slowInTheParser = new Set(['open TeX', 'open TeX, no path', 'escapes', 'underscores']);
  const elapsed = (run, text) => {
    const from = performance.now();
    run(text);
    return performance.now() - from;
  };
  for (const [kind, line] of Object.entries(lines)) {
    for (const [name, run] of Object.entries(work)) {
      if (name === 'parse' && slowInTheParser.has(kind)) continue;
      const texts = [line(25_000), line(200_000)];
      elapsed(run, texts[0]);
      let short = Math.min(...[1, 2, 3].map(() => elapsed(run, texts[0])));
      let long = elapsed(run, texts[1]);
      // Eight times the text: about 8 times the work when linear, 64 when each step reads the line again.
      const linear = () => long < Math.max(short, 0.5) * 24;
      // A busy machine stretches the long read's elapsed time: the CPU time decides then.
      if (!linear()) [short, long] = await cpuMsEach(texts.map((text) => () => run(text)));
      assert.ok(linear(), `${name}, ${kind}: ${short} ms, then ${long} ms`);
    }
  }
});
