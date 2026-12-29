// Stands in for the phone page and the PC in web-page.slow.test.mjs: the parent's half of docs/remote-web-page.md §5, and a server
// whose pages are made here. It runs one case, named in its address, and tells the front what came of it.
const PAGE = location.origin.replace('://', '://page.');
const ADDRESS = 'http://localhost:5173';
const PART = 65_000;
const encoder = new TextEncoder();
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
async function until(what, test) {
  for (const end = Date.now() + 20_000; ; await sleep(20)) {
    const value = await test();
    if (value) return value;
    if (Date.now() > end) throw new Error(`waited for ${what}; told ${JSON.stringify(told)}`);
  }
}

/** What the page asked of the PC, and the ports of its event streams. */
const app = { seen: [], streams: [] };
const HOOK = `addEventListener('message', async ({ data }) => {
  if (!data?.hook) return;
  const answer = await (0, eval)(data.code).then((value) => ({ value: value ?? null }), (error) => ({ error: String(error) }));
  top.postMessage({ hook: data.hook, ...answer }, '*');
});`;
const html = (title, head = '') =>
  `<!doctype html><html><head><title>${title}</title>${head}<script src="/hook.js"></script></head><body>${title}</body></html>`;
/** 3 MB no text decoder leaves whole; the page makes the same. */
const isFile = (bytes) => bytes.length === 3e6 && bytes.every((byte, i) => byte === ((i * 7 + (i >> 8)) & 255));
const inForm = (body) => {
  const edge = (from) => new TextDecoder('latin1').decode(body.subarray(from, from + 400));
  return body.subarray(
    edge(0).indexOf('\r\n\r\n') + 4,
    body.length - 400 + edge(body.length - 400).lastIndexOf('\r\n--')
  );
};
const POLICIES = {
  self: "default-src 'self'; frame-ancestors 'none'",
  nonce: "default-src 'self'; script-src 'nonce-abc' 'strict-dynamic'; connect-src ws://localhost:*",
};
function serve({ method, path, headers, cookie }, body) {
  const url = new URL(path, ADDRESS);
  const page = (content, more = []) => ({ headers: [['content-type', 'text/html'], ...more], body: content });
  const to = (location) => ({ status: 302, headers: [['location', location]] });
  switch (url.pathname) {
    case '/hook.js':
      return { headers: [['content-type', 'text/javascript']], body: HOOK };
    case '/echo':
    case '/echo/in':
      return {
        body: JSON.stringify({
          method,
          cookie,
          own: Object.fromEntries(headers)['x-own'],
          text: new TextDecoder().decode(body),
        }),
      };
    case '/submit':
      return page(html(isFile(inForm(body)) ? 'posted whole' : 'posted broken'));
    case '/zipped':
      return { headers: [['content-encoding', 'gzip']] };
    case '/to':
      return to(url.searchParams.get('at'));
    case '/nothing':
      return { status: 204 };
    case '/file':
      return { headers: [['content-disposition', 'attachment; filename="x.txt"']], body: 'file' };
    case '/never':
      return null;
    case '/broken':
      return { body: 'part', open: true };
    case '/quiet':
      return page(html('quiet', '<meta name="referrer" content="no-referrer">'));
    case '/strict': {
      const mode = url.searchParams.get('mode');
      const script = `<script nonce="abc" src="/strict.js?${mode}"></script><script>window.foreign = 1</script>`;
      return page(`<!doctype html><title>strict</title>${script}`, [
        ['content-security-policy', POLICIES[mode]],
        ['x-frame-options', 'DENY'],
      ]);
    }
    case '/strict.js':
      return {
        headers: [['content-type', 'text/javascript']],
        body: `new WebSocket('${ADDRESS.replace('http', 'ws')}/echo').onopen = () => { document.title = '${url.search.slice(1)} open ' + typeof foreign; };`,
      };
    default:
      return page(html(`page ${url.search}`));
  }
}

const told = { locations: [], loading: [], outside: [], ports: [], unserved: [], gates: [], painted: 0 };
const waiting = [];
const heard = (test) => new Promise((resolve) => waiting.push({ test, resolve }));
function settle(message) {
  const at = waiting.findIndex(({ test }) => test(message));
  if (at >= 0) waiting.splice(at, 1)[0].resolve(message);
}
const parts = (bytes) =>
  Array.from({ length: Math.ceil(bytes.length / PART) }, (_, i) => bytes.slice(i * PART, (i + 1) * PART).buffer);

