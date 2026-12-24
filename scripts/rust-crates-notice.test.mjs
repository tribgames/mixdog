import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import {
  buildDependencies,
  checkTexts,
  chooseLicences,
  classify,
  compareSets,
  copyrightLines,
  describeCrate,
  describePackages,
  licenceFiles,
  listedCrates,
  matchesTarget,
  mitNoticeKey,
  parseExpression,
  renderNotice,
  shippedPackages,
  sourceComments,
  sourceNotices,
  termsKey,
  textKey,
  treePackages,
} from './rust-crates-notice.mjs';

const MIT_BODY = `Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND.`;
const APACHE = 'Apache License\nVersion 2.0, January 2004\n\nCopyright [yyyy] [name of copyright owner]\n';
const BSD =
  'Copyright (c) 2016 Dropbox, Inc.\n\nRedistribution and use in source and binary forms, with or without modification.\n' +
  'Redistributions in binary form must reproduce the above copyright notice.\n' +
  'Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote products.';
const BSD2_COMMENT = `/*
   Common functions of New Generation Entropy library
   Copyright (C) 2016, Yann Collet.

   BSD 2-Clause License (https://opensource.org/licenses/bsd-license.php)

   Redistribution and use in source and binary forms, with or without
   modification, are permitted provided that the following conditions are met:
       * Redistributions in binary form must reproduce the above copyright notice.
   THIS SOFTWARE IS PROVIDED "AS IS". IN NO EVENT SHALL THE OWNER BE LIABLE FOR SUCH DAMAGE.

    You can contact the author at :
    - Source repository : https://github.com/Cyan4973/zstd
*/`;
const GPL = 'GNU GENERAL PUBLIC LICENSE\nVersion 2, June 1991\n';

function crateDir(files) {
  const dir = mkdtempSync(join(tmpdir(), 'rust-notice-'));
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(join(dir, ...path.split('/').slice(0, -1)), { recursive: true });
    writeFileSync(join(dir, ...path.split('/')), text);
  }
  return dir;
}

test('cargo tree lines give name and version, with path and proc-macro suffixes and repeats', () => {
  const tree = 'serde v1.0.228\nrtc v0.21.1 (/x/vendor/rtc)\nasync-trait v0.1.92 (proc-macro)\n\nserde v1.0.228 (*)\n';
  assert.deepEqual([...treePackages(tree)], ['serde 1.0.228', 'rtc 0.21.1', 'async-trait 0.1.92']);
});

test('registry crates and vendored copies ship; workspace and other path crates do not', () => {
  const root = join(tmpdir(), 'core');
  const pkg = (name, source, path) => ({
    name,
    version: '1.0.0',
    source,
    manifest_path: join(root, path, 'Cargo.toml'),
  });
  const metadata = {
    workspace_root: root,
    packages: [
      pkg('serde', 'registry+https://github.com/rust-lang/crates.io-index', '../registry/serde'),
      pkg('rtc', null, 'vendor/rtc'),
      pkg('mixdog-cli', null, 'crates/mixdog-cli'),
      pkg('mixdog-spawn', null, '../mixdog-spawn'),
      pkg('dev-only', 'registry+x', '../registry/dev-only'),
    ],
  };
  const names = new Set(['serde 1.0.0', 'rtc 1.0.0', 'mixdog-cli 1.0.0', 'mixdog-spawn 1.0.0']);
  assert.deepEqual(
    shippedPackages(metadata, names).map((p) => p.name),
    ['rtc', 'serde']
  );
  assert.throws(() => shippedPackages(metadata, new Set(['gone 1.0.0'])), /lacks gone 1\.0\.0/);
});

test('a choice takes MIT, else Apache-2.0, and keeps every AND term', () => {
  const ids = ({ taken, declined }) => [[...taken].sort(), [...declined].sort()];
  assert.deepEqual(ids(chooseLicences('MIT OR Apache-2.0')), [['MIT'], ['Apache-2.0']]);
  assert.deepEqual(ids(chooseLicences('MIT/Apache-2.0')), [['MIT'], ['Apache-2.0']]);
  assert.deepEqual(ids(chooseLicences('Apache-2.0 OR BSL-1.0')), [['Apache-2.0'], ['BSL-1.0']]);
  assert.deepEqual(ids(chooseLicences('(MIT OR Apache-2.0) AND Unicode-3.0')), [
    ['MIT', 'Unicode-3.0'],
    ['Apache-2.0'],
  ]);
  assert.deepEqual(ids(chooseLicences('Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT')), [
    ['MIT'],
    ['Apache-2.0', 'Apache-2.0 WITH LLVM-exception'],
  ]);
  assert.deepEqual(ids(chooseLicences('Apache-2.0 AND ISC')), [['Apache-2.0', 'ISC'], []]);
});

