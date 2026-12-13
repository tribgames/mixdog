import assert from 'node:assert/strict';
import { existsSync, readFileSync, statSync } from 'node:fs';
import { dirname, extname, relative, resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { transformSync } from 'esbuild';

const app = fileURLToPath(new URL('..', import.meta.url));
const source = (path) => resolve(app, path);
const CODE = ['.ts', '.tsx', '.mts', '.js', '.mjs'];
// After esbuild strips the types, every remaining static import or re-export names its module in one of these.
const STATIC_IMPORT = /(?:^|[;\n])\s*(?:import|export)\b(?:[^'"();]*?\bfrom\s*)?\s*(['"])([^'"]+)\1/g;

function resolveModule(from, specifier) {
  if (!specifier.startsWith('.')) return null;
  const base = resolve(dirname(from), specifier.replace(/\?.*$/, ''));
  const candidates = [
    base,
    ...CODE.map((extension) => base + extension),
    ...CODE.map((extension) => resolve(base, `index${extension}`)),
  ];
  return candidates.find((path) => existsSync(path) && statSync(path).isFile()) ?? null;
}

/** The source modules the roots evaluate before anything they import dynamically: their static-import closure. */
function staticGraph(entries) {
  const seen = new Set();
  const visit = (path) => {
    if (seen.has(path)) return;
    seen.add(path);
    const extension = extname(path);
    if (!CODE.includes(extension)) return;
    const loader = extension === '.tsx' ? 'tsx' : extension.endsWith('ts') ? 'ts' : 'js';
    const { code } = transformSync(readFileSync(path, 'utf8'), { loader, format: 'esm', jsx: 'preserve' });
    for (const [, , specifier] of code.matchAll(STATIC_IMPORT)) {
      const target = resolveModule(path, specifier);
      if (target) visit(target);
    }
  };
  for (const entry of entries) visit(source(entry));
  assert.ok(seen.size > 50, 'graph resolved');
  return [...seen].map((path) => relative(app, path).replaceAll('\\', '/'));
}

const absent = (graph, modules) => {
  for (const module of modules) {
    assert.ok(existsSync(source(module)), `${module} exists`);
    assert.equal(graph.includes(module), false, `${module} is in the boot graph`);
  }
};

test('the desktop renderer entry leaves phone push and remote transport code to first use', () => {
  const graph = staticGraph(
    // The desktop's boot: the entry, then the language and the shell it imports before the first paint.
    ['src/renderer/main.tsx', 'src/renderer/i18n.ts', 'src/renderer/bootstrap.tsx']
  );
  assert.ok(graph.includes('src/renderer/App.tsx'));
  absent(graph, [
    'src/renderer/push-notification-bridge.ts',
    'src/renderer/native-push-bridge.ts',
    'src/shared/remote-e2ee.ts',
    'src/shared/remote-transport.ts',
  ]);
});

test('building the direct API families imports neither the pairing window nor the terminal feed', () => {
  const graph = staticGraph(['src/renderer/core-direct/install.ts']);
  assert.ok(graph.includes('src/renderer/core-direct/api-settings.ts'));
  assert.ok(graph.includes('src/renderer/core-direct/api-terminal.ts'));
  absent(graph, ['src/main/remote-access-window.ts', 'src/renderer/core-direct/terminal-feed.ts']);
});

test('the main process registers IPC without importing the handler families or every native catalog', () => {
  const graph = staticGraph(['src/main/index.ts']);
  assert.ok(graph.includes('src/main/ipc.ts'));
  absent(graph, [
    'src/main/ipc-file-dialogs.ts',
    'src/main/ipc-projects.ts',
    'src/main/ipc-project-files.ts',
    'src/main/ipc-browser.ts',
    'src/main/ipc-computer.ts',
    'src/main/ipc-visualize.ts',
    'src/main/ipc-source-control.ts',
    'src/main/server-file-access.ts',
    'src/main/server-upload-coordinator.ts',
    'src/shared/native-ui-catalogs.json',
  ]);
});
