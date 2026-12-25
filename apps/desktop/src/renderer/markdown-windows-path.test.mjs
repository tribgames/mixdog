import test from 'node:test';
import assert from 'node:assert/strict';
import React, { act } from 'react';

import { cpuMsOf } from './test-support/cpu-time.mjs';
import { installTestDom } from './test-support/test-dom.mjs';
import { assertKept, heldLiveDocument, shownOf, viewOf } from './test-support/live-markdown-reveal.mjs';
import { applyStreamFade, StreamFadeTimeline } from './markdown-stream-fade';
import { loadMarkdownMathSupport, parseMarkdownToHast } from './markdown-ast';
import { linkedLocalPaths, localPathMentionHref } from './markdown-plugins';
import { maskWindowsPaths, windowsPathEnd } from './markdown-windows-path';
import { preloadSyncMarkdownParser, SYNC_MARKDOWN_PARSE_BUDGET_MS } from './markdown-worker-client';
import { setLinkOpenPlace } from './link-open-place-preference';
import MarkdownBody from './MarkdownBody';
import { MarkdownOpenFileContext } from './MarkdownLink';
import { healStreamingMarkdownTail } from './streaming-markdown';

const raw = String.raw;
const NOTES = raw`C:\Users\me\.mixdog\data\scratch\s.055cd88ce96a937c\visual-check\notes.txt`;

function elements(root, tagName) {
  const found = [];
  const visit = (node) => {
    if (node.tagName === tagName) found.push(node);
    for (const child of node.children ?? []) visit(child);
  };
  visit(root);
  return found;
}

const textOf = (node) => (node.type === 'text' ? node.value : (node.children ?? []).map(textOf).join(''));
const shown = (source) => textOf(parseMarkdownToHast(source));
const links = (source) => elements(parseMarkdownToHast(source), 'a').map((a) => [a.properties.href, textOf(a)]);

/** The tree without places: what a source shows. */
const tree = (source) =>
  JSON.stringify(parseMarkdownToHast(source), (key, value) =>
    key === 'offset' || key === 'jumps' ? undefined : value
  );

test('a Windows path in plain text keeps every backslash and links as it does in backticks', () => {
  for (const path of [
    NOTES,
    raw`C:\repo\_private\-dir\file.txt`,
    raw`C:\repo\__pycache__\_x_\file.txt`,
    raw`D:\a\.b\+c\@d\~e\file.ts`,
    raw`\\server\share\.config\_a_\file.txt`,
    raw`\\wsl.localhost\Ubuntu\home\.bashrc.txt`,
  ]) {
    const [[href]] = links(`\`${path}\``);
    assert.equal(href, path);
    for (const [source, text] of [
      [path, path],
      [`See ${path}, then go.`, `See ${path}, then go.`],
      [`파일은 ${path}를 여세요`, `파일은 ${path}를 여세요`],
      [`(${path})`, `(${path})`],
      [`- item ${path}\n- next`, null],
      [`> ${path}`, null],
      [`| File | Size |\n|---|---|\n| ${path} | 1 |`, null],
      [`**${path}**`, path],
      [`**${path}**를 보세요`, `${path}를 보세요`],
      [`_${path}_`, path],
      [`~~${path}~~`, path],
    ]) {
      assert.deepEqual(links(source), [[href, path]], source);
      if (text !== null) assert.equal(shown(source), text, source);
    }
    assert.deepEqual(links(`${path}:12`), links(`\`${path}:12\``));
  }
});

test('a path keeps the backslashes no link grammar reads', () => {
  for (const [source, text] of [
    [raw`C:\a\(y)\#z\!v\%T%\$R\&b\=c\'d\file.txt`],
    [raw`C:\a\[x]\my[1].txt\.env`],
    [raw`C:\$Recycle.Bin\x`],
    [raw`C:\ProgramData\{0F3A-11}\.x`],
    [raw`C:\Users\<you>\.config`],
    [raw`copy C:\out\*.txt and C:\in\*.log`],
    [raw`C:\src\**\*.ts`],
    [raw`"C:\dir\" and (C:\dir\) and C:\dir\, C:\dir\.`],
    [raw`드라이브 C:\, D:\.`],
    [raw`경로C:\Users\.x`],
    [raw`C:\a\.x;D:\b\.y`],
    [raw`**C:\dir\**`, raw`C:\dir\ `.trim()],
    [raw`_see C:\a\.b_ and`, raw`see C:\a\.b and`],
    [raw`_C:\a\_`, raw`C:\a\ `.trim()],
  ]) {
    assert.equal(shown(source), text ?? source, source);
  }
  assert.equal(shown('C:\\dir\\\nnext'), 'C:\\dir\\\nnext');
});