function serveWorker(own, address) {
  const bodies = new Map();
  own.onmessage = async ({ data }) => {
    const { t, id } = data;
    if (t === 'outside') return told.outside.push(data.url);
    if (t === 'other-port') return told.ports.push(data.port);
    if (t === 'allowed' || t === 'entered') return settle(data);
    if (t === 'request') bodies.set(id, { request: data, parts: [] });
    const asked = bodies.get(id);
    const bytes = data.body?.bytes ?? (t === 'data' && data.bytes);
    if (bytes) {
      asked.parts.push(bytes);
      own.postMessage({ t: 'credit', id, bytes: bytes.byteLength });
    }
    if (t !== 'end' && !(t === 'request' && data.end)) return;
    app.seen.push({ ...asked.request, address });
    const answer = serve(asked.request, new Uint8Array(await new Blob(asked.parts).arrayBuffer()));
    if (!answer) return;
    const cookie = { value: '1', expires: null, sameSite: 'lax' };
    const cookies =
      asked.request.path === '/cookies'
        ? [
            { ...cookie, name: 'plain', path: '/' },
            { ...cookie, name: 'placed', path: '/echo' },
          ]
        : [];
    own.postMessage({
      t: 'head',
      id,
      status: answer.status ?? 200,
      statusText: '',
      headers: answer.headers ?? [],
      cookies,
    });
    for (const part of parts(encoder.encode(answer.body ?? ''))) own.postMessage({ t: 'data', id, bytes: part });
    if (!answer.open) own.postMessage({ t: 'end', id });
  };
}
/** Echoes whole messages; `/large` starts with one of 4 MiB, `/close` ends. */
function serveSocket(own, { path }) {
  const send = (bytes, text) => {
    const all = parts(bytes);
    for (const [i, part] of all.entries()) own.postMessage({ t: 'data', text, more: i < all.length - 1, bytes: part });
  };
  const held = [];
  own.onmessage = async ({ data }) => {
    if (data.t === 'close') return own.postMessage(data);
    if (data.t !== 'data') return;
    own.postMessage({ t: 'credit', bytes: data.bytes.byteLength });
    held.push(data.bytes);
    if (data.more) return;
    const whole = new Uint8Array(await new Blob(held.splice(0)).arrayBuffer());
    send(
      whole.length === 3e6 ? encoder.encode(isFile(whole) ? 'whole' : 'broken') : whole,
      data.text || whole.length === 3e6
    );
  };
  own.postMessage({ t: 'open', protocol: '' });
  if (path === '/large') send(new Uint8Array(4_194_304), false);
  if (path === '/close') own.postMessage({ t: 'close', code: 4001, reason: 'bye' });
}
function serveEvents(own, { lastEventId }) {
  app.streams.push(own);
  own.postMessage({ t: 'head', status: 200, type: 'text/event-stream' });
  const event = `retry: 50\nid: ${app.streams.length}\ndata: after ${lastEventId || 'none'}\n\n`;
  own.postMessage({ t: 'data', bytes: encoder.encode(event).buffer });
}

