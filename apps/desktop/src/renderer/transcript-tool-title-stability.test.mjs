// The title a tool call is first painted with is the one it keeps: while its arguments stream in, while it runs, however
// it ends, in its group, and after the session is reopened.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';

import i18n from './i18n';
import { desktopToolActivitySummary } from './transcript-tool-core.ts';
import { desktopToolActivityItemPresentation } from './transcript-tool-model.ts';

const LOCALES = new URL('./locales/', import.meta.url);
const LANGUAGES = ['en'];
for (const file of readdirSync(LOCALES).filter((name) => name.endsWith('.json'))) {
  const language = file.slice(0, -'.json'.length);
  i18n.addResourceBundle(
    language,
    'translation',
    JSON.parse(readFileSync(new URL(file, LOCALES), 'utf8')),
    true,
    false
  );
  LANGUAGES.push(language);
}

/** The arguments the core shows of a call that is not committed yet (mixdog-agent `tool_args_preview.rs` `subject_of`);
 *  a tool not named here shows its name alone. */
const PREVIEWED = {
  read: ['file_path', 'path'],
  view_image: ['path'],
  write: ['file_path'],
  edit: ['file_path'],
  list: ['path'],
  grep: ['pattern', 'path', 'glob'],
  glob: ['pattern', 'path'],
  find: ['query', 'path'],
  shell: ['command'],
  agent: ['action', 'type'],
  task: ['action', 'type', 'task_id'],
};
const previewOf = (name, args) => {
  if (name === 'call_tool') return { name: args.name, arguments: previewOf(args.name, args.arguments) };
  return Object.fromEntries(
    (PREVIEWED[name] ?? []).filter((key) => typeof args[key] === 'string').map((key) => [key, args[key]])
  );
};
/** Calls the core holds back until their arguments ended (`observer.rs` `provisional_tool_item`), and rows that never
 *  stand without them: a skill's shows once it ran, a retired tool's comes from an old transcript. */
const HELD_UNTIL_READ = new Set(['task', 'agent', 'call_tool']);
const HELD_UNTIL_RUN = new Set(['skill', 'git', 'git_stage', 'fetch', 'cwd']);