test('Markdown that abuts a path keeps working', () => {
  assert.deepEqual(links(raw`C:\a\.b[x](https://e.com)`), [
    [raw`C:\a\.b`, raw`C:\a\.b`],
    ['https://e.com', 'x'],
  ]);
  assert.deepEqual(links(raw`[C:\a\.b](https://e.com)`), [['https://e.com', raw`C:\a\.b`]]);
  assert.deepEqual(links(raw`[C:\dir\](https://e.com)`), [['https://e.com', 'C:\\dir\\']]);
  assert.equal(elements(parseMarkdownToHast(raw`C:\a\.b![alt](https://e.com/a.png)`), 'img').length, 1);
  assert.equal(elements(parseMarkdownToHast(raw`_see C:\a\.b_`), 'em').length, 1);
  assert.equal(elements(parseMarkdownToHast(raw`**copy C:\dir\*.txt**`), 'strong').length, 1);
  assert.equal(
    shown(raw`saved to C:\a\.b.png and use foo\_bar and \*this\*`),
    raw`saved to C:\a\.b.png and use foo_bar and *this*`
  );
});

test('real escapes, escaped paths, LaTeX and code read as before', async () => {
  for (const [source, text] of [
    [raw`\*not em\*, my\_var, \# no head, \[x\](y), 1\. a`, '*not em*, my_var, # no head, [x](y), 1. a'],
    [raw`C:\\Users\\.gitconfig`, raw`C:\Users\.gitconfig`],
    [raw`C:\\Users\me\_x`, raw`C:\Users\me_x`],
    [raw`\\\\server\\share\\.x`, raw`\\server\share\.x`],
    [raw`A\\B\_C and \\n\t`, raw`A\B_C and \n\t`],
    [raw`https\://e.com\_x`, 'https://e.com_x'],
    [raw`\(f:\Omega\) and f:\(x\) and \[g:\Omega\_1\]`, raw`(f:\Omega) and f:(x) and [g:\Omega_1]`],
    [raw`$f:\{0,1\}\to\{0,1\}$ and $g:\Omega\to\{0,1\}$`, raw`$f:{0,1}\to{0,1}$ and $g:\Omega\to{0,1}$`],
    [raw`x:\,y \\hline\end{array}`, raw`x:,y \hline\end{array}`],
  ]) {
    assert.equal(shown(source), text, source);
  }
  assert.match(tree('| a |\n|---|\n| x \\| y\\_z |'), /"x \| y_z"/);
  for (const source of [raw`\`C:\a\.b\``.replaceAll('\\`', '`'), '```\nC:\\a\\.b\\_c\n```', '    C:\\a\\.b']) {
    assert.match(elements(parseMarkdownToHast(source), 'code').map(textOf).join(''), /^C:\\a\\\.b/, source);
  }
  await loadMarkdownMathSupport();
  const math = raw`$$f:\{0\}\to\_x$$ C:\a\.b`;
  assert.match(tree(math), /f:\\\\\{0\\\\\}\\\\to\\\\_x/);
  assert.equal(shown(math).endsWith(raw`C:\a\.b`), true);
});

test('characters of a path sit at their own places, an escape before it included', () => {
  const source = raw`foo\_bar \\server\share\.x\a_b.txt end\_x`;
  const timeline = new StreamFadeTimeline();
  const pass = timeline.read(source, 0, 0, false);
  timeline.appear(timeline.appearing(0, source.length, 0), 0);
  timeline.commit(pass);
  assert.equal(
    textOf(applyStreamFade(parseMarkdownToHast(source), 0, timeline, 0).root),
    raw`foo_bar \\server\share\.x\a_b.txt end_x`
  );
  const [link] = elements(parseMarkdownToHast(source), 'a');
  assert.deepEqual([link.children[0].offset, link.children[0].jumps], [source.indexOf('\\\\'), undefined]);
  const plain = parseMarkdownToHast(raw`a\_b \\server\share\.x c`).children[0].children[0];
  assert.deepEqual([plain.offset, plain.jumps], [0, [2, 3]]);
});

