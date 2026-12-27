// Builds the statistics pages as static files for the operator's web page, and writes them where that page carries them:
//   npm run build:stats-page -- <checkout of the statistics server>
// `owner-page/statistics/` is made anew, and the menu's entries between the marks in `owner-page/index.html`. The same
// source gives the same bytes.
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import postcss from 'postcss';
import { build, parseAst } from 'vite';

const RENDERER = fileURLToPath(new URL('../src/renderer/', import.meta.url));
const WEB = join(RENDERER, 'stats/web');
const WORDS = JSON.parse(readFileSync(join(RENDERER, 'locales/ko.json'), 'utf8'));
const MARKS = /(<!-- statistics: [^>]* -->\n)[\s\S]*?( *<!-- \/statistics -->)/;
/** What the formats of the figures write themselves. */
const FORMATS = '년월일시간분초개';

/** The parts of the app that act on the app have a stand-in. */
const standIns = {
  name: 'stats-page-stand-ins',
  enforce: 'pre',
  resolveId: (source, importer) =>
    /(^|\/)(stats-addons|connector-login-dialogs)$/.test(source) && importer ? join(WEB, 'addons.tsx') : null,
};

const bundle = async (entry, options) => {
  const { output } = await build({
    configFile: false,
    root: RENDERER,
    base: './',
    publicDir: false,
    logLevel: 'warn',
    esbuild: { jsx: 'automatic', legalComments: 'eof' },
    plugins: [standIns],
    ...options,
    build: {
      write: false,
      target: ['chrome123', 'firefox128', 'safari17.4'],
      assetsInlineLimit: 0,
      cssCodeSplit: false,
      modulePreload: false,
      ...options.build,
      rollupOptions: {
        input: join(WEB, entry),
        preserveEntrySignatures: 'strict',
        output: {
          format: 'es',
          entryFileNames: 'page.js',
          assetFileNames: '[name][extname]',
          inlineDynamicImports: true,
        },
      },
    },
  });
  return output;
};

/** Every string a script writes, templates in their parts. */
function stringsOf(code) {
  const found = new Set();
  const walk = (node) => {
    if (!node || typeof node !== 'object') return;
    if (Array.isArray(node)) return node.forEach(walk);
    if (node.type === 'Literal' && typeof node.value === 'string') found.add(node.value);
    else if (node.type === 'TemplateElement') found.add(node.value.cooked);
    else if (node.type === 'Property' && node.key.type === 'Identifier') found.add(node.key.name);
    else if (node.type === 'MemberExpression' && node.property.type === 'Identifier') found.add(node.property.name);
    for (const key in node) if (key !== 'type') walk(node[key]);
  };
  walk(parseAst(code).body);
  return found;
}

/** Of the app's words those the script asks for. */
const wordsFor = (strings) =>
  Object.fromEntries(
    Object.entries(WORDS).filter(([key]) => strings.has(key) || strings.has(key.replace(/_[a-z]+$/, '')))
  );

/** `a, :is(b, c)` as `['a', ':is(b, c)']`. */
function listOf(text) {
  const parts = [''];
  let depth = 0;
  for (const letter of text) {
    if (letter === '(') depth++;
    if (letter === ')') depth--;
    if (letter === ',' && !depth) parts.push('');
    else parts[parts.length - 1] += letter;
  }
  return parts;
}

/** Takes from the app's styles what can meet something the script draws. A rule for all elements of a kind stays out, and
 *  so does all but the values on the document itself: the page around has its own. */
