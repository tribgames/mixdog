# A localhost page of the PC as a real page on the phone

The phone draws a page of the PC's loopback itself instead of a picture stream.
A service worker on a second host name of the relay answers the page's
requests; the bytes come over the session's encrypted stream. The relay serves a
few static files and carries the page only as ciphertext (exceptions: §9).

**Trusted** is whoever runs the relay: it serves the phone app and the page host's
worker, and could change them. The encryption keeps the relay from reading along,
not from serving altered code.

This is the contract three parts are built from, each alone: the **PC**, the
**relay** and the **phone page**. Transport words (record, admission, attached
message, kept session) are those of `docs/remote-transport.md` §3 and §5. The
look is `design/mockups/phone-dev-page/index.html`, with the switch in the menu.

| Name           | Is                                                                   |
| -------------- | -------------------------------------------------------------------- |
| main host      | the relay's own name, where the phone page runs                      |
| page host      | `page.<main host>`, same port, same certificate                      |
| address        | `http://<host>:<port>` with host `localhost`, `127.0.0.1` or `[::1]` |
| parent         | the phone page on the main host                                      |
| boot frame     | hidden frame of the page host that owns the worker's registration    |
| page frame     | the visible frame that holds the PC's page                           |
| worker         | the service worker of the page host                                  |
| page script    | the script the worker puts at the head of every HTML document        |
| picture stream | today's view of the PC browser (`RemoteBrowserPane`)                 |

Sizes are bytes; text is measured as UTF-8.

## 1. First version

- One page at a time per phone browser, one address per opening. Phone surface
  only (`useMobileRemoteSurface`).
- Included: every method with a body, ranges, redirects, streamed answers,
  WebSocket, server-sent events, cookies, strict CSP, hot reload.
- **Out**, by the menu to the picture stream: a second port (an API beside the dev
  server; the phone says so, §5), `https:` pages, other loopback names (`0.0.0.0`,
  `*.localhost`), sockets opened inside a Worker, shared workers (§6), the page's own service worker,
  several pages at once, caching between loads, request bodies over 64 MiB,
  `alert`/`confirm`/`prompt` (browsers block them in a frame of another origin),
  pages that need the real `localhost` origin (OAuth returns, passkeys), a second
  PC's window.
- A tab the agent handed over to the person (`browserTakeoverRequest`) stays the
  picture stream: it is about that very PC page.
- **What comes next:** HTTP to other loopback ports, under the browser's own CORS
  and preflight rules.

## 2. Capability and version

| Offer            | Where                                                             | Absent or unknown               |
| ---------------- | ----------------------------------------------------------------- | ------------------------------- |
| PC: `webPage: 1` | member of the E2EE challenge, pushed with `binaryRecords`         | picture stream, nothing is sent |
| relay: `v: 1`    | `GET /web-page` on the main host (§6)                             | picture stream                  |
| phone            | says `v: 1` in `open`; no hello member (the PC only ever answers) | —                               |

- The phone uses the PC's offer only on a session whose channel reports
  `binaryRecords`. The challenge is in the handshake transcript, so a relay
  cannot add or strip the offer.
- The number is the highest version the sender serves; it keeps serving the
  lower ones. A relay's `v` is the version of §5's messages.
- An older PC offers nothing and is sent nothing (it would hand a `web-page`
  message to its core). An older relay has no 200 JSON at `/web-page`. An older
  phone page ignores the challenge member and never asks `/web-page`.

## 3. Messages between phone and PC

Application messages `{ type: 'web-page', op, … }` and one binary record.

### Phone → PC

| `op`           | Fields                                                                                                   |
| -------------- | -------------------------------------------------------------------------------------------------------- |
| `open`         | `v: 1`, `page`, `address`, `userAgent` (≤ 512), `language` (≤ 128)                                       |
| `close`        | `page`, `reason?` (`protocol`)                                                                           |
| `request`      | `page`, `id`, `method`, `path`, `headers`, `dest`, `mode`, `referer`, `cookie`, `length`, `body?`, `end` |
| `socket`       | `page`, `id`, `path`, `protocols` (≤ 16 of ≤ 128), `cookie`                                              |
| `end`          | `id`: the request body is complete                                                                       |
| `cancel`       | `id`                                                                                                     |
| `credit`       | `id`, `bytes`                                                                                            |
| `socket-close` | `id`, `code`, `reason` (≤ 123)                                                                           |

### PC → phone

