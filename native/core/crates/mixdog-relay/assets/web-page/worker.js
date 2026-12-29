// The service worker of the page host (docs/remote-web-page.md §5, §6): answers every request of the PC's page through the port the
// parent handed over by the boot frame, and a document only in the page frame and below it.
const MAIN = '__MAIN__';
const PAGE_SCRIPT = '__PAGE_SCRIPT__';
const UNSERVED = '__UNSERVED__';
const HOST = location.origin;
const BOOT = `${HOST}/__mx/boot.html`;
const ENTER = '/__mx/enter/';
const ANCESTORS = `frame-ancestors ${MAIN} ${HOST}`;

const DOWN_CREDIT = 1_048_576;
const UP_CREDIT = 262_144;
const HIGH_WATER = 262_144;
const PART_BYTES = 65_000;
const MAX_REQUESTS = 100;
const MAX_BODIES_BYTES = 67_108_864;
const MAX_REFERER_CHARS = 8_192;
const ASK_EVERY_MS = 500;
const ASK_TIMES = 20;
const HELD_MS = 10_000;

const encoder = new TextEncoder();
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** The port to the parent, and the address it stands for. */
let link = null;
let asking = null;
let links = 0;
let nextId = 1;
const streams = new Map();
/** What the parent let in, by ticket; what a ticket was redirected to, by the client its own navigation makes; the requests behind a
 * gate. */
const tickets = new Map();
const entered = new Map();
const held = new Map();
/** The address each document and worker of a page belongs to, '' for one of an earlier opening; the boot frame keeps a copy for the
 * time this worker is stopped. */
const pages = new Map();
let active = 0;
const waiting = [];
let bodiesBytes = 0;

addEventListener('install', () => {
  if (!self.cookieStore) throw new Error('no cookieStore');
});

addEventListener('message', (event) => {
  const { source, data, ports } = event;
  // The address a client was made with, and nested: only the frame the parent made is both (the relay and `frame-ancestors` keep
  // others out of the bootstrap).
  if (source?.url !== BOOT || source.frameType !== 'nested') return;
  if (data?.t === 'take') event.waitUntil(skipWaiting());
  else if (data?.t === 'link' && ports[0]) event.waitUntil(take(source, data, ports[0]));
});

async function take(boot, { address, pages: known }, port) {
  links += 1;
  const turn = links;
  const url = new URL(address);
  const script = PAGE_SCRIPT.replace('__ADDRESS__', url.origin);
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', encoder.encode(script)));
  // The parent makes a boot frame for each opening of an address, and its page frame after the first link: who is here before is not
  // of this opening.
  const others = known ? [] : await clients.matchAll({ includeUncontrolled: true, type: 'all' });
  const mine = {
    port,
    boot,
    address: url.origin,
    number: url.port || '80',
    script,
    hash: `'sha256-${btoa(String.fromCharCode(...digest))}'`,
  };
  if (turn !== links) return port.close();
  dropLink();
  tickets.clear();
  entered.clear();
  link = mine;
  for (const [id, of] of known ?? []) pages.set(id, of);
  for (const { id } of others) if (!pages.has(id)) pages.set(id, '');
  if (!known) boot.postMessage({ t: 'pages', pages: [...pages] });
  port.onmessage = ({ data }) => {
    if (link !== mine) return;
    if (data.t === 'allow') allow(data);
    else streams.get(data.id)?.(data);
  };
  port.onclose = () => {
    if (link === mine) dropLink();
  };
  boot.postMessage({ t: 'linked' });
  asking?.done(mine);
}

function allow({ ticket, path }) {
  if (path === undefined) {
    const request = held.get(ticket);
    tickets.set(ticket, request?.address === link.address ? request : null);
  } else {
    const to = path.startsWith('/') ? new URL(path, HOST) : null;
    if (to?.origin !== HOST || isOwnPath(to.pathname)) return;
    tickets.set(ticket, { path: to.pathname + to.search, hash: to.hash });
  }
  link.port.postMessage({ t: 'allowed', ticket });
}

