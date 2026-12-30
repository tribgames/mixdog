// The release rehearsal (docs/testing.md, "Release rehearsal"): deploy.yml dispatched with its `rehearsal` input runs the release
// workflows themselves and must publish nothing. This proves it from the parsed workflows the way GitHub evaluates them. With the
// rehearsal input true and every other value unknown, an expression is evaluated in three-valued logic: a condition that comes out
// false is false whatever the unknown values are, so the job or step it guards runs in no rehearsal; what this reader cannot
// evaluate as GitHub does is unknown, never false. A step that may run may write any name to $GITHUB_ENV, which replaces the job's
// and the workflow's env for the steps after it: there, those env values are unknown. Walking deploy.yml and every workflow that a
// job which may run calls (with the inputs that call binds), it requires that
//   - every job of plan.json `sinks` that may run is reviewed in `rehearsal.runs`, and no job of `rehearsal.skipped` may run;
//   - no step that may run holds a secret (in its own, its job's or its workflow's env; by name in any case, dotted or indexed, or
//     through an access to the secrets context this reader cannot name), runs a command or uses an action `rehearsal.forbidden`
//     names (composite actions are read through, with the inputs the step passes; a secret a calling job passes on under another
//     name is followed), and no job that may run calls a workflow it names;
//   - no command that may run pushes, or writes through `gh api` to git/refs, a ref outside `rehearsal.candidateRefs`;
//   - every step that may run and writes a release draft, a composite action's included, names a tag of the rehearsal's own:
//     REHEARSAL_TAG_PREFIX, then the run id (a RELEASE_TAG of the job's env after a step that may run is unknown);
//   - every concurrency group a rehearsal enters holds the run id, so a rehearsal never queues in a release's group;
//   - every job of `rehearsal.cleanup` runs however a rehearsal that entered its workflow ended, and `rehearsal.draftCleanup` needs
//     every job of its workflow that may write the draft, and no draft is written anywhere else.
import { REHEARSAL_TAG_PREFIX } from '../release-state.mjs';

const UNKNOWN = Object.freeze({ unknown: true });
const FALSY = Object.freeze({ unknown: true, truthy: false });
const TRUTHY = Object.freeze({ unknown: true, truthy: true });
/** github.run_id: a part of a string that no other run's string holds. */
const RUN = Object.freeze({ run: true });

const isUnknown = (value) => value?.unknown === true;
/** A string of known and unknown parts: `{ parts: [string | RUN | UNKNOWN, ...] }`. */
const isPartial = (value) => Array.isArray(value?.parts);
const isPlain = (value) => value === null || ['string', 'number', 'boolean'].includes(typeof value);

/** true, false, or null when the value's truthiness is not known. */
function truth(value) {
  if (isUnknown(value)) return value.truthy ?? null;
  if (isPartial(value))
    return value.parts.some((part) => part === RUN || (typeof part === 'string' && part !== '')) || null;
  return !(value === false || value === null || value === 0 || value === '' || Number.isNaN(value));
}

function concat(parts) {
  const merged = [];
  for (const part of parts) {
    if (part === '') continue;
    if (typeof part === 'string' && typeof merged.at(-1) === 'string') merged[merged.length - 1] += part;
    else merged.push(part);
  }
  return merged.every((part) => typeof part === 'string') ? merged.join('') : { parts: merged };
}

const partsOf = (value) => {
  if (isPartial(value)) return value.parts;
  if (isUnknown(value)) return [UNKNOWN];
  return [value === null ? '' : String(value)];
};

const JSON_NUMBER = /^-?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?$/;

/** GitHub's number of a value: a string is a JSON number, 0 when empty, else NaN; undefined for a string a looser parse might read. */
const toNumber = (value) => {
  if (value === null) return 0;
  if (typeof value === 'boolean') return Number(value);
  if (typeof value !== 'string') return value;
  if (value === '') return 0;
  if (JSON_NUMBER.test(value)) return Number(value);
  // white space, a sign, hexadecimal, octal, Infinity: forms whose number this reader cannot state
  return /\d|infinity|^\s*$/i.test(value) ? undefined : NaN;
};

const sign = (left, right) => (left < right ? -1 : left > right ? 1 : 0);

const ASCII = /^[^\u0080-\uffff]*$/;

/**
 * Two strings ordered without regard to case, by character code: ASCII only, and only where folding to upper and to lower case
 * agree. Elsewhere (a letter outside ASCII, a pair of surrogates, a culture's own case) GitHub's order is not stated here: undefined.
 */