| `op`           | Fields                                                                                |
| -------------- | ------------------------------------------------------------------------------------- |
| `opened`       | `page`                                                                                |
| `refused`      | `page`, `word`                                                                        |
| `closed`       | `page`, `word?` (none after the phone's `close`)                                      |
| `head`         | `id`, `status` (200–599), `statusText` (≤ 128), `headers`, `cookies?`, `body?`, `end` |
| `end`          | `id`                                                                                  |
| `error`        | `id`, `word`                                                                          |
| `credit`       | `id`, `bytes`                                                                         |
| `socket-open`  | `id`, `protocol`                                                                      |
| `socket-close` | `id`, `code`, `reason`                                                                |

- `page`, `id`: 1 to 64 of `A-Za-z0-9_-`, minted by the phone, never used twice in
  a session. An `id` starts with `w`: media streams share the bulk ledger and
  theirs start with `m`.
- `path`: starts with `/`, printable ASCII without space or `#`, ≤ 8,192. Never an
  absolute address: host and port are the page's alone.
- `method`: 1 to 16 of `A-Z`, not `CONNECT` or `TRACE`.
- `headers`: `[name, value][]`, names lower case, order and repeats kept, ≤ 200.
- `cookie`: the cookies the page's scripts can read, `a=b; c=d`. `referer`: path
  and query of the referring page, or `''`. `dest`, `mode`: the request's
  destination and mode, `''` when none.
- `length`: bytes of the whole request body; `end: true` when none follows.
- `cookies`: `{ name, value, path, expires, sameSite }[]`, ≤ 50. `expires`: ms
  since 1970, `0` to delete, `null` for the session. `sameSite`: `strict`, `lax`
  or `none`; `lax` when the server named none.
- `body: { bytes }`: the first bytes, at least one, as an attached message (path
  `body.bytes`), as many as fit `RECORD`. A small request or answer is so **one
  record**: each costs the window 65,466, and a dev server sends hundreds.

### The data record

    0x05 | u8 flags | u8 id length | id | bytes

- Body bytes of `id`, either direction, `flags` 0. For a socket one record is one
  message or a part of one: bit 0 = text (every part), bit 1 = more parts follow;
  `bytes` may be empty. Deflated by the session's rule for attached messages.
- Its tag is looked at right after a record is opened and inflated, **before** the
  message assembler and any JSON parsing: both would take it for a core message
  (`coordinator.rs` `assemble`, `split.rs` `accept`, `offerPayload`).

Vectors both ends test: id `w1`, bytes `01 02 03`: `05 00 02 77 31 01 02 03`. The
attached answer with head
`{"type":"web-page","op":"head","id":"w1","status":200,"statusText":"OK","headers":[],"end":true,"body":{"bytes":""}}`
and the same bytes: `04 0a "body.bytes" 00 00 00 74`, the head, `01 02 03` (135).

### Whose fault

| Input                                                                                                                           | Ends                                                         |
| ------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------ |
| a `0x05` record cut short in its header or with a bad id; a broken attached envelope; a message in parts                        | the session, as for a media record today                     |
| a `web-page` message with an unknown `op`, a wrong type or direction, a value over its bound; data over credit; unknown `flags` | the page: `closed`/`close` with `protocol`                   |
| anything for an `id` or `page` that is over or was never opened                                                                 | nothing: dropped, since closing and sending cross on the way |

Unknown members are ignored.

Much of what a stream says is the page's own: its headers, protocols, reasons, last
event id, socket parts. The phone holds it to the PC's bounds **before** it sends it,
so that a value past them ends its own stream (network error, 1006) and never the
page. A `last-event-id` goes as its UTF-8 bytes, as a browser sends it.

### Limits

| Name             | Value                                     | From                                                                            |
| ---------------- | ----------------------------------------- | ------------------------------------------------------------------------------- |
| `RECORD`         | 65,421                                    | one carrier message; under the bulk record's ceiling (`MEDIA_RECORD_MAX_BYTES`) |
| `DOWN`           | 1,048,576                                 | credit of an answer. Measured: 20 MB at 20 Mbit/s and 140 ms at line speed      |
| `UP`             | 262,144                                   | credit of an upload: 128 streams hold 32 MiB on the PC at most                  |
| `STREAMS`        | 100 requests, 20 event streams, 8 sockets | 128 together, the records one window has in flight                              |
| `SOCKET_MESSAGE` | 4,194,304                                 | one WebSocket message; 8 sockets hold 32 MiB on the PC at most                  |
| `BODIES`         | 67,108,864                                | request bodies the worker holds together; the session's largest message         |
| `START_LIMIT`    | 10 s                                      | three times the proof's slowest whole first view (3.5 s: 140 ms, 20 Mbit/s)     |
| `LOST_LIMIT`     | 30 s                                      | how long a request waits for the PC to come back                                |
| `AWAY_LIMIT`     | 10 min                                    | how long the PC keeps a session (`RESUME_WINDOW`)                               |

- **`RECORD` is the whole plaintext**: the serialised message with its escapes,
  headers and cookies, or tag, id and bytes, before deflating. A head that is
  larger without its body is `error` `limit`, decided **before** it is admitted. A
  request that is larger never leaves the phone (network error).
- **Credit** counts body bytes, `body.bytes` included, per stream and direction.
  The receiver returns what its reader has taken once that is a quarter of the
  window, or its reader waits. The PC reads its server only while it has credit;
  beyond that a stream holds the one record that waits for the carrier and what
  one read of the server left over, together at most three records.
- **Behind interactive records.** Every message of a stream from the PC but
  `credit` (`head`, data, `end`, `error`, `socket-…`) is a bulk record of that
  stream (`media_can_admit`), sent in the stream's order, so an `error` never
  passes data before it. The streams take turns, one record each. All else is an
  ordinary record. The phone sends in order and holds data while the carrier's
  `bufferedAmount` is above 1 MiB.
- **Sockets: only the last reader puts a message together.** A part counts as taken
  once it is added to its message, so credit flows while the message grows. From
  the PC, the page script does it, in the page's own memory. To the PC, the page
  script cuts the message and sends parts on credit (`bufferedAmount` is what
  waits); the PC writes each part on as a WebSocket continuation frame and holds
  none. Over `SOCKET_MESSAGE` the side that would send it closes with 1009. Credit
  counts no empty message, so a socket whose server leaves 4,096 records waiting
  on the PC ends with 1006, as a browser ends one whose buffer is full.
- **Nothing queues in the parent.** Requests past their number wait unread in the
  worker, oldest first; a socket or event stream past its number is refused at
  once (1013, a retry). A body that would take the worker past `BODIES` is
  answered 413 by the worker.

### Order

1. `open` → `opened` or `refused`. An `open` while a page is open or opening
   closes that one first (`closed` `replaced`). A `close` before the answer drops
   the opening: `closed` comes instead, and the phone may `open` anew without
   waiting for it.
2. `request` → data → `end` (or `end: true` at once). `head` → data → `end` or
   `error`; `error` may come instead of `head`. No data for `HEAD`, 204 and 304.
   Interim answers (1xx) are not passed on.
3. `head` may come before the request body is complete, and the body goes on. An
   answer that is **complete** (`end`, `error`) before the body ends the body: the
   phone sends no more of it and no `end`, the PC closes that connection.
4. `socket` → `socket-open` or `socket-close`; then data both ways. Each side sends
   `socket-close` at most once; the stream is over when both did. After the
   phone's the PC gives the server 2 s to answer (as Chrome does), then says 1006.
5. `close` → `closed`; the page's streams end with it, unnamed.

### Error words

| Word       | On                 | Meaning                                           | The phone                                              |
| ---------- | ------------------ | ------------------------------------------------- | ------------------------------------------------------ |
| `version`  | `refused`          | `v` not served                                    | picture stream                                         |
| `address`  | `refused`          | not an address of this contract                   | picture stream                                         |
| `own`      | `refused`, `error` | the port is Mixdog's, or its owner cannot be told | picture stream; the address is opened nowhere          |
| `off`      | `refused`, `error` | nothing accepts on the port                       | state `off` for a document, a network error for a file |
| `failed`   | `error`            | the server broke off or answered no HTTP          | network error                                          |
| `limit`    | `error`            | the answer's head is over `RECORD` or a bound     | network error                                          |
| `replaced` | `closed`           | another page was opened                           | picture stream                                         |
| `protocol` | `closed`, `close`  | protocol fault                                    | picture stream                                         |

Losing the PC is **no word**: it is the session's own state (§5). So `off` always
means that the PC was reached and nothing listens there.

## 4. The PC

- **Address.** Checked on `open`, exact: scheme `http`, one of the three hosts,
  port 1 to 65535 (80 when absent), nothing after it. `localhost` is dialled as
  `127.0.0.1`, then `::1` when that refuses; a literal only as itself. Never a
  resolver, never the system proxy.
- **Never Mixdog's own listeners.** After each connect and before the first byte,
  the PC asks which process holds the other end. It refuses (`own`) when that is
  the daemon, a program of Mixdog's install folder, or a server the daemon runs
  for itself (memory database, local model, voice, the browser it renders with),
  and when no owner is found. So a server of another user of the PC, and a port
  the daemon itself forwards, are `own` too. macOS names a holder only once it has
  accepted; the PC waits for that, `START_LIMIT` at most.
  A dev server started from a Mixdog terminal is not its own: the rule names the
  process, never its parents. `open` makes one such connection and drops it.
- **Towards the server** (HTTP/1.1): `host` is the address's; `origin` is the
  address for a socket and for every method but `GET` and `HEAD`; `referer` is
  the address plus `referer`; `user-agent` and `accept-language` come from `open`;
  `accept-encoding: identity`; `sec-fetch-site: same-origin` with `dest` and
  `mode`; `content-length` is `length`. Dropped if the phone sends them: `host`,
  `cookie`, `origin`, `referer`, `connection`, `upgrade`, `expect`, `te`,
  `trailer`, `transfer-encoding`, `content-length`, `keep-alive`, `proxy-*`,
  `sec-*`.
- **From the server.** Hop-by-hop headers and `set-cookie` are taken out.
  Redirects go to the phone as they are.
- **Cookies.** A `Set-Cookie` with `HttpOnly` stays in a jar on the PC; any other
  goes in `cookies` to the browser's own store, where `document.cookie` works by
  itself. `Domain` and `Secure` are ignored. A name and path that changes kind is
  deleted on the other side. A request gets `cookie` plus the jar's matching ones,
  the jar winning. The jar belongs to credential and address, lives in memory, and
  goes when that phone opens another address, is unpaired, or the daemon ends. It
  holds 180 cookies of up to 4,096 bytes, as Chrome does for a site; the oldest go.
- **State** per session: none, opening, open. `close`, another `open`, a fault and
  the session's end cancel every connection. A kept session keeps its page and
  sockets as long as it is kept. The credential's `Revocation` ends it at once.
- **Log**, never content: opened, refused or closed with the word, the port,
  streams, bytes. No path, no header.

## 5. The phone

### States

| State      | Shown                                                            | Leaves to                                                                                                                                                                                                                        |
| ---------- | ---------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `picture`  | the picture stream                                               | `starting`: the person taps a link to an address, opens or picks one, opens the panel on a tab with one or unchecks the menu entry, and both offers (§2) are there                                                               |
| `starting` | loading line; after 5 s the "taking longer" line with its button | `shown`: `painted`; `off`: word `off`; `picture`: the button, step 1 without an offer, or with the notice a failed step or `START_LIMIT`                                                                                         |
| `shown`    | the page frame                                                   | `lost`: the session is not live; `off`: a document answered `off`; `starting`: another address, or `unserved`; `picture`: the menu entry, or with the notice a closing word                                                      |
| `lost`     | the page as it was, the reconnecting line                        | `shown`: the same session is live, or `opened` on a new one; `starting`: as `shown`; `off`: refused with `off`; `picture`: the menu entry, `AWAY_LIMIT`, or with the notice any other refusal or a new session without the offer |
| `off`      | "Failed to load page", what to check, details, retry             | `starting`: retry or another address; `picture`: the menu entry                                                                                                                                                                  |

- Entering `picture` removes both frames, sends `close` when there is a session and
  lets go of the lock. So do closing the tab or panel, unpairing and switching the
  PC. `off` and `lost` keep them; `off` sends `close` too, and a retry is a whole start.
- `START_LIMIT` covers steps 1 to 7 below; a slow server is the "taking longer"
  line's matter. An address outside §1, or an offer known to be missing, never enters
  `starting`: the picture stream opens as today, without a notice.
- To `picture`: the PC browser opens the address the page shows now. Scroll and
  input do not carry over. The choice holds for that tab.
- **`own` ends there**, at a start or later: the PC browser is told nothing and stays
  where it is, the page leaves the strip, and the notice says that the address could
  not be opened.
- **A link** to a §1 address, tapped anywhere in a conversation, opens the panel with
  the page in it: one tap, no question, no picture stream before it, no PC tab made
  for it. An offer not known yet at the tap is waited for in `starting`.
- Outside `picture` the phone asks for no picture stream and moves no PC tab. A PC
  tab with a §1 address opens as a page, picked in the strip or shown as the panel
  opens, unless `picture` was chosen for it. The PC goes to that tab when the page
  leaves for `picture`.
- A panel closed over a page opens with it again, unless it is opened **for something
  else**: a tapped address, or a page of the PC's browser (an agent's). That comes
  alone; the page stays in the strip.
