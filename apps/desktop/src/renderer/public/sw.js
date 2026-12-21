const ASSET_CACHE = 'mixdog-assets-v2';
importScripts('/sw-shell.js');
importScripts('/ui-language.js');
importScripts('/sw-media.js');
// A few deploys' worth of chunks; the oldest entries are evicted first.
const MAX_ASSET_ENTRIES = 400;
// One page boot requests several hashed chunks together. Trimming after every
// cache.put repeated the full cache.keys() scan for the same burst.
const CACHE_TRIM_DEBOUNCE_MS = 50;
let cacheTrimMaintenance = null;

const HASHED_ASSET = /^(?:\/d\/[^/]+)?(\/assets\/.+-[A-Za-z0-9_-]{8,}\.[^./]+)$/;

/** One cache entry per immutable file, whichever route requested it: the relay
 *  serves identical bytes under the bare scope and every device route. Null for
 *  anything that is not a hashed build asset. */
function hashedAssetKey(url) {
  const match = HASHED_ASSET.exec(url.pathname);
  return match ? `${url.origin}${match[1]}` : null;
}

const SHARE_CACHE = 'mixdog-share-v1';
const SHARE_ENTRY_PREFIX = '/__mixdog-share__/';
const SHARE_INDEX_NAME = 'index.json';
const MAX_SHARED_FILES = 8;
// A payload no intake ever claimed (share cancelled, app closed before it
// booted) expires instead of sitting in storage forever.
const SHARE_ENTRY_TTL_MS = 10 * 60 * 1000;
// The manifest's share_target action, under the bare scope and under a device
// route (/d/<deviceId>/share-target).
const SHARE_TARGET_PATH = /^\/(?:d\/[^/]+\/)?share-target$/;

const APP_STATE_CACHE = 'mixdog-app-state-v1';
const APP_SCOPE_ENTRY = '/__mixdog-app__/scope';
const UI_LANGUAGE_ENTRY = '/__mixdog-app__/ui-language';
const NOTIFICATION_CLICK_ENTRY = '/__mixdog-app__/notification-click';
// A tap the app never came back for stops meaning anything.
// biome-ignore lint/correctness/noUnusedVariables: read by sw-test-harness.mjs and push-notification-click.test.mjs as a worker global.
const NOTIFICATION_CLICK_TTL_MS = 10 * 60 * 1000;
const OPEN_SESSION_MESSAGE = 'mixdog:open-session';
// Mirrors push-notification-bridge.ts PUSH_SUBSCRIPTION_CHANGED_MESSAGE.
const PUSH_SUBSCRIPTION_CHANGED_MESSAGE = 'mixdog:push-subscription-changed';

const TURN_FINISHED_TEXT = {
  de: 'Arbeit abgeschlossen.',
  en: 'Finished working.',
  es: 'Trabajo terminado.',
  fr: 'Travail terminé.',
  it: 'Lavoro completato.',
  ja: '作業が完了しました。',
  ko: '작업을 마쳤습니다.',
  'pt-BR': 'Trabalho concluído.',
  ru: 'Работа завершена.',
  vi: 'Đã hoàn tất công việc.',
  'zh-CN': '工作已完成。',
  'zh-TW': '工作已完成。',
};

// Spoken when a turn stopped with an error (reason 'turn-failed').
const TURN_FAILED_TEXT = {
  de: 'Mit einem Fehler beendet.',
  en: 'Stopped with an error.',
  es: 'Se detuvo por un error.',
  fr: 'Arrêté sur une erreur.',
  it: 'Interrotto per un errore.',
  ja: 'エラーで停止しました。',
  ko: '오류로 멈췄습니다.',
  'pt-BR': 'Parou com um erro.',
  ru: 'Остановлено из-за ошибки.',
  vi: 'Đã dừng do lỗi.',
  'zh-CN': '因错误而停止。',
  'zh-TW': '因錯誤而停止。',
};