test('a path being typed never paints a wrong character or takes one back', async (t) => {
  await preloadSyncMarkdownParser();
  const { dom, root } = installTestDom(t, { rootId: 'root' });
  const host = dom.window.document.getElementById('root');
  // Text a parse over its time budget could not place shows as written until its answer lands: the clock is the test's.
  let now = 0;
  t.mock.method(performance, 'now', () => now);
  const sources = [
    `See ${NOTES}, 확인`,
    `**${NOTES}** ok`,
    raw`- C:\repo\__pycache__\_x_\-y\a_b.txt를 보세요`,
    raw`See (\\server\share\.dir\_a\b.txt) now`,
    raw`Open C:\repo\__init and C:\out\*.txt, _then_ my\_var ok`,
    `${'Long prose. '.repeat(90)}${NOTES}, **then** C:\\Users\\me\\.x\\_y_\\z.txt ok`,
    `| File |\n|---|\n| ${NOTES} |\n`,
  ];
  for (const parseMs of [0, SYNC_MARKDOWN_PARSE_BUDGET_MS + 1]) {
    for (const [index, source] of sources.entries()) {
      const { doc, pending, answer } = heldLiveDocument(() => (now += parseMs));
      const full = shown(source).replace(/\s/g, '');
      let before = [];
      const show = async (pages, when) => {
        await act(async () => root.render(viewOf(`${parseMs}-${index}`, pages)));
        const after = shownOf(host);
        assertKept(before, after, `${JSON.stringify(when)} at ${parseMs} ms a parse`);
        before = after;
      };
      for (let end = 1; end <= source.length; end += 1) {
        await show(doc.update(source.slice(0, end)), source.slice(0, end));
      }
      doc.flush();
      while (pending.length > 0) {
        await answer(pending[0]);
        await show(doc.current(), 'an answer after the end');
      }
      assert.equal(before.map((entry) => entry.ch).join(''), full, `${source} at ${parseMs} ms a parse`);
    }
  }
});

test('healing never writes a closer into a path', () => {
  for (const path of [raw`C:\repo\__init.py`, raw`C:\repo\_a\b_c.txt`, raw`\\server\share\__x.txt`]) {
    assert.equal(healStreamingMarkdownTail(`See ${path}`), `See ${path}`);
    assert.equal(healStreamingMarkdownTail(`See **${path}`), `See **${path}**`);
  }
});

for (const [surface, relay] of [
  ['desktop', undefined],
  ['phone', 'wss://relay.example'],
]) {
  test(`${surface}: a path in a reply is a link that opens that file`, async (t) => {
    await preloadSyncMarkdownParser();
    const { dom, root } = installTestDom(t, { rootId: 'root' });
    setLinkOpenPlace('inside');
    const asked = [];
    const opened = [];
    if (relay) dom.window.mixdogRemoteServer = relay;
    dom.window.mixdogDesktop = {
      statProjectFile: async () => ({ size: 1, mtimeMs: 1 }),
      resolveLocalPaths: async ([absolutePath]) => {
        asked.push(absolutePath);
        const at = absolutePath.lastIndexOf('/');
        return [
          { absolutePath, dir: false, projectPath: absolutePath.slice(0, at), relPath: absolutePath.slice(at + 1) },
        ];
      },
    };
    await act(async () =>
      root.render(
        React.createElement(
          MarkdownOpenFileContext.Provider,
          { value: (...args) => opened.push(args.slice(0, 2)) },
          React.createElement(MarkdownBody, { text: `결과: ${NOTES}를 보세요`, copyControl: () => null })
        )
      )
    );
    const link = dom.window.document.querySelector('a');
    assert.equal(link.textContent, NOTES);
    assert.equal(dom.window.document.querySelector('p').textContent, `결과: ${NOTES}를 보세요`);
    await act(async () => link.click());
    const file = NOTES.replaceAll('\\', '/');
    assert.deepEqual([...new Set(asked)], [file]);
    assert.deepEqual(opened, [[file.slice(0, file.lastIndexOf('/')), 'notes.txt']]);
  });
}

