# Remote live view over WebRTC

The phone's view of a desktop browser page (later also the whole screen) as a
remote-desktop stream: WebRTC video on a direct path when ICE finds one and
through this deployment's TURN server otherwise, locked geometry, input on a reliable data channel, and automatic fallback to
the JPEG-over-relay view. The wire contract is
`apps/desktop/src/shared/remote-webrtc.ts` (version `REMOTE_WEBRTC_VERSION`);
this page explains how its pieces fit.

## Roles and files

| Part                                              | Owns                                                                                                                                                                                            | Files                                                                                                                                               |
| ------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| Service (daemon)                                  | Validates phone signals, checks the client streams the source, resolves ICE servers, mirrors the input-ownership gate in decode order, withholds JPEG images while WebRTC owns a client's view. | `native/core/crates/mixdog-remote/src/webrtc/relay.rs`, `main/remote-browser-streams.ts`                                                        |
| Window main                                       | Capture, geometry lock, the per-viewer transport state machine, input dispatch through the relay path's own guard.                                                                              | `main/remote-webrtc/viewer.ts`, `main/remote-webrtc/host.ts`, `main/browser/remote-geometry.ts`, `main/browser/remote-stream-engine.ts`             |
| Sender renderer (hidden, trusted)                 | Every `RTCPeerConnection`, one canvas-generated track per source, encoder settings, sender stats.                                                                                               | `main/remote-webrtc/sender-window.ts`, `preload/remote-webrtc-sender.ts`, `renderer/remote-webrtc-sender/main.ts`, `shared/remote-webrtc-sender.ts` |
| Phone (projected renderer)                        | The receiving `RTCPeerConnection`, presentation (zoom, pan, keyboard), input routing per epoch, receiver stats.                                                                                 | phone-side work                                                                                                                                     |
| `native/core/crates/mixdog-remote/src/ice/mod.rs` | STUN + TURN servers with short-lived credentials from the relay.                                                                                                                                |                                                                                                                                                     |

A host advertises the contract with `browserWebrtc: 1` in its E2EE challenge.
A phone without it, or a host without it, stays on JPEG.

## Path: direct first, TURN as the fallback

Both ends build their peer connection with `iceTransportPolicy: 'all'`
(`REMOTE_WEBRTC_ICE_TRANSPORT_POLICY`); the offer carries it and the phone
applies the policy the offer names. Host, srflx, prflx and relay candidates are
all gathered and accepted. A candidate signal is validated strictly against the
RFC 8839 §5.1 grammar (foundation, component 1–256, `udp`/`tcp`, 32-bit
priority, address, port ≤ 65535, `typ host|srflx|prflx|relay`, optional
`raddr`/`rport`, then name/value extensions, with exactly one `tcptype
active|passive|so` on a TCP candidate and none on a UDP one); the address must
be an IPv4 or IPv6 address (an embedded IPv4 only as the last 32 bits) or an
mDNS `.local` name — never another host name, which would
make the receiver resolve a name the sender chose. The empty line stays the
end-of-candidates marker.

The fallback chain is **direct → TURN → JPEG**:

1. **Direct.** ICE pairs every candidate; when conditions are otherwise
   comparable it prefers a direct pair (below). Same Wi-Fi connects host↔host;
   across networks srflx/prflx pairs connect wherever the NATs allow it.
2. **TURN.** The ICE servers still come from `resolveRemoteIceServers()`: this
   deployment's STUN and, when the relay can issue credentials, its TURN. A
   relay candidate has the lowest type preference, so a relayed pair is chosen
   mainly when no direct pair works (strict/symmetric NAT, UDP blocked). It is
   not guaranteed to lose otherwise: ICE ranks pair state (writable, receiving)
   and network preference/cost before candidate priority, so a relayed pair on
   a better network or in a better state can stay selected.
3. **JPEG.** If no pair works, ICE fails (`ice-failed`) or the attempt runs past
   the negotiation bound (`negotiation-timeout`); the desktop closes it and the
   JPEG view, which stayed up throughout, simply remains. This is unchanged from
   the relay-only design.

An offer needs no TURN server, and not even a STUN one: the desktop attempts
with whatever list resolved, the empty one included. Host candidates alone
connect a phone on the same LAN; when no pair works the attempt costs one
bounded negotiation while the JPEG view is showing, and its `close` carries no
`retryAfterMs`, so nothing loops. `turn-unavailable` is therefore no longer
sent; the phone still understands it from an older host (the phone's renderer
is served by the relay and may be newer than the host), and applies an older
host's `relay` policy as sent.