// Spoken when a session starts waiting on a tool approval.
const APPROVAL_PENDING_TEXT = {
  de: 'Wartet auf deine Freigabe.',
  en: 'Waiting for your approval.',
  es: 'Esperando tu aprobación.',
  fr: 'En attente de votre approbation.',
  it: 'In attesa della tua approvazione.',
  ja: '承認を待っています。',
  ko: '승인을 기다리고 있습니다.',
  'pt-BR': 'Aguardando sua aprovação.',
  ru: 'Ожидает вашего подтверждения.',
  vi: 'Đang chờ bạn phê duyệt.',
  'zh-CN': '正在等待您的批准。',
  'zh-TW': '正在等待您的核准。',
};

// Spoken when a session is waiting for the user's own input or action.
const INPUT_NEEDED_TEXT = {
  de: 'Wartet auf deine Eingabe.',
  en: 'Waiting for your input.',
  es: 'Esperando tu respuesta.',
  fr: 'En attente de votre réponse.',
  it: 'In attesa della tua risposta.',
  ja: '入力を待っています。',
  ko: '입력을 기다리고 있습니다.',
  'pt-BR': 'Aguardando sua resposta.',
  ru: 'Ожидает вашего ответа.',
  vi: 'Đang chờ bạn phản hồi.',
  'zh-CN': '正在等待您的输入。',
  'zh-TW': '正在等待您的輸入。',
};

self.addEventListener('install', () => {
  self.skipWaiting();
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    (async () => {
      for (const name of await caches.keys()) {
        if (name !== ASSET_CACHE && name !== SHELL_CACHE && name !== SHARE_CACHE && name !== APP_STATE_CACHE) {
          await caches.delete(name);
        }
      }
      await self.clients.claim();
    })()
  );
});

/** Drops the files stored first beyond `limit`, never one of `retainedFiles`. Resolves with how many went. */
async function trimCache(cache, limit) {
  const keys = await cache.keys();
  const excess = keys.length - limit;
  const retained = excess > 0 ? await retainedFiles() : null;
  if (!retained) return 0;
  const removed = keys.filter((key) => !retained.has(key.url)).slice(0, excess);
  for (const key of removed) await cache.delete(key);
  return removed.length;
}

function scheduleAssetCacheTrim(cache) {
  if (cacheTrimMaintenance) return cacheTrimMaintenance;
  cacheTrimMaintenance = new Promise((resolve) => {
    setTimeout(resolve, CACHE_TRIM_DEBOUNCE_MS);
  })
    .then(() => trimCache(cache, MAX_ASSET_ENTRIES))
    .finally(() => {
      cacheTrimMaintenance = null;
    });
  return cacheTrimMaintenance;
}

// A fetched Response hands over a decoded body but keeps the Content-Encoding and Content-Length of the encoded one; replaying that pair re-decodes plain bytes.
// The clone's stream is kept so a large chunk is not buffered before the original response is consumed.
function storableCopy(response) {
  const headers = new Headers(response.headers);
  headers.delete('content-encoding');
  headers.delete('content-length');
  return new Response(response.clone().body, {
    status: response.status,
    statusText: response.statusText,
    headers,
  });
}

/** Files on their way into the cache, by key: the page and a release being stored never fetch one twice. */
const assetStores = new Map();

/** `stored` settles once the file is in the cache, with false for an answer that is not kept. */
function fetchAsset(cache, key, request, init) {
  const response = fetch(request, init);
  const stored = response
    .then(async (answer) => {
      // Only a real same-origin success may be retained. A 401 from the pairing
      // gate or an opaque response would otherwise pin itself for the lifetime of
      // the installed app.
      if (!answer.ok || answer.type !== 'basic') return false;
      await cache.put(key, storableCopy(answer));
      return true;
    })
    .finally(() => {
      if (assetStores.get(key) === stored) assetStores.delete(key);
    });
  assetStores.set(key, stored);
  return { response, stored };
}

async function cacheFirst(request) {
  const cache = await caches.open(ASSET_CACHE);
  const key = hashedAssetKey(new URL(request.url)) || request.url;
  // ignoreVary: the relay varies on Accept-Encoding, which the page cannot
  // observe or reproduce; the decoded body it stores is the same either way.
  const lookup = () => cache.match(key, { ignoreVary: true });
  let hit = await lookup();
  if (!hit && (await assetStores.get(key)?.catch(() => false))) hit = await lookup();
  if (hit) return { response: hit, maintenance: null };
  // Return the original response immediately. The extending fetch event owns
  // the streamed clone until cache.put and one coalesced trim complete.
  const { response, stored } = fetchAsset(cache, key, request);
  const maintenance = stored
    .then((kept) => (kept ? scheduleAssetCacheTrim(cache) : undefined))
    .catch(() => undefined);
  return { response: await response, maintenance };
}