- **Another loopback port** asked for by the page (`other-port`): a line like the
  "taking longer" one, with the button to the PC browser, once per port and page.

### Starting, in this order

0. The page before is closed (`close`): no late word of it reaches this start.
1. `GET /web-page?device=<device id>` (kept for the life of the parent, and first asked
   for when an address of §1 is there to open), the PC the
   parent itself is of, never one read from a cookie. `v` must be 1 and `host`
   exactly `page.` + `location.hostname`.
2. Take the Web Lock `mixdog-web-page`. If another tab holds it, ask it over the
   `BroadcastChannel` of that name (`release`); it goes to `picture`. Not free
   after 2 s: failed. Never stolen: a frozen tab would wake up with its page on
   another address's origin.
3. Remove any old page frame. Create the boot frame; it says `hello`.
4. Send `prepare`; `clear` is true unless `localStorage['mixdog.web-page-address']`
   equals `<device id> <address>`; `session` is true with `clear`, and unless
   `sessionStorage` has the same under that name: session storage is each tab's own,
   and a tab may come back to an address another one opened since. An item found unequal
   is removed **before** sending and written only after `prepared` came with `ok`.
   With `clear` go `cookies`, name and path of those handed to the worker since the last
   one with another path than `/` (`localStorage['mixdog.web-page-cookies']`, the newest
   180).