const patch = (...lines) => ({ patch: ['*** Begin Patch', ...lines, '*** End Patch'].join('\n') });
const TWO = ['a', 'b'];
const CALLS = {
  code_graph: [
    ...['name_search', 'definition', 'references', 'callers', 'callees', 'find_symbol', 'symbol_search', 'search'].map(
      (mode) => ({ mode, symbols: TWO })
    ),
    ...['outline', 'overview', 'imports', 'importers', 'impact', 'dependents', 'related', 'symbols'].map((mode) => ({
      mode,
      files: 'src/a.ts',
    })),
    { mode: 'refresh' },
  ],
  read: [{ file_path: 'src/a.ts' }, { file_path: ['src/a.ts', 'src/b.ts'] }],
  view_image: [{ path: 'a.png' }],
  grep: [{ pattern: 'x', path: 'src' }, { pattern: TWO }],
  glob: [{ pattern: '*.ts' }, { pattern: TWO }],
  find: [{ query: 'x' }, { query: TWO }],
  list: [{ path: 'src' }, { path: TWO }],
  explore: [{ query: 'q' }, { query: ['q1', 'q2', 'q3'] }],
  edit: [
    { file_path: 'a.ts', old_string: 'x', new_string: 'y' },
    { file_path: 'a.ts', old_string: '', new_string: 'y' },
    { file_path: 'a.ts', edits: [{ lines: [1, 2], text: 'z' }] },
    { file_path: 'a.ts', op: 'overwrite', new_string: 'y' },
    { file_path: 'a.ts', op: 'move', to: 'b.ts' },
    { file_path: 'a.ts', op: 'delete' },
  ],
  write: [{ file_path: 'n.ts', content: 'x' }],
  apply_patch: [
    patch('*** Update File: a.ts', '@@', '-a', '+b'),
    patch('*** Add File: n.ts', '+x'),
    patch('*** Delete File: o.ts'),
    patch('*** Add File: n.ts', '+x', '*** Delete File: o.ts'),
    { ...patch('*** Update File: a.ts', '@@', '-a', '+b'), dry_run: true },
  ],
  shell: [{ command: 'npm test' }, { command: 'npm run dev', background: true }],
  git: [
    { command: 'git status' },
    { action: 'stage', change_ids: TWO },
    { action: 'worktree', worktree_action: 'add' },
  ],
  git_stage: [{ change_ids: ['a'] }],
  fetch: [{ messages: 'm1' }],
  worktree: [{ action: 'list' }, { action: 'snapshot' }],
  github: [{ action: 'pr.create', title: 'T' }, { action: 'issue.list' }],
  task: ['status', 'read', 'list', 'cancel'].map((action) => ({ action, task_id: 't1' })),
  agent: [
    { type: 'spawn', agent: 'worker', prompt: 'p' },
    ...['send', 'read', 'status', 'list', 'cancel', 'close', 'cleanup', 'integrate'].flatMap((action) => [
      { type: action, tag: 'w' },
      { action, tag: 'w' },
    ]),
  ],
  web_search: [{ query: 'x' }, { query: TWO }],
  web_fetch: [{ url: 'https://a.example' }, { url: ['https://a.example', 'https://b.example'] }],
  browser: [
    { action: 'navigate', url: 'https://a.example' },
    { action: 'click', input: { ref: 'e1' } },
  ],
  browser_devtools: [{ action: 'cookies', operation: 'clear' }],
  computer: [{ action: 'act' }, { action: 'list', input: { kind: 'windows' } }],
  office: ['describe', 'render', 'author', 'batch', 'finalize'].map((action) => ({ action, path: 'a.docx' })),
  visualize: ['open', 'check', 'capture', 'close'].map((action) => ({ action, input: { tab: 'v1' } })),
  media: [
    { action: 'generate', kind: 'image', path: 'a.png' },
    { action: 'generate', kind: 'video' },
    { action: 'generate_image' },
    ...['status', 'list', 'cancel'].map((action) => ({ action, job: 'j1' })),
  ],
  memory: ['add', 'edit', 'delete', 'list'].map((op) => ({ op, summary: 's' })),
  recall: [{ query: 'x' }, { id: ['1', '2'] }],
  session: [
    { action: 'create', title: 'T' },
    { action: 'set-project', path: 'C:/repo' },
    ...['send', 'report', 'status', 'read', 'rename', 'close', 'fork', 'list-projects', 'list-worktrees'].map(
      (action) => ({ action, prompt: 'p' })
    ),
  ],
  cwd: [{ action: 'set', path: 'C:/repo' }, { action: 'list' }],
  setup: ['status', 'set_route', 'save_automation', 'remove_plugin', 'cancel_quota_resume'].map((action) => ({
    action,
  })),
  terminal: [{ action: 'run', command: 'npm run dev' }, { action: 'read', tab: '2' }, { action: 'list' }],
  tidy: [
    { action: 'fix', apply: true },
    ...['fix', 'scan', 'check', 'install', 'rules', 'results'].map((action) => ({ action, paths: ['src'] })),
  ],
  todo: [{ op: 'set', items: TWO }, { op: 'view' }],
  goal: [{ action: 'create', objective: 'o' }, { action: 'status' }],
  load_tool: [{ names: TWO }, { query: 'browser' }],
  skill: [{ name: 'pdf' }],
  ask_user: [{ questions: [{ question: 'Q?' }] }],
  handoff_user: [{ handoff: { kind: 'takeover', surface: 'browser' } }],
  react: [{ emoji: '👍' }],
  list_mcp_resources: [{ server: 's' }],
  read_mcp_resource: [{ uri: 'mcp://x' }],
  mcp__gmail__search_emails: [{ query: 'from:boss' }],
  some_plugin_tool: [{ path: 'a', mode: 'b' }],
  call_tool: [
    { name: 'code_graph', arguments: { mode: 'definition', symbols: 'run' } },
    { name: 'media', arguments: { action: 'generate', kind: 'image' } },
    { name: 'mcp__gmail__search_emails', arguments: { query: 'x' } },
    { name: 'agent', arguments: { action: 'cancel', tag: 'w' } },
  ],
};

const BACKGROUND = 'background task\ntask_id: job_1\nstatus: running\nsurface: shell\n\n';
const DESCRIBED = JSON.stringify({ entries: [{ name: 'a', complete: true, document: {} }], missing: [], blocked: [] });
const UNKNOWN = '[status: outcome-unknown]\nNo result was saved before the restart.';

/** Every row one call is drawn as, in order, by the name of its stage. */
function stages(name, args) {
  const row = (extra) => ({ kind: 'tool', id: 'c1', name, args, startedAt: 1, ...extra });
  const ended = (result, extra = {}) => row({ result, completedAt: 2, ...extra });
  const preview = previewOf(name, args);
  const uncommitted = { args: preview, provisional: true };
  const started = !HELD_UNTIL_READ.has(name) && !HELD_UNTIL_RUN.has(name);
  return {
    ...(started && {
      'name only': row({ args: {}, provisional: true, inputStreaming: true }),
      'arguments streaming': row({ ...uncommitted, inputStreaming: true }),
    }),
    ...(!HELD_UNTIL_RUN.has(name) && { 'arguments read': row({ ...uncommitted, inputReadyAt: 1 }) }),
    running: row({}),
    // A task call runs nothing in the background itself: such a block in its result tells of the call it asks about.
    ...(name !== 'task' && { 'in the background': ended(BACKGROUND) }),
    finished: ended(name === 'load_tool' ? DESCRIBED : 'ok'),
    failed: ended('Error: boom', { isError: true, callErrorCount: 1 }),
    'cancelled by the user': ended('Cancelled', { isError: true }),
    'stopped with its turn': row({ stopped: true, completedAt: 2 }),
    'outcome unknown': ended(UNKNOWN, { isError: true }),
    'member of a card': ended('ok', { result: undefined, rawResult: 'ok' }),
    reopened: JSON.parse(JSON.stringify(ended('ok', { count: 1, completedCount: 1 }))),
  };
}