/** Puts one file of a release into the cache, unless the page's own request already did. */
// biome-ignore lint/correctness/noUnusedVariables: used by sw-shell.js, loaded above via importScripts.
async function storeAsset(cache, key, url, init) {
  if (await assetStores.get(key)?.catch(() => false)) return;
  if (await cache.match(key, { ignoreVary: true })) return;
  const { response, stored } = fetchAsset(cache, key, new Request(url), init);
  if (await stored) return;
  const { status } = await response;
  throw Object.assign(new Error(`${url} answered ${status}`), { gone: status === 404 || status === 410 });
}

function sharedEntryUrl(token, name) {
  return `${SHARE_ENTRY_PREFIX}${token}/${name}`;
}

/** Cache keys are absolute; the stored index keeps the path so the app can
 *  look an entry up against its own origin. */
function sharedEntryRequest(path) {
  return new Request(new URL(path, self.location.origin).toString());
}

/** Cache keys are absolute, exactly as the app's own reads build them. */
function appStateRequest(entry) {
  return new Request(new URL(entry, self.location.origin).toString());
}

async function writeAppState(entry, value) {
  try {
    const cache = await caches.open(APP_STATE_CACHE);
    await cache.put(
      appStateRequest(entry),
      new Response(value, {
        headers: { 'Content-Type': 'text/plain; charset=utf-8' },
      })
    );
  } catch {
    // A container that refuses storage keeps the defaults below.
  }
}

async function readAppState(entry) {
  try {
    const cache = await caches.open(APP_STATE_CACHE);
    const stored = await cache.match(appStateRequest(entry));
    return stored ? (await stored.text()).trim() : '';
  } catch {
    return '';
  }
}

/** An install from a device route lives under /d/<deviceId>/; the bare origin is a different container without its credential (server.mjs parseDeviceRoute). */
function appScopePath(pathname) {
  const match = /^\/d\/[^/]+\//.exec(String(pathname || ''));
  return match ? match[0] : '/';
}

/** Which language this device says a notification should speak. The app's own
 *  choice wins; a phone that has not booted the app yet still gets its system
 *  language rather than English. */
async function notificationLanguage() {
  const stored = await readAppState(UI_LANGUAGE_ENTRY);
  const system = self.navigator?.languages?.length ? self.navigator.languages : [self.navigator?.language || ''];
  return selectUiLanguage(stored, system);
}