5. `open` to the PC, wait for `opened`.
6. Send `link` with a fresh `MessagePort`; wait for `linked`.
7. Mint a ticket (128 random bits), send `allow` with it and the path, wait for
   `allowed`, create the page frame at `/__mx/enter/<ticket>`, wait for `entered`:
   the frame's own navigation met the worker. The PC has no part in it, so a
   browser that never hands a frame to the worker shows here and not as a slow
   page.

- **Unpaired or paired anew:** both items are removed whenever a pairing ends or is
  made, so the next start clears. When a pairing ends, the parent also runs steps 1
  to 4 at once, if the relay answers, and removes the boot frame again. The pages and
  choices of every panel go too: they are of tabs of that PC.
- **A restarted worker** asks `need`; the parent closes the old port, cancels its
  streams and links a fresh one. It answers only its boot frame.
- **`unserved`** (no worker answered): the parent runs steps 3 to 7 again with that
  path. A second one within 30 s of that goes to `picture` with the notice.

### Which frames are served

The page host is one site with every host beside it, so a hostile sibling can put
it into its own frame while a page is linked. The worker therefore answers a
document only in the page frame and below it:

- **By ticket.** `/__mx/enter/<ticket>`, once: a redirect to the ticket's path, served
  once, and only to that same navigation: the worker knows it by the client it makes
  (`resultingClientId`, kept through the redirect). A navigation of another frame to
  that path, a posted form too, is one of the last kind below.
- **By referrer.** `request.referrer` is on the page host: only a document it
  served already can cause that.