const frames = { boot: null, page: null };
let port = null;
let linkedTo = ADDRESS;
function link() {
  port?.close();
  const { port1, port2 } = new MessageChannel();
  port = port1;
  serveWorker(port1, linkedTo);
  frames.boot.contentWindow.postMessage({ mx: 1, t: 'link', address: linkedTo }, PAGE, [port2]);
}
/** A fresh link by the boot frame there is. */
async function relink(address) {
  const linked = heard(({ t }) => t === 'linked');
  linkedTo = address;
  link();
  await linked;
}
const allow = async (ticket, path) => {
  const allowed = heard(({ t, ticket: of }) => t === 'allowed' && of === ticket);
  port.postMessage({ t: 'allow', ticket, ...(path === undefined ? {} : { path }) });
  await allowed;
};
async function boot(clear, more = { session: false }, address = ADDRESS) {
  linkedTo = address;
  frames.boot?.host.remove();
  frames.boot = Object.assign(document.createElement('iframe'), { src: `${PAGE}/__mx/boot.html` });
  frames.boot.host = document.createElement('div');
  frames.boot.host.hidden = true;
  frames.boot.host.attachShadow({ mode: 'closed' }).append(frames.boot);
  const hello = heard(({ t }) => t === 'hello');
  document.body.append(frames.boot.host);
  await hello;
  const prepared = heard(({ t }) => t === 'prepared');
  frames.boot.contentWindow.postMessage({ mx: 1, t: 'prepare', clear, ...more }, PAGE);
  const { ok, why } = await prepared;
  if (!ok) throw new Error(why);
  const linked = heard(({ t }) => t === 'linked');
  link();
  await linked;
}
/** The page frame at `path`, by a new ticket; settles when its navigation met the worker. */
async function enter(path) {
  frames.page?.remove();
  const ticket = crypto.randomUUID();
  await allow(ticket, path);
  const entered = heard(({ t, ticket: of }) => t === 'entered' && of === ticket);
  frames.page = Object.assign(document.createElement('iframe'), {
    referrerPolicy: 'no-referrer',
    src: `${PAGE}/__mx/enter/${ticket}`,
  });
  frames.page.setAttribute('sandbox', 'allow-scripts allow-same-origin allow-forms allow-modals allow-downloads');
  frames.page.style.cssText = 'width:390px;height:600px;border:0';
  document.body.append(frames.page);
  await entered;
}
const title = (text) => until(`the title ${text}`, () => told.locations.at(-1)?.title === text);
async function open(path = '/page?1', clear = false, more = undefined) {
  frames.page?.remove();
  await boot(clear, more);
  await enter(path);
  await title(path.startsWith('/page') ? `page ${new URL(path, ADDRESS).search}` : path.slice(1));
}
/** Runs `work` in the page with `given`. */
const inPage = (work, given) =>
  new Promise((resolve, reject) => {
    const hook = crypto.randomUUID();
    const hear = ({ data }) => {
      if (data?.hook !== hook || !('value' in data || 'error' in data)) return;
      removeEventListener('message', hear);
      if (data.error) reject(new Error(data.error));
      else resolve(data.value);
    };
    addEventListener('message', hear);
    frames.page.contentWindow.postMessage({ hook, code: `(async () => (${work})(${JSON.stringify(given)}))()` }, PAGE);
  });
/** Clicks a link in the page, once the task that makes it is over: it leaves the document it runs in. */
const click = (attributes) =>
  inPage((given) => {
    const a = Object.assign(document.createElement('a'), given);
    document.body.append(a);
    setTimeout(() => a.click(), 20);
  }, attributes);

addEventListener('message', async ({ source, origin, data, ports }) => {
  if (origin !== PAGE || data?.mx !== 1) return;
  if (source === frames.boot?.contentWindow) return data.t === 'need' ? told.deaf || link() : settle(data);
  const own = frames.page?.contentWindow;
  let above = source;
  while (above !== own && above.parent !== above) above = above.parent;
  if (above !== own) return;
  if (data.t === 'gate') {
    told.gates.push(data.ticket);
    await allow(data.ticket);
    source.postMessage({ mx: 1, t: 'pass', ticket: data.ticket }, PAGE);
  } else if (data.t === 'socket') serveSocket(ports[0], data);
  else if (data.t === 'events') serveEvents(ports[0], data);
  else if (data.t === 'other-port') told.ports.push(data.port);
  else if (source !== own) return;
  else if (data.t === 'location') told.locations.push(data);
  else if (data.t === 'loading') told.loading.push(data.on);
  else if (data.t === 'painted') told.painted += 1;
  else if (data.t === 'outside') told.outside.push(data.url);
  else if (data.t === 'unserved') {
    told.unserved.push(data.path);
    void open(data.path);
  }
});

const go = (to) => frames.page.contentWindow.postMessage({ mx: 1, t: 'go', to }, PAGE);
const front = (what) => fetch(`/do/${what}`);
const kit = {
  ADDRESS,
  PAGE,
  app,
  told,
  frames,
  until,
  sleep,
  open,
  boot,
  relink,
  enter,
  title,
  inPage,
  click,
  go,
  front,
};
const name = location.search.slice(1);
const { default: work } = await import(`/case/${name}`);
// One tab at a time has the page host (§5): Safari keeps those of the cases before.
const answer = await navigator.locks.request('page host', () =>
  work(kit)
    .then(
      (value) => ({ value }),
      (error) => ({ error: String(error?.stack ?? error) })
    )
    .finally(() => document.body.replaceChildren())
);
await fetch(`/told/${name}`, { method: 'POST', body: JSON.stringify(answer) });
