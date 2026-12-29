#!/usr/bin/env node
// The lists of the user guide (docs/guide, shown at https://mixdog.ai/docs/) that come from the app itself: keyboard
// shortcuts, built-in features and skills, connectors, the command line and benchmark runs. Each stands in a page between
// <!-- list:<name> --> and <!-- /list -->; everything around it is written by hand. Words the app does not have, or has only in
// a form that is unclear in a list, are in docs/guide/words.json.
// Usage: node scripts/docs-guide.mjs   (rewrites the lists; docs-guide.test.mjs fails while one is out of date)
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { CONNECTOR_CATALOG } from '../apps/desktop/src/shared/core-src/runtime/shared/connector-catalog.mjs';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const read = (file) => readFileSync(join(root, file), 'utf8').replace(/\r\n/g, '\n');
const RENDERER = 'apps/desktop/src/renderer';
export const GUIDE = 'docs/guide';
export const GUIDE_LANGUAGES = ['en', 'ko'];

const flatten = (value, out = {}) => {
  for (const [key, entry] of Object.entries(value)) {
    if (typeof entry === 'object') flatten(entry, out);
    else out[key] = entry;
  }
  return out;
};
const korean = flatten(JSON.parse(read(`${RENDERER}/locales/ko.json`)));
const words = JSON.parse(read(`${GUIDE}/words.json`));

/** The app's own words, as its English and Korean screens show them, unless words.json has clearer Korean for this list. */
function app(lang, english, list) {
  if (lang === 'en') return english;
  const said = words[list]?.[english] ?? korean[english];
  if (!said) throw new Error(`docs-guide: ko.json has no "${english}"`);
  return said;
}

/** Words of docs/guide/words.json; `source` is what the app says now, so a changed app asks for new words. */
function own(lang, kind, id, source) {
  const entry = words[kind]?.[id];
  if (!entry || entry.source !== source) {
    throw new Error(`docs-guide: words.json ${kind} needs "${id}"${source ? `: ${JSON.stringify(source)}` : ''}`);
  }
  return entry[lang];
}

const table = (head, rows) => [head, head.map(() => '---'), ...rows].map((row) => `| ${row.join(' | ')} |`).join('\n');
const HEAD = {
  action: { en: 'Action', ko: '동작' },
  keys: { en: 'Keys', ko: '키' },
  skill: { en: 'Skill', ko: '스킬' },
  feature: { en: 'Feature', ko: '기능' },
  does: { en: 'What it does', ko: '하는 일' },
  service: { en: 'Service', ko: '서비스' },
  signIn: { en: 'How to connect', ko: '연결 방법' },
  option: { en: 'Option', ko: '옵션' },
  command: { en: 'Command', ko: '명령' },
  date: { en: 'Date', ko: '날짜' },
  model: { en: 'Model', ko: '모델' },
  harness: { en: 'Harness', ko: '하네스' },
  solved: { en: 'Solved', ko: '성공' },
  attempts: { en: 'Runs per task', ko: '작업당 실행' },
};
const head = (lang, ...names) => names.map((name) => HEAD[name][lang]);

const QUOTED = String.raw`'(?:[^'\\]|\\.)*'`;
const strings = (source) =>
  [...source.matchAll(new RegExp(QUOTED, 'g'))].map(([text]) => text.slice(1, -1).replace(/\\(.)/g, '$1'));