- **Any other** (a page or a link that asks for no referrer, the way back to the
  first page) gets the **gate**, and nothing goes to the PC: the worker holds the
  request with its body and answers a static document that posts `gate` with a fresh ticket to `top`. The
  parent walks `event.source.parent` up to the page frame's window; if it gets
  there, it sends `allow` for the ticket and then `pass`, and the gate replaces
  itself by `/__mx/enter/<ticket>`, which serves the held request. A held request
  is dropped after 10 s. When its answer is no document (204, a download), the
  gate goes back in the history. A top-level document is refused.
- Besides, every document says `frame-ancestors <main host> <page host>`, in place
  of what the app said. The second is for the page's own inner frames.

### Window messages

All carry `mx: 1`. The parent takes one only when `event.origin` is the page host's
and `event.source` is the window named here ("below": the page frame or a window
under it). The frames take only the main host's origin from `parent` (boot frame)
or `top` (the others).

| From → to            | `t`          | Fields                                                                |
| -------------------- | ------------ | --------------------------------------------------------------------- |
| boot → parent        | `hello`      |                                                                       |
| parent → boot        | `prepare`    | `clear`, `session`, `cookies?`: emptied first; then starts the worker |
| boot → parent        | `prepared`   | `ok`, `why` (`no-worker`, `not-cleared`)                              |
| parent → boot        | `link`       | `address`; the port, handed on to the worker                          |
| boot → parent        | `linked`     |                                                                       |
| boot → parent        | `need`       | the worker lost its port                                              |
| below → parent       | `gate`       | `ticket`                                                              |
| parent → that window | `pass`       | `ticket`                                                              |
| below → parent       | `socket`     | `path`, `protocols`, `cookie`; a port                                 |
| below → parent       | `events`     | `path`, `lastEventId`, `cookie`; a port                               |
| below → parent       | `other-port` | `port`                                                                |
| page frame → parent  | `location`   | `path`, `title`, `canGoBack`, `canGoForward`                          |
| page frame → parent  | `loading`    | `on`                                                                  |
| page frame → parent  | `painted`    | first content is on screen                                            |
| page frame → parent  | `outside`    | `url`: not this page's                                                |
| page frame → parent  | `unserved`   | `path?`: absent for an `enter`, whose path the parent knows           |
| parent → page frame  | `go`         | `to`: `back`, `forward`, `reload`, `stop`                             |

- **Worker port**: `request`, `data`, `end`, `cancel`, `credit` up and `head`,
  `data`, `end`, `error`, `credit` down, with the fields of §3 without `type` and
  `page`; `data` is `{ id, bytes }`. Ids are the worker's own integers, the parent
  renames them; bytes are transferred `ArrayBuffer`s. `error` has one more word,
  `lost`. Also down `allow` (`ticket`, `path?`), up `allowed` and `entered`
  (`ticket`), `outside` (`url`), `other-port` (`port`).
- **Socket port**: down `open` (`protocol`), `data` (`text`, `more`, `bytes`),
  `credit`, `close` (`code`, `reason`); up `data`, `credit`, `close`.
- **Events port**: down `head` (`status`, `type`), `data`, `end`; up `credit`,
  `close`. For the PC it is a `request` with `accept: text/event-stream` and
  `last-event-id`.
- A `path` of `unserved` or `allow` that resolves elsewhere or under `/__mx` is
  dropped.
- `outside`: only `http:` and `https:`, to `openRemoteExternalLink` as links do
  today. Without the parent's own transient activation (a tap in the frame gives
  it one) the parent shows the address with an open button instead. A start whose
  first document goes elsewhere is a failed start. **Never a loopback address** (any
  name or writing of one, `0.0.0.0` and `*.localhost` too): a page may not choose what
  opens on this phone or its PC; such a one is taken as `other-port`.

### While the PC is away

Requests wait in the parent, at most `LOST_LIMIT`, then `error` `lost`. On the
**same** session streams and sockets go on. On a **new** one the parent sends
`open` again; open streams get `lost`, sockets close with 1006, event sources
reconnect by themselves. A hot-reload client may then reload the page, as it does
after a restart of its server.

### Frames

- The boot frame sits in a **closed shadow root**, hidden: `window.frames` does
  not list it. In plain view the proof's page took the port from it.
- The page frame: `sandbox="allow-scripts allow-same-origin allow-forms
  allow-modals allow-downloads"`, `referrerpolicy="no-referrer"`,
  `allow="autoplay; fullscreen; clipboard-write"`. No popups, no top navigation.
- The device id, the pairing and the relay's paths never reach the page host.

### Words on screen

| New string (key)                                                   | Korean                                                              |
| ------------------------------------------------------------------ | ------------------------------------------------------------------- |
| `View in PC browser`                                               | PC 브라우저로 보기                                                  |
| `Loading is taking longer than usual`                              | 평소보다 오래 걸리고 있습니다                                       |
| `Check that the server at {{address}} is running on your PC.`      | PC에서 {{address}} 서버가 켜져 있는지 확인하세요.                   |
| `This page can't open on this phone. Opening it in the PC browser` | 휴대폰에서 열 수 없어 PC 브라우저로 엽니다                          |
| `This page also uses {{address}}, which this phone can't reach`    | 이 페이지가 함께 쓰는 {{address}}에는 휴대폰에서 연결할 수 없습니다 |

`Failed to load page`, `Show details` and `Disconnected — reconnecting…` exist.
The menu entry is a checkbox, first in the menu, checked in `picture`, and only
there when both offers are and the tab's address is one of §1. The typing bar and
the zoom entries belong to `picture`.

