// What the last job (reconcile.mjs) will say about the #[ignore]d Rust tests and their exceptions, told from the sources alone:
// the tests each build variant will report are read off the syntax, and judged by reconcile's own functions.
// A test under a condition the sources do not decide (feature, target_arch) is not judged, and neither is a test a macro writes.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

import { packagesByName } from './adapters.mjs';
import { idKey, matchesAny } from './ids.mjs';
import { scanRust } from './inventory-rust.mjs';
import { obligationOf } from './plan.mjs';
import {
  parentReplacementProblems,
  profileRunsOfIgnored,
  runsReplacementProblems,
  skipProblems,
  staleText,
} from './reconcile.mjs';
import { parseToml } from './toml-lite.mjs';

const OS_VALUES = {
  linux: { target_os: 'linux', target_family: 'unix', unix: true, windows: false },
  macos: { target_os: 'macos', target_family: 'unix', unix: true, windows: false },
  windows: { target_os: 'windows', target_family: 'windows', unix: false, windows: true },
};

/** The top-level comma-separated parts of a predicate's token list. */
function parts(tokens) {
  const out = [[]];
  let depth = 0;
  for (const token of tokens) {
    if (token.t === 'p' && token.v === '(') depth += 1;
    else if (token.t === 'p' && token.v === ')') depth -= 1;
    if (depth === 0 && token.t === 'p' && token.v === ',') out.push([]);
    else out.at(-1).push(token);
  }
  return out.filter((part) => part.length);
}

/** true, false, or undefined where the sources alone do not say. */
function cfgValue(tokens, os) {
  const head = tokens[0]?.v;
  if (['all', 'any', 'not'].includes(head) && tokens[1]?.v === '(') {
    const values = parts(tokens.slice(2, -1)).map((part) => cfgValue(part, os));
    if (head === 'not') return values[0] === undefined ? undefined : !values[0];
    const decides = head === 'any';
    if (values.includes(decides)) return decides;
    return values.includes(undefined) ? undefined : !decides;
  }
  const known = OS_VALUES[os];
  if (tokens.length === 1) return head === 'test' ? true : head === 'miri' ? false : known[head];
  return Object.hasOwn(known, head) ? known[head] === tokens.at(-1).v : undefined;
}

function conjunction(predicates, os) {
  const values = predicates.map((predicate) => cfgValue(predicate, os));
  if (values.includes(false)) return false;
  return values.includes(undefined) ? undefined : true;
}

function ignoredOn(test, os) {
  let result = false;
  for (const attr of test.ignore) {
    let value = true;
    if (attr.name === 'cfg_attr') {
      const [predicate, ...applied] = parts(attr.args.slice(1, -1));
      if (!applied.some((part) => part[0].v === 'ignore')) continue;
      value = cfgValue(predicate, os);
    }
    if (value) return true;
    if (value === undefined) result = undefined;
  }
  return result;
}

/** A nextest filterset of the forms the gate uses, as a predicate of {package, binary, test}. */
export function filterset(text) {
  const tokens = text.match(/(?:package|binary|test)\((?:\/(?:\\.|[^/])*\/|[^()]*)\)|not\b|[&|()]|\S+/g) ?? [];
  let at = 0;
  const unary = () => {
    const token = tokens[at++];
    if (token === 'not') {
      const inner = unary();
      return (test) => !inner(test);
    }
    if (token === '(') {
      const inner = either();
      at += 1;
      return inner;
    }
    const [, field, matcher] = /^(package|binary|test)\((.*)\)$/.exec(token ?? '') ?? [];
    if (!field) throw new Error(`unreadable nextest filter at ${token}: ${text}`);
    if (matcher.startsWith('/')) {
      const pattern = new RegExp(matcher.slice(1, -1));
      return (test) => pattern.test(test[field]);
    }
    if (matcher.startsWith('=')) return (test) => test[field] === matcher.slice(1);
    if (field === 'test') return (test) => test[field].includes(matcher);
    return (test) => test[field] === matcher;
  };
  const both = () => {
    let left = unary();
    while (tokens[at] === '&') {
      at += 1;
      const [a, b] = [left, unary()];
      left = (test) => a(test) && b(test);
    }
    return left;
  };
  const either = () => {
    let left = both();
    while (tokens[at] === '|') {
      at += 1;
      const [a, b] = [left, both()];
      left = (test) => a(test) || b(test);
    }
    return left;
  };
  const result = either();
  if (at !== tokens.length) throw new Error(`unreadable nextest filter: ${text}`);
  return result;
}

