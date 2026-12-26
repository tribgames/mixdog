import assert from 'node:assert/strict';
import { execFile, spawnSync } from 'node:child_process';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  utimesSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { promisify } from 'node:util';
import { build } from './cached-build.mjs';

const HELPER = JSON.stringify(new URL('./cached-build.mjs', import.meta.url).href);

function project(t, files) {
  const root = mkdtempSync(join(tmpdir(), 'cached-build-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const cacheDir = join(root, 'cache');
  // Dated a second back: a file written as a build starts makes it uncacheable (it may have been read half-written).
  const write = (name, text) => {
    mkdirSync(dirname(join(root, name)), { recursive: true });
    writeFileSync(join(root, name), text);
    const past = new Date(Date.now() - 1000);
    utimesSync(join(root, name), past, past);
  };
  for (const [name, text] of Object.entries(files)) write(name, text);
  let builds = 0;
  const counter = {
    name: 'count-builds',
    setup(builder) {
      builder.onStart(() => {
        builds += 1;
      });
    },
  };
  const options = (extra = {}) => ({
    entryPoints: [join(root, 'entry.js')],
    absWorkingDir: root,
    bundle: true,
    write: false,
    format: 'iife',
    logLevel: 'silent',
    ...extra,
    plugins: [counter, ...(extra.plugins ?? [])],
  });
  const bundle = async (extra) => (await build(options(extra), { cacheDir })).outputFiles[0].text;
  const entries = () => (existsSync(cacheDir) ? readdirSync(cacheDir).filter((name) => name.endsWith('.json')) : []);
  return { root, cacheDir, write, bundle, entries, builds: () => builds };
}

/** Runs `body` as an ES module in a new Node process in `cwd`; resolves with its { stdout, stderr }. */
const runModule = (cwd, body, env = process.env) =>
  promisify(execFile)(process.execPath, ['--input-type=module', '-e', body], { cwd, env, windowsHide: true });

test('an entry is served while its inputs are unchanged and rebuilt when a file it imports changes', async (t) => {
  const { write, bundle, builds } = project(t, {
    'entry.js': "import { word } from './word.js'; console.log(word);",
    'word.js': "export const word = 'first';",
  });
  assert.match(await bundle(), /first/);
  assert.match(await bundle(), /first/);
  assert.equal(builds(), 1, 'the second build is served from the cache');
  write('word.js', "export const word = 'second';");
  const edited = await bundle();
  assert.match(edited, /second/);
  assert.doesNotMatch(edited, /first/);
  assert.equal(builds(), 2);
});

test('what only Vite can import is left out, unless the caller says what to make of it', async (t) => {
  const { bundle } = project(t, {
    'entry.js': [
      "import clip from './clip.webm'; import sheet from './photo.jpg'; import Editor from './editor.js?worker';",
      'console.log(clip, sheet, new Editor());',
    ].join('\n'),
    'clip.webm': 'moving',
    'photo.jpg': 'still',
    'editor.js': "console.log('working');",
  });
  assert.doesNotMatch(await bundle(), /moving|still|working/);
  const plugin = {
    name: 'own-worker',
    setup(builder) {
      builder.onResolve({ filter: /\?worker$/ }, ({ path }) => ({ path, namespace: 'own' }));
      builder.onLoad({ filter: /.*/, namespace: 'own' }, () => ({ contents: "export default class { name = 'own' }" }));
    },
  };
  const named = await bundle({ loader: { '.jpg': 'text' }, plugins: [plugin] });
  assert.match(named, /still/);
  assert.match(named, /'own'|"own"/);
  assert.doesNotMatch(named, /moving/);
});

test('a part that brings its own styles bundles without a named output: the script comes first', async (t) => {
  const { bundle } = project(t, {
    'entry.js': "import './part.css'; console.log('part');",
    'part.css': '.part { color: red; }',
  });
  const script = await bundle();
  assert.match(script, /part/);
  assert.doesNotMatch(script, /color/);
});

test('a module a plugin loads is checked again: served while it is the same, rebuilt once it changes', async (t) => {
  let value = 'one';
  const virtual = {
    name: 'virtual-value',
    setup(builder) {
      builder.onResolve({ filter: /^virtual:value$/ }, (args) => ({ path: args.path, namespace: 'value' }));
      builder.onLoad({ filter: /.*/, namespace: 'value' }, () => ({
        contents: `export default ${JSON.stringify(value)};`,
        loader: 'js',
      }));
    },
  };
  const { bundle, builds } = project(t, { 'entry.js': "import value from 'virtual:value'; console.log(value);" });
  assert.match(await bundle({ plugins: [virtual] }), /"one"/);
  assert.match(await bundle({ plugins: [virtual] }), /"one"/);
  assert.equal(builds(), 1, 'an unchanged plugin module is served from the cache');
  value = 'two';
  assert.match(await bundle({ plugins: [virtual] }), /"two"/);
  assert.equal(builds(), 2);
});

test('a package.json that resolves a package elsewhere is rebuilt, though no bundled file changed', async (t) => {
  const { write, bundle, builds } = project(t, {
    'entry.js': "import word from 'pkg'; console.log(word);",
    'node_modules/pkg/package.json': JSON.stringify({ name: 'pkg', main: 'a.js' }),
    'node_modules/pkg/a.js': "export default 'from-a';",
    'node_modules/pkg/b.js': "export default 'from-b';",
  });
  assert.match(await bundle(), /from-a/);
  assert.match(await bundle(), /from-a/);
  assert.equal(builds(), 1, 'an unchanged package is served from the cache');
  write('node_modules/pkg/package.json', JSON.stringify({ name: 'pkg', main: 'b.js' }));
  assert.match(await bundle(), /from-b/);
  assert.equal(builds(), 2);
});

test('a missing input is a miss, and a build whose input is gone before it is recorded is not kept', async (t) => {
  const { root, write, bundle, entries, builds } = project(t, {
    'entry.js': "import { word } from './word.js'; console.log(word);",
    'word.js': "export const word = 'kept';",
  });
  assert.match(await bundle(), /kept/);
  rmSync(join(root, 'word.js'));
  await assert.rejects(bundle(), /Could not resolve "\.\/word\.js"/, 'the entry is not served without its input');
  assert.equal(builds(), 2);

  write('word.js', "export const word = 'gone';");
  const vanishing = {
    name: 'remove-input-after-build',
    setup(builder) {
      builder.onEnd(() => rmSync(join(builder.initialOptions.absWorkingDir, 'word.js')));
    },
  };
  const before = entries();
  assert.match(await bundle({ plugins: [vanishing] }), /gone/);
  assert.deepEqual(entries(), before, 'no entry is stored for a build whose input could not be read');
  write('word.js', "export const word = 'gone';");
  assert.match(await bundle({ plugins: [vanishing] }), /gone/);
  assert.equal(builds(), 4, 'the same build again is built, not served');
});

test('a holder that died does not hold up its waiters', async (t) => {
  const { cacheDir, write, bundle, builds } = project(t, {
    'entry.js': "import { word } from './word.js'; console.log(word);",
    'word.js': "export const word = 'first';",
  });
  await bundle();
  const [entry] = readdirSync(cacheDir).filter((name) => name.endsWith('.json'));
  const dead = spawnSync(process.execPath, ['-e', '']).pid;
  const lock = join(cacheDir, entry.replace(/\.json$/, '.lock'));
  writeFileSync(lock, String(dead));
  write('word.js', "export const word = 'second';");
  const started = Date.now();
  assert.match(await bundle(), /second/);
  assert.ok(Date.now() - started < 10_000, `waited ${Date.now() - started} ms for a dead holder`);
  assert.equal(builds(), 2);
  assert.ok(existsSync(lock), "a waiter never removes another process's lock");
});

test('a lock nobody touches is built past, whether its pid is alive or it was never filled in', async (t) => {
  for (const holder of [String(process.pid), '']) {
    const { cacheDir, write } = project(t, {
      'entry.js': "import { word } from './word.js'; console.log(word);",
      'word.js': "export const word = 'first';",
    });
    const options = {
      entryPoints: ['entry.js'],
      absWorkingDir: dirname(cacheDir),
      bundle: true,
      write: false,
      logLevel: 'silent',
    };
    await build(options, { cacheDir });
    const [entry] = readdirSync(cacheDir).filter((name) => name.endsWith('.json'));
    writeFileSync(join(cacheDir, entry.replace(/\.json$/, '.lock')), holder);
    write('word.js', "export const word = 'second';");
    const started = Date.now();
    const result = await build(options, { cacheDir, stallMs: 600 });
    assert.match(result.outputFiles[0].text, /second/);
    assert.ok(Date.now() - started >= 600, 'a live holder is given its time');
    assert.ok(Date.now() - started < 10_000, `waited ${Date.now() - started} ms for a lock nobody touches`);
  }
});

test('processes asking for one entry at once build it once and get the same bundle', async (t) => {
  const { root } = project(t, {
    'entry.js': "import { word } from './word.js'; console.log(word);",
    'word.js': "export const word = 'shared';",
  });
  const askers = 4;
  // The builder holds its build open until every process has asked; each asks (and misses) before it says so.
  const script = `
    import { appendFileSync, readdirSync } from 'node:fs';
    import { join } from 'node:path';
    import { build } from ${HELPER};
    const root = process.cwd();
    const pending = build({
      entryPoints: [join(root, 'entry.js')],
      absWorkingDir: root,
      bundle: true,
      write: false,
      logLevel: 'silent',
      plugins: [{ name: 'hold-until-all-asked', setup(builder) {
        builder.onStart(async () => {
          appendFileSync(join(root, 'builds.log'), 'x');
          while (readdirSync(root).filter((name) => name.startsWith('asked-')).length < ${askers})
            await new Promise((resolve) => setTimeout(resolve, 20));
        });
      } }],
    }, { cacheDir: join(root, 'cache') });
    appendFileSync(join(root, 'asked-' + process.pid), '');
    process.stdout.write((await pending).outputFiles[0].text);
  `;
  const outputs = await Promise.all(Array.from({ length: askers }, () => runModule(root, script)));
  assert.equal(readFileSync(join(root, 'builds.log'), 'utf8'), 'x', 'one process built it');
  for (const { stdout } of outputs) {
    assert.match(stdout, /shared/);
    assert.equal(stdout, outputs[0].stdout);
  }
});

test("a build served from the cache prints the build's warnings as esbuild did", async (t) => {
  const { root } = project(t, {});
  const script = `
    import { appendFileSync } from 'node:fs';
    import { join } from 'node:path';
    import { build } from ${HELPER};
    const root = process.cwd();
    await build({
      stdin: { contents: 'const a = 1; console.log(a == -0, typeof a == "nul");', loader: 'js' },
      bundle: true,
      write: false,
      plugins: [{ name: 'log-builds', setup(builder) { builder.onStart(() => appendFileSync(join(root, 'builds.log'), 'x')); } }],
    }, { cacheDir: join(root, 'cache') });
  `;
  const fresh = await runModule(root, script);
  const served = await runModule(root, script);
  assert.equal(readFileSync(join(root, 'builds.log'), 'utf8'), 'x', 'the second run is served from the cache');
  assert.match(fresh.stderr, /▲ \[WARNING\] Comparison with -0/);
  assert.match(fresh.stderr, /▲ \[WARNING\] The "typeof" operator will never evaluate to "nul"/);
  assert.equal(served.stderr, fresh.stderr);
});

test('without a cache folder every call is a plain esbuild build and nothing is written', async (t) => {
  const { root } = project(t, {
    'entry.js': "import { word } from './word.js'; console.log(word);",
    'word.js': "export const word = 'plain';",
  });
  const temp = join(root, 'temp');
  mkdirSync(temp);
  const { MIXDOG_TEST_BUNDLE_CACHE_DIR: _, ...inherited } = process.env;
  const env = { ...inherited, TEMP: temp, TMP: temp, TMPDIR: temp };
  const script = `
    import { join } from 'node:path';
    import { build } from ${HELPER};
    const root = process.cwd();
    let builds = 0;
    const options = {
      entryPoints: [join(root, 'entry.js')],
      bundle: true,
      write: false,
      logLevel: 'silent',
      plugins: [{ name: 'count-builds', setup(builder) { builder.onStart(() => { builds += 1; }); } }],
    };
    const texts = [(await build(options)).outputFiles[0].text, (await build(options)).outputFiles[0].text];
    process.stdout.write(JSON.stringify({ builds, texts }));
  `;
  const { builds, texts } = JSON.parse((await runModule(root, script, env)).stdout);
  assert.equal(builds, 2, 'each call is built');
  for (const text of texts) assert.match(text, /plain/);
  assert.deepEqual(readdirSync(temp), [], 'nothing written to the temp folder');
  assert.deepEqual(readdirSync(root).sort(), ['entry.js', 'temp', 'word.js'], 'nothing written beside the project');
});