function stringOrder(left, right) {
  if (!ASCII.test(left) || !ASCII.test(right)) return undefined;
  const upper = sign(left.toUpperCase(), right.toUpperCase());
  return upper === sign(left.toLowerCase(), right.toLowerCase()) ? upper : undefined;
}

/** GitHub's `==`: two strings without regard to case, other values of one type exactly, mixed types as numbers; undefined if unknown. */
function same(left, right) {
  if (typeof left === 'string' && typeof right === 'string') {
    if (left === right) return true;
    const order = stringOrder(left, right);
    return order === undefined ? undefined : order === 0;
  }
  if (typeof left === typeof right) return left === right;
  const [l, r] = [toNumber(left), toNumber(right)];
  return l === undefined || r === undefined ? undefined : l === r;
}

/** GitHub's order of `<` and the like: two strings as strings, anything else as numbers (NaN orders nothing); undefined if unknown. */
function order(left, right) {
  if (typeof left === 'string' && typeof right === 'string') return stringOrder(left, right);
  const [l, r] = [toNumber(left), toNumber(right)];
  if (l === undefined || r === undefined) return undefined;
  return Number.isNaN(l) || Number.isNaN(r) ? NaN : sign(l, r);
}

/**
 * A job output and an env value are strings on GitHub: a Boolean is "true" or "false" (and "false" is truthy), null is empty. A
 * value known only to be falsy may be false, null, 0 or empty, whose strings are "false", "", "0": of no known truth.
 */
const unlessFalsy = (value) => (isUnknown(value) && value.truthy !== true ? UNKNOWN : value);
const asString = (value) => (isPlain(value) ? (value === null ? '' : String(value)) : unlessFalsy(value));

const SECRET_NAMED = /(?<![\w.-])secrets\s*(?:\.\s*([A-Za-z_][\w-]*)|\[\s*'((?:[^']|'')*)'\s*\])/gi;
const SECRET_ANY = /(?<![\w.-])secrets\b(?!\s*(?:\.\s*[A-Za-z_][\w-]*|\[\s*'(?:[^']|'')*'\s*\]))/i;

/**
 * The secrets a text reads, by name in upper case (GitHub's context access ignores case, dotted or indexed alike), or null when an
 * expression in it reads the secrets context in a form this reader cannot name: an index it computes, the whole context.
 */
function secretsRead(text) {
  for (const [, inner] of text.matchAll(/\$\{\{([\s\S]*?)\}\}/g)) if (SECRET_ANY.test(inner)) return null;
  return new Set(
    [...text.matchAll(SECRET_NAMED)].map(([, dotted, indexed]) =>
      (dotted ?? indexed.replaceAll("''", "'")).toUpperCase()
    )
  );
}

const TOKEN = /\s*(?:(\d+(?:\.\d+)?)|'((?:[^']|'')*)'|([A-Za-z_][\w-]*)|(&&|\|\||==|!=|<=|>=|[!<>()[\].,*]))/y;

function tokenize(text) {
  const tokens = [];
  TOKEN.lastIndex = 0;
  while (text.slice(TOKEN.lastIndex).trim()) {
    const at = TOKEN.lastIndex;
    const match = TOKEN.exec(text);
    if (!match) throw new Error(`unreadable expression at ${text.slice(at)}`);
    const [, number, string, name, op] = match;
    if (number !== undefined) tokens.push({ value: Number(number) });
    else if (string !== undefined) tokens.push({ value: string.replaceAll("''", "'") });
    else if (name !== undefined)
      tokens.push(/^(?:true|false|null)$/.test(name) ? { value: JSON.parse(name) } : { name });
    else tokens.push({ op });
  }
  return tokens;
}