**Rollout order:** deploy the phone page to the relay together with the
desktop update, or before it. An older phone page rejects an `all` offer, so
against a new host it never builds a peer: the attempt ends in
`negotiation-timeout` and that phone stays on the JPEG view.

### Why ICE needs no "wait for a direct pair" step

Nothing here waits before accepting a relayed pair, because libwebrtc already
prefers and moves to a direct pair (webrtc.googlesource.com/src, main):

- Candidate type preferences (`p2p/base/p2p_constants.h`, `IcePriorityValue`):
  host 126, prflx 110, srflx 100, relay 0–3, so by pair priority a relayed
  pair ranks below a direct one; host candidates also exist at once, while a relay candidate
  needs a TURN allocation round trip first (~150 ms to this deployment from
  Korea).
- The controlling agent (the desktop: it makes the offer) re-sorts its pairs
  whenever a pair's state changes (`P2PTransportChannel`, switch reason
  `CONNECT_STATE_CHANGE`) and switches the selected pair when the top one is
  writable and better: `BasicIceController::ShouldSwitchConnection` →
  `CompareConnections` in `p2p/base/basic_ice_controller.cc`. That order is
  connection state first (`CompareConnectionStates`: writable, write state,
  receiving), then `CompareConnectionCandidates`: network preference, VPN
  preference and network cost (`CompareCandidatePairNetworks`), and only then
  pair priority; a tie switches only for an RTT gain of at least 10 ms. So a
  direct pair that becomes writable and receiving after a relayed one was
  selected takes over, on the same DTLS transport and without renegotiation,
  when both are on comparable networks — the usual case, both ends' TURN
  traffic leaving through the same interface as their direct traffic. It is a
  preference, not a guarantee.
- Its default nomination (`NominationMode::SEMI_AGGRESSIVE`,
  `p2p/base/ice_transport_internal.h`) nominates any pair better than the
  selected one (`GetUseCandidateAttr`), so the controlled side (the phone)
  follows the switch.
- Candidates trickle: a pair formed from a late remote candidate is checked and
  considered as it arrives (`NEW_CONNECTION_FROM_REMOTE_CANDIDATE`). Continual
  gathering is not needed for the initial choice.

This describes a PC whose peer is libwebrtc (the live view). The transport's
peer on the PC is the Rust stack, whose ICE agent does not do this by itself:
there the relayed pair waits 2 s for a direct one, and the patched agent leaves
it later (`native/core/vendor/rtc-ice/MIXDOG.md`).

A separate-transport race (a relay connection held back for a few seconds while
a direct attempt runs) only matters when the fallback is a different transport
that would otherwise win; here the fallback is inside ICE, and the out-of-band
fallback (JPEG) is already on screen until promotion.

### Why TURN-only was chosen before, and how each reason is handled

The relay-only design was chosen for **one predictable path**: the same
behaviour on Wi-Fi and LTE, with the costs acknowledged at the time (VPS
bandwidth for every view, extra delay even on one Wi-Fi). It also had a side
effect of **not exposing addresses** to the phone. Now:

- _Predictability_ is kept where it matters: the protocol, security checks,
  state machine and fallback are identical on every path, and the path taken is
  recorded on every measurement (below). Only latency differs — which is the
  point: through the Los Angeles VPS (~152 ms RTT from Korea) the relay adds
  about 300 ms of input-to-photon delay that a direct path avoids, and the VPS
  carries only the views that need it.
- _Address exposure_ is accepted for paired devices; see the next section.
- _VPS bandwidth_ drops because most views now go direct; the relayed ones are
  bounded per stream by libwebrtc's default ~2.5 Mbit/s ceiling, and the VPS ran
  loss-free to ~100 Mbit/s (about 40 such streams) in a capacity run. No coturn
  bandwidth or allocation cap is set: a refused view would fall back to the JPEG
  view on the same VPS, so it would move the load rather than cut it
  (`apps/relay/deploy/README.md`, "Relay load: no coturn limits"). If TURN cannot
  allocate (unreachable, or the per-device `user-quota` refuses with `486`), that
  end has no relay candidate and the attempt connects directly or ends in the
  JPEG view.

### IP exposure