test('a path goes on across a space into a word that holds a backslash, and links whole', () => {
  for (const path of [
    raw`C:\Users\John Doe\.x\a.txt`,
    raw`C:\Users\John Doe\_my files\-b\a.txt`,
    raw`C:\새 폴더\바탕 화면\.x\a.txt`,
  ]) {
    const backticked = links(`\`${path}\``);
    assert.equal(backticked[0][0], path);
    for (const source of [path, `See ${path}, ok`, `- ${path}`, `**${path}**`, `| a |\n|---|\n| ${path} |`]) {
      assert.deepEqual(links(source), backticked, source);
    }
    assert.equal(healStreamingMarkdownTail(`See **${path}`), `See **${path}**`);
  }
  assert.equal(shown(raw`C:\Users\John Doe\.config\_x`), raw`C:\Users\John Doe\.config\_x`);
  // Prose after a path, its escapes included, reads as before.
  for (const [source, text] of [
    [raw`C:\a\.b and use foo\_bar`, raw`C:\a\.b and use foo_bar`],
    [raw`C:\a\.b.txt foo\_bar`, raw`C:\a\.b.txt foo_bar`],
    [raw`C:\a, foo\_bar`, raw`C:\a, foo_bar`],
    [raw`C:\temp \*note\*`, raw`C:\temp *note*`],
    [raw`C:\temp  foo\_bar`, raw`C:\temp  foo_bar`],
    [raw`C:\temp _foo\_x_`, raw`C:\temp foo_x`],
  ]) {
    assert.equal(shown(source), text, source);
  }
  assert.deepEqual(
    links(raw`C:\a\b.txt src\c.ts`).map(([href]) => href),
    [raw`C:\a\b.txt`, raw`src\c.ts`]
  );
});

test('a link to a Windows path keeps its backslashes', () => {
  const target = (source) => decodeURI(elements(parseMarkdownToHast(source), 'a')[0].properties.href);
  for (const path of [raw`C:\a\.b`, raw`C:\a\_b_\-c(d)\#e.txt`, raw`\\server\share\.x\a.txt`]) {
    assert.equal(target(`[text](${path})`).replaceAll('%23', '#'), path);
    assert.equal(target(`[text](${path} "title")`).replaceAll('%23', '#'), path);
    assert.equal(target(`[text][r]\n\n[r]: ${path}`).replaceAll('%23', '#'), path);
  }
  assert.equal(target(raw`[text](<C:\My Big Dir\.x\a b.txt>)`), raw`C:\My Big Dir\.x\a b.txt`);
  assert.equal(target(raw`[text](C:\R&amp;D\.x)`), raw`C:\R&D\.x`);
  // Escaped already, or no path: as before.
  assert.equal(target(raw`[text](C:\\a\\.b)`), raw`C:\a\.b`);
  assert.equal(target(raw`[text](https://e.com/a\_b)`), 'https://e.com/a_b');
  assert.equal(target(raw`[text](docs/a\_b.md)`), 'docs/a_b.md');
});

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

