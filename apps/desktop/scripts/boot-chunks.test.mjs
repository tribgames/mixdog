import assert from 'node:assert/strict';
import { posix } from 'node:path';
import { test } from 'node:test';
import { build } from 'vite';
import { bootChunks } from './boot-chunks.ts';

const root = '/app/src/renderer';
const code = (name, imports = [], onDemand = []) =>
  [
    ...imports.map((path) => `import './${path}';`),
    `globalThis.ran.push('${name}');`,
    ...onDemand.map((path) => `globalThis.open['${path}'] = () => import('./${path}');`),
  ].join('\n');

const project = {
  'main.js': `import './start.js';
    if (globalThis.web) await Promise.all([import('./shim.js'), import('./text.js'), import('./sheets.js')]);
    await import('./i18n.js');
    await import('./bootstrap.js');`,
  'start.js': code('start'),
  'shim.js': code('shim', ['transport.js']),
  'transport.js': code('transport'),
  // The web loads it ahead of the app; it opens panes, but only once the app is mounted.
  'text.js': code('text', [], ['pane-a.js', 'pane-b.js']),
  'i18n.js': code('i18n', ['strings.js'], ['push.js']),
  'strings.js': code('strings'),
  'bootstrap.js': code(
    'bootstrap',
    [
      'strings.js',
      'text.js',
      'sheets.js',
      'one.js',
      'two.js',
      'three.js',
      'pet-too.js',
      'push-too.js',
      'row.js',
      'app.css',
    ],
    ['pane-a.js', 'pane-b.js']
  ),
  'sheets.js': `import './sheets.css';`,
  'sheets.css': '.app { color: red }',
  'app.css': '.start { color: blue }',
  'row.js': code('row', ['row.css', 'row-text.js']),
  'row-text.js': code('row-text'),
  'row.css': '.row { color: green }',
  'one.js': code('one'),
  'two.js': code('two'),
  'three.js': code('three'),
  'pet-too.js': code('pet-too'),
  'push-too.js': code('push-too'),
  // Panes that share helpers with the app, each its own ones, and a pane with code the web start has and the desktop has not.
  'pane-a.js': code('pane-a', ['one.js', 'two.js', 'row.js']),
  'pane-b.js': code('pane-b', ['two.js', 'three.js', 'transport.js']),
  'push.js': code('push', ['push-too.js']),
  'pet.js': code('pet', ['pet-too.js']),
};
const pages = {
  desktop: [['main.js'], ['i18n.js'], ['bootstrap.js']],
  web: [['main.js'], ['shim.js', 'text.js', 'sheets.js'], ['i18n.js'], ['bootstrap.js']],
  pet: [['pet.js']],
};
const plan = {
  root,
  pages,
  apps: ['desktop', 'web'],
  opensPanes: ['text.js', 'bootstrap.js'],
  guests: { pages: [], mounts: [] },
  names: { 'bootstrap.js': 'bootstrap', 'sheets.js': 'sheets' },
  vendors: {},
};

async function chunksOf(
  files,
  output = { onlyExplicitManualChunks: true, manualChunks: bootChunks(plan) },
  inputs = {}
) {
  const virtual = {
    name: 'virtual-project',
    enforce: 'pre',
    resolveId: (path, from) =>
      path.startsWith('.') ? posix.join(posix.dirname(from), path) : path.startsWith(root) ? path : null,
    load: (id) => files[posix.relative(root, id)],
  };
  const built = await build({
    configFile: false,
    logLevel: 'error',
    publicDir: false,
    plugins: [virtual],
    build: {
      write: false,
      minify: false,
      target: 'esnext',
      modulePreload: { polyfill: false },
      rollupOptions: { input: { main: `${root}/main.js`, pet: `${root}/pet.js`, ...inputs }, output },
    },
  });
  const chunks = built.output.filter((file) => file.type === 'chunk');
  const byFile = new Map(chunks.map((chunk) => [chunk.fileName, chunk]));
  const modulesOf = (chunk) =>
    chunk.moduleIds.filter((id) => id.startsWith(root)).map((id) => posix.relative(root, id));
  const holding = (path) => chunks.find((chunk) => modulesOf(chunk).includes(path));
  /** The modules that run when a module is imported (Vite takes stylesheets out of the chunks). */
  const loads = (path) => {
    const loaded = new Set();
    const visit = (chunk) => {
      if (!chunk || loaded.has(chunk)) return;
      loaded.add(chunk);
      for (const fileName of chunk.imports) visit(byFile.get(fileName));
    };
    visit(holding(path));
    return new Set([...loaded].flatMap(modulesOf).filter((path) => path.endsWith('.js')));
  };
  /** The stylesheets of a module's start in the order Vite links them, each by the class it styles. */
  const sheets = (path) => {
    const linked = new Set();
    const seen = new Set();
    const visit = (chunk) => {
      if (!chunk || seen.has(chunk)) return;
      seen.add(chunk);
      for (const fileName of chunk.imports) visit(byFile.get(fileName));
      for (const fileName of chunk.viteMetadata.importedCss) linked.add(fileName);
    };
    visit(holding(path));
    return [...linked].map((fileName) =>
      built.output
        .find((file) => file.fileName === fileName)
        .source.match(/\.[a-z]+(?= )/g)
        .join(' ')
    );
  };
  return { chunks, holding, loads, sheets, output: built.output };
}

