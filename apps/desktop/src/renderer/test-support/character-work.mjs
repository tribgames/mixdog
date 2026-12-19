// The work string, regular-expression, array and map built-ins do while code runs: a count that does not depend on how
// busy the machine is. Counted, each call by what it reads:
// - string searches and compares (indexOf, lastIndexOf, includes, startsWith, endsWith, split): the characters read up
//   to where the search stopped, or the prefix or suffix compared;
// - trims: the blanks removed, plus one; charCodeAt, charAt, at: one; slice, substring: one (the characters are shared,
//   and what reads them is counted);
// - regular-expression matching through exec, and so test, match and replace with an expression: the input up to where
//   the match ended (an anchored expression that fails: one character);
// - array walks, copies and joins (map, filter, forEach, reduce, flatMap, flat, some, every, find, findIndex, findLast,
//   includes, indexOf, lastIndexOf, iteration and spread, slice, concat, join): the items walked, joined strings by
//   their length;
// - Map get, has and set: a string key's length.
// Not counted: indexed reads (`text[i]`, `array[i]`), comparisons with `===` or `<` (strings included), concatenation
// (`+`, template literals), and replace by a string pattern.

const length = (value) => (typeof value === 'string' ? value.length : 0);
const items = (value) => (value && typeof value.length === 'number' ? value.length : 0);

/** How far `indexOf` read from `from` to find `needle` (`found` its answer). */
const forward = (string, needle, from, found) => {
  const start = Math.max(0, Math.min(string.length, Number(from) || 0));
  return found < 0 ? string.length - start : found + length(needle) - start;
};

const anchored = (regexp) => regexp.sticky || (regexp.source.startsWith('^') && !regexp.multiline);

const COSTS = [
  [String.prototype, 'split', (string) => string.length],
  [
    String.prototype,
    'includes',
    (string, [needle, from], found) => forward(string, needle, from, found ? string.indexOf(needle, from) : -1),
  ],
  [String.prototype, 'indexOf', (string, [needle, from], found) => forward(string, needle, from, found)],
  [
    String.prototype,
    'lastIndexOf',
    (string, [, from], found) => {
      const start = from === undefined ? string.length : Math.min(string.length, Number(from) || 0);
      return found < 0 ? start : start - found;
    },
  ],
  [String.prototype, 'startsWith', (_string, [prefix]) => length(prefix)],
  [String.prototype, 'endsWith', (_string, [suffix]) => length(suffix)],
  [String.prototype, 'slice', () => 1],
  [String.prototype, 'substring', () => 1],
  [String.prototype, 'trim', (string, _args, result) => string.length - result.length + 1],
  [String.prototype, 'trimEnd', (string, _args, result) => string.length - result.length + 1],
  [String.prototype, 'trimStart', (string, _args, result) => string.length - result.length + 1],
  [String.prototype, 'charCodeAt', () => 1],
  [String.prototype, 'charAt', () => 1],
  [String.prototype, 'at', () => 1],
  [
    RegExp.prototype,
    'exec',
    (regexp, [input], match, before) => {
      const text = String(input);
      const start = regexp.global || regexp.sticky ? before : 0;
      if (match) return match.index + match[0].length - start;
      return anchored(regexp) ? 1 : text.length - start;
    },
  ],
  [Array.prototype, 'join', (array) => array.reduce((sum, item) => sum + length(item) + 1, 0)],
  [Array.prototype, 'slice', (_array, _args, result) => result.length],
  [Array.prototype, 'concat', (array, args) => items(array) + args.reduce((sum, item) => sum + items(item), 0)],
  [Array.prototype, 'map', (array) => array.length],
  [Array.prototype, 'filter', (array) => array.length],
  [Array.prototype, 'forEach', (array) => array.length],
  [Array.prototype, 'reduce', (array) => array.length],
  [Array.prototype, 'flatMap', (array) => array.length],
  [Array.prototype, 'flat', (array) => array.length],
  [Array.prototype, 'some', (array) => array.length],
  [Array.prototype, 'every', (array) => array.length],
  [Array.prototype, 'find', (array) => array.length],
  [Array.prototype, 'findIndex', (array) => array.length],
  [Array.prototype, 'findLast', (array) => array.length],
  [Array.prototype, 'includes', (array) => array.length],
  [Array.prototype, 'indexOf', (array, _args, found) => (found < 0 ? array.length : found + 1)],
  [Array.prototype, 'lastIndexOf', (array) => array.length],
  [Array.prototype, Symbol.iterator, (array) => array.length],
  [Map.prototype, 'get', (_map, [key]) => length(key)],
  [Map.prototype, 'has', (_map, [key]) => length(key)],
  [Map.prototype, 'set', (_map, [key]) => length(key)],
];

/** Starts counting; `stop()` ends it and gives the count, `count()` reads it meanwhile. One count runs at a time. */
export function countCharacterWork() {
  let count = 0;
  let inside = false;
  const originals = COSTS.map(([owner, name, cost]) => {
    const original = owner[name];
    // A string or expression built-in that calls another (split calling exec) is counted once; an array's callbacks
    // are the caller's code, counted as it runs.
    const nests = owner !== Array.prototype;
    owner[name] = function counted(...args) {
      if (inside) return original.apply(this, args);
      const before = this instanceof RegExp ? this.lastIndex : 0;
      inside = nests;
      let result;
      try {
        result = original.apply(this, args);
      } finally {
        inside = false;
      }
      inside = true;
      try {
        count += cost(this, args, result, before);
      } finally {
        inside = false;
      }
      return result;
    };
    return () => {
      owner[name] = original;
    };
  });
  return {
    count: () => count,
    stop: () => {
      for (const restore of originals) restore();
      return count;
    },
  };
}