/** GitHub's precedence, loosest first: ||, &&, == !=, < <= > >=, !, then calls, property paths and indexes. */
function parseExpression(text) {
  const tokens = tokenize(text);
  let at = 0;
  const isOp = (op) => tokens[at]?.op === op;
  const expect = (op) => {
    if (!isOp(op)) throw new Error(`expected ${op} in ${text}`);
    at += 1;
  };
  const postfix = (node) => {
    for (;;) {
      if (isOp('.')) {
        at += 1;
        const token = tokens[at++];
        const key = token?.name ?? (token?.op === '*' ? '*' : undefined);
        if (key === undefined) throw new Error(`expected a property name in ${text}`);
        node = node.path ? { path: [...node.path, key] } : { opaque: true };
      } else if (isOp('[')) {
        at += 1;
        const index = or();
        expect(']');
        node = node.path && 'value' in index ? { path: [...node.path, String(index.value)] } : { opaque: true };
      } else return node;
    }
  };
  const primary = () => {
    const token = tokens[at++];
    if (!token) throw new Error(`unexpected end of ${text}`);
    if ('value' in token) return token;
    if (token.op === '(') {
      const group = or();
      expect(')');
      return postfix({ group });
    }
    if (token.name === undefined) throw new Error(`unexpected ${token.op} in ${text}`);
    if (!isOp('(')) return postfix({ path: [token.name] });
    at += 1;
    const args = [];
    while (!isOp(')')) {
      args.push(or());
      if (!isOp(',')) break;
      at += 1;
    }
    expect(')');
    return postfix({ call: token.name.toLowerCase(), args });
  };
  const unary = () => {
    if (!isOp('!')) return primary();
    at += 1;
    return { op: '!', arg: unary() };
  };
  const binary = (next, ops) => () => {
    let left = next();
    while (ops.some(isOp)) left = { op: tokens[at++].op, left, right: next() };
    return left;
  };
  const comparison = binary(unary, ['<', '<=', '>', '>=']);
  const equality = binary(comparison, ['==', '!=']);
  const and = binary(equality, ['&&']);
  const or = binary(and, ['||']);
  const tree = or();
  if (at !== tokens.length) throw new Error(`unexpected ${JSON.stringify(tokens[at])} in ${text}`);
  return tree;
}

function format(text, args) {
  const parts = [];
  let literal = '';
  for (let at = 0; at < text.length; ) {
    const index = /^\{(\d+)\}/.exec(text.slice(at));
    if (text.startsWith('{{', at) || text.startsWith('}}', at)) {
      literal += text[at];
      at += 2;
    } else if (index) {
      const n = Number(index[1]);
      parts.push(literal, ...partsOf(n < args.length ? args[n] : UNKNOWN));
      literal = '';
      at += index[0].length;
    } else {
      literal += text[at];
      at += 1;
    }
  }
  return concat([...parts, literal]);
}

function evaluateNode(node, scope) {
  if ('value' in node) return node.value;
  if (node.group) return evaluateNode(node.group, scope);
  if (node.opaque) return UNKNOWN;
  if (node.path) return scope.lookup(node.path);
  if (node.call) {
    const args = node.args.map((arg) => evaluateNode(arg, scope));
    if (node.call === 'always') return true;
    if (node.call === 'success') return scope.needSkipped ? false : UNKNOWN;
    if (node.call === 'format' && typeof args[0] === 'string') return format(args[0], args.slice(1));
    return UNKNOWN;
  }
  if (node.op === '!') {
    const value = truth(evaluateNode(node.arg, scope));
    return value === null ? UNKNOWN : !value;
  }
  const left = evaluateNode(node.left, scope);
  if (node.op === '&&' || node.op === '||') {
    const and = node.op === '&&';
    const decided = truth(left);
    if (decided === !and) return left;
    const right = evaluateNode(node.right, scope);
    if (decided === and) return right;
    // an unknown left: `x && false` is falsy and `x || true` truthy whatever x is
    if (truth(right) === !and) return and ? FALSY : TRUTHY;
    return UNKNOWN;
  }
  const right = evaluateNode(node.right, scope);
  if (!isPlain(left) || !isPlain(right)) return UNKNOWN;
  if (node.op === '==' || node.op === '!=') {
    const equal = same(left, right);
    if (equal === undefined) return UNKNOWN;
    return node.op === '==' ? equal : !equal;
  }
  const ordered = order(left, right);
  if (ordered === undefined) return UNKNOWN;
  return { '<': ordered < 0, '<=': ordered <= 0, '>': ordered > 0, '>=': ordered >= 0 }[node.op];
}

/** What a rehearsal knows of an expression's contexts: its inputs, the env it set, the run id, the jobs proven skipped. */
function scopeOf({
  inputs,
  dispatch = {},
  env = {},
  skipped = () => false,
  output = () => UNKNOWN,
  needSkipped = false,
}) {
  return {
    needSkipped,
    lookup([root, key, ...more]) {
      if (root === 'inputs' && !more.length) return Object.hasOwn(inputs, key) ? inputs[key] : UNKNOWN;
      // env null: a step before may have replaced any of it through $GITHUB_ENV
      if (root === 'env' && !more.length) return env !== null && Object.hasOwn(env, key) ? env[key] : UNKNOWN;
      // the one event that starts a rehearsal; a called workflow sees its caller's
      if (root === 'github' && !more.length) {
        if (key === 'run_id') return { parts: [RUN] };
        if (key === 'event_name') return 'workflow_dispatch';
      }
      if (root === 'github' && key === 'event' && more.length === 2 && more[0] === 'inputs')
        return Object.hasOwn(dispatch, more[1]) ? dispatch[more[1]] : UNKNOWN;
      if (root === 'needs' && more.length === 1 && more[0] === 'result') return skipped(key) ? 'skipped' : UNKNOWN;
      if (root === 'needs' && more.length === 2 && more[0] === 'outputs') return output(key, more[1]);
      return UNKNOWN;
    },
  };
}

