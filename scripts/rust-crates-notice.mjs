#!/usr/bin/env node
// Writes LICENSES/rust-crates-NOTICE.txt: every third-party crate linked into the four native binaries, with its version,
// licence expression and copyright lines, then the licence texts those crates carry beyond MIT.txt and Apache-2.0.txt.
// Usage: node scripts/rust-crates-notice.mjs [--check]   (--check writes nothing and fails when the notice differs from
// what this would write). A licence expression it cannot parse, a licence id it does not know, a crate without a licence
// and a licence whose text no listed crate carries stop either run with the crate named. MIXDOG_CARGO, when set, is the
// command run in place of cargo (a local build gate, e.g. `powershell -NoProfile -File <build-tools>\cargo-gate.ps1`);
// nothing is compiled.
import { spawnSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const CORE = join(ROOT, 'native', 'core');
const NOTICE = join(ROOT, 'LICENSES', 'rust-crates-NOTICE.txt');
const MIT_TXT = join(ROOT, 'LICENSES', 'MIT.txt');

// The release builds of .github/workflows/mixdogd-build.yml, each resolved as one cargo invocation (features unify within
// it) for each target it ships on; the relay ships for x86_64 Linux only. Normal dependencies come from `cargo tree`, and
// build dependencies resolve from `cargo metadata` against each target triple (each release target builds natively on its
// own OS), so the notice is identical regardless of host OS.
const TARGET_CFG = {
  'x86_64-pc-windows-msvc': {
    target_arch: 'x86_64',
    target_os: 'windows',
    target_env: 'msvc',
    target_family: 'windows',
    windows: true,
    unix: false,
    target_pointer_width: '64',
    target_endian: 'little',
  },
  'aarch64-apple-darwin': {
    target_arch: 'aarch64',
    target_os: 'macos',
    target_env: '',
    target_family: 'unix',
    windows: false,
    unix: true,
    target_pointer_width: '64',
    target_endian: 'little',
  },
  'x86_64-apple-darwin': {
    target_arch: 'x86_64',
    target_os: 'macos',
    target_env: '',
    target_family: 'unix',
    windows: false,
    unix: true,
    target_pointer_width: '64',
    target_endian: 'little',
  },
  'x86_64-unknown-linux-gnu': {
    target_arch: 'x86_64',
    target_os: 'linux',
    target_env: 'gnu',
    target_family: 'unix',
    windows: false,
    unix: true,
    target_pointer_width: '64',
    target_endian: 'little',
  },
  'aarch64-unknown-linux-gnu': {
    target_arch: 'aarch64',
    target_os: 'linux',
    target_env: 'gnu',
    target_family: 'unix',
    windows: false,
    unix: true,
    target_pointer_width: '64',
    target_endian: 'little',
  },
};
const DESKTOP_TARGETS = Object.keys(TARGET_CFG);
export const BUILDS = [
  { packages: ['mixdog-cli', 'mixdog-askpass'], targets: DESKTOP_TARGETS },
  { packages: ['mixdog-entry'], targets: DESKTOP_TARGETS },
  { packages: ['mixdog-relay'], targets: ['x86_64-unknown-linux-gnu'] },
];

const RULE = '='.repeat(100);
const SKIP_DIRS = new Set([
  '.git',
  '.github',
  'bench',
  'benches',
  'doc',
  'docs',
  'examples',
  'fuzz',
  'node_modules',
  'scripts',
  'target',
  'test',
  'testdata',
  'tests',
]);
// Files crates use for licences and third-party attribution (acknowledgements, notices, third-party licence lists).
const ATTRIBUTION_FILE =
  /^(licen[cs]e|copying|copyright|notices?|patents|unlicense|acknowledge?ments?|credits|third[-_ ]?party)([-._ ][^/]*)?$/i;
const CODE_FILE = /\.(rs|c|h|js|py|sh|toml|json|ya?ml)$/i;
// Source files, whose comments carry copyright notices and at times the licence of code taken from elsewhere.
const SOURCE_FILE = /\.(rs|c|cc|cpp|h|hpp|inl|s|asm|pl)$/i;
function cargo(args) {
  // MIXDOG_CARGO is a command line (a program with its own arguments), which only a shell splits.
  const gate = process.env.MIXDOG_CARGO;
  const run = spawnSync(gate || 'cargo', args, {
    cwd: CORE,
    encoding: 'utf8',
    maxBuffer: 1 << 30,
    shell: Boolean(gate) || process.platform === 'win32',
  });
  if (run.status !== 0) throw new Error(`cargo ${args.join(' ')} failed (${run.status}):\n${run.stderr}`);
  return run.stdout;
}

/** `name version` of every package in `cargo tree --prefix none --format {p}` output. */
export function treePackages(text) {
  const out = new Set();
  for (const line of text.split(/\r?\n/)) {
    const match = /^(\S+) v(\S+)/.exec(line);
    if (match) out.add(`${match[1]} ${match[2]}`);
  }
  return out;
}

/** Whether a Cargo dependency target spec (null, a target triple, or a `cfg(...)` expression) matches `target`. */
export function matchesTarget(spec, target) {
  const info = TARGET_CFG[target];
  if (!info) throw new Error(`unknown target triple ${target}`);
  if (!spec) return true;
  if (!spec.startsWith('cfg(')) return spec === target;
  const tokens = spec.match(/\(|\)|,|[^\s(),=]+|=|"[^"]*"/g) ?? [];
  let at = 0;
  const fail = (why) => {
    throw new Error(`${why} at token ${at + 1} of target cfg "${spec}"`);
  };
  const expr = () => {
    const name = tokens[at++];
    if (!name || ['(', ')', ',', '='].includes(name)) fail('cfg predicate expected');
    if (tokens[at] === '(') {
      at += 1;
      const args = [];
      if (tokens[at] !== ')') {
        args.push(expr());
        while (tokens[at] === ',') {
          at += 1;
          if (tokens[at] !== ')') args.push(expr());
        }
      }
      if (tokens[at] !== ')') fail('unclosed parenthesis');
      at += 1;
      if (name === 'cfg') {
        if (args.length !== 1) fail('cfg() expects one predicate');
        return args[0];
      }
      if (name === 'all') return args.every(Boolean);
      if (name === 'any') return args.some(Boolean);
      if (name === 'not') {
        if (args.length !== 1) fail('not() expects one predicate');
        return !args[0];
      }
      fail(`unknown cfg combinator ${name}`);
    }
    if (tokens[at] === '=') {
      at += 1;
      const raw = tokens[at++];
      if (!raw?.startsWith('"') || !raw.endsWith('"')) fail('quoted cfg value expected');
      return info[name] === raw.slice(1, -1);
    }
    return Boolean(info[name]);
  };
  const result = expr();
  if (at < tokens.length) fail(`unexpected ${tokens[at]}`);
  return result;
}

/**
 * `name version` of every build dependency (and its transitive normal and build dependencies) reachable from
 * `normalNames` in `metadata.resolve` when `target` is the build host.
 */
export function buildDependencies(metadata, normalNames, target) {
  const byId = new Map(metadata.packages.map((pkg) => [pkg.id, pkg]));
  const byKey = new Map(metadata.packages.map((pkg) => [`${pkg.name} ${pkg.version}`, pkg]));
  const nodes = new Map(metadata.resolve.nodes.map((node) => [node.id, node]));
  const out = new Set();
  const seen = new Set();
  const visit = (id) => {
    if (seen.has(id)) return;
    seen.add(id);
    const pkg = byId.get(id);
    if (!pkg) return;
    out.add(`${pkg.name} ${pkg.version}`);
    const node = nodes.get(id);
    if (!node) return;
    for (const dep of node.deps) {
      if (dep.dep_kinds.some((dk) => (dk.kind === null || dk.kind === 'build') && matchesTarget(dk.target, target))) {
        visit(dep.pkg);
      }
    }
  };
  for (const key of normalNames) {
    const pkg = byKey.get(key);
    if (!pkg) continue;
    const node = nodes.get(pkg.id);
    if (!node) continue;
    for (const dep of node.deps) {
      if (dep.dep_kinds.some((dk) => dk.kind === 'build' && matchesTarget(dk.target, target))) {
        visit(dep.pkg);
      }
    }
  }
  return out;
}

const order = (x, y) => (x < y ? -1 : x > y ? 1 : 0);

/** By name, then by version as text. */
export function compareCrates(a, b) {
  return order(a.name, b.name) || order(a.version, b.version);
}

/** The third-party packages of `metadata` the trees name: registry crates and the copies under native/core/vendor. */
export function shippedPackages(metadata, names) {
  const vendor = join(metadata.workspace_root, 'vendor') + sep;
  const byKey = new Map();
  for (const pkg of metadata.packages) {
    const key = `${pkg.name} ${pkg.version}`;
    if (!names.has(key)) continue;
    if (byKey.has(key)) throw new Error(`two packages are ${key}`);
    byKey.set(key, pkg);
  }
  const missing = [...names].filter((key) => !byKey.has(key));
  if (missing.length) throw new Error(`cargo metadata lacks ${missing.join(', ')}`);
  return [...byKey.values()]
    .filter((pkg) => pkg.source || resolve(pkg.manifest_path).startsWith(vendor))
    .sort(compareCrates);
}

// The licence ids the notice handles; classify names texts by the same ids.
const LICENCE_IDS = new Set([
  '0BSD',
  'Apache-2.0',
  'BSD-1-Clause',
  'BSD-2-Clause',
  'BSD-3-Clause',
  'BSL-1.0',
  'CC0-1.0',
  'CDLA-Permissive-2.0',
  'IJG',
  'ISC',
  'MIT',
  'MIT-0',
  'MPL-2.0',
  'Unicode-3.0',
  'Unicode-DFS-2016',
  'Unlicense',
  'WTFPL',
  'Zlib',
]);
const EXCEPTIONS = new Set(['LLVM-exception']);

/** Parses a whole SPDX expression (with `/` read as OR) into a tree of { op, args } and licence ids; throws on anything else. */
export function parseExpression(text) {
  const tokens = text.replace(/\//g, ' OR ').match(/\(|\)|[^\s()]+/g) ?? [];
  if (!tokens.length) throw new Error('empty licence expression');
  let at = 0;
  const fail = (why) => {
    throw new Error(`${why} at token ${at + 1} of licence expression "${text}"`);
  };
  const primary = () => {
    if (tokens[at] === '(') {
      at += 1;
      const inner = or();
      if (tokens[at] !== ')') fail('unclosed parenthesis');
      at += 1;
      return inner;
    }
    const id = tokens[at];
    if (id === undefined || ['(', ')', 'AND', 'OR', 'WITH'].includes(id)) fail('licence id expected');
    if (!LICENCE_IDS.has(id)) fail(`unknown licence id ${id}`);
    at += 1;
    if (tokens[at] !== 'WITH') return id;
    const exception = tokens[at + 1];
    if (!EXCEPTIONS.has(exception)) fail(`unknown licence exception ${exception}`);
    at += 2;
    return `${id} WITH ${exception}`;
  };
  const and = () => {
    const args = [primary()];
    while (tokens[at] === 'AND') {
      at += 1;
      args.push(primary());
    }
    return args.length === 1 ? args[0] : { op: 'AND', args };
  };
  const or = () => {
    const args = [and()];
    while (tokens[at] === 'OR') {
      at += 1;
      args.push(and());
    }
    return args.length === 1 ? args[0] : { op: 'OR', args };
  };
  const tree = or();
  if (at < tokens.length) fail(`unexpected ${tokens[at]}`);
  return tree;
}

const idsOf = (node) => (typeof node === 'string' ? [node] : node.args.flatMap(idsOf));

/**
 * The licences Mixdog takes from `expression` and those it declines: every term of an AND, and of an OR the MIT
 * alternative if there is one, else Apache-2.0, else the first.
 */
export function chooseLicences(expression) {
  const taken = new Set();
  const walk = (node) => {
    if (typeof node === 'string') return taken.add(node);
    if (node.op === 'AND') return node.args.forEach(walk);
    const pick =
      node.args.find((arg) => arg === 'MIT') ??
      node.args.find((arg) => idsOf(arg).includes('MIT')) ??
      node.args.find((arg) => arg === 'Apache-2.0') ??
      node.args[0];
    walk(pick);
  };
  const tree = parseExpression(expression);
  walk(tree);
  const declined = new Set(idsOf(tree).filter((id) => !taken.has(id)));
  return { taken, declined };
}

const FAMILIES = [
  ['MPL-2.0', /Mozilla Public License,? Version 2\.0/i],
  ['GPL', /GNU GENERAL PUBLIC LICENSE/],
  [
    'Apache-2.0',
    /Apache License[\s,]*Version 2\.0, January 2004|Licensed under the Apache License, Version 2\.0 \(the "License"\)/i,
  ],
  ['LLVM-exception', /LLVM Exceptions to the Apache 2\.0 License/i],
  ['Unicode-3.0', /UNICODE LICENSE V3/i],
  ['Unicode-DFS-2016', /UNICODE, INC\. LICENSE AGREEMENT|Unicode Terms of Use/i],
  ['CDLA-Permissive-2.0', /Community Data License Agreement/i],
  ['CC0-1.0', /Creative Commons Legal Code|CC0 1\.0 Universal/i],
  ['Unlicense', /This is free and unencumbered software released into the public domain/i],
  ['BSL-1.0', /Boost Software License/i],
  ['IJG', /based in part on the work of the Independent JPEG Group/i],
  ['MIT-0', /MIT No Attribution/i],
  // Sun's fdlibm notice, which libm-derived code carries in its comments.
  [
    'fdlibm',
    /Permission\s+to\s+use,\s+copy,\s+modify,\s+and\s+distribute\s+this\s+software\s+is\s+freely\s+granted,\s+provided\s+that\s+this\s+notice\s+is\s+preserved/i,
  ],
  [
    'MIT',
    /Permission is hereby granted, free of charge, to any\s+person obtaining a copy\s+of this software and associated\s+documentation files/i,
  ],
  ['BSD', /Redistribution and use in source and binary forms/i],
  ['Zlib', /This software is provided ['‘]as-is['’]/i],
  [
    'ISC',
    /Permission to use, copy, modify, and\/or distribute this software for\s+any\s+purpose[\s\S]*provided that the above\s+copyright notice/i,
  ],
  ['0BSD', /Permission to use, copy, modify, and\/or distribute this software for\s+any\s+purpose/i],
];
const APACHE_FULL_TEXT = /Apache License[\s,]*Version 2\.0, January 2004/i;
// A short notice that names the licences a crate is offered under and points at their files.
const POINTER = /dual[- ]licensed|at\s+your\s+option|either\s+licen[cs]e/i;

/** The BSD licence a text with the BSD redistribution terms is, by the clauses it carries. */
function bsdClauses(text) {
  if (/Neither the name|endorse or promote/i.test(text)) return 'BSD-3-Clause';
  return /Redistributions in binary form/i.test(text) ? 'BSD-2-Clause' : 'BSD-1-Clause';
}

/** The licences whose terms a text carries, as SPDX ids (and GPL, fdlibm): none for a notice that is no licence. */
export function classify(text) {
  // Terms wrapped at any width, or with comment marks removed, read the same.
  const flat = text.replace(/\s+/g, ' ');
  const found = FAMILIES.filter(([, test]) => test.test(flat)).map(([family]) =>
    family === 'BSD' ? bsdClauses(flat) : family
  );
  const drop = new Set([...(found.includes('MIT-0') ? ['MIT'] : []), ...(found.includes('ISC') ? ['0BSD'] : [])]);
  const families = found.filter((family) => !drop.has(family));
  return !families.length && text.length < 2000 && POINTER.test(text) ? ['pointer'] : families;
}

/** The licence an SPDX id names, without its exception. */
export function familyOf(id) {
  return id.split(' WITH ')[0];
}

const COPYRIGHT_LINE =
  /^(copyright\s*(\(c\)|©|\d|and permission notice)|copyright\b.*\b(19|20)\d\d\b|\(c\)\s*((19|20)\d\d|copyright)|©|\S+ is copyright\b)/i;
// A holder without a year ("Copyright Mozilla Foundation"); licence prose never starts a line this way.
const COPYRIGHT_HOLDER = /^Copyright [A-Z][\w-]*( [A-Z][\w.,-]*)*$/;
const PLACEHOLDER = /\[yyyy\]|\{yyyy\}|<year>|\[name of copyright owner\]|\{name of copyright owner\}/i;
// Licence files and source headers written as comments.
const COMMENT = /^((#+|\/\/[/!]*|\/?\*+|;+)\s*)+/;

const isCopyright = (line) => {
  const bare = line.trim().replace(COMMENT, '');
  return (COPYRIGHT_LINE.test(bare) || COPYRIGHT_HOLDER.test(bare)) && !PLACEHOLDER.test(bare);
};

/** The copyright lines of a licence file, trimmed of space and comment marks, in order. */
export function copyrightLines(text) {
  return text
    .split(/\r?\n/)
    .filter(isCopyright)
    .map((line) => line.trim().replace(COMMENT, ''));
}

/** A text's words without its copyright lines or a bare MIT title: two crates share a text when these are equal. */
export function textKey(text) {
  return text
    .split(/\r?\n/)
    .filter((line) => !isCopyright(line) && !/^\s*(the )?mit license( \(mit\))?\s*$/i.test(line))
    .join(' ')
    .replace(/\s+/g, ' ')
    .trim();
}

function walkFiles(dir, rel, test, out) {
  const entries = readdirSync(dir, { withFileTypes: true }).sort((a, b) => (a.name < b.name ? -1 : 1));
  for (const entry of entries) {
    if (entry.isFile() && test(entry.name)) out.push(rel ? `${rel}/${entry.name}` : entry.name);
  }
  for (const entry of entries) {
    if (entry.isDirectory() && !SKIP_DIRS.has(entry.name)) {
      walkFiles(join(dir, entry.name), rel ? `${rel}/${entry.name}` : entry.name, test, out);
    }
  }
  return out;
}

const SCRIPT_SOURCE = /\.(pl|s|asm)$/i;
const TERMS_START =
  /Redistribution and use in source and binary forms|Permission is hereby granted|Permission to use, copy, modify|This software is provided ['‘]as-is['’]/i;
const TERMS_END = /SUCH DAMAGE\.|THE SOFTWARE\.|THIS SOFTWARE\.|source distribution\.|notice is preserved\./gi;

/**
 * The key of a licence comment in a source file: the words of its licence terms alone, so that comments that wrap the
 * same terms in different titles and remarks share one text.
 */
export function termsKey(comment) {
  const key = textKey(comment);
  const start = key.search(TERMS_START);
  const ends = [...key.matchAll(TERMS_END)].filter((match) => match.index > start);
  if (start < 0 || !ends.length) return key;
  const last = ends.at(-1);
  return key.slice(start, last.index + last[0].length);
}

/** A comment's lines without the marks that open, close and lead its lines, and without their common indentation. */
function commentBody(raw) {
  let lines;
  if (raw.startsWith('/*')) {
    lines = raw
      .replace(/^\/\*+!?/, '')
      .replace(/\*+\/$/, '')
      .split('\n');
    // A star that leads every line is the comment's frame; one that leads only some is a bullet of the text.
    const starred = lines
      .slice(1)
      .filter((line) => line.trim())
      .every((line) => /^\s*\*/.test(line));
    if (starred) lines = lines.map((line, index) => (index ? line.replace(/^\s*\* ?/, '') : line));
  } else lines = raw.split('\n').map((line) => line.replace(/^\s*(\/\/[/!]?|#+|;+\*?|@)/, ''));
  lines = lines.map((line) => line.trimEnd());
  const indent = Math.min(...lines.filter((l) => l.trim()).map((l) => l.match(/^\s*/)[0].length));
  return lines
    .map((line) => line.slice(Number.isFinite(indent) ? indent : 0))
    .join('\n')
    .replace(/^\n+|\n+$/g, '');
}

/**
 * The comments of a source file anywhere in it, each { line, text } with its marks removed: line and block comments of
 * C and Rust (string and character literals skipped, Rust's nested and raw forms included), `#` and `;` line comments
 * of Perl and assembly. Consecutive line comments are one comment.
 */
export function sourceComments(source, path) {
  const text = source.replace(/\r\n?/g, '\n');
  const found = [];
  const newlines = [...text.matchAll(/\n/g)].map((match) => match.index);
  const lineAt = (offset) => {
    let low = 0;
    let high = newlines.length;
    while (low < high) {
      const mid = (low + high) >> 1;
      if (newlines[mid] < offset) low = mid + 1;
      else high = mid;
    }
    return low + 1;
  };
  if (SCRIPT_SOURCE.test(path)) {
    text.split('\n').forEach((line, index) => {
      if (/^\s*(#|;|\/\/|\/\*|\*|@)/.test(line)) found.push({ line: index + 1, raw: line, single: true });
    });
  } else {
    const rust = /\.rs$/i.test(path);
    let at = 0;
    while (at < text.length) {
      const c = text[at];
      const next = text[at + 1];
      if (c === '/' && next === '/') {
        const end = text.indexOf('\n', at) < 0 ? text.length : text.indexOf('\n', at);
        found.push({ line: lineAt(at), raw: text.slice(at, end), single: true });
        at = end;
      } else if (c === '/' && next === '*') {
        let depth = 1;
        let end = at + 2;
        while (end < text.length && depth) {
          if (text.startsWith('*/', end)) {
            depth -= 1;
            end += 2;
          } else if (rust && text.startsWith('/*', end)) {
            depth += 1;
            end += 2;
          } else end += 1;
        }
        found.push({ line: lineAt(at), raw: text.slice(at, end), single: false });
        at = end;
      } else if (
        rust &&
        /[rb]/.test(c) &&
        !/\w/.test(text[at - 1] ?? '') &&
        /^(br|r)#*"/.test(text.slice(at, at + 260))
      ) {
        const open = /^(br|r)(#*)"/.exec(text.slice(at, at + 260));
        const close = text.indexOf(`"${open[2]}`, at + open[0].length);
        at = close < 0 ? text.length : close + 1 + open[2].length;
      } else if (c === '"') {
        let end = at + 1;
        while (end < text.length && text[end] !== '"') end += text[end] === '\\' ? 2 : 1;
        at = end + 1;
      } else if (c === "'") {
        const literal = /^'(\\(x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]+\}|.)|[^\\'\n])'/.exec(text.slice(at, at + 16));
        at += literal ? literal[0].length : 1;
      } else at += 1;
    }
  }
  const comments = [];
  for (const item of found) {
    const last = comments.at(-1);
    if (item.single && last?.single && last.end + 1 === item.line) {
      last.raws.push(item.raw);
      last.end = item.line;
    } else comments.push({ line: item.line, end: item.line, single: item.single, raws: [item.raw] });
  }
  return comments.map(({ line, raws }) => ({ line, text: commentBody(raws.join('\n')) }));
}

/**
 * What the comments of a crate's compiled source files carry, in path order: every copyright line, and each comment
 * that also carries licence terms (other than a pointer, the Apache-2.0 per-file notice or the GPL), as a text.
 */
export function sourceNotices(dir) {
  const copyright = [];
  const texts = [];
  for (const path of walkFiles(dir, '', (name) => SOURCE_FILE.test(name), [])) {
    const source = readFileSync(join(dir, ...path.split('/')), 'utf8');
    if (!/copyright|©/i.test(source)) continue;
    for (const comment of sourceComments(source, path)) {
      const lines = copyrightLines(comment.text);
      if (!lines.length) continue;
      copyright.push(...lines);
      const families = classify(comment.text);
      if (families.some((family) => !['Apache-2.0', 'pointer', 'GPL'].includes(family))) {
        texts.push({
          path: `${path}:${comment.line}`,
          text: comment.text,
          families,
          kept: true,
          key: termsKey(comment.text),
        });
      }
    }
  }
  return { copyright, texts };
}

/**
 * The licence and attribution files of a crate at `dir`, each marked `kept` when its text applies to Mixdog's copy: at
 * the root, those of a licence `expression` offers and Mixdog declines are not; in a folder of bundled code that carries
 * alternatives, the MIT one (else Apache-2.0, else those the crate's own terms name) is. Notices that are no licence are.
 */
export function licenceFiles(dir, expression) {
  const { taken, declined } = chooseLicences(expression);
  const declinedFamilies = new Set([...declined].map(familyOf));
  const takenFamilies = new Set([...taken].map(familyOf));
  const isAttribution = (name) => ATTRIBUTION_FILE.test(name) && !CODE_FILE.test(name);
  const files = walkFiles(dir, '', isAttribution, []).map((path) => {
    const text = readFileSync(join(dir, ...path.split('/')), 'utf8').replace(/\r\n?/g, '\n');
    return { path, text, families: classify(text) };
  });
  const byDir = Map.groupBy(files, (file) => (file.path.includes('/') ? file.path.replace(/\/[^/]*$/, '') : ''));
  for (const [folder, group] of byDir) {
    // In a folder of bundled code, files of single, different licences are alternatives of one offer.
    const alternatives = group.filter((file) => file.families.length === 1 && file.families[0] !== 'pointer');
    const offered = new Set(alternatives.map((file) => file.families[0]));
    let keep;
    if (folder === '') keep = (family) => !declinedFamilies.has(family) || takenFamilies.has(family);
    else if (offered.size < 2) keep = () => true;
    else {
      const one = ['MIT', 'Apache-2.0'].find((family) => offered.has(family));
      const own = [...offered].filter((family) => takenFamilies.has(family));
      const decide = one ? (family) => family === one : own.length ? (family) => own.includes(family) : () => true;
      keep = (family) => !offered.has(family) || decide(family);
    }
    for (const file of group) {
      file.kept = !file.families.length || file.families.some((family) => family === 'pointer' || keep(family));
    }
  }
  return files;
}

/** The MIT permission notice of LICENSES/MIT.txt, as textKey gives it. */
export function mitNoticeKey(mitTxt) {
  const at = mitTxt.indexOf('Permission is hereby granted');
  if (at < 0) throw new Error('LICENSES/MIT.txt carries no permission notice');
  return textKey(mitTxt.slice(at));
}

/**
 * A crate's entry and its texts, from its package metadata, its licence and attribution files (as licenceFiles marks
 * them) and what the comments of its compiled sources carry (as sourceNotices gives it). Copyright lines come from every
 * file, whichever alternative of an offer is taken; texts from the kept files and the licence comments.
 */
export function describeCrate(pkg, files, mitKey, source = { copyright: [], texts: [] }) {
  // The GNU licences carry the copyright of their own text, which is no notice of the crate's.
  const own = (file) =>
    copyrightLines(file.text).filter(
      (line) => !(file.families.includes('GPL') && /Free Software Foundation/.test(line))
    );
  const copyright = [...new Set([...files.flatMap(own), ...source.copyright])];
  const texts = [...files, ...source.texts]
    .filter((file) => file.kept)
    // Apache-2.0.txt stands in for a full Apache License text, not for a short notice that names it.
    .filter(
      (file) =>
        !file.families.every((family) => family === 'Apache-2.0' || family === 'pointer') ||
        !file.families.length ||
        (file.families.includes('Apache-2.0') && !APACHE_FULL_TEXT.test(file.text))
    )
    .filter((file) => !(file.families.join() === 'MIT' && (file.key ?? textKey(file.text)) === mitKey))
    .map((file) => ({
      path: file.path,
      text: file.text,
      key: file.key ?? textKey(file.text),
      families: file.families,
    }));
  return {
    name: pkg.name,
    version: pkg.version,
    license: pkg.license,
    taken: [...chooseLicences(pkg.license).taken],
    authors: pkg.authors ?? [],
    copyright,
    texts,
  };
}

/**
 * Throws, naming the crate, for a licence Mixdog takes whose own text (and that of its exception) neither MIT.txt,
 * Apache-2.0.txt nor the notice carries.
 */
export function checkTexts(crates) {
  const carried = new Set(['MIT', 'Apache-2.0', ...crates.flatMap((crate) => crate.texts.flatMap((t) => t.families))]);
  for (const crate of crates) {
    const missing = crate.taken.filter((id) => !id.split(' WITH ').every((part) => carried.has(part)));
    if (missing.length) {
      throw new Error(`${crate.name} ${crate.version}: no listed crate carries the text of ${missing.join(', ')}`);
    }
  }
}

const HEADER = `Rust crates linked into the Mixdog native binaries (mixdogd, mixdog, mixdog-askpass, mixdog-relay)
=================================================================================================

Generated by scripts/rust-crates-notice.mjs from native/core/Cargo.lock (the normal and build dependencies of those four
binaries on each Windows, macOS and Linux target they are released for; dev-dependencies and Mixdog's own crates are
left out) and each crate's own manifest, files and sources in the Cargo registry. Every crate is listed with its
version, its SPDX licence expression and the copyright lines found in its licence and attribution files (LICENSE,
COPYING, COPYRIGHT, NOTICE, PATENTS, UNLICENSE, ACKNOWLEDGEMENTS, CREDITS and THIRD-PARTY files, whichever licence of
a choice Mixdog takes) and in any comment of its source files (.rs, .c, .cc, .cpp, .h, .hpp, .inl, .s, .asm and .pl
files outside test, bench, example, doc, script and fuzz folders); a comment that also carries licence terms is
reproduced below. Where none of these carries a copyright line, the crate's manifest authors are given. Where a crate
offers a choice (OR), Mixdog takes the MIT terms if offered, else Apache-2.0, else the first licence offered, as with
ripgrep in NOTICE.md; every licence of a conjunction (AND) applies.

The MIT permission notice is in MIT.txt and the Apache License 2.0 in Apache-2.0.txt (both in this directory).
Every other licence text that a listed crate carries follows the list, verbatim from the first crate that ships it;
the crates sharing a text are named in its heading, and their copyright lines are in the list.
`;

/** The notice for `crates` (as describeCrate gives them, sorted). */
export function renderNotice(crates) {
  const lines = [HEADER, '## Crates', ''];
  for (const crate of crates) {
    lines.push(`${crate.name} ${crate.version} [${crate.license}]`);
    if (crate.copyright.length) for (const line of crate.copyright) lines.push(`    ${line}`);
    else {
      const why = 'no copyright line in its licence or attribution files or in the comments of its source files';
      lines.push(
        crate.authors.length ? `    (${why}) authors: ${crate.authors.join('; ')}` : `    (${why}; no authors listed)`
      );
    }
  }
  lines.push('', '## Licence texts', '');
  const shared = new Map();
  for (const crate of crates) {
    for (const text of crate.texts) {
      const entry = shared.get(text.key) ?? { first: { crate, text }, crates: [] };
      const label = `${crate.name} ${crate.version}`;
      if (!entry.crates.includes(label)) entry.crates.push(label);
      shared.set(text.key, entry);
    }
  }
  let n = 0;
  for (const { first, crates: sharers } of shared.values()) {
    n += 1;
    lines.push(
      RULE,
      `Text ${n}: ${first.text.path} of ${first.crate.name} ${first.crate.version}`,
      `Shared (apart from copyright lines) by: ${sharers.join(', ')}`,
      RULE,
      '',
      first.text.text.replace(/\s+$/, '').replace(/^\n+/, ''),
      ''
    );
  }
  return `${lines.join('\n').replace(/\n+$/, '')}\n`;
}

/** `name version` of every crate a notice lists. */
export function listedCrates(notice) {
  const body = notice.slice(notice.indexOf('## Crates'), notice.indexOf('## Licence texts'));
  return new Set([...body.matchAll(/^(\S+) (\S+) \[/gm)].map((match) => `${match[1]} ${match[2]}`));
}

/** What changed between two `name version` sets: crates added, removed, and those whose version changed. */
export function compareSets(before, after) {
  const names = (set) => Map.groupBy([...set], (key) => key.split(' ')[0]);
  const old = names(before);
  const now = names(after);
  const added = [];
  const removed = [];
  const changed = [];
  for (const name of new Set([...old.keys(), ...now.keys()])) {
    const was = (old.get(name) ?? []).filter((key) => !after.has(key));
    const is = (now.get(name) ?? []).filter((key) => !before.has(key));
    if (was.length && is.length) {
      changed.push(
        `${name} ${was.map((key) => key.split(' ')[1]).join('/')} -> ${is.map((key) => key.split(' ')[1]).join('/')}`
      );
    } else {
      removed.push(...was);
      added.push(...is);
    }
  }
  return { added: added.sort(), removed: removed.sort(), changed: changed.sort() };
}

function shippedNames(metadata) {
  const names = new Set();
  for (const { packages, targets } of BUILDS) {
    for (const target of targets) {
      const args = ['tree', '--locked', '--offline', '-e', 'normal', '--target', target];
      args.push('--prefix', 'none', '--format', '{p}', ...packages.flatMap((pkg) => ['-p', pkg]));
      const normal = treePackages(cargo(args));
      for (const key of normal) names.add(key);
      for (const key of buildDependencies(metadata, normal, target)) names.add(key);
    }
  }
  return names;
}

/** The crates of the notice, each checked: a crate without a licence or with one the notice cannot carry throws. */
export function describePackages(packages, mitKey) {
  const crates = packages.map((pkg) => {
    try {
      if (!pkg.license) throw new Error('no licence expression in its manifest');
      const dir = dirname(pkg.manifest_path);
      return describeCrate(pkg, licenceFiles(dir, pkg.license), mitKey, sourceNotices(dir));
    } catch (error) {
      throw new Error(`${pkg.name} ${pkg.version}: ${error.message}`);
    }
  });
  checkTexts(crates);
  return crates;
}

function main(argv) {
  const check = argv.includes('--check');
  const metadata = JSON.parse(cargo(['metadata', '--locked', '--offline', '--format-version', '1']));
  const packages = shippedPackages(metadata, shippedNames(metadata));
  const shipped = new Set(packages.map((pkg) => `${pkg.name} ${pkg.version}`));
  const existing = existsSync(NOTICE) ? readFileSync(NOTICE, 'utf8') : '';
  const diff = compareSets(listedCrates(existing), shipped);
  const crates = describePackages(packages, mitNoticeKey(readFileSync(MIT_TXT, 'utf8')));
  const notice = renderNotice(crates);
  const report = (label, items) => console.log(`${label} (${items.length}): ${items.join(', ') || '-'}`);
  if (check) {
    report('missing from the notice', diff.added);
    report('listed but not shipped', diff.removed);
    report('listed at another version', diff.changed);
    const same = existing.replace(/\r\n/g, '\n') === notice;
    console.log(same ? `notice is up to date: ${shipped.size} shipped crates` : 'notice is out of date');
    return same ? 0 : 1;
  }
  writeFileSync(NOTICE, notice);
  console.log(`wrote ${relative(ROOT, NOTICE)}: ${crates.length} crates`);
  report('added', diff.added);
  report('removed', diff.removed);
  report('re-versioned', diff.changed);
  report(
    'no copyright line anywhere (authors given)',
    crates.filter((crate) => !crate.copyright.length).map((c) => `${c.name} ${c.version}`)
  );
  return 0;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
