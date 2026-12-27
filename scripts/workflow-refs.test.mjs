import assert from 'node:assert/strict';
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { dirname, join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

// Deploy runs this file on a checkout without node_modules; the release gate, which has them, fails on the skip.
const yaml = await import('yaml').catch(() => null);

// What a workflow runs must exist on the branch: every script, manifest and action it names by a repository path, and
// every npm script it runs. Build outputs (apps/desktop/dist, .runtime, native/*/target) and the mobile workflows, whose
// paths are relative to apps/mobile, are not repository files and are left out.
const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..');
const read = (file) => readFileSync(join(ROOT, file), 'utf8');
const scriptsOf = (dir) => Object.keys(JSON.parse(read(`${dir}package.json`)).scripts ?? {});
const NPM_SCRIPTS = {
  '': scriptsOf(''),
  'apps/desktop': scriptsOf('apps/desktop/'),
  'apps/relay': scriptsOf('apps/relay/'),
};

function workflowFiles() {
  const files = readdirSync(join(ROOT, '.github/workflows'))
    .filter((name) => name.endsWith('.yml') && !name.startsWith('mobile-'))
    .map((name) => `.github/workflows/${name}`);
  for (const action of readdirSync(join(ROOT, '.github/actions'))) files.push(`.github/actions/${action}/action.yml`);
  return files;
}

const PATH =
  /(?<![\w./-])((?:scripts|\.github\/(?:workflows|actions|scripts)|apps\/[\w-]+\/scripts|native\/[\w-]+(?:\/crates\/[\w-]+)?)\/[\w./@-]+\.(?:mjs|cjs|sh|ps1|py|json|yml|toml|rs))(?![\w/-])/g;
const NPM = /\bnpm\s+(?:--prefix\s+(\S+)\s+)?(?:run\s+(?:-s\s+)?([\w:.-]+)|(test|start))(?:[^\n]*?--prefix[ =](\S+))?/g;
const PREFIXED_TEST = /\bnpm\s+(?:test|run\s+(?:-s\s+)?test:[\w-]+)\s+--prefix\s+(apps\/[\w-]+)\s+--\s+([^;&|#]+)/g;
const FILE_SELECTOR = /^(?:[\w@.-]+\/)+[\w@.-]+\.[\w-]+$/;

function missingPathReferences(
  line,
  {
    exists = (path) => existsSync(join(ROOT, path)),
    isFile = (path) => statSync(join(ROOT, path), { throwIfNoEntry: false })?.isFile(),
  } = {}
) {
  const missing = [];
  // npm runs tests from the package. Consume these arguments here so the
  // repository-root scan doesn't check them again using the wrong directory.
  const rest = line.replace(PREFIXED_TEST, (_, prefix, filters) => {
    for (const arg of filters.trim().split(/\s+/)) {
      const selector = arg.replace(/^(['"])(.*)\1$/, '$2');
      if (!FILE_SELECTOR.test(selector)) continue;
      const path = `${prefix}/${selector}`;
      if (!isFile(path)) missing.push(path);
    }
    return '';
  });
  for (const [, path] of rest.matchAll(PATH)) {
    if (/[$*{]/.test(path) || /\/(target|dist)\//.test(path)) continue;
    if (!exists(path)) missing.push(path);
  }
  return missing;
}

test('every repository path a workflow names exists', () => {
  const missing = [];
  for (const file of workflowFiles()) {
    read(file)
      .split('\n')
      .forEach((line, index) => {
        for (const path of missingPathReferences(line)) {
          missing.push(`${file}:${index + 1} ${path}`);
        }
      });
  }
  assert.deepEqual(missing, []);
});

const INLINE_IMPORT =
  /(?:import|const)\s*\{([^{}]*)\}\s*(?:from|=\s*await\s+import\()\s*['"`](?:\$\{process\.cwd\(\)\}|\.)\/([^'"`]+\.mjs)['"`]/g;
const EXPORT = /^export\s+(?:(?:async\s+)?function\*?|const|let|class)\s+([\w$]+)|^export\s*\{([^}]*)\}/gm;

function exportedNames(source) {
  return [...source.matchAll(EXPORT)].flatMap(([, name, list]) =>
    name
      ? [name]
      : list.split(',').map((item) =>
          item
            .trim()
            .split(/\s+as\s+/)
            .pop()
        )
  );
}

test('every name the inline code of a workflow imports is exported by the file it names', () => {
  const missing = [];
  let compared = 0;
  for (const file of workflowFiles()) {
    for (const [, list, path] of read(file).matchAll(INLINE_IMPORT)) {
      // `working-directory: apps/desktop` is not part of the import.
      const target = [path, `apps/desktop/${path}`].find((candidate) => existsSync(join(ROOT, candidate)));
      const exported = target ? exportedNames(read(target)) : [];
      for (const name of list
        .split(',')
        .map((item) => item.trim().split(/\s+as\s+|:/)[0])
        .filter(Boolean)) {
        compared++;
        if (!exported.includes(name)) missing.push(`${file} ${name} from ${path}`);
      }
    }
  }
  assert.ok(compared > 0, 'the workflows import from the repository');
  assert.deepEqual(missing, []);
});

test('every npm script a workflow runs exists in the package it runs it in', () => {
  const missing = [];
  for (const file of workflowFiles()) {
    read(file)
      .split('\n')
      .forEach((line, index) => {
        for (const match of line.matchAll(NPM)) {
          const name = match[2] ?? match[3];
          const prefix = (match[1] ?? match[4] ?? '').replace(/^["']|["']$/g, '').replace(/\/$/, '');
          if (prefix && !(prefix in NPM_SCRIPTS)) continue;
          // `working-directory:` is not part of the line: a name that exists in the root or the desktop package passes.
          const known = prefix ? NPM_SCRIPTS[prefix] : [...NPM_SCRIPTS[''], ...NPM_SCRIPTS['apps/desktop']];
          if (!known.includes(name))
            missing.push(`${file}:${index + 1} npm run ${name}${prefix ? ` --prefix ${prefix}` : ''}`);
        }
      });
  }
  assert.deepEqual(missing, []);
});

// In an unquoted value ` #` starts a comment: YAML cuts an expression there and GitHub refuses the whole workflow file.
test('no expression of a workflow is cut short by a YAML comment', { skip: !yaml && 'yaml is not installed' }, () => {
  const cut = [];
  const visit = (node, at) => {
    if (typeof node === 'string') {
      if (node.split('${{').length > node.split('}}').length) cut.push(at);
    } else if (node && typeof node === 'object') {
      for (const [key, value] of Object.entries(node)) visit(value, `${at} ${key}`);
    }
  };
  for (const file of workflowFiles()) visit(yaml.parse(read(file)), file);
  assert.deepEqual(cut, []);
});