function expression(text, scope) {
  try {
    return evaluateNode(parseExpression(text), scope);
  } catch {
    // An expression this reader cannot follow is unknown: it proves nothing either way.
    return UNKNOWN;
  }
}

const WHOLE = /^\$\{\{([\s\S]*)\}\}$/;

/** A value of `with`, `env`, `outputs` or `concurrency`: a literal, one expression, or a string with expressions in it. */
function interpolate(value, scope) {
  if (value === undefined) return UNKNOWN;
  if (typeof value !== 'string') return value;
  const whole = WHOLE.exec(value.trim());
  if (whole && !whole[1].includes('${{')) return expression(whole[1], scope);
  const parts = [];
  let last = 0;
  for (const match of value.matchAll(/\$\{\{([\s\S]*?)\}\}/g)) {
    parts.push(value.slice(last, match.index), ...partsOf(expression(match[1], scope)));
    last = match.index + match[0].length;
  }
  return concat([...parts, value.slice(last)]);
}

/** An `if`: an expression with or without `${{ }}`; one with an expression inside other text is that text, as GitHub reads it. */
function condition(value, scope) {
  if (value === undefined) return true;
  if (typeof value !== 'string') return value;
  const text = value.trim();
  const whole = WHOLE.exec(text);
  if (whole && !whole[1].includes('${{')) return expression(whole[1], scope);
  return text.includes('${{') ? interpolate(text, scope) : expression(text, scope);
}

