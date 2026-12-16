import assert from 'node:assert/strict';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { brotliDecompressSync } from 'node:zlib';

import { inspectRenderer } from '../lib/renderer-readiness.mjs';
import { stageWeb } from './stage-web.mjs';

const VERSION = 'a'.repeat(64);
const BOOT_JS = `void 0;\n// ${'boot-padding-'.repeat(100)}`;

function writeRendererFixture(root, { webChunks = 1, desktopHints = [], extraWebHints = [], omit = [] } = {}) {
  mkdirSync(join(root, 'assets'), { recursive: true });
  const files = {
    'assets/main-12345678.js': 'export const ready = true;\n'.repeat(64),
    'assets/style-12345678.css': 'body { color: white; }\n'.repeat(64),
    'assets/ko-12345678.js': 'export default { ok: "확인" };\n'.repeat(64),
    'boot.js': BOOT_JS,
    'manifest.webmanifest': JSON.stringify({ start_url: './', icons: [{ src: './icon.svg' }] }),
    'icon.svg': '<svg xmlns="http://www.w3.org/2000/svg"/>',
    'sw.js': 'importScripts("/sw-shell.js");',
    'sw-shell.js': 'void 0;',
  };
  // 9 base files (index.html + 8 above) + webChunks extra web chunks.
  const webHints = [
    '<link rel="stylesheet" fetchpriority="high" href="./assets/style-12345678.css">',
    '<link rel="modulepreload" crossorigin data-mixdog-locale="ko" href="./assets/ko-12345678.js">',
    ...extraWebHints,
  ];
  for (let i = 0; i < webChunks; i += 1) {
    const file = `assets/chunk-${String(i).padStart(4, '0')}aaaa.js`;
    files[file] = `export const c = ${i};\n`;
    webHints.push(`<link rel="modulepreload" crossorigin href="./${file}">`);
  }
  const indexHtml = [
    '<!doctype html><head>',
    '<link rel="icon" href="./icon.svg">',
    `<template id="mixdog-first-screen">${[...webHints, ...desktopHints].join('')}</template>`,
    `<script>${BOOT_JS}</script>`,
    '<script type="module" src="./assets/main-12345678.js"></script>',
    `<meta name="mixdog-shell-version" content="${VERSION}">`,
    '<meta name="mixdog-shell-assets" content="assets/main-12345678.js">',
    '</head><body></body>',
  ].join('\n');
  files['index.html'] = indexHtml;

  const omitted = new Set(omit);
  for (const [name, body] of Object.entries(files)) {
    if (!omitted.has(name)) writeFileSync(join(root, name), body);
  }
  return { indexHtml, webHints };
}

test('#597: stageWeb strips desktop-only template hints, preserves desktop build/web hints, and matches brotli to the web copy', async () => {
  const workDir = mkdtempSync(join(tmpdir(), 'mixdog-stage-web-'));
  try {
    const sourceDir = join(workDir, 'desktop-out');
    const outputDir = join(workDir, 'relay-renderer');
    const cacheDir = join(workDir, 'cache');

    // 9 base + 117 web chunks = 126 active web assets (<= 128); desktop hints add query font + 10 desktop-only chunks (> 128 total).
    const desktopHints = [
      '<link rel="preload" href="./assets/codicon-CMYWzYni.ttf?9aab6318a6710999273bab9c78a9fd71" as="font" type="font/ttf" crossorigin data-mixdog-surface="desktop">',
      '<link rel="preload" href="./assets/seti-BYvugthT.woff" as="font" type="font/woff" crossorigin data-mixdog-surface="desktop">',
    ];
    for (let i = 0; i < 10; i += 1) {
      desktopHints.push(
        `<link rel="modulepreload" crossorigin data-mixdog-surface="desktop" href="./assets/desktop-${String(i).padStart(4, '0')}bbbb.js">`
      );
    }
    const { indexHtml, webHints } = writeRendererFixture(sourceDir, { webChunks: 117, desktopHints });
    writeFileSync(join(sourceDir, 'assets/codicon-CMYWzYni.ttf'), 'codicon');
    writeFileSync(join(sourceDir, 'assets/seti-BYvugthT.woff'), 'seti');
    for (let i = 0; i < 10; i += 1) {
      writeFileSync(join(sourceDir, `assets/desktop-${String(i).padStart(4, '0')}bbbb.js`), `export const d = ${i};`);
    }

    assert.throws(() => inspectRenderer(sourceDir), /invalid renderer asset path/);

    await stageWeb({ sourceDir, outputDir, cacheDir });

    const ready = inspectRenderer(outputDir);
    assert.equal(ready.status, 'ready');
    assert.equal(ready.version, VERSION);
    assert.equal(ready.assets, 126);

    // Original desktop build stays untouched.
    assert.equal(readFileSync(join(sourceDir, 'index.html'), 'utf8'), indexHtml);

    // Relay copy drops desktop-only hints while keeping identity, CSP boot script, active web hints, and head links.
    const stagedHtml = readFileSync(join(outputDir, 'index.html'), 'utf8');
    assert.doesNotMatch(stagedHtml, /data-mixdog-surface="desktop"/);
    assert.doesNotMatch(stagedHtml, /codicon-CMYWzYni\.ttf/);
    assert.ok(stagedHtml.includes(`<meta name="mixdog-shell-version" content="${VERSION}">`));
    assert.ok(stagedHtml.includes('<meta name="mixdog-shell-assets" content="assets/main-12345678.js">'));
    assert.ok(stagedHtml.includes(`<script>${BOOT_JS}</script>`));
    assert.ok(stagedHtml.includes('<link rel="icon" href="./icon.svg">'));
    for (const hint of webHints) assert.ok(stagedHtml.includes(hint));

    assert.equal(brotliDecompressSync(readFileSync(join(outputDir, 'index.html.br'))).toString('utf8'), stagedHtml);
  } finally {
    rmSync(workDir, { recursive: true, force: true });
  }
});

test('#597: incomplete web builds and strict readiness violations fail staging', async () => {
  const workDir = mkdtempSync(join(tmpdir(), 'mixdog-stage-web-fail-'));
  const cacheDir = join(workDir, 'cache');
  try {
    const missingSrc = join(workDir, 'missing');
    const missingOut = join(workDir, 'missing-out');
    writeRendererFixture(missingSrc, { omit: ['assets/chunk-0000aaaa.js'] });
    await assert.rejects(() => stageWeb({ sourceDir: missingSrc, outputDir: missingOut, cacheDir }), /missing/);
    assert.equal(existsSync(missingOut), false);

    const queryWebSrc = join(workDir, 'query-web');
    const queryWebOut = join(workDir, 'query-web-out');
    writeRendererFixture(queryWebSrc, {
      extraWebHints: ['<link rel="preload" href="./assets/style-12345678.css?v=1" as="style">'],
    });
    await assert.rejects(
      () => stageWeb({ sourceDir: queryWebSrc, outputDir: queryWebOut, cacheDir }),
      /invalid renderer asset path/
    );
    assert.equal(existsSync(queryWebOut), false);

    const overCapSrc = join(workDir, 'over-cap');
    const overCapOut = join(workDir, 'over-cap-out');
    writeRendererFixture(overCapSrc, { webChunks: 120 }); // 9 + 120 = 129 > 128
    await assert.rejects(() => stageWeb({ sourceDir: overCapSrc, outputDir: overCapOut, cacheDir }), /exceeds limit/);
    assert.equal(existsSync(overCapOut), false);
  } finally {
    rmSync(workDir, { recursive: true, force: true });
  }
});