function dropLink() {
  if (!link) return;
  link.port.close();
  link = null;
  for (const tell of [...streams.values()]) tell({ t: 'error', word: 'lost' });
}

const bootFrames = async () =>
  (await clients.matchAll({ includeUncontrolled: true, type: 'window' })).filter(
    ({ url, frameType }) => url === BOOT && frameType === 'nested'
  );

/** The link, asked for anew when this worker was started without one or the boot frame that gave it is gone; null after 10 s. */
async function getLink() {
  const now = link;
  if (now) {
    if ((await clients.get(now.boot.id)) && link === now) return now;
    if (link === now) dropLink();
  }
  if (link) return link;
  if (!asking) {
    let done;
    const answered = new Promise((resolve) => {
      done = resolve;
    });
    asking = { answered, done };
    void (async () => {
      for (let time = 0; time < ASK_TIMES && !link; time += 1) {
        for (const boot of await bootFrames()) boot.postMessage({ t: 'need' });
        await Promise.race([answered, sleep(ASK_EVERY_MS)]);
      }
      done(link);
      asking = null;
    })();
  }
  return asking.answered;
}

function belongs(id, address) {
  if (!id || pages.get(id) === address) return;
  pages.set(id, address);
  link?.boot.postMessage({ t: 'pages', pages: [[id, address]] });
}

/** The way of a request that came now: the link of the address of the page that sent it, as often as it is asked for. Null when there
 * is no link in time, false once the page host is another address's, or when nothing tells the page. */
function wayOf({ request, clientId }) {
  let address = pages.get(clientId);
  // A navigation ends with its frame, so it is of the link there was, or of the opening whose boot frame was there.
  const navigates = request.mode === 'navigate';
  if (navigates) address ??= link?.address;
  const boots = navigates && address === undefined ? bootFrames() : [];
  return async () => {
    const there = await boots;
    for (;;) {
      const on = await getLink();
      if (!on) return null;
      if (address === undefined) {
        // A frame or worker made without a request. Those of an earlier opening were noted at the link; one that is gone tells nothing.
        const present = navigates
          ? there.some(({ id }) => id === on.boot.id)
          : pages.has(clientId) || (await clients.get(clientId));
        if (link !== on) continue;
        if (present && !navigates) belongs(clientId, pages.get(clientId) ?? on.address);
        address = navigates ? (present ? on.address : '') : (pages.get(clientId) ?? '');
      }
      return on.address === address && on;
    }
  };
}
const unlinked = (on) => (on === null ? notConnected() : Response.error());

const isOwnPath = (path) => /^\/__mx(\/|$)/u.test(path);
const isLoopback = (url) =>
  /^(localhost|127\.0\.0\.1|\[::1\])$/u.test(url.hostname) && /^(https?|wss?):$/u.test(url.protocol);
/** Whether `url` is the page's own server: the page host stands for it, and its scripts may name it itself. */
const isAddress = (url, on) =>
  url.origin === HOST || (isLoopback(url) && url.protocol === 'http:' && (url.port || '80') === on.number);
const askOther = (on, url) =>
  on.port.postMessage({ t: 'other-port', port: Number(url.port || (url.protocol === 'https:' ? 443 : 80)) });

addEventListener('fetch', (event) => {
  const { request } = event;
  const url = new URL(request.url);
  if (url.origin === HOST) {
    if (isOwnPath(url.pathname) && !url.pathname.startsWith(ENTER)) return;
    if (request.mode === 'navigate') return event.respondWith(serveDocument(event, request, url));
  } else if (!isLoopback(url)) return;
  event.respondWith(serveFile(event, request, url));
});

async function serveFile(event, request, url) {
  const way = wayOf(event);
  const on = await way();
  if (!on) return unlinked(on);
  if (!isAddress(url, on)) {
    askOther(on, url);
    return Response.error();
  }
  return answer(way, request, url, null);
}