function shortcutGroups() {
  const source = read(`${RENDERER}/app-workspace-shortcuts.ts`);
  const list = source.slice(source.indexOf('WORKSPACE_SHORTCUT_SPECS: readonly'));
  const specs = [
    ...list.matchAll(
      new RegExp(String.raw`group: (${QUOTED}),\s*keys: \[((?:\s*${QUOTED},?)+)\s*\],\s*label: (${QUOTED})`, 'g')
    ),
  ].map(([, group, keys, label]) => ({ group: strings(group)[0], row: [strings(keys), strings(label)[0]] }));
  if (!specs.length || specs.length !== list.match(/^ {4}id: '/gm)?.length) {
    throw new Error('docs-guide: cannot read WORKSPACE_SHORTCUT_SPECS');
  }
  const split = source.match(
    new RegExp(String.raw`PANE_SPLIT_SHORTCUT = \{\s*keys: \[(${QUOTED})\][^,]*,\s*label: (${QUOTED})`)
  );

  const panel = read(`${RENDERER}/settings/capability-panels.tsx`);
  const from = panel.indexOf('> = [', panel.indexOf('SHORTCUT_GROUPS')) + 5;
  const groups = [];
  const token = new RegExp(
    String.raw`\.\.\.workspaceShortcutRows\((${QUOTED})\)|\[(PANE_SPLIT_SHORTCUT)\.keys, PANE_SPLIT_SHORTCUT\.label\]|\[\s*\[((?:${QUOTED},?\s*)+)\],\s*(${QUOTED}),?\s*\]|\[\s*(${QUOTED}),\s*\[`,
    'g'
  );
  const rest = panel.slice(from, panel.indexOf('\n];', from)).replace(token, (_, shared, pane, keys, label, title) => {
    if (title) groups.push([strings(title)[0], []]);
    else if (shared) groups.at(-1)[1].push(...specs.filter((s) => s.group === strings(shared)[0]).map((s) => s.row));
    else if (pane) groups.at(-1)[1].push([strings(split[1]), strings(split[2])[0]]);
    else groups.at(-1)[1].push([strings(keys), strings(label)[0]]);
    return '';
  });
  if (/[^\s,[\]]/.test(rest))
    throw new Error(`docs-guide: cannot read SHORTCUT_GROUPS near ${rest.trim().slice(0, 80)}`);
  return groups;
}

function skillRows(lang) {
  const source = read(`${RENDERER}/skill-presentation.ts`);
  const described = new Map(
    [...source.matchAll(new RegExp(String.raw`^ {2}'?([\w-]+)'?: \(\) => t\((${QUOTED})\)`, 'gm'))].map(
      ([, id, text]) => [id, strings(text)[0]]
    )
  );
  return readdirSync(join(root, 'src/defaults/skills'), { withFileTypes: true })
    .filter((entry) => entry.isDirectory())
    .map(({ name }) => {
      if (!described.has(name)) throw new Error(`docs-guide: skill-presentation.ts does not describe ${name}`);
      return [`\`${name}\``, app(lang, described.get(name), 'skills')];
    });
}

function featureRows(lang) {
  const source = read(`${RENDERER}/settings/built-in-feature-registry.ts`);
  const rows = [
    ...source.matchAll(new RegExp(String.raw`id: ${QUOTED},\s*title: (${QUOTED}),\s*description:\s*(${QUOTED})`, 'g')),
  ].map(([, title, text]) => [`**${app(lang, strings(title)[0])}**`, app(lang, strings(text)[0])]);
  if (!rows.length || rows.length !== source.match(/^ {4}id: '/gm)?.length) {
    throw new Error('docs-guide: cannot read built-in-feature-registry.ts');
  }
  return rows;
}

function connectorRows(lang) {
  const way = ({ backend, appPasswordOnly }) => {
    if (appPasswordOnly) return 'app-password';
    if (backend.kind === 'oauth') return 'sign-in';
    return backend.command ? 'connection-string' : 'api-key';
  };
  return CONNECTOR_CATALOG.map((entry) => [
    entry.name,
    own(lang, 'connectors', entry.id),
    own(lang, 'connect', way(entry)),
  ]);
}

function helpRows(lang, title) {
  const help = read('native/core/crates/mixdog-launch/src/help.txt');
  const section = help.slice(help.indexOf(`${title}:\n`)).split('\n\n')[0];
  return section
    .split('\n')
    .slice(1)
    .map((line) => {
      const [, name, text] = line.match(/^ {2}(\S.*?) {2,}(\S.*)$/);
      const said = own(lang, 'cli', name, text);
      return [`\`${name.replace(/\|/g, '\\|')}\``, said[0].toUpperCase() + said.slice(1)];
    });
}

function runRows(lang) {
  const runs = JSON.parse(read('benchmarks/terminal-bench-2.1/records/index.json'));
  return runs
    .toSorted(
      (a, b) =>
        b.date.localeCompare(a.date) ||
        a.model.localeCompare(b.model) ||
        Number(b.harness === 'mixdog') - Number(a.harness === 'mixdog')
    )
    .map((run) => [
      `[${run.date}](https://github.com/tribgames/mixdog/tree/main/benchmarks/terminal-bench-2.1/records/${run.path})`,
      own(lang, 'names', run.model),
      own(lang, 'names', run.harness),
      run.score.replace('/', ' / '),
      String(run.k),
    ]);
}

const LISTS = {
  shortcuts: (lang) =>
    shortcutGroups()
      .map(([title, rows]) => {
        const or = lang === 'ko' ? ' 또는 ' : ' or ';
        const lines = rows.map(([keys, label]) => [
          app(lang, label, 'shortcuts'),
          keys.map((key) => `<kbd>${key.replace(/\\/g, '\\\\')}</kbd>`).join(or),
        ]);
        return `## ${app(lang, title)}\n\n${table(head(lang, 'action', 'keys'), lines)}`;
      })
      .join('\n\n'),
  features: (lang) => table(head(lang, 'feature', 'does'), featureRows(lang)),
  skills: (lang) => table(head(lang, 'skill', 'does'), skillRows(lang)),
  connectors: (lang) => table(head(lang, 'service', 'does', 'signIn'), connectorRows(lang)),
  options: (lang) => table(head(lang, 'option', 'does'), helpRows(lang, 'Options')),
  commands: (lang) => table(head(lang, 'command', 'does'), helpRows(lang, 'Slash commands (inside mixdog)')),
  runs: (lang) => table(head(lang, 'date', 'model', 'harness', 'solved', 'attempts'), runRows(lang)),
};

/** A page with its lists as they are now. */
export function fillLists(markdown, lang) {
  return markdown.replace(/<!-- list:([\w-]+) -->[\s\S]*?<!-- \/list -->/g, (_, name) => {
    if (!LISTS[name]) throw new Error(`docs-guide: no list "${name}"`);
    return `<!-- list:${name} -->\n\n${LISTS[name](lang)}\n\n<!-- /list -->`;
  });
}

export const guidePages = (lang) => readdirSync(join(root, GUIDE, lang)).filter((file) => file.endsWith('.md'));
export const readGuide = (lang, file) => read(`${GUIDE}/${lang}/${file}`);

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  for (const lang of GUIDE_LANGUAGES) {
    for (const file of guidePages(lang)) {
      const before = readGuide(lang, file);
      const after = fillLists(before, lang);
      if (after === before) continue;
      writeFileSync(join(root, GUIDE, lang, file), after);
      console.log(`${GUIDE}/${lang}/${file}`);
    }
  }
}