Candidates travel only inside the E2EE relay channel, so the relay never reads
them; the STUN/TURN server sees the public addresses, as it did before. A
**paired** device learns the other end's addresses:

- The phone learns the PC's public address (srflx), its relay address, and its
  host candidates. Chromium replaces private host addresses with random mDNS
  `.local` names when the page has no camera/microphone permission
  (`WebRtcHideLocalIpsWithMdns`); with that permission it sends the raw
  addresses. Electron runs the same check through the session's permission
  check handler (electron/electron#25082: without a handler Electron answered
  "granted", so local addresses showed). The sender window lives in the default
  session, whose check handler grants `media` only to the routed app windows
  (`main/permission-policy.ts`), so by that reading the sender's host candidates
  are mDNS names; this is not yet confirmed on a running build, and the
  conclusion below does not depend on it.
- The PC learns the phone's public address (on LTE usually a carrier NAT
  address) and its host candidates — `.local` names in the phone's browser,
  which has no camera/microphone permission.

Conclusion: acceptable. Pairing is the user's explicit approval of that device
on this PC, the device already holds the E2EE channel and (with screen access)
control of the PC, and a LAN address is not a credential. An unpaired device or
the relay learns nothing new. All interfaces are offered, a VPN's included, so
an overlay network the two share can carry a direct path too.

### Path in stats and diagnostics

The selected candidate pair (`RemoteWebrtcCandidatePairStats`: both candidate
types, protocol, relay protocol, RTT) is in the sender's and the phone's
stats; a pair is reported only when both types are known. The desktop's
`remote-webrtc-promoted` and `remote-webrtc-stats` diagnostics carry
`path: 'direct' | 'relay'` (`remoteWebrtcCandidatePath`: `relay` when either end
is a relay candidate), and the phone's log line carries `path=`. Since ICE may
move a connection to a direct pair after promotion, each later `stats` sample
shows the path at that moment.

The service resolves the ICE servers afresh for every `ready` (one per
connection attempt; the credential cache decides reuse).

## Ids and ordering

- **Viewer** = paired client × source (`{kind:'browser', sessionId}`; `screen`
  is reserved for the whole-PC source). All state is per viewer; one viewer's
  failure never restarts the page or touches another viewer.
- **Connection generation** rises with every attempt; `connectionId` is minted
  per attempt by the desktop. Anything of another generation or connection is
  discarded.
- **Geometry generation** belongs to the source's stream and never repeats for
  a session, across streams.
- **Input epoch** rises at every ownership switch. Channel input carries
  `epoch` and a strictly increasing `seq`; a repeat is never applied.

## Signaling

Over the existing E2EE relay channel; no new authentication. Phone → desktop is
the client-bound call `browserRemoteWebrtcSignal([signal])`; desktop → phone is
the per-client push `browserRemoteWebrtc`. The service refuses a signal for a
source the client does not stream (`browserRemoteStream` subscription).

1. The phone, streaming JPEG, sends `ready` with the codecs it can decode. The
   desktop first sends the locked `geometry`; the phone answers `geometry-ack`
   for every geometry it adopts (from `geometry` or from an offer).
2. The desktop answers with `offer`: SDP, its DTLS fingerprints, the ICE
   servers, the ICE transport policy, the locked geometry and the current relay epoch.
   The desktop created the data channel `mixdog-input` before the offer.
3. The phone sends `answer` with its fingerprints; both sides trickle
   `candidate` (`null` = end of candidates).
4. Either side may `close` with a reason. When the phone closes a viewer in
   `promoting`/`webrtc`, the desktop pushes `demote` before it answers that
   call.
5. `ready` may carry `videoLimit` (`maxWidth`/`maxHeight`, at most 4096): the
   largest video the phone wants, apart from its JPEG frame bound, so a
   desktop-sized page the phone zooms into keeps its detail. A limit above the
   stream's bound widens the capture (never shrinks it) and locks a new
   geometry generation before the offer; JPEG frames grow with it.

### Retry policy

The desktop never retries on a timer. Every attempt ends with `close`:
`retryAfterMs: 0` when another attempt is welcome (the viewer had reached
`webrtc`, or was superseded), absent when not (the path never worked). A demotion ends with that `close` once the phone's `demote-ack` arrives.
An attempt that ends while the phone is away (its relay leg ended, its session
kept for its return) says nothing of the path, so its `close` welcomes another
as well: a phone that takes the session up again hears of no new connection,
and this `close` is what makes it start again.
`viewer-left` closes without a demotion. A phone that leaves a page's view
sends it before it closes its connection, with the detail `page-hidden` or
`panel-closed`; an older one only closes the connection. The phone's only automatic retry is
`ready` after a `close` with `retryAfterMs`; otherwise a new stream or relay
connection is a new viewer.