async function serveDocument(event, request, url) {
  if (request.destination === 'document') return closed();
  const way = wayOf(event);
  const on = await way();
  if (!on) return unlinked(on);
  belongs(event.resultingClientId, on.address);
  // One client from the ticket to the page it was redirected to: a navigation of another frame to the same path has its own.
  const own = event.resultingClientId;
  if (url.pathname.startsWith(ENTER)) return enter(on, url.pathname.slice(ENTER.length), own);
  const known = entered.get(own);
  entered.delete(own);
  if (!known && !request.referrer.startsWith(`${HOST}/`)) return gate(on, event, request, url);
  // An answer that is no document leaves the page where it is; behind a gate that is the page before it.
  const stays = async () => {
    const client = known?.gate && (await clients.get(known.gate));
    if (client) client.postMessage({ mx: 1, t: 'back' });
    for (const page of await clients.matchAll({ type: 'window' })) page.postMessage({ mx: 1, t: 'stays' });
  };
  return answer(way, known?.request ?? request, url, () => event.waitUntil(stays()));
}

function enter(on, ticket, own) {
  const to = tickets.get(ticket);
  tickets.delete(ticket);
  if (!to || !own) return page(200, UNSERVED, "script-src 'unsafe-inline'");
  held.delete(ticket);
  on.port.postMessage({ t: 'entered', ticket });
  entered.set(own, to);
  return Response.redirect(`${HOST}${to.path}${to.hash}`, 302);
}

/** Holds a request that nothing shows to come from the page, and lets its frame ask the parent. */
function gate(on, event, request, url) {
  const ticket = crypto.randomUUID();
  const { address } = on;
  held.set(ticket, { address, path: url.pathname + url.search, hash: url.hash, request, gate: event.resultingClientId });
  event.waitUntil(sleep(HELD_MS).then(() => held.delete(ticket)));
  const script = `
navigator.serviceWorker.addEventListener('message', (event) => {
  if (event.data?.mx === 1 && event.data.t === 'back' && parent === top) history.back();
});
navigator.serviceWorker.startMessages();
addEventListener('message', ({ source, origin, data }) => {
  if (source === top && origin === '${MAIN}' && data?.mx === 1 && data.t === 'pass' && data.ticket === '${ticket}')
    location.replace('${ENTER}${ticket}');
});
top.postMessage({ mx: 1, t: 'gate', ticket: '${ticket}' }, '${MAIN}');`;
  return page(200, `<!doctype html><title></title><script>${script}</script>`, "script-src 'unsafe-inline'");
}

/** A document of the worker's own. */
function page(status, html, allowed = '') {
  const headers = {
    'content-type': 'text/html; charset=utf-8',
    'cache-control': 'no-store',
    'content-security-policy': `default-src 'none'; ${allowed}; ${ANCESTORS}`,
    'origin-agent-cluster': '?1',
  };
  return new Response(html, { status, headers });
}
const notConnected = () => page(504, '<!doctype html><title></title><p>The PC is not connected.');
const closed = () =>
  new Response(null, {
    status: 403,
    headers: { 'content-security-policy': "sandbox; default-src 'none'; frame-ancestors 'none'" },
  });

/** Waits, unread, for one of the places the parent serves at once; false when the page gave up before. */
async function place(signal) {
  if (active < MAX_REQUESTS) {
    active += 1;
    return true;
  }
  return new Promise((resolve) => {
    const take = () => {
      signal.removeEventListener('abort', leave);
      active += 1;
      resolve(true);
    };
    const leave = () => {
      waiting.splice(waiting.indexOf(take), 1);
      resolve(false);
    };
    waiting.push(take);
    signal.addEventListener('abort', leave, { once: true });
  });
}
function leavePlace() {
  active -= 1;
  waiting.shift()?.();
}