function stylesFor(css, strings, letters) {
  const words = new Set([...strings].flatMap((text) => text.split(/[^\w-]+/)));
  const said = (name) =>
    words.has(name) ||
    [...name.matchAll(/-/g)].some(
      ({ index }) => words.has(name.slice(0, index + 1)) && words.has(name.slice(index + 1))
    );
  const marked = (name) =>
    !name.startsWith('data-') ||
    said(name) ||
    words.has(name.slice(5).replace(/-(\w)/g, (_, letter) => letter.toUpperCase()));
  const meets = (selector) => {
    let rest = selector;
    for (let at = rest.search(/:(is|where|not|has)\(/); at >= 0; at = rest.search(/:(is|where|not|has)\(/)) {
      const from = rest.indexOf('(', at) + 1;
      let to = from;
      for (let depth = 1; depth; to++) depth += { '(': 1, ')': -1 }[rest[to]] ?? 0;
      const [kind, inside] = [rest.slice(at + 1, from - 1), rest.slice(from, to - 1)];
      if (['is', 'where'].includes(kind) && !listOf(inside).some(meets)) return false;
      rest = `${rest.slice(0, at)}${kind === 'is' && !/[.[#]/.test(rest) ? ' ' : ''}${rest.slice(to)}`;
    }
    return (
      [...rest.matchAll(/\.(-?[a-z_][\w-]*)/gi)].every(([, name]) => said(name)) &&
      [...rest.matchAll(/\[([\w-]+)/g)].every(([, name]) => marked(name))
    );
  };
  const own = (selector) => /[.[]|^(:root|html\b)|::-webkit-scrollbar/.test(selector);
  const isDocument = (selector) => /^(:root|html|body|#root)(?![\w-])/.test(selector.split(/\s+/).at(-1));
  const sheet = postcss.parse(css);
  sheet.walkRules((rule) => {
    if (rule.parent.type === 'atrule' && /keyframes$/.test(rule.parent.name)) return;
    const kept = listOf(rule.selector).filter((selector) => own(selector) && meets(selector));
    if (!kept.length) return void rule.remove();
    rule.selector = kept.join();
    if (kept.every(isDocument)) rule.each((node) => void (node.prop?.startsWith('--') || node.remove()));
  });
  sheet.walkAtRules('font-face', (face) => {
    const [family, ranges] = ['font-family', 'unicode-range'].map((name) =>
      face.nodes.find(({ prop }) => prop === name)
    );
    const needed = ranges?.value.split(',').some((range) => {
      const [first, last = first] = range.trim().slice(2).split('-');
      return [...letters].some(
        (letter) => letter.codePointAt(0) >= parseInt(first, 16) && letter.codePointAt(0) <= parseInt(last, 16)
      );
    });
    if (!needed || !/Pretendard/.test(family.value)) return void face.remove();
    // The page's own face of the first name comes before it, and this one has what that one lacks.
    family.value = 'Pretendard';
  });
  const drop = (kind, isUsed) => {
    let dropped = 0;
    sheet[kind]((node) => {
      if (isUsed(node)) return;
      node.remove();
      dropped++;
    });
    return dropped;
  };
  // The script writes the names of some values in two parts, as in `var(--stats-${ink})`.
  const written = [...strings].flatMap((text) => text.match(/--[a-z][\w-]*/g) ?? []);
  const isWritten = (prop) => written.some((name) => (name.endsWith('-') ? prop.startsWith(name) : prop === name));
  for (let dropped = 1; dropped; ) {
    const text = sheet.toString();
    const varied = new Set([...text.matchAll(/var\((--[\w-]+)/g)].map(([, name]) => name));
    dropped =
      drop('walkDecls', ({ prop }) => !prop.startsWith('--') || varied.has(prop) || isWritten(prop)) +
      drop('walkAtRules', ({ name, params, nodes }) => {
        if (/keyframes$/.test(name)) return new RegExp(`animation(-name)?:[^;}]*${params}\\b`).test(text);
        return name === 'property' ? varied.has(params) : !nodes || nodes.length > 0;
      }) +
      drop('walkRules', ({ nodes }) => nodes.length > 0);
  }
  return sheet.toString();
}

async function menu() {
  const [{ code }] = await bundle('menu.tsx', {
    build: { ssr: true, minify: false },
    ssr: { noExternal: true, target: 'node' },
    define: { STATS_WORDS: JSON.stringify(WORDS) },
  });
  const { menuHtml } = await import(`data:text/javascript;base64,${Buffer.from(code).toString('base64')}`);
  return menuHtml().replace(/<\/?section>|<h2>|<a /g, (tag) => `\n    ${tag.endsWith('section>') ? '' : '  '}${tag}`);
}

const [, , given] = process.argv;
const page = given && resolve(process.env.INIT_CWD ?? '.', given, 'owner-page');
if (!page || !existsSync(join(page, 'index.html'))) {
  throw new Error('Name the checkout of the statistics server: npm run build:stats-page -- <folder>');
}

const output = await bundle('page.tsx', { define: { 'process.env.NODE_ENV': '"production"' } });
const script = output.find(({ type }) => type === 'chunk');
const strings = stringsOf(script.code);
const words = wordsFor(strings);
const styles = stylesFor(
  String(output.find(({ fileName }) => fileName.endsWith('.css')).source),
  strings,
  new Set([...Object.values(words), ...strings, FORMATS].join(''))
);

const files = new Map([
  ['page.js', script.code.replace('STATS_WORDS', () => JSON.stringify(words))],
  ['page.css', styles],
  ...output
    .filter(({ type, fileName }) => type === 'asset' && styles.includes(fileName))
    .map(({ fileName, source }) => [fileName, source]),
]);
const folder = join(page, 'statistics');
rmSync(folder, { recursive: true, force: true });
mkdirSync(folder);
for (const [name, body] of files) writeFileSync(join(folder, name), body);

const index = join(page, 'index.html');
const html = readFileSync(index, 'utf8');
if (!MARKS.test(html)) throw new Error('owner-page/index.html has no place for the menu of the statistics.');
const entries = await menu();
writeFileSync(
  index,
  html.replace(MARKS, (_, from, till) => `${from}${entries.slice(1)}\n${till}`)
);
for (const [name, { length }] of files) console.log(`${String(length).padStart(8)}  statistics/${name}`);
