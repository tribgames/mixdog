// A localhost page of the PC as a real page on the phone: the wire between phone and PC (docs/remote-web-page.md §3).
import { REMOTE_TRANSPORT_WEB_PAGE_TAG, remoteTransportRecords } from './remote-transport';

export const WEB_PAGE_TYPE = 'web-page';
export const WEB_PAGE_VERSION = 1;

export const WEB_PAGE_RECORD_BYTES = 65_421;
export const WEB_PAGE_DOWN_CREDIT = 1_048_576;
export const WEB_PAGE_UP_CREDIT = 262_144;
export const WEB_PAGE_MAX_REQUESTS = 100;
export const WEB_PAGE_MAX_EVENT_STREAMS = 20;
export const WEB_PAGE_MAX_SOCKETS = 8;
export const WEB_PAGE_START_LIMIT_MS = 10_000;
export const WEB_PAGE_LOST_LIMIT_MS = 30_000;
export const WEB_PAGE_AWAY_LIMIT_MS = 10 * 60_000;

export const WEB_PAGE_SOCKET_MESSAGE_BYTES = 4_194_304;

const MAX_PATH_BYTES = 8_192;
const MAX_HEADERS = 200;
const MAX_COOKIES = 50;
const MAX_STATUS_TEXT_BYTES = 128;
const MAX_CLOSE_REASON_BYTES = 123;
const MAX_PROTOCOLS = 16;
const MAX_PROTOCOL_BYTES = 128;
const MAX_USER_AGENT_BYTES = 512;
const MAX_LANGUAGE_BYTES = 128;

export const WEB_PAGE_DATA_TEXT = 1;
export const WEB_PAGE_DATA_MORE = 2;

export type WebPageHeaders = Array<[name: string, value: string]>;

export interface WebPageCookie {
  name: string;
  value: string;
  path: string;
  expires: number | null;
  sameSite: 'strict' | 'lax' | 'none';
}

export interface WebPageRequestFields {
  method: string;
  path: string;
  headers: WebPageHeaders;
  dest: string;
  mode: string;
  referer: string;
  cookie: string;
  length: number;
}

const REFUSED_WORDS = ['version', 'address', 'own', 'off'] as const;
const ERROR_WORDS = ['own', 'off', 'failed', 'limit'] as const;
const CLOSED_WORDS = ['replaced', 'protocol'] as const;
export type WebPageRefusedWord = (typeof REFUSED_WORDS)[number];
export type WebPageErrorWord = (typeof ERROR_WORDS)[number];
export type WebPageClosedWord = (typeof CLOSED_WORDS)[number];

export type WebPageDesktopMessage =
  | { op: 'opened'; page: string }
  | { op: 'refused'; page: string; word: WebPageRefusedWord }
  | { op: 'closed'; page: string; word?: WebPageClosedWord }
  | {
      op: 'head';
      id: string;
      status: number;
      statusText: string;
      headers: WebPageHeaders;
      cookies: WebPageCookie[];
      body: Uint8Array | null;
      end: boolean;
    }
  | { op: 'end'; id: string }
  | { op: 'error'; id: string; word: WebPageErrorWord }
  | { op: 'credit'; id: string; bytes: number }
  | { op: 'socket-open'; id: string; protocol: string }
  | { op: 'socket-close'; id: string; code: number; reason: string };

type Fields = Record<string, unknown>;

const utf8 = new TextEncoder();
const byteLength = (text: string): number => utf8.encode(text).byteLength;
const isText = (value: unknown, max: number): value is string =>
  typeof value === 'string' && value.length <= max && byteLength(value) <= max;
const isToken = (value: unknown): value is string => typeof value === 'string' && /^[A-Za-z0-9_-]{1,64}$/u.test(value);
const isCount = (value: unknown, min: number): value is number =>
  typeof value === 'number' && Number.isSafeInteger(value) && value >= min;
const isCloseCode = (value: unknown): value is number => isCount(value, 1_000) && value <= 4_999;
const wordOf = <W extends string>(words: readonly W[], value: unknown): W | null =>
  words.includes(value as W) ? (value as W) : null;