/** The whole body of a request; null when the bodies held together would pass their limit. */
async function readBody(request) {
  if (request.method === 'GET' || request.method === 'HEAD') return new Uint8Array();
  const parts = [];
  let length = 0;
  const add = (part) => {
    length += part.byteLength;
    bodiesBytes += part.byteLength;
    parts.push(part);
    return bodiesBytes <= MAX_BODIES_BYTES;
  };
  let fits = true;
  try {
    if (request.body) {
      const reader = request.body.getReader();
      for (let next = await reader.read(); !next.done && fits; next = await reader.read()) fits = add(next.value);
      if (!fits) void reader.cancel().catch(() => undefined);
    } else fits = add(new Uint8Array(await request.arrayBuffer()));
  } catch (error) {
    bodiesBytes -= length;
    throw error;
  }
  if (!fits) {
    bodiesBytes -= length;
    return null;
  }
  const whole = new Uint8Array(length);
  let at = 0;
  for (const part of parts) {
    whole.set(part, at);
    at += part.byteLength;
  }
  return whole;
}

/** Asks the PC by `way`. `stays` for a document: called when its answer is none. */
async function answer(way, request, url, stays) {
  if (!(await place(request.signal))) return Response.error();
  let body = null;
  let over = false;
  const leave = () => {
    if (over) return;
    over = true;
    bodiesBytes -= body?.byteLength ?? 0;
    leavePlace();
  };
  try {
    body = await readBody(request);
  } catch {
    leave();
    return Response.error();
  }
  if (!body) {
    leave();
    return page(413, '<!doctype html><title></title><p>This upload is too large for this phone.');
  }
  const fields = await requestFields(request, url, body.byteLength);
  const again = request.method === 'GET' || request.method === 'HEAD';
  for (let time = 0; ; time += 1) {
    const on = await way();
    if (!on) {
      leave();
      return unlinked(on);
    }
    const asked = ask(on, fields, body, request.signal, leave);
    const head = await asked.head;
    if (head) return respond(way, request.method, url, head, asked.body, stays);
    // Nothing of a lost answer reached the page: what changes nothing on the PC is asked once more.
    if (!asked.lost() || !again || time > 0 || request.signal.aborted) {
      leave();
      return Response.error();
    }
  }
}

async function requestFields(request, url, length) {
  const headers = [...request.headers].filter(([name]) => name !== 'accept-encoding');
  const cookies =
    request.credentials === 'omit' ? [] : await cookieStore.getAll({ url: `${HOST}${url.pathname}` });
  const from = request.referrer ? new URL(request.referrer) : null;
  const referer = from?.origin === HOST && !isOwnPath(from.pathname) ? from.pathname + from.search : '';
  return {
    method: request.method,
    path: url.pathname + url.search,
    headers,
    dest: request.destination,
    mode: request.mode,
    referer: referer.length <= MAX_REFERER_CHARS ? referer : '',
    cookie: cookies.map(({ name, value }) => (name ? `${name}=${value}` : value)).join('; '),
    length,
  };
}