function shareToken() {
  const value =
    self.crypto && typeof self.crypto.randomUUID === 'function'
      ? self.crypto.randomUUID()
      : `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
  return value.replace(/[^a-zA-Z0-9-]/g, '');
}

/** Retire payloads past their claim window before adding another. */
async function pruneSharedPayloads(cache) {
  const keys = await cache.keys();
  const expired = [];
  for (const key of keys) {
    const path = new URL(key.url).pathname;
    if (!path.startsWith(SHARE_ENTRY_PREFIX) || !path.endsWith(`/${SHARE_INDEX_NAME}`)) continue;
    let createdAt = 0;
    try {
      const stored = await cache.match(key);
      const index = stored ? await stored.json() : null;
      createdAt = Number(index?.createdAt) || 0;
    } catch {
      createdAt = 0;
    }
    if (Date.now() - createdAt < SHARE_ENTRY_TTL_MS) continue;
    expired.push(path.slice(0, path.length - SHARE_INDEX_NAME.length));
  }
  if (!expired.length) return;
  for (const key of keys) {
    const path = new URL(key.url).pathname;
    if (expired.some((prefix) => path.startsWith(prefix))) await cache.delete(key);
  }
}

/** The share sheet's POST. It answers with a redirect to the app shell of the
 *  SAME route the app was installed from, carrying the claim token the running
 *  app trades for the files. */
async function receiveSharedPayload(request) {
  const url = new URL(request.url);
  const shell = new URL(url.pathname.replace(/share-target$/, ''), url.origin);
  try {
    const form = await request.formData();
    const files = form
      .getAll('files')
      .filter(
        (entry) => entry && typeof entry === 'object' && typeof entry.arrayBuffer === 'function' && entry.size > 0
      )
      .slice(0, MAX_SHARED_FILES);
    // A shared link or note carries its own meaning; it becomes composer text.
    const text = ['title', 'text', 'url']
      .map((field) => form.get(field))
      .map((value) => (typeof value === 'string' ? value.trim() : ''))
      .filter(Boolean)
      .join(' ')
      .trim();
    if (files.length || text) {
      const cache = await caches.open(SHARE_CACHE);
      await pruneSharedPayloads(cache);
      const token = shareToken();
      const entries = [];
      for (let index = 0; index < files.length; index += 1) {
        const file = files[index];
        const entry = sharedEntryUrl(token, String(index));
        await cache.put(
          sharedEntryRequest(entry),
          new Response(file, {
            headers: { 'Content-Type': file.type || 'application/octet-stream' },
          })
        );
        entries.push({
          url: entry,
          name: file.name || `shared-${index + 1}`,
          type: file.type || '',
        });
      }
      await cache.put(
        sharedEntryRequest(sharedEntryUrl(token, SHARE_INDEX_NAME)),
        new Response(JSON.stringify({ createdAt: Date.now(), text, files: entries }), {
          headers: { 'Content-Type': 'application/json' },
        })
      );
      shell.searchParams.set('shared', token);
    }
  } catch {
    // A share this worker cannot read still opens the app rather than an
    // error page; nothing is attached.
  }
  return Response.redirect(shell.toString(), 303);
}

self.addEventListener('fetch', (event) => {
  const request = event.request;
  let url;
  try {
    url = new URL(request.url);
  } catch {
    return;
  }
  if (url.origin !== self.location.origin) return;
  if (request.method === 'POST' && SHARE_TARGET_PATH.test(url.pathname)) {
    const shell = new URL(url.pathname.replace(/share-target$/, ''), url.origin).toString();
    event.respondWith(receiveSharedPayload(request).catch(() => Response.redirect(shell, 303)));
    return;
  }
  if (request.method !== 'GET') return;
  // Encrypted media (sw-media.js): the relay only carries ciphertext, so an
  // <img>/<video>/<audio> request is answered here, decrypted, with Range.
  const mediaRoute = mixdogMediaLane.match(request, url);
  if (mediaRoute) {
    event.respondWith(mixdogMediaLane.answer(request, mediaRoute));
    return;
  }
  if (request.mode === 'navigate') {
    const operation = shellFirst(request);
    event.respondWith(
      operation
        .then((result) => result.response)
        .catch(() => fetch(request))
        .catch(() => offlineFrame())
    );
    // Every launch re-states where the app lives, so a notification opened
    // months later still targets the route this install was made from.
    event.waitUntil(
      Promise.all([
        operation.then((result) => result.maintenance).catch(() => undefined),
        writeAppState(APP_SCOPE_ENTRY, appScopePath(url.pathname)),
      ])
    );
    return;
  }
  if (!hashedAssetKey(url)) {
    event.respondWith(fetch(request));
    return;
  }
  const operation = cacheFirst(request).then((result) => {
    if (result.response.status === 404 || result.response.status === 410) {
      return {
        ...result,
        maintenance: recoverMissingAsset(event.clientId).catch(() => undefined),
      };
    }
    return result;
  });
  event.respondWith(operation.then((result) => result.response).catch(() => fetch(request)));
  event.waitUntil(operation.then((result) => result.maintenance).catch(() => undefined));
});

// The app hands this worker the session's media key (and withdraws it) by
// message; see remote-media-lane.ts.
self.addEventListener('message', (event) => {
  mixdogMediaLane.acceptKey(event.data);
});

// Relay device ids, the same shape the /d/<deviceId>/ route accepts. Anything
// else is not used to build a route.
const HOST_ID = /^(?:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|[0-9a-f]{32,64})$/;

function notificationHostId(value) {
  const hostId = typeof value === 'string' ? value.toLowerCase() : '';
  return HOST_ID.test(hostId) ? hostId : '';
}

function notificationTag(hostId, sessionId) {
  if (!sessionId) return 'mixdog';
  return hostId ? `session:${hostId}:${sessionId}` : `session:${sessionId}`;
}

function notificationLaunchUrl(scope, hostId, sessionId) {
  if (!sessionId) return scope;
  const query = `session=${encodeURIComponent(sessionId)}`;
  return hostId ? `${scope}?${query}&host=${hostId}` : `${scope}?${query}`;
}

self.addEventListener('push', (event) => {
  // userVisibleOnly is enforced by the browser: every delivery MUST end in a
  // visible notification, so a malformed payload still shows something rather
  // than costing the app its push permission.
  let payload = null;
  try {
    payload = event.data ? event.data.json() : null;
  } catch {
    payload = null;
  }
  const title = (payload && typeof payload.title === 'string' && payload.title.trim()) || 'Mixdog';
  const supplied = payload && typeof payload.body === 'string' ? payload.body.trim() : '';
  const sessionId = payload?.data && typeof payload.data.sessionId === 'string' ? payload.data.sessionId : '';
  const reason = payload?.data?.reason;
  // The PC that sent it: one browser hears from every PC it is paired with,
  // and a tap must open the session on THAT PC (an older PC names none).
  const hostId = notificationHostId(payload?.data?.hostId ?? payload?.hostId);
  event.waitUntil(
    (async () => {
      // What the session actually said travels verbatim; only the stand-in for
      // a turn that produced no text is spoken in this device's language.
      let standIn = TURN_FINISHED_TEXT;
      if (reason === 'approval-pending') standIn = APPROVAL_PENDING_TEXT;
      else if (reason === 'input-needed') standIn = INPUT_NEEDED_TEXT;
      else if (reason === 'turn-failed') standIn = TURN_FAILED_TEXT;
      const body = supplied || standIn[await notificationLanguage()] || standIn.en;
      await self.registration.showNotification(title, {
        body,
        icon: '/mixdog-192.png',
        badge: '/mixdog-192.png',
        // One session collapses onto one notification instead of stacking a row
        // per finished turn, and the replacement re-alerts. Two PCs may share a
        // session id, so the PC is part of the identity.
        tag: notificationTag(hostId, sessionId),
        renotify: Boolean(sessionId),
        data: { sessionId, hostId },
      });
    })()
  );
});

self.addEventListener('pushsubscriptionchange', (event) => {
  event.waitUntil(
    (async () => {
      if (!event.newSubscription) {
        const applicationServerKey = event.oldSubscription?.options?.applicationServerKey;
        if (!applicationServerKey) return;
        try {
          await self.registration.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey });
        } catch {
          return;
        }
      }
      const windows = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
      for (const client of windows) client.postMessage({ type: PUSH_SUBSCRIPTION_CHANGED_MESSAGE });
    })()
  );
});

// Tapping the notification opens the session it came from. An app that is
// still resident is focused and told where to go; a closed one is launched.
self.addEventListener('notificationclick', (event) => {
  event.notification.close();
  const sessionId =
    event.notification.data && typeof event.notification.data.sessionId === 'string'
      ? event.notification.data.sessionId
      : '';
  const hostId = notificationHostId(event.notification.data?.hostId);
  event.waitUntil(
    (async () => {
      // Park the tap before focus(): a document the phone discarded has no message listener yet when focus() hands it the tap.
      if (sessionId) {
        await writeAppState(NOTIFICATION_CLICK_ENTRY, JSON.stringify({ sessionId, hostId, createdAt: Date.now() }));
      }
      const windows = await self.clients.matchAll({
        type: 'window',
        includeUncontrolled: true,
      });
      for (const client of windows) {
        if (!client.url.startsWith(self.location.origin)) continue;
        await client.focus().catch(() => undefined);
        // The app decides whether that PC is the one it drives, another
        // paired PC to switch to, or one it no longer knows.
        client.postMessage({ type: OPEN_SESSION_MESSAGE, sessionId: sessionId || null, hostId: hostId || null });
        return;
      }
      // The route this install was made from, never the bare origin.
      const scope = (await readAppState(APP_SCOPE_ENTRY)) || '/';
      await self.clients.openWindow(notificationLaunchUrl(scope, hostId, sessionId));
    })()
  );
});