/** The filter of each profile leg: nextest.toml's profile, or the expression the gate's listing step spells out. */
function profileFilters(plan, read) {
  const { profile } = parseToml(read('native/core/.config/nextest.toml'));
  const workflow = read('.github/workflows/release-gate.yml');
  const filters = {};
  for (const name of new Set((plan.rust.variants ?? []).flatMap((entry) => Object.keys(entry.profileLegs ?? {})))) {
    const listed = new RegExp(`-E '([^']*)'[^\\n]*> rust-lists/${name}\\.json`).exec(workflow)?.[1];
    const text = profile[name]?.['default-filter'] ?? listed;
    if (!text) throw new Error(`no filter of the profile leg ${name} in nextest.toml or release-gate.yml`);
    filters[name] = filterset(text);
  }
  return filters;
}

const binaryId = (name, target) =>
  target.kind === 'lib' ? name : `${name}::${target.kind === 'bin' ? 'bin/' : ''}${target.name}`;

/**
 * The listing a variant's build will make, as far as the sources say: `all` and one per profile leg, in nextest's format.
 * Adds to `unknown` the cases whose presence or ignore attribute the sources do not decide.
 */
function listingOf(variant, { plan, targets, filters, passed, unknown }) {
  const all = {};
  const profiles = Object.fromEntries(Object.keys(variant.profileLegs ?? {}).map((name) => [name, {}]));
  for (const { pkg, target } of targets) {
    if ((plan.rust.absent ?? []).some((r) => r.variants.includes(variant.name) && matchesAny(target.root, [r.glob])))
      continue;
    const suite = binaryId(pkg.name, target);
    for (const test of target.tests) {
      const id = ['rust', pkg.manifest, target.kind, target.name, test.name];
      const present = conjunction(test.cfg, variant.os);
      if (present === false) continue;
      const ignored = ignoredOn(test, variant.os);
      if (present === undefined || ignored === undefined) {
        unknown.add(`${idKey(id)}|${variant.os}`);
        continue;
      }
      const add = (list, extra) => {
        list[suite] ??= { testcases: {} };
        list[suite].testcases[test.name] = { ignored, ...extra };
      };
      add(all);
      for (const [name, list] of Object.entries(profiles)) {
        const matches = filters[name]({ package: pkg.name, binary: target.name, test: test.name });
        add(list, { 'filter-match': { status: matches ? 'matches' : 'mismatch' } });
      }
      if (!ignored)
        passed.set(idKey(id), [
          ...(passed.get(idKey(id)) ?? []),
          ...variant.testLegs.map((ref) => obligationOf(plan, ref)),
        ]);
    }
  }
  const listing = (suites) => ({ 'rust-suites': suites });
  return {
    all: listing(all),
    profiles: Object.fromEntries(Object.entries(profiles).map(([name, list]) => [name, listing(list)])),
  };
}

/**
 * @param {object} input
 * @param {string} input.root the checkout
 * @param {string[]} input.tracked its tracked files
 * @param {object} input.plan the reviewed plan
 * @param {object} input.manifest the inventory manifest of the same files: which targets the workspace build must show
 * @param {object} input.exceptions the reviewed exception list
 * @returns {string[]} reconcile's own problem texts: unexcepted ignored tests, stale exceptions, replacements that cannot pass
 */