/** One request over the port: its head (null when there is none), its body as a stream, and whether the PC was lost. */
function ask(on, fields, body, signal, leave) {
  const id = nextId++;
  let resolveHead;
  const head = new Promise((resolve) => {
    resolveHead = resolve;
  });
  let controller;
  let open = true;
  let headed = false;
  let lost = false;
  let untold = 0;
  let sent = 0;
  let credit = UP_CREDIT;
  let ended = false;
  const say = (t, more, transfer = []) => on.port.postMessage({ t, id, ...more }, transfer);
  const over = () => {
    open = false;
    streams.delete(id);
    signal.removeEventListener('abort', giveUp);
  };
  const giveUp = () => {
    if (!open) return;
    over();
    say('cancel');
    leave();
    resolveHead(null);
    controller.error(new DOMException('The request was aborted.', 'AbortError'));
  };
  const stream = new ReadableStream(
    {
      start(own) {
        controller = own;
      },
      pull() {
        if (!open || untold === 0) return;
        if (untold < DOWN_CREDIT / 4 && controller.desiredSize < HIGH_WATER) return;
        say('credit', { bytes: untold });
        untold = 0;
      },
      cancel() {
        if (!open) return;
        over();
        say('cancel');
        leave();
      },
    },
    new ByteLengthQueuingStrategy({ highWaterMark: HIGH_WATER })
  );
  const push = (bytes) => {
    if (!bytes?.byteLength) return;
    untold += bytes.byteLength;
    controller.enqueue(new Uint8Array(bytes));
  };
  /** The body in parts, as far as the credit goes; the first with the request itself. */
  const part = () => {
    const size = Math.min(PART_BYTES, credit, body.byteLength - sent);
    const bytes = body.slice(sent, sent + size).buffer;
    sent += size;
    credit -= size;
    ended = sent === body.byteLength;
    return bytes;
  };
  const pump = () => {
    while (open && !ended && credit > 0) {
      const bytes = part();
      say('data', { bytes }, [bytes]);
      if (ended) say('end');
    }
  };
  streams.set(id, (message) => {
    if (message.t === 'credit') {
      credit += message.bytes;
      pump();
    } else if (message.t === 'data') push(message.bytes);
    else if (message.t === 'head') {
      headed = true;
      push(message.body?.bytes);
      resolveHead(message);
      if (message.end) finish();
    } else if (message.t === 'end') finish();
    else if (message.t === 'error') {
      lost = message.word === 'lost';
      over();
      // Before its head the request may be asked again, in the same place.
      if (headed) leave();
      resolveHead(null);
      controller.error(new TypeError('The PC broke off the answer.'));
    }
  });
  const finish = () => {
    over();
    leave();
    controller.close();
  };
  signal.addEventListener('abort', giveUp);
  const first = part();
  const whole = ended;
  if (first.byteLength) say('request', { ...fields, body: { bytes: first }, end: whole }, [first]);
  else say('request', { ...fields, end: true });
  pump();
  return { head, body: stream, lost: () => lost };
}

const DROPPED = [
  'x-frame-options',
  'strict-transport-security',
  'clear-site-data',
  'report-to',
  'reporting-endpoints',
  'nel',
];

/** The browser's answer from the PC's: its cookies set, its places in the page host's words. */
async function respond(way, method, url, head, body, stays) {
  const refuse = (response) => {
    void body.cancel();
    return response;
  };
  const on = await way();
  if (!on) return refuse(unlinked(on));
  const headers = new Headers();
  for (const [name, value] of head.headers) {
    try {
      headers.append(name, value);
    } catch {
      // A header a browser cannot carry.
    }
  }
  for (const name of DROPPED) headers.delete(name);
  await Promise.all((head.cookies ?? []).map((cookie) => cookieStore.set(cookie).catch(() => undefined)));

  const location = head.status >= 300 && head.status < 400 ? headers.get('location') : null;
  if (location !== null) {
    let to;
    try {
      to = new URL(location, `${HOST}${url.pathname}${url.search}`);
    } catch {
      return refuse(Response.error());
    }
    if (isAddress(to, on)) {
      if (isOwnPath(to.pathname)) return refuse(stays ? page(502, '') : new Response(null, { status: 502 }));
      headers.set('location', `${HOST}${to.pathname}${to.search}${to.hash}`);
    } else if (isLoopback(to)) {
      askOther(on, to);
      stays?.();
      return refuse(stays ? new Response(null, { status: 204 }) : Response.error());
    } else if (stays) {
      if (/^https?:$/u.test(to.protocol)) on.port.postMessage({ t: 'outside', url: to.href });
      stays();
      return refuse(new Response(null, { status: 204 }));
    }
  }

  const { status, statusText } = head;
  const none = location === null && [204, 205, 304].includes(status);
  if (stays) {
    documentHeaders(on, headers);
    if (none || /^\s*attachment/iu.test(headers.get('content-disposition') ?? '')) stays();
  }
  if (none || location !== null || method === 'HEAD') return refuse(new Response(null, { status, statusText, headers }));
  const encoding = headers.get('content-encoding');
  // Asked for none, some servers still send files they keep compressed.
  if (encoding === 'gzip' || encoding === 'deflate') {
    headers.delete('content-encoding');
    headers.delete('content-length');
    body = body.pipeThrough(new DecompressionStream(encoding));
  }
  if (stays && /^\s*text\/html/iu.test(headers.get('content-type') ?? '')) {
    headers.delete('content-length');
    body = body.pipeThrough(injected(on.script));
  }
  return new Response(body, { status, statusText, headers });
}