## 6. The relay

### Configuration

- `PAGE_HOST=page.<main host>`. Offered only when TLS is on, the name starts with
  `page.` and the certificate covers it and the name behind it; otherwise one log
  line at start, and the relay behaves as if it were unset. It never fails a start.
- `GET /web-page` on the main host, no credential needed, `no-store`:
  `{"v":1,"host":"page.<main host>"}`. `?device=<id>` names the parent's PC (below).
  A relay that offers none has no such route
  and may answer it with its shell: only this JSON is an offer.

### Page host

A request whose `Host` (port aside, any case) is the page host is answered here
**before every other route** and reaches no other; an upgrade is dropped. It reads
no cookie and sets none. It **never reads a request body** (it answers and closes
the connection) and writes no path, query or header to any log. All answers are
`no-store`, `nosniff`, `Referrer-Policy: no-referrer`, `Origin-Agent-Cluster: ?1`.

| Request                                                                          | Answer                                                                                                                          |
| -------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------- |
| exactly `/__mx/boot.html`, `Sec-Fetch-Site: same-site`, `Sec-Fetch-Dest: iframe` | the bootstrap; CSP `default-src 'none'`, its script by hash, `connect-src`/`worker-src 'self'`, `frame-ancestors` the main host |
| exactly `/`, `Sec-Fetch-Dest: serviceworker`                                     | the worker (`worker.js`)                                                                                                        |
| anything else under `/__mx` but `/__mx/enter/…`                                  | 403, closed                                                                                                                     |
| `Sec-Fetch-Dest: iframe`                                                         | the unserved page: posts `unserved` to `top`; `frame-ancestors` main host and page host                                         |
| all else                                                                         | 404, closed                                                                                                                     |

"Closed" is CSP `sandbox; default-src 'none'; frame-ancestors 'none'`. The
`same-site` test keeps the page out (a frame it steers comes as `same-origin`),
`frame-ancestors` a sibling host. The worker's address is `/` because Chrome shows a
worker only the cookies of addresses that begin with its own. Main host and port are written into the files
from `PAGE_HOST` and the request's port.

### Main host

- Any request or upgrade whose `Origin` is the page host's is refused with 403
  before every route. `cookie_credential_allowed` already gives a `same-site`
  request no credential.
- All of this section only when the page host is offered.
- CSP: `frame-src` gains the page host's origin. Every answer gains
  `Origin-Agent-Cluster: ?1`: in Chrome a busy page then no longer freezes
  the phone page.
- **`__Host-mixdog_device`.** Beside `mixdog_device` the relay sets this twin (`Secure;
  Path=/`, no `Domain`), which no neighbouring host can set. Only for a PC no
  neighbour can have named: that of the route `/d/<id>/` the browser is on or goes to,
  of the twin itself, or of `/web-page?device=<id>`, and that only on a `same-origin`
  request; so it holds before a page's first script runs. Once a request has it, and
  the relay knows that PC, it is the device; and of the values of `mixdog_token` the
  one is read that belongs to a phone of that PC. A neighbour can plant a value, but
  has none for it. Without it both are read as today. Nothing is moved or promoted, and
  today's names stay as they are, so no order of old and new pages, relay releases and
  pairings loses a paired phone. The phone page reads the twin before `mixdog_device`.

### The files

The relay's own (`assets/web-page/`), LF only: the HTML parser drops a CR and the
script's hash would not match.

**Bootstrap.** `session` empties `sessionStorage`; `clear` empties `localStorage`, every
IndexedDB, every cache, the origin's private files, the cookies `cookieStore.getAll()`
shows and those of `cookies`. Anything but `false` counts as true. Storage it cannot empty, or a database still blocked after 3 s, is
`not-cleared`; a cookie left behind is not (§9). Never `Clear-Site-Data:
"cookies"`: it would take the main host's too. Then it registers the worker with
scope `/` and `updateViaCache: 'none'`; a newer one takes over **here and only
here**, told by the bootstrap (`skipWaiting`), while no page frame exists. One that
the browser finds during a page's life waits until the next start. No
`serviceWorker`, no `cookieStore` or no Navigation API (Safari before 26.2) is
`no-worker`: without the last nobody sees where a script sends the page, nor what
lies behind it.

**Worker.**

- Takes a port only from a nested client whose URL is exactly the bootstrap's; the
  newest one holds, and the streams of the one before it end with `lost`.
  Before each request it checks that this client still exists; without it, it asks
  every bootstrap (`need`, every 500 ms, 10 s), then answers 504 with a short page.
- A request belongs to the address of the page that sent it, known by `clientId`: the
  worker notes the client of each document it serves, and at the first link of a boot
  frame that every client already there is of an earlier opening. One it does not know
  (a frame or worker made without a request) is of the present page while it exists;
  one that is gone is refused. The boot frame keeps the notes (`pages`) and hands them
  back with each link, for the worker forgets them when it is stopped. A navigation,
  whose sender may not be named, is of the link there was when it came, or, when there
  was none, of the next one by a boot frame that was there already.
  Whenever it takes the link anew (after waiting for a place or the body, for a repeat,
  behind a gate), one renewed for the same address carries it; with another address
  linked it is a network error, and nothing of it is sent.