test('a link or image to a path keeps the text after it at every step of its stream', async (t) => {
  await preloadSyncMarkdownParser();
  // No parse runs past its time budget, which would show a link as written until the worker answers.
  t.mock.method(performance, 'now', () => 0);
  const { dom, root } = installTestDom(t, { rootId: 'root' });
  const host = dom.window.document.getElementById('root');
  const sources = [
    [raw`See [t](C:\a\.b) next my\_var and **bold** end`, 'a'],
    [raw`See [t](\\srv\share\.b) next, then more`, 'a'],
    [raw`See [t](<C:\My Dir\.x\a b.txt>) next`, 'a'],
    [raw`See [t](C:\a\.b 'C:\a\.b') next`, 'a'],
    [raw`See [t](C:\a\.b "at C:\c\.d") next`, 'a'],
    [raw`See [t](C:\a\__b)_em_ next`, 'a'],
    [raw`See [t](C:\a(1)\.b)[u](C:\c\.d) next`, 'a'],
    ['See [t](\nC:\\a\\.b) next', 'a'],
    [raw`See ![a](C:\a\.png) next`, 'img'],
    [raw`- See ![a](C:\a\_b\c.png) next [t](C:\a\.b), end`, 'img'],
  ];
  for (const [index, [source, tagName]] of sources.entries()) {
    const shows = (text) =>
      elements(parseMarkdownToHast(text), tagName === 'img' ? 'mx-local-image' : 'a').length > 0 ||
      elements(parseMarkdownToHast(text), 'img').length > 0;
    const { doc } = heldLiveDocument();
    let before = [];
    for (let end = 1; end <= source.length; end += 1) {
      const prefix = source.slice(0, end);
      // What the text so far shows before its last word, healed or not.
      if (/\)\S*\s$/.test(prefix) && !/\b_?em_?$/.test(prefix)) {
        const healed = healStreamingMarkdownTail(prefix);
        assert.equal(shown(healed).trimEnd(), shown(prefix).trimEnd(), JSON.stringify(prefix));
        assert.equal(shows(healed), shows(prefix), JSON.stringify(prefix));
      }
      const pages = doc.update(prefix);
      await act(async () => root.render(viewOf(String(index), pages)));
      const after = shownOf(host);
      // An image's own text gives way to the picture, whatever its source.
      if (tagName !== 'img') assertKept(before, after, JSON.stringify(prefix));
      const next = / next\b/.exec(prefix);
      if (next) assert.match(host.textContent, /next/, JSON.stringify(prefix));
      before = after;
    }
  }
});

test('a Hangul document is named as a file alone, and in a folder with spaces in its name', () => {
  assert.equal(localPathMentionHref('보고서.hwp'), './보고서.hwp');
  assert.equal(localPathMentionHref('form.hwpx'), './form.hwpx');
  assert.equal(localPathMentionHref('docs/신청서 최종.hwpx'), 'docs/신청서 최종.hwpx');
});

test('a share path links the span it links in backticks, or none of it', () => {
  for (const path of [
    raw`\\srv\share\John Doe\a.pdf`,
    raw`\\srv\share\John Doe\.x\a.txt`,
    raw`\\srv\share\John Doe\my docs\report.docx`,
    raw`\\srv\share\(old)\a.txt`,
    raw`\\srv\c$\Users\a.pdf`,
    raw`\\srv\share\R&D\a.pdf`,
    raw`\\srv\share\a.pdf`,
    raw`\\srv\share\docs\ `.trim(),
    raw`C:\Users\John Doe\a.pdf`,
    raw`C:\Users\John Doe\docs\ `.trim(),
  ]) {
    const backticked = links(`\`${path}\``);
    for (const source of [path, `See ${path}, ok`, `(${path})`, `| a |\n|---|\n| ${path} |`]) {
      assert.deepEqual(links(source), backticked, source);
      assert.ok(shown(source).includes(path), source);
    }
    const previews = linkedLocalPaths(`\`${path}\``).filter((entry) => !entry.endsWith('/'));
    assert.deepEqual(linkedLocalPaths(`See ${path}, ok`), previews, path);
  }
  assert.deepEqual(
    links(raw`\\srv\share\John Doe\a.txt and src/b.ts`).map(([href]) => href),
    ['src/b.ts']
  );
});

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
  const time = (run, text) => {
    let best = Number.POSITIVE_INFINITY;
    for (let round = 0; round < 3; round += 1) {
      const from = performance.now();
      run(text);
      best = Math.min(best, performance.now() - from);
    }
    return best;
  };
  for (const [kind, line] of Object.entries(lines)) {
    for (const [name, run] of Object.entries(work)) {
      if (name === 'parse' && slowInTheParser.has(kind)) continue;
      const texts = [line(25_000), line(200_000)];
      time(run, texts[0]);
      let [short, long] = texts.map((text) => time(run, text));
      // Eight times the text: about 8 times the work when linear, 64 when each step reads the line again.
      const linear = () => long < Math.max(short, 0.5) * 24;
      // A busy machine stretches the long read's elapsed time: the CPU time decides then.
      if (!linear()) [short, long] = [await cpuMsOf(() => run(texts[0])), await cpuMsOf(() => run(texts[1]))];
      assert.ok(linear(), `${name}, ${kind}: ${short} ms, then ${long} ms`);
    }
  }
});