### Fingerprint binding

Each side sends its DTLS certificate fingerprints beside the SDP inside the
E2EE envelope; the receiver requires the SDP's `a=fingerprint` set to equal the
signaled set (SHA-256 or stronger). Once DTLS is up, the sender reads the peer
certificate from `getStats()` (`RTCCertificateStats` of the transport's remote
certificate) and main requires it to be one the E2EE answer named; otherwise
`fingerprint-mismatch` and JPEG. The phone does the same for the desktop's
certificate. Neither the relay nor TURN can therefore substitute a
certificate, on a direct path or a relayed one.

## Geometry lock

Main is authoritative. The stream locks the page **as it is**: its CSS size as
the screencast describes it, and its device pixel ratio from
`Page.getLayoutMetrics` (device ÷ CSS visual viewport). Every picture is a
screencast frame, as large as the page's own view in real pixels and scaled
down to the frame bound the stream started with. Chromium never captures more
pixels than the view has, whatever device scale factor is emulated, so a fitted
page's view is made as large as the phone's screen in pixels (see below).

The WebRTC track has the picture's size, rounded down to even. A picture one
pixel larger is cropped to it, never scaled: that would blur all of its text.
One of another size is scaled onto the locked size. Which geometry a picture
belongs to is told by the layout its frame facts name
(`viewportWidth`/`viewportHeight` against `cssWidth`/`cssHeight`), never by its
own size.

A fitted page is captured with all those pixels only for a video. For phones
shown the JPEGs themselves, and for a video in motion on a PC under load (see
below), the screencast is bound to the pixels the page has on this PC without
the zoom of the fit. The lock is of the whole size all the same, so a video
starts, and goes on, at one size.

### Default layout: watching vs take-over

A host that implements this advertises `browserFit: 1` in its E2EE challenge,
next to `browserWebrtc` (`REMOTE_BROWSER_FIT_CAPABILITY`). The phone's renderer
comes from the relay deployment and may be newer than the host: without the
flag the host ignores `fit` and never marks a frame, so the phone must not
wait for a fitted frame. With it, the phone waits for the first frame carrying
`fitSettled: true` — the marker, not a size comparison.

The phone states its intent on the existing stream request
(`browserRemoteStream([sessionId, options])`, `DesktopRemoteBrowserStreamOptions`
in `shared/contract-browser.ts`):

- **Watching** (the agent works; no `fit`): the page keeps its PC geometry.
  Nothing is emulated, so the agent's own page is never disturbed.
- **Take-over** (the agent paused for the person — sign-in, CAPTCHA, 2FA):
  `fit: {width, height, deviceScaleFactor}` = the phone pane's CSS box and
  device pixel ratio (the same bounds as the `viewport` control: 200–3840 CSS
  px, scale 0.5–4). The desktop fits the page **once**: when the stream starts
  with a `fit`, the fit is emulated before the screencast starts, so the first
  geometry and the first frame are already the fitted ones. A stream that was
  watching fits at the first request that carries a `fit` (one new geometry
  generation). After that the fit is locked: later `fit`s, the `viewport`
  control, the keyboard, panels and rotation never change it. With several
  subscribers, the earliest one carrying a `fit` is the one passed on.

The take-over owns the fit, not the capture: the service passes `fit` exactly
while at least one take-over subscribes. A subscription's take-over lasts for
its life: a renewal that omits `fit` keeps it (so renewals never flap between
restore and re-fit); the phone ends it explicitly with `fit: null` on a
renewal, or by ending the subscription. When the last take-over ends the
desktop restores the page's own metrics and zoom
— no reload — and keeps streaming it, as it is, to the watchers left (a new
geometry generation). A later take-over fits once more. A layout the person
chose with an explicit resize is kept.

If the fit cannot be applied (the page refuses its metrics, or the host cannot
emulate), the desktop gives it up: the page keeps its own geometry and every
frame carries `fitFailed: true` until the layout changes; no frame is ever
marked `fitSettled`. A waiting take-over then stops waiting and shows the page
as when watching; the service sends it pictures again and its WebRTC view may
be promoted on the current (unfitted) geometry. `fitSettled` requires that the
fit was applied to the pictured page and document, not just requested.

