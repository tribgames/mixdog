// Wire format: shared/remote-media-crypto.ts. Direct transport: docs/remote-transport.md §3 "Media adapter".
// biome-ignore lint/correctness/noUnusedVariables: read by sw.js and sw-media.slow.test.mjs as a worker global.
const mixdogMediaLane = (() => {
  const ROUTE = /^\/media\/([0-9a-fA-F-]{8,64})$/;
  const DOWNLOAD_ROUTE = /^\/__mixdog-download__\/([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$/;
  const DOWNLOAD_VARIANT = 'download';
  const DOWNLOAD_VERSION = /^[A-Za-z0-9_-]{43}$/;
  const DOWNLOAD_MAX_BYTES = 256 * 1024 * 1024;
  const SESSION_ID = /^[A-Za-z0-9_-]{43}$/;
  const CONTEXT = 'mixdog-relay-media-v1';
  const SCHEME = 'e2ee1';
  const SEGMENT_BYTES = 64 * 1024;
  const WINDOW_BYTES = 1024 * 1024;
  // The host's download window (remote-relay-media.ts DOWNLOAD_WINDOW_MAX_BYTES).
  const DOWNLOAD_WINDOW_BYTES = 8 * 1024 * 1024;
  const MAX_FILE_NAME_CHARS = 120;
  const NONCE_BYTES = 12;
  const TAG_BYTES = 16;
  const MAX_META_BYTES = 4096;
  const KEY_WAIT_MS = 3000;
  const MAX_KEYS = 8;
  const KEY_MESSAGE = 'mixdog:media-key';
  const KEY_REVOKE_MESSAGE = 'mixdog:media-key-revoke';
  const KEY_REQUEST_MESSAGE = 'mixdog:media-key-request';
  const TRANSPORT_MESSAGE = 'mixdog:media-transport';
  // The relay's wait for a window's first frame before it answers 504
  // (apps/relay/lib/relay-media-proxy.mjs MEDIA_HEAD_TIMEOUT_MS); the direct
  // lane gives up at the same point, with the same status.
  const MEDIA_HEAD_TIMEOUT_MS = 30_000;
  // A direct window silent for so long has the page that carries it asked whether it still does: a slow link has it answer, a page
  // gone without a word does not, and the file goes on over the relay.
  const SILENT_MS = 10_000;
  const ALIVE_WAIT_MS = 5_000;
  // The next window is asked for while this much of the open one is still to come, so a stream never waits a round trip between them.
  const WINDOW_AHEAD_BYTES = 512 * 1024;
  // A stream cut off (the direct path changed to the relay or back) goes on where it was: the waits before each try, all anew
  // once bytes came again.
  const REOPEN_DELAYS_MS = [0, 500, 1500, 3000];
  // Files kept on this phone (remote-held-media.ts gives the key), by the version the host names.
  const HELD_DATABASE = 'mixdog-held-media';
  const HELD_STORE = 'blocks';
  const HELD_BLOCK_BYTES = 256 * 1024;
  const HELD_MAX_BYTES = 512 * 1024 * 1024;
  // Blocks waiting to be stored, of all streams together.
  const HELD_UNSTORED_MAX_BYTES = 4 * 1024 * 1024;
  let unstoredBytes = 0;
  // Documents the relay origin would execute; as image/video/audio bytes they
  // are data, but nothing else may be handed out under these types.
  const ACTIVE_TYPE =
    /^(?:text\/html|application\/xhtml|image\/svg|text\/xml|application\/xml|text\/javascript|application\/javascript|application\/ecmascript)/;
  const ELEMENT_DESTINATIONS = new Set(['', 'image', 'video', 'audio']);
  const encoder = new TextEncoder();
  const keys = new Map();
  const waiters = new Map();
  // sid -> the page's MessagePort into that session's transport.
  const transports = new Map();
  // sid -> { key, scope }: what seals the files kept of that pairing, and its name in the store.
  const heldKeys = new Map();
  /** `{ assetId, variant, sid }` for a request this lane answers, else null.
   *  A download route also carries `download: { size, version, name, token }`. */
  function match(request, url) {
    if (request.method !== 'GET') return null;
    const download = DOWNLOAD_ROUTE.exec(url.pathname);
    // Downloads are navigations (anchor clicks) or a page's resume fetch.
    if (download) return matchDownload(download[1], url.searchParams);
    if (request.mode === 'navigate') return null;
    if (!ELEMENT_DESTINATIONS.has(request.destination)) return null;
    const route = ROUTE.exec(url.pathname);
    const sid = url.searchParams.get('sid') || '';
    const variant = url.searchParams.get('variant') || 'original';
    // Without the opt-in the request is not ours: it passes to the network.
    if (!route || !SESSION_ID.test(sid) || url.searchParams.get('enc') !== SCHEME) return null;
    // A download lease is only ever served as an attachment.
    if (variant === DOWNLOAD_VARIANT) return null;
    return { assetId: route[1], variant, sid, version: url.searchParams.get('fv') || '' };
  }

  function matchDownload(assetId, params) {
    const sid = params.get('sid') || '';
    const version = params.get('v') || '';
    const size = /^\d{1,10}$/.test(params.get('size') || '') ? Number(params.get('size')) : -1;
    if (!SESSION_ID.test(sid) || params.get('enc') !== SCHEME || !DOWNLOAD_VERSION.test(version)) return null;
    if (size < 0 || size > DOWNLOAD_MAX_BYTES) return null;
    return {
      assetId,
      variant: DOWNLOAD_VARIANT,
      sid,
      download: { size, version, name: params.get('name') || '', token: params.get('token') || '' },
    };
  }

  function dropTransport(sid) {
    transports.get(sid)?.close();
    transports.delete(sid);
  }

  function acceptKey(data) {
    if (!data || typeof data !== 'object') return;
    if (data.type === KEY_REVOKE_MESSAGE && SESSION_ID.test(String(data.sid))) {
      keys.delete(data.sid);
      heldKeys.delete(data.sid);
      dropTransport(data.sid);
      return;
    }
    // The page's transport for a session came up (a port) or went away (none).
    if (data.type === TRANSPORT_MESSAGE && SESSION_ID.test(String(data.sid))) {
      dropTransport(data.sid);
      if (data.port && typeof data.port.postMessage === 'function') {
        transports.set(data.sid, data.port);
        while (transports.size > MAX_KEYS) dropTransport(transports.keys().next().value);
      }
      return;
    }
    if (data.type !== KEY_MESSAGE || !SESSION_ID.test(String(data.sid))) return;
    if (!data.key || typeof data.key !== 'object' || data.key.type !== 'secret') return;
    keys.delete(data.sid);
    keys.set(data.sid, data.key);
    if (data.held?.key?.type === 'secret' && typeof data.held.scope === 'string') {
      heldKeys.set(data.sid, data.held);
      // Opened before the first file is asked for, which would wait for it.
      openHeldDatabase().catch(() => undefined);
    }
    while (keys.size > MAX_KEYS) {
      const oldest = keys.keys().next().value;
      keys.delete(oldest);
      heldKeys.delete(oldest);
    }
    waiters.get(data.sid)?.settle(data.key);
  }

  function keyFor(sid) {
    const held = keys.get(sid);
    if (held) return Promise.resolve(held);
    let waiter = waiters.get(sid);
    if (!waiter) {
      waiter = {};
      waiter.promise = new Promise((resolve) => {
        const timer = setTimeout(() => {
          waiters.delete(sid);
          resolve(null);
        }, KEY_WAIT_MS);
        waiter.settle = (key) => {
          clearTimeout(timer);
          waiters.delete(sid);
          resolve(key);
        };
      });
      waiters.set(sid, waiter);
      self.clients
        .matchAll({ type: 'window', includeUncontrolled: true })
        .then((windows) => {
          for (const client of windows) client.postMessage({ type: KEY_REQUEST_MESSAGE, sid });
        })
        .catch(() => undefined);
    }
    return waiter.promise;
  }

  let heldDatabase = null;
  function openHeldDatabase() {
    heldDatabase ??= new Promise((resolve, reject) => {
      const request = self.indexedDB.open(HELD_DATABASE, 1);
      request.onupgradeneeded = () => request.result.createObjectStore(HELD_STORE);
      request.onsuccess = () => {
        const database = request.result;
        const forget = () => {
          heldDatabase = null;
        };
        database.onclose = forget;
        database.onversionchange = () => {
          forget();
          database.close();
        };
        resolve(database);
      };
      request.onerror = () => reject(request.error);
    }).catch((error) => {
      heldDatabase = null;
      throw error;
    });
    return heldDatabase;
  }

  /** One transaction on the kept files; `work` gets the store and says what to answer with `done`. */
  async function inHeldStore(mode, work) {
    const database = await openHeldDatabase();
    return new Promise((resolve, reject) => {
      const transaction = database.transaction(HELD_STORE, mode);
      let answer;
      transaction.oncomplete = () => resolve(answer);
      transaction.onerror = () => reject(transaction.error);
      transaction.onabort = () => reject(transaction.error);
      work(transaction.objectStore(HELD_STORE), (value) => {
        answer = value;
      });
    });
  }

  const heldFileKey = (held) => ['file', held.scope, held.version];
  const heldBlockKey = (held, index) => ['block', held.scope, held.version, index];
  const heldAad = (held, index, size) => encoder.encode(`${held.scope}\0${held.version}\0${index}\0${size}`);

  /** What is kept of the file `version` for this session's pairing, or null when nothing may be. `keeps`: more of it is stored. */
  async function heldFile(sid, version, keeps) {
    const pairing = heldKeys.get(sid);
    if (!pairing || !DOWNLOAD_VERSION.test(version)) return null;
    const held = { ...pairing, version, keeps, size: -1, mime: '', blocks: new Set() };
    try {
      await inHeldStore('readwrite', (store) => {
        const request = store.get(heldFileKey(held));
        request.onsuccess = () => {
          const file = request.result;
          if (!file) return;
          Object.assign(held, { size: file.size, mime: file.mime, blocks: new Set(file.blocks) });
          store.put({ ...file, used: Date.now() }, heldFileKey(held));
        };
      });
    } catch {
      return null;
    }
    return held;
  }

  const heldBlockOf = (offset) => Math.floor(offset / HELD_BLOCK_BYTES);

  /** The kept block `offset` lies in, as a segment, or null. */
  async function readHeld(held, offset) {
    const index = heldBlockOf(offset);
    if (!held?.blocks.has(index)) return null;
    try {
      const block = await inHeldStore('readonly', (store, done) => {
        const request = store.get(heldBlockKey(held, index));
        request.onsuccess = () => done(request.result);
      });
      const plain = await self.crypto.subtle.decrypt(
        { name: 'AES-GCM', iv: block.iv, additionalData: heldAad(held, index, held.size) },
        held.key,
        block.sealed
      );
      return { offset: index * HELD_BLOCK_BYTES, bytes: new Uint8Array(plain) };
    } catch {
      held.blocks.delete(index);
      return null;
    }
  }

  /** Keeps a block, and in the same step lets go of the files used longest ago past what the phone keeps. */
  async function keepBlock(held, index, bytes) {
    const iv = self.crypto.getRandomValues(new Uint8Array(NONCE_BYTES));
    const sealed = await self.crypto.subtle.encrypt(
      { name: 'AES-GCM', iv, additionalData: heldAad(held, index, held.size) },
      held.key,
      bytes
    );
    await inHeldStore('readwrite', (store) => {
      const request = store.getAll(self.IDBKeyRange.bound(['file'], ['file', []]));
      request.onsuccess = () => {
        const { scope, version, size, mime } = held;
        const kept = request.result.find((file) => file.scope === scope && file.version === version);
        const file = kept ?? { scope, version, size, mime, bytes: 0, blocks: [] };
        if (file.blocks.includes(index)) return;
        let total = request.result.reduce((sum, { bytes }) => sum + bytes, bytes.byteLength);
        const others = request.result.filter((other) => other !== kept).sort((one, other) => one.used - other.used);
        for (const oldest of others) {
          if (total <= HELD_MAX_BYTES) break;
          total -= oldest.bytes;
          store.delete(heldFileKey(oldest));
          store.delete(self.IDBKeyRange.bound(heldBlockKey(oldest, 0), heldBlockKey(oldest, Infinity)));
        }
        store.put({ iv, sealed }, heldBlockKey(held, index));
        store.put(
          { ...file, bytes: file.bytes + bytes.byteLength, blocks: [...file.blocks, index], used: Date.now() },
          heldFileKey(held)
        );
      };
    });
  }

  /** Takes the segments of a stream as they come and keeps each block that came whole; none of a file the phone cannot keep, nor
   *  one that comes while the phone's storage is that far behind. */
  function blockKeeper(held) {
    let block = null;
    let stored = Promise.resolve();
    return {
      take({ offset, bytes }) {
        if (!held?.keeps || held.size > HELD_MAX_BYTES) return;
        const index = heldBlockOf(offset);
        const start = index * HELD_BLOCK_BYTES;
        const length = Math.min(HELD_BLOCK_BYTES, held.size - start);
        if (offset === start) {
          const isSkipped = held.blocks.has(index) || unstoredBytes + length > HELD_UNSTORED_MAX_BYTES;
          block = isSkipped ? null : { index, bytes: new Uint8Array(length), length: 0 };
        }
        if (!block || block.index !== index || offset !== start + block.length) return;
        block.bytes.set(bytes, block.length);
        block.length += bytes.byteLength;
        if (block.length < length) return;
        const whole = block;
        block = null;
        unstoredBytes += length;
        stored = stored
          .then(() => keepBlock(held, whole.index, whole.bytes))
          .then(
            () => held.blocks.add(whole.index),
            () => {
              held.keeps = false;
            }
          )
          .then(() => {
            unstoredBytes -= length;
          });
      },
    };
  }

  function metaAad(asset, start) {
    return encoder.encode(`${CONTEXT}\0meta\0${asset.assetId}\0${asset.variant}\0${start}`);
  }

  function dataAad(asset, offset, size) {
    return encoder.encode(`${CONTEXT}\0data\0${asset.assetId}\0${asset.variant}\0${offset}\0${size}`);
  }

  async function openFrame(key, body, additionalData) {
    if (body.byteLength < NONCE_BYTES + TAG_BYTES) throw new Error('Truncated media frame.');
    return new Uint8Array(
      await self.crypto.subtle.decrypt(
        { name: 'AES-GCM', iv: body.subarray(0, NONCE_BYTES), additionalData },
        key,
        body.subarray(NONCE_BYTES)
      )
    );
  }

  async function decryptMeta(key, asset, expectedStart, body) {
    const meta = JSON.parse(new TextDecoder().decode(await openFrame(key, body, metaAad(asset, expectedStart))));
    if (
      !Number.isSafeInteger(meta.size) ||
      !Number.isSafeInteger(meta.start) ||
      !Number.isSafeInteger(meta.end) ||
      typeof meta.mime !== 'string' ||
      (meta.version !== undefined && typeof meta.version !== 'string') ||
      meta.start !== expectedStart ||
      meta.end < meta.start - 1 ||
      meta.end >= meta.size
    ) {
      throw new Error('Invalid media window.');
    }
    return meta;
  }

  /** Re-frames the byte stream: u32be length, then nonce + ciphertext. */
  function frameReader() {
    let pending = new Uint8Array(0);
    const maxBody = Math.max(SEGMENT_BYTES, MAX_META_BYTES) + NONCE_BYTES + TAG_BYTES;
    return (chunk) => {
      const joined = new Uint8Array(pending.byteLength + chunk.byteLength);
      joined.set(pending, 0);
      joined.set(chunk, pending.byteLength);
      const bodies = [];
      let at = 0;
      while (joined.byteLength - at >= 4) {
        const length = new DataView(joined.buffer, joined.byteOffset + at, 4).getUint32(0, false);
        if (length < NONCE_BYTES + TAG_BYTES || length > maxBody) throw new Error('Invalid media frame length.');
        if (joined.byteLength - at - 4 < length) break;
        bodies.push(joined.slice(at + 4, at + 4 + length));
        at += 4 + length;
      }
      pending = joined.slice(at);
      return bodies;
    };
  }

  function directWindow(port, lane, range) {
    return new Promise((resolve, reject) => {
      const reply = new MessageChannel();
      let body = null;
      let open = true;
      // No first frame in time: cancel at the host, answer as the relay does.
      const headTimer = setTimeout(() => {
        stop(true);
        resolve(new Response(null, { status: 504 }));
      }, MEDIA_HEAD_TIMEOUT_MS);
      let silence;
      const heard = () => {
        clearTimeout(silence);
        silence = setTimeout(() => {
          silence = setTimeout(lost, ALIVE_WAIT_MS);
          reply.port1.postMessage({ op: 'probe' });
        }, SILENT_MS);
      };
      const lost = () => {
        stop(true);
        if (transports.get(lane.sid) === port) dropTransport(lane.sid);
        if (body) body.error(new Error('The page of the media window is gone.'));
        else resolve(null);
      };
      const stop = (cancel) => {
        if (!open) return;
        open = false;
        clearTimeout(headTimer);
        clearTimeout(silence);
        lane.signal.removeEventListener('abort', onAbort);
        if (cancel) reply.port1.postMessage({ op: 'cancel' });
        reply.port1.close();
      };
      const onAbort = () => {
        stop(true);
        const error = new Error('Media window aborted.');
        if (body) body.error(error);
        else reject(error);
      };
      lane.signal.addEventListener('abort', onAbort);
      reply.port1.onmessage = ({ data }) => {
        if (!open || !data || typeof data !== 'object') return;
        heard();
        if (data.op === 'alive') return;
        clearTimeout(headTimer);
        if (body) {
          if (data.op === 'chunk' && ArrayBuffer.isView(data.frame)) {
            body.enqueue(new Uint8Array(data.frame.buffer, data.frame.byteOffset, data.frame.byteLength));
          } else if (data.op === 'end') {
            stop(false);
            body.close();
          } else {
            stop(data.op !== 'error');
            body.error(new Error('Media window failed.'));
          }
          return;
        }
        if (data.op === 'unavailable') {
          stop(false);
          resolve(null);
        } else if (data.op === 'head' && data.status === 200) {
          resolve(
            new Response(
              new ReadableStream({
                start(controller) {
                  body = controller;
                },
                cancel() {
                  stop(true);
                },
              }),
              { status: 200 }
            )
          );
        } else if (data.op === 'head' && Number.isInteger(data.status) && data.status > 200 && data.status < 600) {
          stop(false);
          resolve(new Response(null, { status: data.status }));
        } else {
          // `error` before any head is the host refusing one more stream, as
          // the relay answers 503; anything else is not the protocol.
          stop(data.op !== 'error');
          resolve(new Response(null, { status: data.op === 'error' ? 503 : 502 }));
        }
      };
      port.postMessage(
        {
          op: 'request',
          assetId: lane.asset.assetId,
          variant: lane.asset.variant,
          range,
          enc: SCHEME,
          port: reply.port2,
        },
        [reply.port2]
      );
      heard();
    });
  }

  async function openWindow(lane, start, last) {
    const aligned = Math.floor(start / SEGMENT_BYTES) * SEGMENT_BYTES;
    const wanted = Math.min(last, aligned + lane.window - 1);
    // An empty file has no byte to ask for: its whole-file answer is the meta.
    const range = wanted >= aligned ? `bytes=${aligned}-${wanted}` : '';
    const port = transports.get(lane.sid);
    const response =
      (port && (await directWindow(port, lane, range))) ||
      (await fetch(lane.upstream, {
        headers: range ? { Range: range } : {},
        cache: 'no-store',
        credentials: 'same-origin',
        signal: lane.signal,
      }));
    if (!response.ok || !response.body) return { status: response.status || 502 };
    const reader = response.body.getReader();
    const split = frameReader();
    const queue = [];
    const nextBody = async () => {
      while (!queue.length) {
        const { done, value } = await reader.read();
        if (done) return null;
        queue.push(...split(value));
      }
      return queue.shift();
    };
    const cancel = () => {
      reader.cancel().catch(() => undefined);
    };
    try {
      const metaBody = await nextBody();
      if (!metaBody) throw new Error('Missing media window.');
      const meta = await decryptMeta(lane.key, lane.asset, aligned, metaBody);
      // A stream continues one file version (a download's lease, or the one its
      // URL names); anything else is a different file, never bytes spliced into this one.
      const { size = meta.size, version = meta.version } = lane.expect ?? {};
      if (meta.size !== size || meta.version !== version) {
        cancel();
        return { status: 412 };
      }
      let offset = meta.start;
      return {
        meta,
        cancel,
        async next() {
          if (offset > meta.end) return null;
          const body = await nextBody();
          if (!body) throw new Error('Truncated media window.');
          const bytes = await openFrame(lane.key, body, dataAad(lane.asset, offset, meta.size));
          if (bytes.byteLength !== Math.min(SEGMENT_BYTES, meta.end - offset + 1)) {
            throw new Error('Unexpected media segment length.');
          }
          const segment = { offset, bytes };
          offset += bytes.byteLength;
          return segment;
        },
      };
    } catch (error) {
      cancel();
      throw error;
    }
  }

  /** null: no Range. `{ invalid }`: unusable. Else `{ start, end }` where a
   *  suffix range has `start: null` and `end` holding the length. */
  function parseRange(header) {
    const raw = String(header || '').trim();
    if (!raw) return null;
    const found = /^bytes=(\d*)-(\d*)$/.exec(raw);
    if (!found || (!found[1] && !found[2])) return { invalid: true };
    if (!found[1]) return { start: null, end: Number(found[2]) };
    return { start: Number(found[1]), end: found[2] ? Number(found[2]) : null };
  }

  function responseType(mime, destination) {
    const base = String(mime).split(';')[0].trim().toLowerCase();
    if (!base || !/^[\x20-\x7e]{1,200}$/.test(String(mime))) return 'application/octet-stream';
    // An SVG is inert as an <img> (no scripts run); anywhere else it is a document.
    if (ACTIVE_TYPE.test(base) && !(destination === 'image' && base.startsWith('image/svg'))) {
      return 'application/octet-stream';
    }
    return mime;
  }

  function attachmentDisposition(name) {
    let clean = '';
    let count = 0;
    for (const char of String(name || '').normalize('NFC')) {
      if (count >= MAX_FILE_NAME_CHARS) break;
      const code = char.codePointAt(0);
      if (code < 0x20 || (code >= 0x7f && code <= 0x9f)) continue;
      if ((code >= 0x200b && code <= 0x200f) || (code >= 0x2028 && code <= 0x202e)) continue;
      if ((code >= 0x2066 && code <= 0x2069) || code === 0xfeff) continue;
      if (code >= 0xd800 && code <= 0xdfff) continue;
      clean += /[\\/:*?"<>|]/.test(char) ? '_' : char;
      count += 1;
    }
    clean = clean.replace(/^[\s.]+|[\s.]+$/g, '');
    if (/^(?:con|prn|aux|nul|com\d|lpt\d)(?:\..*)?$/i.test(clean)) clean = `_${clean}`;
    if (!clean) clean = 'download';
    const ascii = clean.replace(/[^\x20-\x7e]|[%;\\]/g, '_');
    const encoded = encodeURIComponent(clean).replace(
      /['()*]/g,
      (char) => `%${char.charCodeAt(0).toString(16).toUpperCase()}`
    );
    return `attachment; filename="${ascii}"; filename*=UTF-8''${encoded}`;
  }

  /** Where the bytes missing from `from` on end: before the next kept block, or at `end`. */
  function missingUntil(held, from, end) {
    if (!held?.blocks.size) return end;
    let index = heldBlockOf(from) + 1;
    while (index * HELD_BLOCK_BYTES <= end && !held.blocks.has(index)) index += 1;
    return Math.min(end, index * HELD_BLOCK_BYTES - 1);
  }

  const REFUSED = new Set([403, 404, 412, 416]);

  /** The segments from `position` on: kept ones from this phone, the others from the host, its next window asked for before the
   *  open one ends. */
  function segmentReader(lane, first, end) {
    let current = first;
    let upcoming = null;
    let failures = 0;
    const open = async (from) => {
      const window = await openWindow(lane, from, missingUntil(lane.held, from, end));
      if (window.meta) return window;
      throw Object.assign(new Error('Media window refused.'), { refused: REFUSED.has(window.status) });
    };
    const cancel = () => {
      current?.cancel();
      upcoming?.then(
        (window) => window.cancel(),
        () => undefined
      );
      current = null;
      upcoming = null;
    };
    const read = async (position) => {
      for (;;) {
        if (!current) {
          const kept = upcoming ? null : await readHeld(lane.held, position);
          if (kept) return kept;
          const window = upcoming ?? open(position);
          upcoming = null;
          current = await window;
        }
        const window = current;
        const segment = await window.next();
        if (segment) {
          window.progressed = true;
          const from = window.meta.end + 1;
          const left = from - segment.offset - segment.bytes.byteLength;
          if (!upcoming && left <= WINDOW_AHEAD_BYTES && from <= end && !lane.held?.blocks.has(heldBlockOf(from))) {
            upcoming = open(from);
            upcoming.catch(() => undefined);
          }
          return segment;
        }
        // A window that carried nothing new would loop forever.
        if (window.progressed !== true) throw Object.assign(new Error('Empty media window.'), { refused: true });
        current = null;
      }
    };
    return {
      cancel,
      async next(position) {
        for (;;) {
          try {
            const segment = await read(position);
            failures = 0;
            return segment;
          } catch (error) {
            cancel();
            if (lane.signal.aborted || error?.refused || failures >= REOPEN_DELAYS_MS.length) throw error;
            const delay = REOPEN_DELAYS_MS[failures];
            failures += 1;
            if (delay) await new Promise((resolve) => setTimeout(resolve, delay));
            if (lane.signal.aborted) throw error;
          }
        }
      },
    };
  }

  /** The decrypted body for plaintext `start..end` (inclusive), pulled one
   *  segment at a time: nothing is fetched or held ahead of the reader beyond
   *  the open window's in-flight bytes and the start of the next. `first` is the already open window, if any. */
  function windowStream(lane, controller, first, start, end) {
    const segments = segmentReader(lane, first, end);
    const keeper = blockKeeper(lane.held);
    let position = start;
    return new ReadableStream({
      async pull(stream) {
        try {
          for (;;) {
            if (position > end) {
              segments.cancel();
              stream.close();
              return;
            }
            const segment = await segments.next(position);
            keeper.take(segment);
            const segmentEnd = segment.offset + segment.bytes.byteLength;
            if (segmentEnd <= position) continue;
            const to = Math.min(segment.bytes.byteLength, end - segment.offset + 1);
            stream.enqueue(segment.bytes.subarray(position - segment.offset, to));
            position = segment.offset + to;
            return;
          }
        } catch (error) {
          controller.abort();
          stream.error(error);
        }
      },
      cancel() {
        controller.abort();
        segments.cancel();
      },
    });
  }

  /** A download lease as an attachment. Range resumes from a byte offset;
   *  `If-Range` must name the transfer's version (its ETag) or the whole file
   *  is sent. Every window must be of exactly that size and version. */
  async function answerDownload(request, route) {
    const { size, version, name, token } = route.download;
    const etag = `"${version}"`;
    const key = await keyFor(route.sid);
    if (!key) return new Response(null, { status: 503, headers: { 'Cache-Control': 'no-store' } });
    const controller = new AbortController();
    const query = new URLSearchParams({ variant: DOWNLOAD_VARIANT, sid: route.sid, enc: SCHEME });
    if (token) query.set('token', token);
    const lane = {
      upstream: `${new URL(request.url).origin}/media/${route.assetId}?${query.toString()}`,
      sid: route.sid,
      key,
      asset: { assetId: route.assetId, variant: DOWNLOAD_VARIANT },
      signal: controller.signal,
      window: DOWNLOAD_WINDOW_BYTES,
      expect: { size, version },
      held: await heldFile(route.sid, version, false),
    };
    const unsatisfiable = () =>
      new Response(null, { status: 416, headers: { 'Content-Range': `bytes */${size}`, 'Cache-Control': 'no-store' } });
    try {
      let range = parseRange(request.headers.get('range'));
      if (range?.invalid) return unsatisfiable();
      const ifRange = request.headers.get('if-range');
      if (range && ifRange && ifRange.trim() !== etag) range = null;
      let start = 0;
      let end = size - 1;
      if (range) {
        if (range.start === null) start = Math.max(0, size - range.end);
        else {
          start = range.start;
          if (range.end !== null) end = Math.min(range.end, size - 1);
        }
        if (start > end) return unsatisfiable();
      }
      // What was shown of the file is kept under the version its transfer names.
      if (lane.held?.size !== size) lane.held = null;
      const first = lane.held ? null : await openWindow(lane, start, end);
      if (first && !first.meta) {
        return new Response(null, { status: first.status, headers: { 'Cache-Control': 'no-store' } });
      }
      const headers = new Headers({
        'Content-Type': responseType(first ? first.meta.mime : lane.held.mime, 'document'),
        'Content-Disposition': attachmentDisposition(name),
        'Content-Length': String(end - start + 1),
        'Accept-Ranges': 'bytes',
        ETag: etag,
        'Cache-Control': 'no-store',
        'X-Content-Type-Options': 'nosniff',
        'Content-Security-Policy': "default-src 'none'; sandbox",
      });
      if (range) headers.set('Content-Range', `bytes ${start}-${end}/${size}`);
      return new Response(windowStream(lane, controller, first, start, end), {
        status: range ? 206 : 200,
        headers,
      });
    } catch {
      controller.abort();
      return new Response(null, { status: 502, headers: { 'Cache-Control': 'no-store' } });
    }
  }

  async function answer(request, route) {
    if (route.download) return answerDownload(request, route);
    const key = await keyFor(route.sid);
    if (!key) return new Response(null, { status: 503 });
    const controller = new AbortController();
    const upstream = new URL(request.url);
    // The relay learns nothing of what the phone keeps.
    upstream.searchParams.delete('fv');
    const lane = {
      upstream: upstream.href,
      sid: route.sid,
      key,
      asset: { assetId: route.assetId, variant: route.variant },
      signal: controller.signal,
      window: WINDOW_BYTES,
      expect: route.version ? { version: route.version } : undefined,
      held: await heldFile(route.sid, route.version, true),
    };
    try {
      const range = parseRange(request.headers.get('range'));
      if (range?.invalid) return new Response(null, { status: 416 });
      const last = range && range.start !== null && range.end !== null ? range.end : Infinity;
      let start = range && range.start !== null ? range.start : 0;
      let first = null;
      if (lane.held && lane.held.size >= 0) {
        lane.expect = { size: lane.held.size, version: lane.held.version };
      } else {
        // Suffix range: the size is only known from the host.
        first = await openWindow(lane, start, range && range.start === null ? 0 : last);
        if (!first.meta) return new Response(null, { status: first.status });
        const { size, mime, version } = first.meta;
        lane.expect = { size, version };
        if (lane.held) Object.assign(lane.held, { size, mime });
      }
      const { size } = lane.expect;
      const mime = first ? first.meta.mime : lane.held.mime;
      if (range && range.start === null) {
        first?.cancel();
        first = null;
        start = Math.max(0, size - range.end);
      }
      const end = Math.min(last, size - 1);
      if (range && (start > end || size === 0)) {
        first?.cancel();
        return new Response(null, { status: 416, headers: { 'Content-Range': `bytes */${size}` } });
      }
      const body = windowStream(lane, controller, first, start, end);
      const headers = new Headers({
        'Content-Type': responseType(mime, request.destination),
        'Accept-Ranges': 'bytes',
        'Content-Length': String(Math.max(0, end - start + 1)),
        'Cache-Control': 'no-store',
        'X-Content-Type-Options': 'nosniff',
      });
      if (range) headers.set('Content-Range', `bytes ${start}-${end}/${size}`);
      return new Response(body, { status: range ? 206 : 200, headers });
    } catch {
      controller.abort();
      return new Response(null, { status: 502 });
    }
  }

  return {
    match,
    answer,
    acceptKey,
    parseRange,
    attachmentDisposition,
    KEY_MESSAGE,
    KEY_REVOKE_MESSAGE,
    KEY_REQUEST_MESSAGE,
    TRANSPORT_MESSAGE,
  };
})();