test('modules the start always loads together share a chunk, whatever panes use them too', async () => {
  const cut = await chunksOf(project, {});
  const merged = await chunksOf(project);
  const starting = ['one.js', 'two.js', 'three.js'];
  assert.equal(new Set(starting.map((path) => cut.holding(path).fileName)).size, 3);
  assert.deepEqual([...new Set(starting.map((path) => merged.holding(path).name))], ['bootstrap']);
  // The pet window loads one without the app, and what the language brings may load the other before it.
  assert.deepEqual(merged.holding('pet-too.js').moduleIds, [`${root}/pet-too.js`]);
  assert.deepEqual(merged.holding('push-too.js').moduleIds, [`${root}/push-too.js`]);
  // The entry waits for the chunks it imports later: none of them may import it back.
  assert.ok(merged.chunks.every((chunk) => !chunk.imports.includes(merged.holding('main.js').fileName)));
});

test('no page, no step of a start and no pane loads a module it did not load before', async () => {
  const cut = await chunksOf(project, {});
  const merged = await chunksOf(project);
  const loaded = new Map();
  for (const [page, steps] of Object.entries(pages)) {
    const before = new Set();
    const after = new Set();
    for (const step of steps) {
      for (const path of step) {
        for (const module of cut.loads(path)) before.add(module);
        for (const module of merged.loads(path)) after.add(module);
      }
      assert.deepEqual([...after].sort(), [...before].sort(), `${page}: ${step}`);
    }
    loaded.set(page, before);
  }
  for (const pane of ['pane-a.js', 'pane-b.js']) {
    for (const app of ['desktop', 'web']) {
      const was = loaded.get(app).union(cut.loads(pane));
      assert.deepEqual(
        [...merged.loads(pane)].filter((module) => !was.has(module)),
        [],
        `${pane} in ${app}`
      );
    }
  }
  // The language is in place before what it brings runs, and that may be before the app does.
  assert.deepEqual(
    [...merged.loads('push.js')].filter((module) => !cut.loads('push.js').has(module)),
    []
  );
});

test('a stylesheet a pane may bring keeps its file and its place, and a module that only brings sheets leaves no script', async () => {
  const cut = await chunksOf(project, {});
  const merged = await chunksOf(project);
  assert.deepEqual(merged.sheets('bootstrap.js'), cut.sheets('bootstrap.js'));
  assert.deepEqual([...merged.sheets('bootstrap.js')].sort(), ['.app', '.row', '.start']);
  const files = merged.output.map((file) => file.fileName);
  assert.ok(files.some((fileName) => /\/sheets-[^/]+\.css$/.test(fileName)));
  assert.ok(!files.some((fileName) => /\/sheets-[^/]+\.js$/.test(fileName)));
});
test('a page that shows a part of the app shares the chunks of the start and never mounts it', async () => {
  const withGuest = {
    ...project,
    'guest.js': code('guest', ['strings.js', 'one.js'], ['part.js']),
    'part.js': code('part', ['two.js', 'row.js']),
  };
  const guests = { pages: ['guest.js'], mounts: ['bootstrap.js'] };
  const guest = { guest: `${root}/guest.js` };
  const { chunks, holding, loads } = await chunksOf(
    withGuest,
    { onlyExplicitManualChunks: true, manualChunks: bootChunks({ ...plan, guests }) },
    guest
  );
  for (const path of ['guest.js', 'part.js']) assert.ok(!loads(path).has('bootstrap.js'), path);
  assert.equal(holding('one.js').fileName, holding('two.js').fileName);
  assert.equal(holding('three.js').name, 'bootstrap');
  // The start has what both take from the app's chunk in one more file.
  const { chunks: before } = await chunksOf(project);
  const starting = (list) => list.filter((chunk) => !/^(?:guest|part|pane|push|pet)/.test(chunk.name)).length;
  assert.equal(starting(chunks), starting(before) + 1);
  await assert.rejects(
    chunksOf(
      { ...withGuest, 'part.js': code('part', ['bootstrap.js']) },
      { onlyExplicitManualChunks: true, manualChunks: bootChunks({ ...plan, guests }) },
      guest
    ),
    /mounts the app/
  );
});
test('a new pane renames no chunk of the start it leaves as it was', async () => {
  const names = ({ chunks }) => chunks.map((chunk) => chunk.name).sort();
  const before = await chunksOf(project);
  const after = await chunksOf({
    ...project,
    'pane-b.js': `${project['pane-b.js']}\nglobalThis.open.c = () => import('./pane-c.js');`,
    'pane-c.js': code('pane-c', ['transport.js', 'one.js']),
  });
  assert.deepEqual(names(after), [...names(before), 'pane-c'].sort());
  assert.equal(after.holding('transport.js').fileName, before.holding('transport.js').fileName);
  assert.equal(after.holding('strings.js').fileName, before.holding('strings.js').fileName);
});

test('a planned module that is gone stops the build', async () => {
  await assert.rejects(
    chunksOf(project, { manualChunks: bootChunks({ ...plan, apps: ['desktop'], names: { 'missing.js': 'missing' } }) }),
    /missing\.js is not in the module graph/
  );
});