What a fit does to the layout depends on the page: metrics-only fitting
re-lays out **width-responsive** pages (media queries, fluid layouts) at the
phone's width, but **desktop-only or fixed-width** pages may keep their
desktop layout (a fixed 1200 px page stays 1200 px wide, scrolled
horizontally), since no mobile user agent or meta-viewport handling is turned
on to change them.

A fit is **device-metrics emulation only** — CSS width/height and device scale
factor; the user agent, mobile and touch emulation stay as the PC pane has
them, and nothing reloads, so a sign-in POST, a CAPTCHA or a one-time-code flow
keeps its state and a responsive page re-lays out in place. Switching mobile
emulation would turn on meta-viewport handling (a desktop-only page jumps to a
zoomed-out 980 px layout) and touch emulation flips pointer media queries, so
neither is changed. No other emulation domain is reset either: the agent's own
overrides (locale, geolocation, extra headers, media, CPU, network) stay in
force throughout (`fitMetrics`/`unfitMetrics` in `main/browser/emulation.ts`
issue only `Emulation.setDeviceMetricsOverride`). When the stream ends the
exact device metrics before the fit come back (or none), the page's zoom before
the fit and the pane's size return — a pane preset or zoom the PC chose during
the take-over wins — again without a reload.

A fitted page no window of this PC shows gets every pixel of the phone's screen:
its view is the phone's box times a page zoom of the phone's scale ÷ the PC's
(`zoomFor` in `remote-drive.ts`), so the page lays out at the phone's CSS width
and device pixel ratio as before, though its `screen.width` names the larger
view. A page a pane of this PC shows keeps the size the pane frames it at, and
its picture has the CSS size times the PC's display scale. The page is fitted
anew when it passes from one case to the other. No zoom is used under mobile
emulation, which page zoom does not widen, nor while an agent's own metrics hold
during a fit; once the agent resets them, the fit comes back.

A take-over joining a stream that is already running unfitted is never shown
the unfitted page: frames carry `fitSettled: true` once the stream's layout is
decided (fit applied, or an explicit resize) and the picture is of the capture
at it; until the subscriber's first such picture, the service sends it the
page facts only (no image, 0×0 picture), so its first picture is the fitted
one. The same holds for its WebRTC view: until that settled picture has gone
out, the service drops the subscriber's `media-ready` (the phone re-sends it),
and the window promotes only on a `media-ready` for the current geometry
generation — by then the fitted one — so no unfitted video is ever promoted.

The lock survives stream renewals (their bound is ignored), reconnects,
keyboard visibility and rotation. An explicit `resize-request` ("Fit page to
screen") stays available in both modes and uses the same no-reload emulation:
`fit-client` fits the given box, `page` returns the pane's geometry; either one
also decides the stream's fit, so a later request's `fit` no longer applies. A
PC-side resize or zoom also re-lays out the page. Each such change locks a new
generation, sent as `geometry`; pointer and wheel input for a generation is
accepted only after that viewer's `geometry-ack`. Key, text and IME input is
geometry-independent.

## Transport state machine

Desktop-authoritative, per viewer (`REMOTE_WEBRTC_TRANSITIONS`):

```
relay ─► negotiating ─► connected ─► promoting ─► webrtc
              │             │            │           │
              └──► cooldown ◄┘           └► demoting ◄┘
                      │                       │
                      └─► negotiating         └─► cooldown
(any state ─► closed)
```

- JPEG frames reach the phone in every state but `webrtc`.
- `connected` → `promoting` only when the phone's `media-ready` names the
  current document and acknowledged geometry generation with the locked pixel
  size, and the sender took a frame of that document and generation.
- **Promotion barrier.** Desktop sends `promote` (epoch E+1). The phone sends
  `promote-ack` on the relay after its last relay input, then input only on the
  channel. The service, decoding that ack, refuses the client's later relay
  page input and stops its JPEG images; it hands the ack to the window as a
  general-lane write, so it arrives behind every relay call decoded before it.
  Main holds channel input of E+1 until then.
- **Demotion.** Any failure in `promoting`/`webrtc` closes the peer connection
  and sends `demote` (E+2); the service resumes JPEG for that client at once.
  The phone drops unsent channel input (never replays it on the relay),
  answers `demote-ack`, then sends relay input. No page input is dispatched
  between `demote` and `demote-ack`; queued channel input of an older epoch is
  answered `rejected`, never applied. Without a `demote-ack` within the relay
  frame ack window (1.5 s) the desktop sends `close` and input returns to the
  relay.
- Failures before promotion go straight to `cooldown` with `close`.
- **Held buttons.** At hand-back (demotion, or the viewer leaving while the
  channel owned input) the desktop releases every mouse button the channel
  pressed and did not release (`mouseReleased` at its press position, through
  the same guarded path); the phone drops the releases it still had. This is
  the one place a source's release runs.
- **One recovery owner.** See the retry policy: only the desktop's `close`
  decides whether another attempt follows.
- In `webrtc` the relay keeps sending that client metadata-only frames (the
  ordinary frame without `image`: `documentId`, URL, title, loading, history,
  tabs, dialog, viewport), so the phone always knows the current document.

Bounds: offer → promotion is limited to 39.5 s, the STUN transaction timeout
of RFC 5389 §7.2.1 with its defaults; held or queued channel input per viewer
to 256, the per-client outstanding-frame budget of the relay path.

## Data channel

One reliable, ordered channel (`mixdog-input`), JSON text:

- phone → desktop `input`: `{epoch, seq, geometryGeneration, sentAt, control}`;
  `control` is the relay's document-bound page input (pointer, wheel, key,
  text, composition, composition-end), dispatched through the same path as
  relay input (`remote-input.ts` guard, serialized with agent work).