- Answers requests to its own origin outside `/__mx`, `/__mx/enter/…`, and
  `localhost`, `127.0.0.1` and `[::1]` on the page's port; documents only as in §5.
  Another loopback port is a network error and `other-port`; another site goes to
  the network by itself.
- A port lost before `head`: a `GET` or `HEAD` is asked once more, anything else is
  a network error. After `head`: the body errors, never ends short.
- Reads request bodies from `request.body`, counting against `BODIES`; where there
  is none, with `arrayBuffer()`. Never as a Blob: WebKit's worker cannot read it.
- Sets `cookies` through `cookieStore` before it gives the answer, both only while the
  request's address is still linked; reads those of a
  request by its URL, path and all.
- `location` to the address becomes the page host's; to `/__mx` it is answered 502.
  A document's redirect elsewhere becomes `outside` and 204.
- Documents: `x-frame-options` is dropped and `frame-ancestors` set as in §5; the
  address in CSP becomes the page host; the page script's hash is added to
  `script-src` (made from `default-src` when missing; not where `'unsafe-inline'`
  holds alone). Every document says a `Referrer-Policy`: the app's own, `same-origin`
  for `no-referrer`, `strict-origin-when-cross-origin` for none. Without one WebKit
  hands the page frame's `no-referrer` down, and every link would meet the gate. The script goes in right after `<head>`, else after
  `<html>`, else after the doctype. `strict-transport-security`,
  `clear-site-data` and every place to report to are dropped.