function documentHeaders(on, headers) {
  const policy = headers.get('content-security-policy');
  headers.delete('content-security-policy');
  // Several policies in one value are all in force, and so stay apart.
  for (const one of policy?.split(',') ?? []) {
    const fitted = fitPolicy(on, one);
    if (fitted) headers.append('content-security-policy', fitted);
  }
  headers.append('content-security-policy', ANCESTORS);
  const referrer = headers.get('referrer-policy')?.split(',').at(-1)?.trim().toLowerCase();
  headers.set(
    'referrer-policy',
    referrer === 'no-referrer' ? 'same-origin' : referrer || 'strict-origin-when-cross-origin'
  );
  headers.set('origin-agent-cluster', '?1');
}

/** One policy of the app, with the page host in the address's place and the page script allowed. */
function fitPolicy(on, policy) {
  const fitted = policy.replace(
    /(?:(?:https?|wss?):\/\/)?(?:localhost|127\.0\.0\.1|\[::1\])(?::(\d+|\*))?(?![\w.-])/giu,
    (source, port = '80') => (port === on.number || port === '*' ? HOST : source)
  );
  const directives = fitted
    .split(';')
    .map((directive) => directive.trim().split(/\s+/u))
    .filter(([name]) => name && !['frame-ancestors', 'report-uri', 'report-to'].includes(name.toLowerCase()));
  const find = (name) => directives.find((directive) => directive[0].toLowerCase() === name);
  let scripts = find('script-src-elem') ?? find('script-src');
  if (!scripts) {
    const fallback = find('default-src');
    if (fallback) {
      scripts = ['script-src', ...fallback.slice(1)];
      directives.push(scripts);
    }
  }
  const inline = scripts?.includes("'unsafe-inline'") && !scripts.some((source) => /^'(nonce|sha\d+)-/iu.test(source));
  if (scripts && !inline) {
    const none = scripts.indexOf("'none'");
    if (none > 0) scripts.splice(none, 1);
    scripts.push(on.hash);
  }
  return directives.map((directive) => directive.join(' ')).join('; ');
}

/** Puts the page script before everything the document runs, without decoding the document. */
function injected(script) {
  const tag = encoder.encode(`<script>${script}</script>`);
  const latin1 = new TextDecoder('latin1');
  let start = new Uint8Array();
  let done = false;
  const place = (controller, last) => {
    const text = latin1.decode(start);
    const head = /<head(?:\s[^>]*)?>/iu.exec(text);
    if (!head && !last && start.byteLength < 65_536) return;
    const after = head ?? /<html(?:\s[^>]*)?>/iu.exec(text) ?? /<!doctype[^>]*>/iu.exec(text);
    const at = after ? after.index + after[0].length : 0;
    if (at) controller.enqueue(start.slice(0, at));
    controller.enqueue(tag);
    if (at < start.byteLength) controller.enqueue(start.slice(at));
    done = true;
  };
  return new TransformStream({
    transform(chunk, controller) {
      if (done) return controller.enqueue(chunk);
      const joined = new Uint8Array(start.byteLength + chunk.byteLength);
      joined.set(start);
      joined.set(chunk, start.byteLength);
      start = joined;
      place(controller, false);
    },
    flush(controller) {
      if (!done) place(controller, true);
    },
  });
}