test('an expression that is not whole, valid and known stops the run', () => {
  for (const [expression, why] of [
    ['', /empty licence expression/],
    ['   ', /empty licence expression/],
    ['(MIT OR Apache-2.0', /unclosed parenthesis/],
    ['MIT OR Apache-2.0)', /unexpected \)/],
    ['MIT Apache-2.0', /unexpected Apache-2\.0/],
    ['MIT OR', /licence id expected/],
    ['AND MIT', /licence id expected/],
    ['MIT OR GPL-3.0-only', /unknown licence id GPL-3\.0-only/],
    ['Apache-2.0 WITH Classpath-exception-2.0', /unknown licence exception Classpath-exception-2\.0/],
  ]) {
    assert.throws(() => parseExpression(expression), why, expression);
  }
});

test('texts are classified by their terms; a pointer notice is no licence', () => {
  assert.deepEqual(classify(`Copyright (c) 2020 A\n\n${MIT_BODY}`), ['MIT']);
  assert.deepEqual(classify(`MIT No Attribution\n\n${MIT_BODY}`), ['MIT-0']);
  assert.deepEqual(classify(APACHE), ['Apache-2.0']);
  assert.deepEqual(classify(`${APACHE}\n${MIT_BODY}`), ['Apache-2.0', 'MIT']);
  assert.deepEqual(classify(BSD), ['BSD-3-Clause']);
  assert.deepEqual(classify(BSD2_COMMENT), ['BSD-2-Clause']);
  assert.deepEqual(classify('Redistribution and use in source and binary forms are permitted.'), ['BSD-1-Clause']);
  assert.deepEqual(
    classify('state that "this software is based in part on the work of\nthe Independent JPEG Group".'),
    ['IJG']
  );
  assert.deepEqual(classify('This project is dual-licensed under the Unlicense and MIT licenses.'), ['pointer']);
  assert.deepEqual(classify('All files in the tz code and data are in the public domain.'), []);
});

test('copyright lines are taken verbatim, without licence prose or placeholders', () => {
  const text = [
    '# Copyright (C) 2006-2008, Google Inc.',
    'Copyright 2023 The Fuchsia Authors',
    'COPYRIGHT AND PERMISSION NOTICE',
    '(C) 2024 Trifecta Tech Foundation',
    '© Kornel Lesiński',
    'encoding_rs is copyright Mozilla Foundation.',
    'Copyright Mozilla Foundation',
    'copyright notice that is included in or attached to the work',
    'Copyright [yyyy] [name of copyright owner]',
    'The above copyright notice and this permission notice shall be included',
  ].join('\n');
  assert.deepEqual(copyrightLines(text), [
    'Copyright (C) 2006-2008, Google Inc.',
    'Copyright 2023 The Fuchsia Authors',
    'COPYRIGHT AND PERMISSION NOTICE',
    '(C) 2024 Trifecta Tech Foundation',
    '© Kornel Lesiński',
    'encoding_rs is copyright Mozilla Foundation.',
    'Copyright Mozilla Foundation',
  ]);
});

test('texts equal apart from copyright lines, wrapping and an MIT title share one key', () => {
  const narrow = MIT_BODY.replace(/ to deal\nin/, '\nto deal in');
  assert.equal(
    textKey(`MIT License\n\nCopyright (c) 2022 sarah\n\n${MIT_BODY}`),
    textKey(`Copyright 2019 B\n${narrow}`)
  );
  assert.notEqual(textKey(MIT_BODY), textKey(MIT_BODY.replace('KIND.', 'KIND')));
});