/** A path of the page as it goes to the PC. */
export const isWebPagePath = (value: unknown): value is string =>
  typeof value === 'string' && value.length <= MAX_PATH_BYTES && /^\/[!"$-~]*$/u.test(value);

const isHeaders = (value: unknown): value is WebPageHeaders =>
  Array.isArray(value) &&
  value.length <= MAX_HEADERS &&
  value.every(
    (row) =>
      Array.isArray(row) &&
      row.length === 2 &&
      typeof row[0] === 'string' &&
      row[0] !== '' &&
      row[0] === row[0].toLowerCase() &&
      typeof row[1] === 'string'
  );

const HEADER_NAME = /^[a-z0-9!#$%&'*+.^_`|~-]+$/u;
const PROTOCOL = /^[A-Za-z0-9!#$%&'*+.^_`|~-]{1,128}$/u;
const FETCH_WORD = /^[a-z-]{0,64}$/u;
const LONE_SURROGATE = /\p{Surrogate}/u;
/** Text that can stand in a header line. */
const isHeaderText = (value: unknown): value is string => {
  if (typeof value !== 'string' || LONE_SURROGATE.test(value)) return false;
  for (let at = 0; at < value.length; at += 1) {
    const code = value.charCodeAt(at);
    if ((code < 0x20 && code !== 0x09) || code === 0x7f) return false;
  }
  return true;
};
/** Of a header's value every character is one byte. */
const isHeaderBytes = (value: string): boolean => {
  for (let at = 0; at < value.length; at += 1) if (value.charCodeAt(at) > 0xff) return false;
  return isHeaderText(value);
};
/** `value` as the header that carries its UTF-8 bytes. */
export const webPageHeaderValue = (value: string): string =>
  Array.from(utf8.encode(value), (byte) => String.fromCharCode(byte)).join('');

const isCookie = (value: unknown): value is WebPageCookie => {
  const row = value as Partial<WebPageCookie> | null;
  return (
    typeof row === 'object' &&
    row !== null &&
    typeof row.name === 'string' &&
    typeof row.value === 'string' &&
    typeof row.path === 'string' &&
    (row.expires === null || Number.isFinite(row.expires)) &&
    (row.sameSite === 'strict' || row.sameSite === 'lax' || row.sameSite === 'none')
  );
};

/** What of `url` this contract opens: the address, and what the page is asked for in it; null for any other address. */
export function readWebPageUrl(url: string): { address: string; path: string } | null {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return null;
  }
  if (parsed.protocol !== 'http:' || parsed.username || parsed.password || parsed.port === '0') return null;
  if (!['localhost', '127.0.0.1', '[::1]'].includes(parsed.hostname)) return null;
  const path = `${parsed.pathname}${parsed.search}`;
  return isWebPagePath(path) ? { address: parsed.origin, path: `${path}${parsed.hash}` } : null;
}

/** Reads one `web-page` message of the PC. `fault`: the page ends as `protocol`; `id`, `page`: what it names, so that one for a
 *  stream or page that is over is dropped instead. */
export function readWebPageMessage(
  value: unknown
): WebPageDesktopMessage | { op: 'fault'; id?: string; page?: string } | null {
  const input = value as Fields | null;
  if (typeof input !== 'object' || input === null || input.type !== WEB_PAGE_TYPE) return null;
  const { op, id, page } = input;
  if (op === 'opened' || op === 'refused' || op === 'closed') {
    if (!isToken(page)) return { op: 'fault' };
    if (op === 'opened') return { op, page };
    if (op === 'refused') {
      const word = wordOf(REFUSED_WORDS, input.word);
      return word ? { op, page, word } : { op: 'fault', page };
    }
    if (input.word === undefined) return { op, page };
    const word = wordOf(CLOSED_WORDS, input.word);
    return word ? { op, page, word } : { op: 'fault', page };
  }
  if (!['head', 'end', 'error', 'credit', 'socket-open', 'socket-close'].includes(op as string) || !isToken(id))
    return { op: 'fault' };
  return readStreamMessage(op as string, id, input) ?? { op: 'fault', id };
}

function readStreamMessage(op: string, id: string, input: Fields): WebPageDesktopMessage | null {
  switch (op) {
    case 'head':
      return readHead(id, input);
    case 'end':
      return { op, id };
    case 'error': {
      const word = wordOf(ERROR_WORDS, input.word);
      return word && { op, id, word };
    }
    case 'credit':
      return isCount(input.bytes, 1) ? { op, id, bytes: input.bytes } : null;
    case 'socket-open':
      return isText(input.protocol, MAX_PROTOCOL_BYTES) ? { op, id, protocol: input.protocol } : null;
    case 'socket-close':
      return isCloseCode(input.code) && isText(input.reason, MAX_CLOSE_REASON_BYTES)
        ? { op, id, code: input.code, reason: input.reason }
        : null;
    default:
      return null;
  }
}

function readHead(id: string, input: Fields): WebPageDesktopMessage | null {
  const { status, statusText, headers, cookies = [], body, end } = input;
  if (!isCount(status, 200) || status > 599 || !isText(statusText, MAX_STATUS_TEXT_BYTES)) return null;
  if (!isHeaders(headers) || typeof end !== 'boolean') return null;
  if (!Array.isArray(cookies) || cookies.length > MAX_COOKIES || !cookies.every(isCookie)) return null;
  let bytes: Uint8Array | null = null;
  if (body !== undefined) {
    const held = (body as Fields | null)?.bytes;
    if (!(held instanceof Uint8Array) || held.byteLength === 0) return null;
    bytes = held;
  }
  return { op: 'head', id, status, statusText, headers, cookies, body: bytes, end };
}

/** One data record: `TAG | u8 flags | u8 id length | id | bytes`. */
export function encodeWebPageData(id: string, flags: number, bytes: Uint8Array): Uint8Array {
  const name = utf8.encode(id);
  const record = new Uint8Array(3 + name.byteLength + bytes.byteLength);
  record[0] = REMOTE_TRANSPORT_WEB_PAGE_TAG;
  record[1] = flags;
  record[2] = name.byteLength;
  record.set(name, 3);
  record.set(bytes, 3 + name.byteLength);
  return record;
}

/** The body bytes one data record of `id` takes. */
export const webPageDataRoom = (id: string): number => WEB_PAGE_RECORD_BYTES - 3 - byteLength(id);

/** A data record's parts, its bytes a view of `record`; null for a record that is not one. Throws for one cut short or with a bad
 *  id, which ends the session. */
export function readWebPageData(record: Uint8Array): { id: string; flags: number; bytes: Uint8Array } | null {
  if (record[0] !== REMOTE_TRANSPORT_WEB_PAGE_TAG) return null;
  const end = 3 + (record[2] ?? 0);
  const id = record.byteLength < end || end === 3 ? '' : new TextDecoder().decode(record.subarray(3, end));
  if (!isToken(id)) throw new TypeError('remote web page: invalid data record.');
  return { id, flags: record[1] as number, bytes: record.subarray(end) };
}

/** Whether a request may leave the phone as it is: every bound of the PC's reader, so that a strange request fails alone and
 *  not the page with it. */
export function isWebPageRequest(value: Partial<WebPageRequestFields>): value is WebPageRequestFields {
  return (
    typeof value.method === 'string' &&
    /^[A-Z]{1,16}$/u.test(value.method) &&
    value.method !== 'CONNECT' &&
    value.method !== 'TRACE' &&
    isWebPagePath(value.path) &&
    isHeaders(value.headers) &&
    value.headers.every(([name, text]) => HEADER_NAME.test(name) && isHeaderBytes(text)) &&
    typeof value.dest === 'string' &&
    FETCH_WORD.test(value.dest) &&
    typeof value.mode === 'string' &&
    FETCH_WORD.test(value.mode) &&
    (value.referer === '' || isWebPagePath(value.referer)) &&
    isHeaderText(value.cookie) &&
    isCount(value.length, 0)
  );
}

export function isWebPageSocket(value: {
  path?: unknown;
  protocols?: unknown;
  cookie?: unknown;
}): value is { path: string; protocols: string[]; cookie: string } {
  return (
    isWebPagePath(value.path) &&
    Array.isArray(value.protocols) &&
    value.protocols.length <= MAX_PROTOCOLS &&
    value.protocols.every((protocol) => typeof protocol === 'string' && PROTOCOL.test(protocol)) &&
    isHeaderText(value.cookie)
  );
}

/** The size of a message as the record that carries it. */
const recordBytes = (message: Fields): number =>
  remoteTransportRecords(message).records.reduce((sum, record) => sum + record.byteLength, 0);

/** The `request` message with as many of the body's first bytes as fit one record, and how many that is; null when it does not fit
 *  even without them. */
export function webPageRequestMessage(
  page: string,
  id: string,
  fields: WebPageRequestFields,
  body: Uint8Array,
  end: boolean
): { message: Fields; taken: number } | null {
  const { method, path, headers, dest, mode, referer, cookie, length } = fields;
  const base = {
    type: WEB_PAGE_TYPE,
    op: 'request',
    page,
    id,
    method,
    path,
    headers,
    dest,
    mode,
    referer,
    cookie,
    length,
  };
  const bare = { ...base, end: false };
  if (recordBytes(bare) > WEB_PAGE_RECORD_BYTES) return null;
  if (body.byteLength === 0) return { message: { ...base, end }, taken: 0 };
  const room = WEB_PAGE_RECORD_BYTES - recordBytes({ ...bare, body: { bytes: new Uint8Array(1) } }) + 1;
  const taken = Math.min(room, body.byteLength);
  if (taken <= 0) return { message: bare, taken: 0 };
  const whole = end && taken === body.byteLength;
  return { message: { ...base, body: { bytes: body.subarray(0, taken) }, end: whole }, taken };
}

/** The `socket` message; null when it does not fit one record. */
export function webPageSocketMessage(
  page: string,
  id: string,
  fields: { path: string; protocols: string[]; cookie: string }
): Fields | null {
  const { path, protocols, cookie } = fields;
  const message = { type: WEB_PAGE_TYPE, op: 'socket', page, id, path, protocols, cookie };
  return recordBytes(message) > WEB_PAGE_RECORD_BYTES ? null : message;
}

/** Text cut to at most `max` bytes, never inside a character. */
function fitting(text: string, max: number): string {
  let bytes = 0;
  let out = '';
  for (const char of text) {
    bytes += byteLength(char);
    if (bytes > max) break;
    out += char;
  }
  return out;
}

export function webPageSocketClose(id: string, code: unknown, reason: unknown): Fields {
  const known = code === 1_000 || code === 1_009 || (isCount(code, 3_000) && code <= 4_999);
  return {
    type: WEB_PAGE_TYPE,
    op: 'socket-close',
    id,
    code: known ? code : 1_001,
    reason:
      known && typeof reason === 'string'
        ? fitting(reason.replace(/\p{Surrogate}/gu, '\ufffd'), MAX_CLOSE_REASON_BYTES)
        : '',
  };
}

export function webPageOpen(
  page: string,
  address: string,
  browser: { userAgent: string; languages: readonly string[] }
) {
  // As a browser writes it: each further language weighs a tenth less.
  const language = browser.languages
    .slice(0, 9)
    .map((name, index) => (index === 0 ? name : `${name};q=${(1 - index / 10).toFixed(1)}`))
    .join(',');
  return {
    type: WEB_PAGE_TYPE,
    op: 'open',
    v: WEB_PAGE_VERSION,
    page,
    address,
    userAgent: fitting(browser.userAgent, MAX_USER_AGENT_BYTES),
    language: byteLength(language) <= MAX_LANGUAGE_BYTES ? language : (browser.languages[0] ?? ''),
  };
}