/** The endings a counted noun takes, `[one, many]`; a word with any other new ending is another word or tense. */
const PLURALS = {
  en: [
    ['', 's'],
    ['y', 'ies'],
  ],
  de: [
    ['', 'n'],
    ['', 'en'],
    ['', 'e'],
    ['', 'se'],
  ],
  es: [
    ['', 's'],
    ['ón', 'ones'],
  ],
  fr: [['', 's']],
  it: [
    ['o', 'i'],
    ['io', 'i'],
    ['a', 'e'],
    ['e', 'i'],
  ],
  'pt-BR': [
    ['', 's'],
    ['ão', 'ões'],
    ['m', 'ns'],
  ],
  ru: [
    ['', 'а'],
    ['', 'ов'],
    ['', 'ы'],
    ['а', 'ов'],
    ['и', 'ей'],
    ['ы', ''],
    ['у', 'ы'],
    ['у', ''],
    ['е', 'я'],
    ['е', 'й'],
    ['ом', 'ами'],
  ],
};
/** A group line's words without its figures: a count may join the line or change in it, the words stay. Japanese and
 *  Chinese put no space between words, and a Romance count takes the place of the article, its preposition with it. */
const ARTICLES = {
  es: /^(?:una?|del?|a)$/,
  fr: /^(?:l[ea]?s?|une?|d[eu]?)$/,
  it: /^(?:un[ao]?|ad?|di|dell[ao]?)$/,
  'pt-BR': /^(?:uma?|d[eo]|a)$/,
};
function words(line, language) {
  const text = line.toLowerCase().replace(/[\d×:()]+/g, ' ');
  if (language === 'ja' || language.startsWith('zh')) return [...text.replace(/\s+/g, '')];
  return text.split(/[\s'’]+/).filter((word) => word && !ARTICLES[language]?.test(word));
}
function keepsWords(first, later, language) {
  const kept = words(later, language);
  const same = (word, other) =>
    word === other ||
    (PLURALS[language] ?? []).some(
      ([one, many]) => word.endsWith(one) && other === word.slice(0, word.length - one.length) + many
    );
  let at = 0;
  for (const word of words(first, language)) {
    const found = kept.slice(at).findIndex((other) => same(word, other));
    if (found < 0) return false;
    at += found + 1;
  }
  return true;
}
/** The group line of `count` calls that read alike. */
const counted = (item, count) =>
  desktopToolActivitySummary(Array.from({ length: count }, (_, at) => ({ ...item, id: `c${at}` })));
const REPORT = {
  kind: 'tool',
  name: 'agent',
  args: { type: 'result', agent: 'worker' },
  result: 'Done.',
  completedAt: 2,
};

test('a call keeps its first title, icon and group line at every stage, for every tool and mode, in every language', async () => {
  const changed = new Set();
  try {
    for (const language of LANGUAGES) {
      await i18n.changeLanguage(language);
      for (const count of [2, 5]) {
        const [first, later] = [counted(REPORT, 1), counted(REPORT, count)];
        if (!keepsWords(first, later, language)) changed.add(`${language} report: line "${first}" -> "${later}"`);
      }
      for (const [name, calls] of Object.entries(CALLS)) {
        for (const args of calls) {
          let first;
          for (const [stage, item] of Object.entries(stages(name, args))) {
            const { title, verb, category } = desktopToolActivityItemPresentation(item);
            const line = desktopToolActivitySummary([item]);
            const card = desktopToolActivitySummary([{ kind: 'tool', id: 'g', aggregate: true, toolMembers: [item] }]);
            const drawn = { title, verb, category, line };
            assert.ok(title && verb && category && line, `${language} ${name}: a row is never nameless (${stage})`);
            assert.equal(card, line, `${language} ${name}: a card's member reads as the call does (${stage})`);
            first ??= drawn;
            const call = `${language} ${name} ${JSON.stringify(args)}`;
            for (const part of ['title', 'verb', 'category']) {
              if (drawn[part] !== first[part])
                changed.add(`${call}: ${part} "${first[part]}" -> "${drawn[part]}" (${stage})`);
            }
            for (const later of [line, counted(item, 2), counted(item, 5)]) {
              if (!keepsWords(first.line, later, language))
                changed.add(`${call}: line "${first.line}" -> "${later}" (${stage})`);
            }
          }
        }
      }
    }
  } finally {
    await i18n.changeLanguage('en');
  }
  assert.equal([...changed].join('\n'), '');
});