test('licence files: declined alternatives and GPL beside BSD are not kept; tests and code are not read', () => {
  const dir = crateDir({
    'LICENSE-MIT': `Copyright (c) 2020 A\n\n${MIT_BODY}`,
    'LICENSE-APACHE': APACHE,
    UNLICENSE: 'This is free and unencumbered software released into the public domain.',
    COPYING: 'This project is dual-licensed under the Unlicense and MIT licenses.',
    PATENTS: 'Additional IP Rights Grant (Patents)',
    'ACKNOWLEDGEMENTS.md': `Portions are from Go.\n\nCopyright (c) 2012 The Go Authors.\n\n${BSD}`,
    'THIRD-PARTY-NOTICES.txt': 'Bundled: libfoo, Copyright 2001 Foo Ltd.',
    'src/unicode/LICENSE': 'UNICODE LICENSE V3\n\nCopyright © 1991-2023 Unicode, Inc.',
    'tests/LICENSE': 'fixture',
    'src/copying.rs': 'fn main() {}',
  });
  const bsd = crateDir({ LICENSE: BSD, 'zstd/LICENSE': BSD, 'zstd/COPYING': GPL });
  try {
    const files = licenceFiles(dir, 'Unlicense OR MIT OR Apache-2.0');
    assert.deepEqual(
      files.map((f) => [f.path, f.kept]),
      [
        ['ACKNOWLEDGEMENTS.md', true],
        ['COPYING', true],
        ['LICENSE-APACHE', false],
        ['LICENSE-MIT', true],
        ['PATENTS', true],
        ['THIRD-PARTY-NOTICES.txt', true],
        ['UNLICENSE', false],
        ['src/unicode/LICENSE', true],
      ]
    );
    assert.deepEqual(
      licenceFiles(bsd, 'BSD-3-Clause').map((f) => [f.path, f.kept]),
      [
        ['LICENSE', true],
        ['zstd/COPYING', false],
        ['zstd/LICENSE', true],
      ]
    );
  } finally {
    rmSync(dir, { recursive: true, force: true });
    rmSync(bsd, { recursive: true, force: true });
  }
});

test('source comments are found anywhere in a file; strings and character literals are not comments', () => {
  const code = `#include "x.h"\nconst char *s = "/* not a comment */ // nor this";\nchar c = '"';\n${'int pad;\n'.repeat(3000)}`;
  const comments = sourceComments(`${code}${BSD2_COMMENT}\nint after;\n`, 'zstd_v06.c');
  assert.equal(comments.length, 1);
  assert.equal(comments[0].line, 3004);
  assert.match(
    comments[0].text,
    /^Common functions of New Generation Entropy library\nCopyright \(C\) 2016, Yann Collet\.\n/
  );
  const rust = sourceComments(
    'let r = r#"// raw"#;\nlet l: &\'a str;\n/* outer /* nested */ still outer */\n/// Copyright (c) 2018 A\n/// MIT License\nfn f() {}\n',
    'lib.rs'
  );
  assert.deepEqual(
    rust.map((c) => [c.line, c.text]),
    [
      [3, 'outer /* nested */ still outer'],
      [4, 'Copyright (c) 2018 A\nMIT License'],
    ]
  );
  assert.deepEqual(
    sourceComments('# Copyright 2014 The OpenSSL Project Authors.\nmov r0, r1\n', 'x.pl').map((c) => c.text),
    ['Copyright 2014 The OpenSSL Project Authors.']
  );
  const icu = ' #  ---------\n #   * Copyright (c) 1999 TaBE Project.\n';
  assert.deepEqual(copyrightLines(icu), ['Copyright (c) 1999 TaBE Project.']);
});