**Page script.** Served inside the worker, never by itself; ASCII only, or its hash
would not match in a page of another encoding. Before the page's own
scripts it replaces `WebSocket` and `EventSource` for the address, which its own host
with `ws:` or `http:` before it is too (ports of §5),
sends `fetch` and `XMLHttpRequest` to the address over the page host (WebKit
refuses `http://localhost` before a worker sees it), turns links, forms,
`window.open` and `location` changes to the address into the page host's, another
loopback port into `other-port` and all others into `outside`. Links to the page
host lose `noreferrer`; one with `download` is fetched and saved by the script,
since browsers ask the relay for it and never the worker. It drops `Domain`
from `document.cookie` writes, takes `SharedWorker` away (a socket opened in one would
be the relay's; Vite then waits for its server in the page), throws `SyntaxError` for a socket protocol that is
empty, no token or given twice, as a browser does, and hides the worker's registration, which pages
that clean up old workers would remove: none is listed, `register` is refused and
`ready` never settles.

**Gate** (inside the worker) and **unserved page**: one script each, as above.

### Deploy

- `deploy.sh`, `deploy-release.sh` and `provision-dev-relay.sh` ask for the one
  certificate with both names (`--cert-name <main host> --expand`), keeping its
  directory, hooks and scoping. If that fails, the old certificate stays,
  `PAGE_HOST` stays unset and the deploy goes on: an issuer may refuse, its limits
  being shared by all `sslip.io` names. The dev relay gets `page.dev.…`.
- `verify-release` checks `/web-page`, the bootstrap with and without
  `Sec-Fetch-Site: same-site`, and that `/readyz` is not served on the page host.

## 7. Tests each part owes

Each part stands alone against a stand-in that follows this page. **First** marks
what the proof did not show and the part's design rests on.

**PC**

- Vectors; every bound of §3 at and past its edge, a head of escapes and cookies
  just over `RECORD` too; every row of "Whose fault"; every order of "Order".
- Addresses: other schemes, hosts, `localhost.evil`, user info, path; a server on
  `::1` only; a system proxy that must not be used.
- Own listeners: the daemon's port, a child server's, an unknown owner, IPv4 and
  IPv6; a dev server started from a Mixdog terminal is allowed.
- A real HTTP server: upload, range, redirect untouched, endless answer cancelled,
  broken off mid-answer, answered before the body is read; sockets with text,
  binary, 4 MiB in parts both ways, close codes; cookies of both kinds.
- A reader that stops: at most `DOWN` is read on. A small record during 20 MB
  (`webrtc/bulk_bench.rs`) waits no longer than beside a media stream.
- Unpair, a second `open`, `close` before `opened`, a kept and a resumed session; an
  old page's hello unchanged.

**Relay**

- Rust: offered or not by configuration and certificate; page host isolation over
  every route and upgrade; the table of §6 with and without fetch metadata; a body
  is not read and no log line holds a path; the `Origin` refusal on every main
  route; cookies in every order of releases, and planted; without `PAGE_HOST` every answer is as
  before.
- In Chrome and WebKit, with a stand-in parent: worker stopped in mid-body, and
  the next request after it; a neighbouring host that posts while a page starts;
  a new version found during a page's life; the page's own clean-up leaves the
  worker, and a page without it gets it back; strict CSP in both forms; `clear`
  empties storage and keeps it for the same address; a request under way while another
  address is linked reaches it in no case.
- Attackers. **A page:** finds the bootstrap, frames it, renames a frame to it,
  steers a frame to it (by `unserved`, by a redirect too), posts an own port,
  registers another worker. **A sibling host**, while a page is linked: frames the
  page host at `/`, at a path the page is about to open, at the bootstrap and at
  `enter`; posts a form into such a frame; answers `gate` itself. The PC must see no
  request of it.
- **First:** `request.referrer` of navigations, the gate with a held `POST`,
  `request.body` of a form with a file, 204 to a document, `frame-ancestors` on a
  worker's answer: each in both engines.

**Phone page**

- A tapped link: the panel closed, on another tab, on the same address, its code not
  loaded yet, the offers not known yet.
- Every row of the state table, with a stand-in session and page host; no picture
  request outside `picture`; `off` and `lost` told apart; every way out of `lost`.
- Messages from a wrong origin or window; `gate` from a window that is not below;
  hostile `unserved`, `outside`, `other-port`.
- `STREAMS` and one more of each kind; credit; closing in each state leaves no
  stream and no frame; unpairing and pairing anew clear.
- **First:** the lock with two tabs, one of them frozen; the phone's Back with the
  frame's history, and what is left of it after closing.

**Together, before release:** the Vite and Next runs of the proof on the dev
relay, in Chrome, on a real iPhone (backgrounded for a minute, for ten) and in the
Android app. The iOS app has no worker in its web view and is expected to stay on
the picture stream.

**On a real iPhone, first of all**, since the simulator has the same engine but not
the same system: that a frame's navigation meets a worker. Another product with this
form reports that on a device it never does, and only Chrome for iOS was tried there.
Open
`https://wpt.live/service-workers/service-worker/fetch-frame-resource.https.html`
in Safari and in Chrome: the three rows ending in "in the iframe" must say `PASS`
(those about a new window fail to the popup blocker). It needs neither our relay nor
a build. If they fail, a start gets `unserved` twice or no `entered` (§5), and the
phone goes to the picture stream by itself.

## 8. Files

No file is in two parts. New files are marked `+`. A change to this contract is
made here first, then in the parts.

**PC** — `native/core/crates/`

- `mixdog-remote/src/web_page/{+mod,+wire,+http,+socket,+cookies}.rs`
- `mixdog-remote/src/{lib,clients/mod,access/runtime}.rs`
- `mixdog-remote/src/transport/{coordinator,session,split,consts,mod}.rs`,
  `webrtc/bulk_bench.rs`, `mixdog-remote/Cargo.toml`, `tests/it/{main,+web_page}.rs`
- `mixdog-launch/src/process/{mod,windows,linux,macos}.rs`: the owner of a
  connection's other end, on all three systems and IPv6
- `mixdog-app-server-daemon/src/{lib,compose_flip,+compose_web_page}.rs`: what is
  Mixdog's own

**Relay** — `native/core/crates/mixdog-relay/`, `apps/relay/`

- `src/{config,logline,http1/response,server/router,server/upgrade,server/start,net/tls}.rs`
- `src/web/{mod,headers,+page_host}.rs`, `src/tools/verify_release.rs`
- `assets/web-page/{+boot.html,+worker.js,+page.js,+unserved.html,+.gitattributes}`
- `tests/{it/main,+web_page_host,server_smoke,tool_verify_release}.rs`
- `apps/relay/deploy/`: the three scripts, `+page-host.sh`, both unit files,
  `README.md`
- `apps/relay/scripts/+web-page.slow.test.mjs`,
  `scripts/test-support/{+web-page-rig.mjs,+web-page-parent.js,+web-page-certificate.mjs}`:
  the browser runs (`MIXDOG_WEB_PAGE_DRIVER` for another browser than Chrome).
  The Node relay (`server.mjs`, `lib/`) is not touched and offers nothing.

**Phone page** — `apps/desktop/src/`, `apps/mobile/src/`

- `shared/{+remote-web-page,remote-transport,remote-e2ee}.ts`
- `renderer/{+remote-web-page-client,+remote-web-page-frames,+remote-web-page-state,+use-remote-web-page}.ts`,
  `renderer/+RemoteWebPage.tsx`, `renderer/+remote-web-page.css`
- `renderer/{remote-transport-peer,remote-shim-state,remote-shim-api,remote-shim-pairing,remote-pairing-recovery,remote-forgotten-pcs,mobile-back,browser-page-request,remote-external-link}.ts`,
  `renderer/{RemoteBrowserPane,RemoteBrowserChrome}.tsx`, `renderer/locales/*.json`
- `apps/mobile/src/{relay-session,phone-boot}.ts`
- the tests beside them

## 9. Known and accepted

- **What the relay can see.** While no worker controls the page frame (the browser
  dropped it, or the page removed it), a navigation goes to the relay over TLS: its
  path, its query, and a form's body on the wire. A start sends only a ticket, the
  relay reads no body and logs none of it; the rest cannot be closed from here.
- **Cookies.** `clear` misses those a script set with a path of its own or a neighbour
  set for the parent domain, and the next address then sees them. On the PC all ports of `localhost` share
  their cookies too.
- Page host, main host and, on `sslip.io`, every other host there are one site. Any
  of them can set junk cookies for the parent domain, enough to push others out or
  to make requests too large. That disturbs the phone page and opens nothing: a
  phone connects with its stored credential and the pairing secret. Only a
  registrable domain of its own would end it.
- Scripts of the page can talk to the page host as they like: they gain what their
  own page may already ask, never the port.
- A page that reads none of its 100 answers holds up to 100 MiB in the phone's
  browser, `DOWN` for each.
- An answer whose head takes over 300 s fails in Chrome (the browser stops the
  worker's event). In WebKit a page that blocks its thread blocks the phone page.