export function staticSkipProblems({
  root,
  tracked,
  plan,
  manifest,
  exceptions,
  read = (path) => readFileSync(join(root, path), 'utf8'),
}) {
  const problems = [];
  const fail = (text) => problems.push(text);
  const at = (ref) => obligationOf(plan, ref);
  const built = new Set(manifest.units.filter((unit) => unit.workspace).map((unit) => idKey(unit.id)));
  if (!built.size) return [];
  const { byName } = packagesByName(tracked, read);
  const existing = new Map(
    scanRust(tracked, read).packages.flatMap((pkg) =>
      pkg.targets.map((target) => [idKey(['rust', pkg.manifest, target.kind, target.name]), { pkg, target }])
    )
  );
  const targets = [...existing].filter(([key]) => built.has(key)).map(([, entry]) => entry);
  const outside = new Set(
    manifest.units.filter((unit) => unit.id[0] === 'rust' && unit.listed).map((unit) => idKey(unit.id))
  );
  const filters = profileFilters(plan, read);

  const passed = new Map();
  const unknown = new Set();
  const dropped = new Set();
  const observed = new Map();
  for (const variant of plan.rust.variants) {
    const lists = listingOf(variant, { plan, targets, filters, passed, unknown });
    const testAt = at(variant.testLegs[0]);
    const [leg, slot] = testAt.split('#');
    for (const promise of profileRunsOfIgnored(lists, variant, byName, at)) {
      dropped.add(`${promise.key}|${testAt}`);
      passed.set(promise.key, [...(passed.get(promise.key) ?? []), ...promise.targets]);
    }
    for (const [suite, { testcases }] of Object.entries(lists.all['rust-suites'])) {
      const { pkg, target } = targets.find((entry) => binaryId(entry.pkg.name, entry.target) === suite);
      for (const [name, { ignored }] of Object.entries(testcases)) {
        if (!ignored) continue;
        const id = ['rust', pkg.manifest, target.kind, target.name, name];
        const key = idKey(id);
        observed.set(`${key}|${variant.os}`, [
          {
            key,
            id,
            kind: 'case',
            at: testAt,
            leg,
            slot,
            os: variant.os,
            status: 'ignored',
            reasonCode: 'nextest-ignored',
            reasonText: '',
          },
        ]);
      }
    }
  }

  const ignoredRust = exceptions.exceptions.filter((tuple) => tuple.id[0] === 'rust' && tuple.kind === 'ignored');
  // A target that is gone or renamed reports nothing: its exceptions are stale.
  const judged = ignoredRust.filter((tuple) => {
    const target = idKey(tuple.id.slice(0, 4));
    return (built.has(target) || !existing.has(target)) && !unknown.has(`${idKey(tuple.id)}|${tuple.platform}`);
  });
  // A crate outside the workspace: only whether the excepted test can still be ignored is told.
  for (const tuple of ignoredRust) {
    const target = idKey(tuple.id.slice(0, 4));
    if (!outside.has(target)) continue;
    const may = existing
      .get(target)
      ?.target.tests.some(
        (test) =>
          test.name === tuple.id[4] &&
          conjunction(test.cfg, tuple.platform) !== false &&
          ignoredOn(test, tuple.platform) !== false
      );
    if (!may) fail(staleText(tuple));
  }
  const { used, usedAt } = skipProblems({ observed, dropped, excepted: judged, passed, plan, fail });

  const variantLegs = new Set(
    plan.rust.variants.flatMap((v) => [...v.testLegs, ...Object.values(v.profileLegs ?? {}).flat()].map(at))
  );
  judged.forEach((tuple, index) => {
    const key = idKey(tuple.id);
    const { replacement } = tuple;
    if (!used.has(index)) fail(staleText(tuple));
    else if (replacement.kind === 'runs' && replacement.in.every((ref) => variantLegs.has(at(ref))))
      runsReplacementProblems({ tuple, key, passed, plan, context: {}, at, fail });
    else if (replacement.kind === 'parent')
      parentReplacementProblems({ tuple, key, passed, usedAt: usedAt.get(index), plan, at, fail });
  });
  return [...new Set(problems)].sort();
}