test('a licence comment in a source file gives its copyright lines and its terms as a text', () => {
  const dir = crateDir({
    'zstd/lib/legacy/zstd_v06.c': `int x;\n${BSD2_COMMENT}\nint y;\n/* Copyright (C) 2015, Yann Collet. */\n`,
    'src/context.rs': 'fn f() {}\n// Copyright 2013 Google Inc. All Rights Reserved.\n',
    'tests/t.rs': '// Copyright 2020 Test Only\n',
    'README.md': 'Copyright 2020 Not Source\n',
  });
  try {
    const { copyright, texts } = sourceNotices(dir);
    assert.deepEqual(copyright, [
      'Copyright 2013 Google Inc. All Rights Reserved.',
      'Copyright (C) 2016, Yann Collet.',
      'Copyright (C) 2015, Yann Collet.',
    ]);
    assert.deepEqual(
      texts.map((t) => [t.path, t.families]),
      [['zstd/lib/legacy/zstd_v06.c:2', ['BSD-2-Clause']]]
    );
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
  const retitled = BSD2_COMMENT.replace('Common functions of New Generation Entropy library', 'Huffman coder');
  assert.equal(termsKey(retitled), termsKey(BSD2_COMMENT));
  assert.notEqual(termsKey(BSD2_COMMENT), termsKey(BSD2_COMMENT.replace('SUCH DAMAGE.', 'SUCH LOSS.')));
});

test('copyright lines are kept from the alternative not taken and from source headers, not from the GPL text', () => {
  const mitKey = mitNoticeKey(MIT_BODY);
  const files = [
    { path: 'LICENSE', text: BSD, families: ['BSD-3-Clause'], kept: false },
    {
      path: 'COPYING',
      text: `${GPL}Copyright (C) 1989, 1991 Free Software Foundation, Inc.,\n`,
      families: ['GPL'],
      kept: false,
    },
  ];
  const pkg = { name: 'brotli-decompressor', version: '6.2.0', license: 'BSD-3-Clause/MIT', authors: ['Daniel'] };
  const crate = describeCrate(pkg, files, mitKey, {
    copyright: ['Copyright 2013 Google Inc. All Rights Reserved.'],
    texts: [],
  });
  assert.deepEqual(crate.copyright, [
    'Copyright (c) 2016 Dropbox, Inc.',
    'Copyright 2013 Google Inc. All Rights Reserved.',
  ]);
  assert.deepEqual(crate.texts, []);
  assert.doesNotMatch(renderNotice([crate]), /authors: Daniel/);
});

test('a crate without a licence, or a taken licence no listed crate carries a text of, stops the run', () => {
  const mitKey = mitNoticeKey(MIT_BODY);
  const dir = crateDir({ 'src/lib.rs': 'fn f() {}\n' });
  const pkg = (name, license) => ({
    name,
    version: '1.0.0',
    license,
    authors: [],
    manifest_path: join(dir, 'Cargo.toml'),
  });
  try {
    assert.throws(
      () => describePackages([pkg('nolicence', null)], mitKey),
      /^Error: nolicence 1\.0\.0: no licence expression/
    );
    assert.throws(
      () => describePackages([pkg('odd', 'MIT OR (Zlib')], mitKey),
      /^Error: odd 1\.0\.0: unclosed parenthesis/
    );
    assert.throws(
      () => describePackages([pkg('boost', 'BSL-1.0')], mitKey),
      /boost 1\.0\.0: no listed crate carries the text of BSL-1\.0/
    );
    assert.equal(describePackages([pkg('plain', 'MIT OR Apache-2.0')], mitKey).length, 1);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
  const bsd3 = describeCrate(
    { name: 'b', version: '1.0.0', license: 'BSD-3-Clause' },
    [{ path: 'LICENSE', text: BSD, families: ['BSD-3-Clause'], kept: true }],
    mitKey
  );
  const bsd2 = describeCrate({ name: 'c', version: '1.0.0', license: 'BSD-2-Clause' }, [], mitKey);
  const llvm = describeCrate({ name: 'l', version: '1.0.0', license: 'Apache-2.0 WITH LLVM-exception' }, [], mitKey);
  assert.doesNotThrow(() => checkTexts([bsd3]));
  assert.throws(() => checkTexts([bsd3, bsd2]), /c 1\.0\.0: no listed crate carries the text of BSD-2-Clause/);
  assert.throws(
    () => checkTexts([llvm]),
    /l 1\.0\.0: no listed crate carries the text of Apache-2\.0 WITH LLVM-exception/
  );
});

test('the notice lists each crate, falls back to authors, and shares texts beyond MIT.txt', () => {
  const mitKey = mitNoticeKey(`MIT-licensed components\n\n${MIT_BODY}\n`);
  const file = (path, text) => ({ path, text, families: classify(text), kept: true });
  const crates = [
    describeCrate(
      { name: 'a', version: '1.0.0', license: 'MIT', authors: [] },
      [file('LICENSE', `Copyright (c) 2020 A\n\n${MIT_BODY}`)],
      mitKey
    ),
    describeCrate(
      { name: 'b', version: '0.2.0', license: 'BSD-3-Clause', authors: ['B <b@x>'] },
      [file('LICENSE', BSD)],
      mitKey
    ),
    describeCrate(
      { name: 'c', version: '3.0.0', license: 'BSD-3-Clause', authors: ['C'] },
      [file('LICENSE', BSD.replace('2016 Dropbox, Inc.', '2020 C'))],
      mitKey
    ),
    describeCrate(
      { name: 'd', version: '1.0.0', license: 'Apache-2.0', authors: ['D'] },
      [file('LICENSE', APACHE)],
      mitKey
    ),
  ];
  const notice = renderNotice(crates);
  assert.match(notice, /^a 1\.0\.0 \[MIT\]\n {4}Copyright \(c\) 2020 A$/m);
  assert.match(
    notice,
    /^d 1\.0\.0 \[Apache-2\.0\]\n {4}\(no copyright line in its licence or attribution files or in the comments of its source files\) authors: D$/m
  );
  assert.match(
    notice,
    /^Text 1: LICENSE of b 0\.2\.0\nShared \(apart from copyright lines\) by: b 0\.2\.0, c 3\.0\.0$/m
  );
  assert.doesNotMatch(notice, /^Text 2:/m);
  assert.deepEqual([...listedCrates(notice)], ['a 1.0.0', 'b 0.2.0', 'c 3.0.0', 'd 1.0.0']);
});

test('set comparison names additions, removals and version changes', () => {
  const before = new Set(['zip 2.6.1', 'wiremock 0.6.5', 'serde 1.0.0', 'pem 3.0.6', 'pem 4.0.0']);
  const after = new Set(['zip 9.8.1', 'tiktoken 5.7.3', 'serde 1.0.0', 'pem 4.0.0']);
  assert.deepEqual(compareSets(before, after), {
    added: ['tiktoken 5.7.3'],
    removed: ['pem 3.0.6', 'wiremock 0.6.5'],
    changed: ['zip 2.6.1 -> 9.8.1'],
  });
});

test('target cfg predicates evaluate identically for every release target regardless of host OS', () => {
  assert.equal(matchesTarget(null, 'x86_64-unknown-linux-gnu'), true);
  assert.equal(matchesTarget('x86_64-pc-windows-msvc', 'x86_64-pc-windows-msvc'), true);
  assert.equal(matchesTarget('x86_64-pc-windows-msvc', 'x86_64-unknown-linux-gnu'), false);
  assert.equal(matchesTarget('cfg(windows)', 'x86_64-pc-windows-msvc'), true);
  assert.equal(matchesTarget('cfg(windows)', 'x86_64-unknown-linux-gnu'), false);
  assert.equal(matchesTarget('cfg(unix)', 'aarch64-apple-darwin'), true);
  assert.equal(matchesTarget('cfg(unix)', 'x86_64-pc-windows-msvc'), false);
  assert.equal(matchesTarget('cfg(all(target_os = "linux", target_arch = "aarch64"))', 'aarch64-unknown-linux-gnu'), true);
  assert.equal(matchesTarget('cfg(all(target_os = "linux", target_arch = "aarch64"))', 'x86_64-unknown-linux-gnu'), false);
  assert.equal(matchesTarget('cfg(any(target_os = "macos", target_os = "windows"))', 'x86_64-apple-darwin'), true);
  assert.equal(matchesTarget('cfg(not(windows))', 'x86_64-unknown-linux-gnu'), true);
  assert.equal(matchesTarget('cfg(any())', 'x86_64-pc-windows-msvc'), false);
  assert.equal(matchesTarget('cfg(all())', 'x86_64-pc-windows-msvc'), true);
  assert.throws(() => matchesTarget('cfg(windows)', 'wasm32-unknown-unknown'), /unknown target triple/);
  assert.throws(() => matchesTarget('cfg(windows', 'x86_64-pc-windows-msvc'), /unclosed parenthesis/);
});

test('buildDependencies resolves target-conditional build dependencies against the target triple', () => {
  const pkg = (id, name, version) => ({ id, name, version });
  const metadata = {
    packages: [
      pkg('cli', 'mixdog-cli', '1.0.0'),
      pkg('winres', 'winresource', '0.1.34'),
      pkg('toml', 'toml', '1.0.0'),
      pkg('win-only', 'win-helper', '0.1.0'),
      pkg('unix-only', 'unix-helper', '0.1.0'),
      pkg('dev', 'dev-crate', '1.0.0'),
    ],
    resolve: {
      nodes: [
        {
          id: 'cli',
          deps: [
            { pkg: 'winres', dep_kinds: [{ kind: 'build', target: 'cfg(windows)' }] },
            { pkg: 'dev', dep_kinds: [{ kind: 'dev', target: null }] },
          ],
        },
        {
          id: 'winres',
          deps: [
            { pkg: 'toml', dep_kinds: [{ kind: null, target: null }] },
            { pkg: 'win-only', dep_kinds: [{ kind: null, target: 'cfg(windows)' }] },
            { pkg: 'unix-only', dep_kinds: [{ kind: null, target: 'cfg(unix)' }] },
          ],
        },
        { id: 'toml', deps: [] },
        { id: 'win-only', deps: [] },
        { id: 'unix-only', deps: [] },
        { id: 'dev', deps: [] },
      ],
    },
  };
  const normal = new Set(['mixdog-cli 1.0.0']);
  assert.deepEqual(
    [...buildDependencies(metadata, normal, 'x86_64-pc-windows-msvc')].sort(),
    ['toml 1.0.0', 'win-helper 0.1.0', 'winresource 0.1.34']
  );
  assert.deepEqual([...buildDependencies(metadata, normal, 'x86_64-unknown-linux-gnu')], []);
});