const STATUS = /\b(?:success|failure|always|cancelled)\s*\(/i;
const needsOf = (job) => [job?.needs ?? []].flat();

function ordered(jobs) {
  const order = [];
  const seen = new Set();
  const visit = (name) => {
    if (seen.has(name) || !jobs[name]) return;
    seen.add(name);
    needsOf(jobs[name]).forEach(visit);
    order.push(name);
  };
  Object.keys(jobs).forEach(visit);
  return order;
}

const ownTag = (value) =>
  isPartial(value) &&
  typeof value.parts[0] === 'string' &&
  value.parts[0].startsWith(REHEARSAL_TAG_PREFIX) &&
  value.parts.includes(RUN);

function describe(value) {
  if (isPartial(value))
    return JSON.stringify(
      value.parts.map((part) => (typeof part === 'string' ? part : part === RUN ? '<run id>' : '<unknown>')).join('')
    );
  return isUnknown(value) ? 'an unknown value' : JSON.stringify(value);
}

const commandLines = (run) =>
  String(run ?? '')
    .replace(/\\\r?\n\s*/g, ' ')
    .split(/\r?\n/);

/** The commands of a line, split at ; & and | outside quotes: each its words, unquoted, without redirections. */
function commandsOf(line) {
  const commands = [[]];
  let word = null;
  let quote = null;
  const end = () => {
    if (word !== null) commands.at(-1).push(word);
    word = null;
  };
  for (let at = 0; at < line.length; at += 1) {
    const char = line[at];
    if (quote) {
      if (char === quote) quote = null;
      else word += char === '\\' && quote === '"' && at + 1 < line.length ? line[++at] : char;
    } else if (char === "'" || char === '"') {
      quote = char;
      word ??= '';
    } else if (char === '\\' && at + 1 < line.length) word = (word ?? '') + line[++at];
    else if (/\s/.test(char)) end();
    else if (';&|'.includes(char)) {
      end();
      commands.push([]);
    } else if (char === '#' && word === null) break;
    else word = (word ?? '') + char;
  }
  end();
  return commands
    .map((words) =>
      words.filter((current, at) => !/^\d*[<>]/.test(current) && !/^\d*(?:>>?|<<?<?)$/.test(words[at - 1] ?? ''))
    )
    .filter((words) => words.length);
}

const program = (word, name) => new RegExp(`(?:^|[/=(\`])${name}$`).test(word);
const GIT_VALUE_OPTIONS = new Set(['-c', '-C', '--git-dir', '--work-tree', '--namespace', '--config-env']);
const PUSH_VALUE_OPTIONS = new Set(['--repo', '-o', '--push-option', '--receive-pack', '--exec']);

/** A `git [options] push` among the words: whether it pushes every branch or tag, and the refspecs it names. */
function gitPush(words) {
  for (let start = 0; start < words.length; start += 1) {
    if (!program(words[start], 'git')) continue;
    let at = start + 1;
    while (words[at]?.startsWith('-')) at += GIT_VALUE_OPTIONS.has(words[at]) ? 2 : 1;
    if (words[at] !== 'push') continue;
    const positional = [];
    // refs it does not name, or (with --repo) a remote this reader cannot tell from a refspec
    let unnamed = false;
    for (at += 1; at < words.length; at += 1) {
      if (words[at] === '--') {
        positional.push(...words.slice(at + 1));
        break;
      }
      if (!words[at].startsWith('-')) positional.push(words[at]);
      else if (/^--(?:all|branches|mirror|tags|follow-tags|repo(?:=.*)?)$/.test(words[at])) unnamed = true;
      if (PUSH_VALUE_OPTIONS.has(words[at])) at += 1;
    }
    return { unnamed, refspecs: positional.slice(1) };
  }
  return null;
}

const GH_API_VALUE_FLAGS = new Set([
  '-H',
  '--header',
  '-f',
  '--raw-field',
  '-F',
  '--field',
  '--input',
  '-q',
  '--jq',
  '-t',
  '--template',
  '-X',
  '--method',
  '--hostname',
  '--cache',
  '-p',
  '--preview',
]);
const GH_API_FIELD_FLAGS = new Set(['-f', '--raw-field', '-F', '--field', '--input']);

/** A `gh api` among the words: its path and whether it writes (a method other than GET, or fields, which make it a POST). */
function ghApi(words) {
  for (let start = 0; start < words.length - 1; start += 1) {
    if (!program(words[start], 'gh') || words[start + 1] !== 'api') continue;
    let method = null;
    let fields = false;
    let path = null;
    for (let at = start + 2; at < words.length; at += 1) {
      const word = words[at];
      if (!word.startsWith('-')) {
        path ??= word;
        continue;
      }
      const split = word.startsWith('--') ? word.indexOf('=') : word.length > 2 ? 2 : -1;
      const flag = split < 0 ? word : word.slice(0, split);
      const value =
        split < 0
          ? GH_API_VALUE_FLAGS.has(flag)
            ? words[++at]
            : undefined
          : word.slice(split + (word.startsWith('--') ? 1 : 0));
      if (flag === '-X' || flag === '--method') method = String(value).toUpperCase();
      if (GH_API_FIELD_FLAGS.has(flag)) fields = true;
    }
    return { path: path ?? '', write: (method ?? (fields ? 'POST' : 'GET')) !== 'GET' };
  }
  return null;
}

export function rehearsalProblems(workflows, plan, fail, actions) {
  const reported = new Set();
  const report = (text) => {
    if (!reported.has(text)) {
      reported.add(text);
      fail(text);
    }
  };
  const rehearsal = plan.rehearsal;
  if (!rehearsal) {
    report('plan.json has no rehearsal section: what a release rehearsal may not do is unreviewed');
    return;
  }
  const input = workflows[rehearsal.entry]?.on?.workflow_dispatch?.inputs?.[rehearsal.input];
  if (input?.type !== 'boolean' || input.default !== false)
    report(
      `${rehearsal.entry} must have the boolean dispatch input ${rehearsal.input}, false by default: a dispatch that does not ask for a rehearsal is a release`
    );
  const forbidden = rehearsal.forbidden ?? {};
  const commands = (forbidden.commands ?? []).map(({ pattern, operation }) => ({
    pattern: new RegExp(pattern),
    operation,
  }));
  const uses = (forbidden.uses ?? []).map(({ pattern, operation }) => ({ pattern: new RegExp(pattern), operation }));
  const writers = (rehearsal.draftWriters ?? []).map((pattern) => new RegExp(pattern));
  const sinks = new Set((plan.sinks ?? []).map(({ workflow, job }) => `${workflow}#${job}`));
  const cleanup = rehearsal.cleanup ?? {};
  const skippedJobs = rehearsal.skipped ?? {};
  const reached = new Set();
  const candidates = /^refs\/[\w-]+\/$/.test(rehearsal.candidateRefs ?? '') ? rehearsal.candidateRefs : null;
  if (!candidates)
    report(
      'plan.json rehearsal.candidateRefs must name the one ref namespace a rehearsal may write (refs/<name>/): every push is refused'
    );
  const candidate = (ref) => candidates !== null && ref.startsWith(candidates) && !ref.split('/').includes('..');
  const draftCleanup = rehearsal.draftCleanup ?? '';
  const [draftFile, draftJob] = draftCleanup.split('#');
  if (!Object.hasOwn(cleanup, draftCleanup))
    report(
      `plan.json rehearsal.draftCleanup (${JSON.stringify(draftCleanup)}) must name the job of rehearsal.cleanup that deletes the draft`
    );
  // github.event.inputs of a dispatch are strings; a called workflow and a composite action see their caller's event.
  const dispatch = { [rehearsal.input]: 'true' };

  // a default may be an expression: of the run's contexts, not of the caller's
  const bindInputs = (declared, given, scope, convert) =>
    Object.fromEntries(
      Object.entries(declared).map(([key, spec]) => {
        if (Object.hasOwn(given ?? {}, key)) return [key, convert(interpolate(given[key], scope))];
        if (Object.hasOwn(spec ?? {}, 'default'))
          return [key, convert(interpolate(spec.default, scopeOf({ inputs: {}, dispatch })))];
        return [key, UNKNOWN];
      })
    );

  // A rehearsal signs and packages code no one merged: what it uploads is kept the one day GitHub allows at least.
  const retentionProblems = (label, step, scope) => {
    if (!/^actions\/upload-artifact[@/]/.test(step.uses ?? '')) return;
    const days = interpolate(step.with?.['retention-days'], scope);
    if (!same(isPlain(days) ? days : NaN, 1))
      report(
        `${label} uploads an artifact whose retention-days is ${describe(days)} in a rehearsal, not 1: what a rehearsal builds is unmerged code`
      );
  };

  const commandProblems = (label, run) => {
    for (const line of commandLines(run)) {
      for (const { pattern, operation } of commands)
        if (pattern.test(line)) report(`${label} may ${operation} in a rehearsal`);
      for (const words of commandsOf(line)) {
        const push = gitPush(words);
        if (
          push &&
          (push.unnamed || !push.refspecs.length || !push.refspecs.every((spec) => candidate(spec.split(':').at(-1))))
        )
          report(`${label} may push a branch or a tag in a rehearsal`);
        const call = ghApi(words);
        const ref = call?.write && /(?:^|\/)git\/(refs(?:\/[^?]*)?)(?:\?|$)/.exec(call.path)?.[1];
        if (ref && !candidate(ref)) report(`${label} may create, move or delete a branch or a tag in a rehearsal`);
      }
    }
  };
  /** `secrets` names what a workflow receives of the forbidden secrets: its name there → the secret and what it does. */
  const held = (text, secrets) => {
    const read = secretsRead(text);
    return Object.entries(secrets).filter(([name]) => read === null || read.has(name.toUpperCase()));
  };
  const heldProblems = (label, text, secrets, where = '') => {
    const named = secretsRead(text) !== null;
    for (const [name, { secret, operation }] of held(text, secrets))
      report(
        `${label} may run in a rehearsal and holds ${name}${name.toUpperCase() === secret.toUpperCase() ? '' : ` (${secret} under another name)`}${where}${named ? '' : ' (it reads the secrets context in a form this check cannot name)'}, which ${operation}`
      );
  };
  /** A scope whose env is the step's own over `scope`'s: the step's `env` wins over every other while it runs. */
  const withStepEnv = (step, scope) => {
    const own = Object.fromEntries(
      Object.entries(step.env ?? {}).map(([key, value]) => [key, asString(interpolate(value, scope))])
    );
    return {
      ...scope,
      lookup: (path) =>
        path[0] === 'env' && path.length === 2 && Object.hasOwn(own, path[1]) ? own[path[1]] : scope.lookup(path),
    };
  };
  /**
   * Checks a step that may run and, read through, the steps of the composite action it uses (whose inputs are what the step passes,
   * as strings, and whose environment is the step's): true when one of them writes a release draft. `scope` is what the step's
   * condition sees; `tag` is the RELEASE_TAG it gets from its job, `replaced` whether a step before it may have replaced that.
   */
  const stepProblems = (label, step, outer, { secrets, inDraftWorkflow, tag, replaced, seen = [] }) => {
    const scope = withStepEnv(step, outer);
    heldProblems(
      label,
      `${step.run ?? ''}\n${JSON.stringify(step.env ?? {})}\n${JSON.stringify(step.with ?? {})}`,
      secrets
    );
    commandProblems(label, step.run);
    retentionProblems(label, step, scope);
    for (const { pattern, operation } of uses)
      if (pattern.test(step.uses ?? '')) report(`${label} may ${operation} in a rehearsal`);
    const ownEnv = Object.hasOwn(step.env ?? {}, 'RELEASE_TAG');
    const own = ownEnv ? scope.lookup(['env', 'RELEASE_TAG']) : tag;
    let writes = false;
    if (writers.some((pattern) => commandLines(step.run).some((line) => pattern.test(line)))) {
      writes = true;
      if (!inDraftWorkflow)
        report(
          `${label} writes a release draft in a rehearsal outside ${draftFile}, so ${draftCleanup} cannot wait for it`
        );
      if (!ownTag(own))
        report(
          `${label} writes a release draft in a rehearsal under the tag ${describe(own)}${!ownEnv && replaced ? " (its job's RELEASE_TAG, which a step before it may replace through $GITHUB_ENV)" : ''}, not the rehearsal's own (${REHEARSAL_TAG_PREFIX}, then the run id): it could fill, resume or remove a release's draft`
        );
    }
    if (
      !actions ||
      typeof step.uses !== 'string' ||
      !step.uses.startsWith('./.github/actions/') ||
      seen.includes(step.uses)
    )
      return writes;
    const action = actions[step.uses];
    if (!action) report(`${label} uses ${step.uses}, which does not exist`);
    const inputs = bindInputs(action?.inputs ?? {}, step.with, scope, asString);
    const inner = scopeOf({ inputs, dispatch });
    let ran = false;
    for (const innerStep of action?.runs?.steps ?? []) {
      if (truth(condition(innerStep.if, inner)) === false) continue;
      const where = `${label} (${step.uses} step ${JSON.stringify(innerStep.name ?? innerStep.uses ?? '')})`;
      const replacedHere = ran || (replaced && !ownEnv);
      const context = {
        secrets,
        inDraftWorkflow,
        tag: ran ? UNKNOWN : own,
        replaced: replacedHere,
        seen: [...seen, step.uses],
      };
      if (stepProblems(where, innerStep, inner, context)) writes = true;
      ran = true;
    }
    return writes;
  };
  const groupProblems = (where, concurrency, scope) => {
    if (concurrency === undefined) return;
    const group = interpolate(typeof concurrency === 'object' ? concurrency?.group : concurrency, scope);
    if (!(isPartial(group) && group.parts.includes(RUN)))
      report(
        `${where}: its concurrency group is ${describe(group)} in a rehearsal, not one of the rehearsal's own run: a run queued in a group cancels the one queued before it, which may be a release`
      );
  };

  /** Walks a workflow a rehearsal enters; true when a job of it that may run writes a release draft. */
  const walk = (file, inputs, callers, secrets) => {
    const workflow = workflows[file];
    if (!workflow) {
      report(`${file}, which a rehearsal enters, does not exist`);
      return false;
    }
    const inDraftWorkflow = file === draftFile || callers.includes(draftFile);
    const writes = new Set();
    const top = scopeOf({ inputs, dispatch });
    const env = Object.fromEntries(
      Object.entries(workflow.env ?? {}).map(([key, value]) => [key, asString(interpolate(value, top))])
    );
    groupProblems(file, workflow.concurrency, top);
    const jobs = workflow.jobs ?? {};
    const off = new Map();
    const settings = new Map();
    const settingsOf = (name) => {
      if (!settings.has(name)) {
        const base = {
          inputs,
          dispatch,
          skipped: (dep) => off.get(dep) === true,
          // evaluated once the job's steps ran, any of which may have replaced its env
          output: (dep, key) =>
            jobs[dep]?.outputs?.[key] === undefined
              ? UNKNOWN
              : asString(interpolate(jobs[dep].outputs[key], scopeOf({ ...settingsOf(dep), env: null }))),
          needSkipped: needsOf(jobs[name]).some((dep) => off.get(dep) === true),
        };
        const own = Object.entries(jobs[name].env ?? {}).map(([key, value]) => [
          key,
          asString(interpolate(value, scopeOf({ ...base, env }))),
        ]);
        settings.set(name, { ...base, env: { ...env, ...Object.fromEntries(own) } });
      }
      return settings.get(name);
    };
    for (const name of ordered(jobs)) {
      const job = jobs[name];
      const ref = `${file}#${name}`;
      const scope = scopeOf(settingsOf(name));
      const value = condition(job.if, scope);
      const implicit = job.if === undefined || !STATUS.test(String(job.if));
      const skipped = truth(value) === false || (implicit && scope.needSkipped);
      off.set(name, skipped);
      if (Object.hasOwn(cleanup, ref)) {
        reached.add(ref);
        if (implicit || truth(value) !== true)
          report(
            `${ref} ${cleanup[ref]} and must run however a rehearsal ended: its condition ${JSON.stringify(job.if ?? '')} is not true in every rehearsal`
          );
      }
      if (Object.hasOwn(skippedJobs, ref)) {
        reached.add(ref);
        if (!skipped)
          report(
            `${ref} ${skippedJobs[ref]}: it must run in no rehearsal, and its condition ${JSON.stringify(job.if ?? '')} is not false in every rehearsal`
          );
      }
      if (skipped) continue;
      if (sinks.has(ref) && !Object.hasOwn(rehearsal.runs ?? {}, ref))
        report(
          `${ref} is a release sink a rehearsal may run: make its condition false in a rehearsal, or review what it does there in plan.json rehearsal.runs`
        );
      groupProblems(ref, job.concurrency, scope);
      if (typeof job.uses === 'string') {
        if (!job.uses.startsWith('./.github/workflows/')) {
          report(
            `${ref} may call ${job.uses} in a rehearsal, a workflow outside the repository this check cannot read`
          );
          continue;
        }
        const callee = job.uses.slice('./.github/workflows/'.length);
        if (Object.hasOwn(forbidden.workflows ?? {}, callee)) {
          report(`${ref} may call ${callee} in a rehearsal, which ${forbidden.workflows[callee]}`);
          continue;
        }
        if (callers.includes(callee)) continue;
        const passed =
          job.secrets === 'inherit'
            ? secrets
            : Object.fromEntries(
                Object.entries(job.secrets ?? {}).flatMap(([name, value]) => {
                  const passes = held(String(value), secrets).map(([, what]) => what);
                  if (!passes.length) return [];
                  if (passes.length === 1) return [[name, passes[0]]];
                  const secret = passes.map((what) => what.secret).join(' or ');
                  return [[name, { secret, operation: passes.map((what) => what.operation).join('; or ') }]];
                })
              );
        const bound = bindInputs(workflows[callee]?.on?.workflow_call?.inputs ?? {}, job.with, scope, unlessFalsy);
        if (walk(callee, bound, [...callers, file], passed)) writes.add(name);
        continue;
      }
      heldProblems(ref, JSON.stringify(workflow.env ?? {}), secrets, ' in its workflow environment');
      heldProblems(ref, JSON.stringify(job.env ?? {}), secrets, ' in its environment');
      const first = scopeOf({ ...settingsOf(name), needSkipped: false });
      const later = scopeOf({ ...settingsOf(name), needSkipped: false, env: null });
      let ran = false;
      for (const [index, step] of (job.steps ?? []).entries()) {
        const stepScope = ran ? later : first;
        if (truth(condition(step.if, stepScope)) === false) continue;
        const label = `${ref} step ${JSON.stringify(step.name ?? step.uses ?? String(index + 1))}`;
        const tag = stepScope.lookup(['env', 'RELEASE_TAG']);
        if (stepProblems(label, step, stepScope, { secrets, inDraftWorkflow, tag, replaced: ran })) writes.add(name);
        ran = true;
      }
    }
    if (file === draftFile && jobs[draftJob]) {
      const missing = [...writes].filter((name) => name !== draftJob && !needsOf(jobs[draftJob]).includes(name));
      if (missing.length)
        report(
          `${draftCleanup} deletes the rehearsal's draft and must need every job that may write it, or what a later one uploads stays behind: it does not need ${missing.join(', ')}`
        );
    }
    return writes.size > 0;
  };

  walk(
    rehearsal.entry,
    { [rehearsal.input]: true },
    [],
    Object.fromEntries(
      Object.entries(forbidden.secrets ?? {}).map(([name, operation]) => [name, { secret: name, operation }])
    )
  );
  for (const ref of Object.keys(cleanup))
    if (!reached.has(ref)) report(`the rehearsal cleanup job ${ref} is not a job of a workflow a rehearsal enters`);
  for (const ref of Object.keys(skippedJobs))
    if (!reached.has(ref)) report(`the job ${ref} of rehearsal.skipped is not a job of a workflow a rehearsal enters`);
  for (const ref of Object.keys(rehearsal.runs ?? {}))
    if (!sinks.has(ref)) report(`plan.json rehearsal.runs lists ${ref}, which is not a release sink`);
}
