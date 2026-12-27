import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import {
  checkTexts,
  classify,
  describeCrate,
  describePackages,
  listedCrates,
  mitNoticeKey,
  renderNotice,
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

function crateDir(files) {
  const dir = mkdtempSync(join(tmpdir(), 'rust-notice-'));
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(join(dir, ...path.split('/').slice(0, -1)), { recursive: true });
    writeFileSync(join(dir, ...path.split('/')), text);
  }
  return dir;
}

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