- Scrolls that wait behind one another at the same place are applied as one, each
  with its own ack: the page answers a scroll only once it has drawn it, and a
  phone at 120 Hz sends more of them than a page at 60 Hz draws. Applied one by
  one, they went on scrolling the page for seconds after the finger stopped.
- desktop → phone `input-ack`: `{epoch, seq, outcome, sentAt, queuedMs, dispatchMs}`.
  Every channel input gets a definite outcome. A `rejected` one (stale
  document, unacknowledged geometry, failed dispatch) does **not** poison the
  rest of its epoch: each input is judged on its own, and nothing is uncertain
  to fence. The phone decides what to drop after a rejection.
- phone → desktop `stats`: receiver stats (with `frameWidth`/`frameHeight` and
  `inputToVisibleMs`), logged beside a sender sample.

## Ordered relay input

On a host that advertises `browserInputOrder` the phone pipelines relay input;
an older one may swap two controls it holds at once, so there each waits for the
answer before it:
`browserRemoteControl([sessionId, control, order])` with
`order = {v: 1, stream, run, seq}` (`RemoteWebrtcRelayInputOrder`). The service
keeps `{stream, run, lastSeq, poisoned}` per client × session the client streams,
from its first ordered control until that stream ends, and judges each ordered control where page input executes, one at a time per page in the order
it arrived (`browser/command`'s `browserInput` scope):

1. a new `stream` resets the state;
2. `run` below the current: refused, not dispatched;
3. `run` above the current: adopted, `poisoned` cleared;
4. `seq` ≤ `lastSeq`: refused; else `lastSeq = seq`;
5. `poisoned`: refused; else dispatched — a dispatch that throws sets
   `poisoned` and its error is the reply.

A control without an order, or for a page its client does not stream, is applied in its turn, whatever failed
before it. The phone's tab controls carry none: it sends what comes after one once that one is answered. The WebRTC input gate
(relay input refused while the channel owns input) applies to both, at decode.

## Sender

The hidden sender window draws each newest picture into a per-source canvas at
the locked pixel size and emits it with `requestFrame()` (no timer). The track
has `contentHint = 'detail'` and the sender `degradationPreference =
'maintain-resolution'`: under congestion frame rate gives way, never size.
Codecs are restricted to those the phone can decode, in Chromium's own order;
H.264 is not forced ahead until measurement shows it helps. Bitrate and frame
rate change with `setParameters` (`encoding` command), never by restarting.
When a connection comes up, the newest picture is sent again so a static page
still has a frame to decode. The core holds each streamed page's newest picture
for this: it is handed over again when a viewer comes up and when a geometry is
announced after the picture that shows it (a tab change, a re-layout). It is
never handed over for another document: from a page change to the new page's
first picture nothing is sent, a viewer that comes up meanwhile waits, and
pointer and wheel input on the channel is answered `rejected`. So is the
release of a button whose press was; a button the page holds down is let go. This first slice feeds the captured JPEGs; the
next one feeds guest shared textures as `VideoFrame`s.

The core's sender (`native/core/crates/mixdog-remote/src/webrtc/track.rs`), one
encoder per viewer on one shared capture:

- **When a picture is encoded.** One `maxFramerate` interval after the last new one,
  and not before the path has carried the last one at its estimated rate, a
  tenth of a second of it ahead (the connection's pacer works by the same rule,
  so a picture made earlier would only wait there). A picture in motion may come
  50 ms before that: the longer it waits the further it has moved, and past the
  encoder's search it costs as much as the one it waited for. Only the newest
  frame waits; motion the path can't carry costs frames and shows late by no
  more than those 50 ms. A keyframe a viewer asks for waits for neither.
- **Text that scrolls** is found again in the last picture instead of drawn
  anew, which takes a third of the bytes and keeps it sharp. libvpx looks far
  only at a fixed speed: 50 pixels at −6, over 100 at −3 for twice the time
  (left to choose for itself, it takes a speed that does not look at all and
  stays there). A video starts at −6 and goes over to −3 when its pictures take
  more than their share of the bitrate and there is time for it; that starts a
  new encoder, on a keyframe. While a source that hands over only changes
  moves, the finest quantizer is 28, at rest 4: a movement that is not found
  then costs little enough for the next picture to come in time. A source that
  cannot tell keeps 4 throughout.
- **A PC under load** (`load.rs`). The time from a picture's JPEG to its encoded
  bytes says what the machine and everything else on it leave to the video. There
  are three steps, shared by all the videos of a capture: speed −3, speed −6, and
  speed −6 with a capture every 84 ms, of few pixels while the page moves (a page
  at rest is always taken again with all of them). When the middle one of the
  last five pictures takes longer than its step allows (50, 60 ms), or the last
  ten take more than 84 ms on average, the videos give way by one step. They
  climb back when half as long again as the average would fit the step above; one
  that did not hold is left alone for a second, and twice as long after every
  further failure, up to a minute. Keyframes do not count, nor do pictures from
  before a pause of a second.
- **Before an estimate** the frame rate alone decides. The first estimate comes
  with the first picture sent and is 4 Mbps, the rate the pacer opens at; each
  later one times what still waits anew.
- **Bitrate**: up to 8 Mbps, within what the path is estimated to carry. A
  phone's whole screen of small text takes 3 to 6 while it scrolls at 30
  pictures a second; a page at rest takes next to nothing.
- **Shown at once.** Every packet carries the playout-delay extension with no
  delay at all, where the phone offers it. Its receiver otherwise holds each
  picture back 60–150 ms to even out their spacing.
- **Timers.** While a viewer is connected on Windows, the process holds the 1 ms
  timer resolution: with the usual 15.6 ms neither the pacer nor 30 pictures a
  second can be kept.
- **Page capture.** What the videos of a page ask of its capture is told to the
  desktop as `video: { intervalMs, light }` in the request of
  `host/browser/viewFrames`, with every change: from the moment a viewer's
  connection is up until the last one is gone. Without `video` the page is
  captured every 84 ms with the pixels it has on this PC. The service hands each
  JPEG viewer a picture at most every 84 ms in any case.
- **Keyframes** are made only on request (a new viewer, picture loss, a viewer
  that fell behind) and for a new size, never on a timer. Another display is
  another session with a stream of its own, and so starts on one; a new source
  of the same size (the secure desktop) goes on in the same stream, which costs
  the viewer neither the bytes nor the coarser first picture of a keyframe.
- **A still picture.** A source that hands over only changes (a screen, a
  browser page) is silent while nothing moves. The encoder then takes the last
  picture again until it is sharp: 10 times after a small change, 120 after one
  that took more than its share of the bitrate (a scroll, a keyframe), then once
  a second. The first of them waits for the capture's interval as well, so that a
  page in motion is not encoded twice. The repeat keeps the
  receiver from taking the silence for a loss and lets it notice a lost last
  packet.
- **Time stamps**: the step to a picture is the time since the last one this
  viewer was sent, however long the screen stood still and whatever was skipped.
  The picture a new viewer starts on may be old; it counts from the start.
- **The capture** is read only while a viewer's encoder is there. A new viewer
  starts on the last picture at once, as a keyframe.

## Source interface (for other video sources)

A source plugs into `createRemoteWebrtcHost` through a resolver returning a
`RemoteWebrtcVideoSource` (`main/remote-webrtc/source.ts`):

- `source` — its `RemoteWebrtcSource` (`{kind:'screen', screenId}` for a screen);
- `start()` / `stop()` — a WebRTC viewer needs frames / none remains (idempotent);
- `page()` — `{documentId, geometry}` now (`documentId` null without documents);
- `dispatch(control)` — validated channel input through the source's own
  authorization path;
- `resize?(request)` — an explicit resize, if the source can.

- `capturePlan?()` — a desktop-capture source (a screen): the sender opens its
  track from this `RemoteScreenCapturePlan` (`source-capture` command,
  `getUserMedia` with `remoteScreenCaptureConstraints`) instead of drawing
  pictures; `captureChanged(sourceKey)` reopens it on a display change;
- `videoLimit?(limit)` — the phone's video limit (browser source: widens the capture);
- `release?()` — release every key and button the viewer holds; without it the
  host dispatches the mouse releases the viewer tracked. The viewer calls it at
  hand-back (demotion) and when the viewer leaves while the channel owned
  input — that one place only.

The source pushes `geometryChanged(sourceKey, geometry | null)`,
`frame(sourceKey, picture)` and `captureChanged(sourceKey)` into the host
(`RemoteWebrtcSourceSink`); the host keeps one picture in flight per source and
drops superseded ones.

### Screen source (contract)

- Channel `screen-input` (phone → desktop): the input envelope with a
  `RemoteScreenInput` control — pointer and wheel in video pixels of the
  locked geometry (pointer/wheel need the acknowledged generation), keys by
  virtual key + scan + extended, Unicode text, `screen-release`. Page input on
  a screen source, or screen input on a browser source, is a contract
  violation (demotion). Acked with `input-ack` like page input.
- Channel `screen-status` (desktop → phone): `RemoteScreenStatus`
  (`readRemoteWebrtcScreenStatus`).
- `media-ready` carries `documentId: null` for a screen source (matched as
  null); a page source must name its document.
- `browserRemoteScreenDisplays()` lists `RemoteScreenDisplaySummary[]`.
- Authorization: pairing is the approval. The service admits screen signals
  and the display list for any paired client whose E2EE channel is
  established and still connected, read live; the window binds each screen
  session to that relay connection (docs/remote-screen.md). Browser sources
  need the client's stream subscription instead.

## Measurement

Logged as `remote-webrtc-*` diagnostics:

- `promoted` and `stats`: sender stats (`RemoteWebrtcSenderStats`): codec and
  `encoderImplementation` as reported at runtime (never assumed hardware),
  encode time, frames captured / superseded / encoded / sent, quality
  limitation, the selected candidate pair and the `path` it means (`direct` or
  `relay`), with the phone's receiver stats when it sent them.
- `state`: every transition with generation and epoch.
- How a view ended, in `daemon.log`: `viewer-closed` (the phone's `close`, its
  reason and detail), `phone-closed` (the phone closed the channel without a
  word), `peer-failed` and `failed` (the connection failed on this PC, with this
  PC's own words for it), `stream-ended` (the phone's subscription to the page,
  with its cause: `stopped`, `lapsed`, `unpaired`, `disconnected` or
  `relay-closed`). A closed panel leaves no `failed` line.
- Input → visible latency on a real phone: input `sentAt` → `input-ack`
  (round trip, desktop queue and dispatch time) → first presented frame whose
  `requestVideoFrameCallback` `captureTime` follows the dispatch.

Sharpness is measured against the page itself: a PNG of the page at the scroll
offset the decoded phone frame shows, the luma SSIM of both over the 8×8 blocks
that hold text (variance of 100 or more).

## JPEG fallback

- A frame hand-off from the window to the service that is never answered no
  longer holds every later frame back: past the relay frame ack window (1.5 s)
  the window sends the newest frame instead.
- Pacing: the service keeps one unacknowledged frame per client per relay round
  trip (≈3 fps at the measured 300–410 ms). A bounded in-flight window of a
  few frames is safe for ordering — frames are latest-only and acks name their
  `seq` — but each extra frame adds a whole JPEG to the relay's per-client
  queue, so it should be sized from the relay's published per-client capacity,
  not fixed. WebRTC replaces this path for the steady state; it stays at one.
