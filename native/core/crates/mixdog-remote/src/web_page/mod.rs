//! The PC's part of docs/remote-web-page.md: a phone draws a page of this PC's localhost itself, and its requests come over the
//! session's encrypted stream. One page a session; the PC checks the address and whose the listener is, connects to that one
//! loopback port and carries HTTP, WebSocket and server-sent events.
//!
//! A [`PageSession`] rides a transport session beside its media adapter. Each stream of the page (a request or a socket) is one task,
//! ended by its token; the stream's token is a child of the page's. What the streams send goes through one [`Outbox`]: a stream has
//! at most one record in it, so taking the records in their order gives every stream its turn, and each record is sealed only when
//! the coordinator admits a bulk record of its stream (`media_can_admit`), behind the interactive ones.

mod cookies;
mod http;
mod socket;
mod wire;

use std::collections::HashMap;
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::task::Context;
use std::task::Poll;
use std::task::Waker;

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::Notify;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use self::cookies::Jar;
use self::http::Address;
use self::wire::Fault;
use self::wire::Named;
use self::wire::Op;
use crate::clients::table::Revocation;
use crate::transport::TransportError;
use crate::transport::consts::{PAGE_DOWN_BYTES, PAGE_REQUESTS, PAGE_SOCKET_MESSAGE_BYTES, PAGE_SOCKETS, PAGE_UP_BYTES};
use crate::transport::coordinator::PageAdapter;

/// The version of the contract served.
const VERSION: u64 = 1;
/// Last records of streams already over that may wait for the carrier. The phone counts a stream until it has its last record, so a
/// conforming one never has more than its streams waiting.
const MAX_FINISHING: usize = PAGE_REQUESTS + PAGE_SOCKETS;
/// Records of one socket that may wait for its server. Credit counts bytes alone, and a message may have none.
const MAX_WAITING: usize = 4096;
/// Messages about pages that may wait for the carrier. Each opening answers with two at most, and a person opens them.
const MAX_UNSENT: usize = 64;

/// Whose the listeners of this PC are.
#[async_trait]
pub trait PageGuard: Send + Sync + 'static {
    /// Whether a phone may be shown what the process at the end `theirs` of the connection from `ours` serves: false for Mixdog's
    /// own listeners, and when the process cannot be told.
    async fn admits(&self, theirs: SocketAddr, ours: SocketAddr) -> bool;
}

/// What a page needs from the transport session it rides.
#[async_trait]
pub trait PageLink: Send + Sync + 'static {
    /// Whether a bulk record of `stream` may be sealed now.
    fn can_admit(&self, stream: &str) -> bool;
    /// Sends an ordinary message. An error: the session is over.
    async fn say(&self, message: &Value) -> Result<(), ()>;
    /// Seals `record` as a bulk record of `stream`; false: not admitted, nothing was sealed. An error: the session is over.
    async fn record(&self, stream: &str, record: &[u8]) -> Result<bool, ()>;
    /// The phone broke a bound no page's end can answer: the session ends on the next turn.
    fn protocol_error(&self);
    fn log(&self, line: &str);
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the pages of all sessions share: whose the listeners are, and each phone's cookie jar, which outlives a session.
#[derive(Default)]
pub struct WebPages {
    /// None until the composition sets it: every listener is refused.
    guard: Mutex<Option<Arc<dyn PageGuard>>>,
    /// By credential, the address its cookies are of.
    jars: Mutex<HashMap<String, (Address, Arc<Jar>)>>,
}

impl WebPages {
    pub fn set_guard(&self, guard: Arc<dyn PageGuard>) {
        *lock(&self.guard) = Some(guard);
    }

    /// The credential is unpaired: its cookies go. Its [`Revocation`] has ended before.
    pub fn forget(&self, credential: &str) {
        lock(&self.jars).remove(credential);
    }

    /// Every pairing ends.
    pub fn forget_all(&self) {
        lock(&self.jars).clear();
    }

    fn jar(&self, credential: &str, address: &Address) -> Arc<Jar> {
        let mut jars = lock(&self.jars);
        match jars.get(credential) {
            Some((of, jar)) if of == address => jar.clone(),
            _ => {
                let jar = Arc::<Jar>::default();
                jars.insert(credential.to_owned(), (address.clone(), jar.clone()));
                jar
            }
        }
    }

    async fn admits(&self, theirs: SocketAddr, ours: SocketAddr) -> bool {
        let guard = lock(&self.guard).clone();
        match guard {
            Some(guard) => guard.admits(theirs, ours).await,
            None => false,
        }
    }

    /// The page side of one session of `credential`.
    pub fn session(self: &Arc<Self>, link: Arc<dyn PageLink>, credential: &str, revocation: Revocation) -> PageSession {
        PageSession(Arc::new(Inner {
            pages: self.clone(),
            link,
            credential: credential.to_owned(),
            revocation,
            outbox: Arc::default(),
            state: Mutex::default(),
        }))
    }
}

/// An open page as its streams see it.
struct Site {
    page: String,
    address: Address,
    user_agent: String,
    language: String,
    jar: Arc<Jar>,
    pages: Arc<WebPages>,
    /// Ends the page and every stream of it.
    token: CancellationToken,
    streams: AtomicU64,
    down: AtomicU64,
    up: AtomicU64,
    finishing: AtomicUsize,
}

struct Stream {
    socket: bool,
    token: CancellationToken,
    credit: Arc<Credit>,
    upload: Arc<Upload>,
    /// Bytes of a socket's message read of the server and still waiting for credit.
    unsent: Arc<AtomicUsize>,
}

struct Current {
    site: Arc<Site>,
    opened: bool,
    streams: HashMap<String, Stream>,
}

#[derive(Default)]
struct State {
    closed: bool,
    pumping: bool,
    page: Option<Current>,
}

struct Inner {
    pages: Arc<WebPages>,
    link: Arc<dyn PageLink>,
    credential: String,
    revocation: Revocation,
    outbox: Arc<Outbox>,
    /// Never held while the link is called: the session calls the adapter with its own lock held.
    state: Mutex<State>,
}

/// The adapter a transport session holds; dropping it ends the page.
pub struct PageSession(Arc<Inner>);

impl Drop for PageSession {
    fn drop(&mut self) {
        self.0.close();
    }
}

impl PageAdapter for PageSession {
    fn receive(&mut self, payload: &Value) -> bool {
        self.0.receive(payload)
    }

    fn record(&mut self, plaintext: &[u8]) -> Result<(), TransportError> {
        self.0.record(plaintext)
    }

    fn writable(&mut self) {
        self.0.outbox.wake.notify_one();
    }

    fn held_bytes(&self) -> usize {
        let streams = lock(&self.0.state)
            .page
            .as_ref()
            .map_or(0, |page| page.streams.values().map(|stream| lock(&stream.upload.state).held_bytes() + stream.unsent.load(Ordering::Relaxed)).sum());
        streams + lock(&self.0.outbox.queue).bulk.iter().map(|item| item.record.len()).sum::<usize>()
    }

    fn close(&mut self) {
        self.0.close();
    }
}

impl Inner {
    fn receive(self: &Arc<Self>, payload: &Value) -> bool {
        let Some(message) = wire::read(payload) else { return false };
        let mut state = lock(&self.state);
        if state.closed {
            return true;
        }
        if let (Named::Name(page), true) = (&message.page, payload.get("op").is_some_and(|op| op == "open")) {
            if lock(&self.outbox.queue).said.len() >= MAX_UNSENT {
                drop(state);
                self.close();
                self.link.protocol_error();
                return true;
            }
            if !std::mem::replace(&mut state.pumping, true) {
                tokio::spawn(self.clone().pump());
            }
            self.end(&mut state, Some("replaced"));
            match message.op {
                Ok(Op::Open(open)) => self.open(&mut state, page, open),
                _ => self.outbox.say(wire::about_page("closed", page, Some("protocol"))),
            }
            return true;
        }
        let Some(current) = state.page.as_mut() else { return true };
        let ours = match (&message.page, &message.id) {
            (Named::Name(page), _) => *page == current.site.page,
            (Named::Absent, Named::Name(id)) => current.streams.contains_key(id),
            _ => true,
        };
        if !ours {
            return true;
        }
        let done = match message.op {
            Ok(Op::Close) if matches!(message.page, Named::Name(_)) => {
                self.end(&mut state, None);
                return true;
            }
            Ok(op) => self.take(current, message.page, message.id, op),
            Err(Fault) => Err(Fault),
        };
        if done.is_err() {
            self.end(&mut state, Some("protocol"));
        }
        true
    }

    fn take(self: &Arc<Self>, current: &mut Current, page: Named, id: Named, op: Op) -> Result<(), Fault> {
        let Named::Name(id) = id else { return Err(Fault) };
        match op {
            Op::Open(_) | Op::Close => return Err(Fault),
            Op::Request(_) | Op::Socket(_) => {
                if !matches!(page, Named::Name(_)) || !id.starts_with('w') {
                    return Err(Fault);
                }
                return if current.opened { self.begin(current, id, op) } else { Ok(()) };
            }
            Op::End | Op::Cancel | Op::Credit(_) | Op::SocketClose { .. } => {}
        }
        // One that is over: closing and sending crossed on the way.
        let Some(stream) = current.streams.get(&id) else { return Ok(()) };
        match op {
            Op::End => stream.upload.end(),
            Op::Credit(bytes) => stream.credit.give(bytes),
            Op::SocketClose { code, reason } => stream.upload.close(code, reason),
            _ => {
                stream.token.cancel();
                current.streams.remove(&id);
                self.outbox.forget(&id);
                Ok(())
            }
        }
    }

    fn record(&self, plaintext: &[u8]) -> Result<(), TransportError> {
        let (flags, id, bytes) = wire::read_data(plaintext)?;
        let mut state = lock(&self.state);
        let Some(current) = state.page.as_ref() else { return Ok(()) };
        let Some(stream) = current.streams.get(id) else { return Ok(()) };
        if stream.upload.put(flags, bytes).is_err() {
            self.end(&mut state, Some("protocol"));
        } else {
            current.site.up.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        }
        Ok(())
    }

    fn open(self: &Arc<Self>, state: &mut State, page: &str, open: wire::Open) {
        if open.version != VERSION {
            return self.refuse(page, "version", None);
        }
        let Some(address) = Address::parse(&open.address) else { return self.refuse(page, "address", None) };
        let mut jar = None;
        // An unpair either comes after this and forgets the jar, or came before and no page opens.
        self.revocation.commit(&mut || jar = Some(self.pages.jar(&self.credential, &address)));
        let Some(jar) = jar else { return };
        let site = Arc::new(Site {
            page: page.to_owned(),
            address,
            user_agent: open.user_agent,
            language: open.language,
            jar,
            pages: self.pages.clone(),
            token: CancellationToken::new(),
            streams: AtomicU64::new(0),
            down: AtomicU64::new(0),
            up: AtomicU64::new(0),
            finishing: AtomicUsize::new(0),
        });
        state.page = Some(Current { site: site.clone(), opened: false, streams: HashMap::new() });
        let inner = self.clone();
        tokio::spawn(async move {
            let Some(reached) = site.token.run_until_cancelled(http::dial(&site)).await else { return };
            let mut state = lock(&inner.state);
            let Some(current) = state.page.as_mut().filter(|current| Arc::ptr_eq(&current.site, &site)) else { return };
            match reached {
                Ok(_) => {
                    current.opened = true;
                    inner.outbox.say(wire::about_page("opened", &site.page, None));
                    inner.link.log(&format!("opened port={}", site.address.port()));
                }
                Err(word) => {
                    state.page = None;
                    inner.refuse(&site.page, word, Some(site.address.port()));
                }
            }
        });
    }

    fn refuse(&self, page: &str, word: &str, port: Option<u16>) {
        self.outbox.say(wire::about_page("refused", page, Some(word)));
        self.link.log(&format!("refused {word} port={}", port.map_or_else(|| "-".to_owned(), |port| port.to_string())));
    }

    /// Ends the page, if one is open or opening, and tells the phone.
    fn end(&self, state: &mut State, word: Option<&str>) {
        if let Some(page) = self.over(state, word.unwrap_or("asked")) {
            self.outbox.say(wire::about_page("closed", &page, word));
        }
    }

    fn over(&self, state: &mut State, why: &str) -> Option<String> {
        let Current { site, .. } = state.page.take()?;
        site.token.cancel();
        lock(&self.outbox.queue).credits.clear();
        let count = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        self.link.log(&format!("closed {why} port={} streams={} down={} up={}", site.address.port(), count(&site.streams), count(&site.down), count(&site.up)));
        Some(site.page.clone())
    }

    /// The session ended, or the credential.
    fn close(&self) {
        let mut state = lock(&self.state);
        state.closed = true;
        self.over(&mut state, "session");
        drop(state);
        *lock(&self.outbox.queue) = Queue { closed: true, ..Queue::default() };
        self.outbox.wake.notify_one();
    }

    fn begin(self: &Arc<Self>, current: &mut Current, id: String, op: Op) -> Result<(), Fault> {
        let socket = matches!(op, Op::Socket(_));
        let running = current.streams.values().filter(|stream| stream.socket == socket).count();
        if running >= if socket { PAGE_SOCKETS } else { PAGE_REQUESTS }
            || current.site.finishing.load(Ordering::Acquire) >= MAX_FINISHING
            || current.streams.contains_key(&id)
        {
            return Err(Fault);
        }
        let out = Out { id: id.clone(), outbox: self.outbox.clone(), site: current.site.clone() };
        let upload = Arc::new(Upload::new(
            &id,
            self.outbox.clone(),
            match &op {
                Op::Request(request) => Some(request.length),
                _ => None,
            },
        ));
        if let Op::Request(request) = &op {
            upload.put(0, &request.body)?;
            current.site.up.fetch_add(request.body.len() as u64, Ordering::Relaxed);
            if request.end {
                upload.end()?;
            }
        }
        let (site, credit, unsent, token) = (current.site.clone(), Arc::<Credit>::default(), Arc::<AtomicUsize>::default(), current.site.token.child_token());
        site.streams.fetch_add(1, Ordering::Relaxed);
        current.streams.insert(id.clone(), Stream { socket, token: token.clone(), credit: credit.clone(), upload: upload.clone(), unsent: unsent.clone() });
        let inner = self.clone();
        tokio::spawn(async move {
            let serving = async {
                match op {
                    Op::Request(request) => http::serve(request, &upload, &credit, &out).await,
                    Op::Socket(socket) => socket::serve(socket, &upload, &credit, &out, &unsent).await,
                    _ => unreachable!("only these begin a stream"),
                }
            };
            let Some(last) = token.run_until_cancelled(serving).await else { return };
            // Over before its last record goes: the phone takes its place again as soon as it has that record.
            {
                let mut state = lock(&inner.state);
                let Some(current) = state.page.as_mut().filter(|current| Arc::ptr_eq(&current.site, &site)) else { return };
                if token.is_cancelled() {
                    return;
                }
                current.streams.remove(&out.id);
                inner.outbox.forget(&out.id);
                site.finishing.fetch_add(1, Ordering::AcqRel);
            }
            let _ = site.token.run_until_cancelled(out.record(last)).await;
            site.finishing.fetch_sub(1, Ordering::AcqRel);
        });
        Ok(())
    }

    /// Sends what the outbox holds, one message at a time: what is said about pages and credit first, then the streams' records.
    async fn pump(self: Arc<Self>) {
        let revoked = self.revocation.ended();
        let work = async {
            loop {
                let next = {
                    let mut queue = lock(&self.outbox.queue);
                    if queue.closed {
                        return;
                    }
                    queue.said.pop_front().or_else(|| queue.credits.pop_front().map(|(id, bytes)| wire::credit(&id, bytes)))
                };
                let sent = match next {
                    Some(message) => self.link.say(&message).await,
                    None => match self.admitted() {
                        Some(item) => self.send(item).await,
                        None => {
                            self.outbox.wake.notified().await;
                            Ok(())
                        }
                    },
                };
                if sent.is_err() {
                    return;
                }
            }
        };
        revoked.run_until_cancelled(work).await;
        self.close();
    }

    /// The first record waiting whose stream has room; those of streams that ended are dropped.
    fn admitted(&self) -> Option<Item> {
        let streams: Vec<String> = {
            let mut queue = lock(&self.outbox.queue);
            queue.bulk.retain(|item| !item.sent.is_closed());
            queue.bulk.iter().map(|item| item.stream.clone()).collect()
        };
        let stream = streams.iter().find(|stream| self.link.can_admit(stream))?;
        let mut queue = lock(&self.outbox.queue);
        let at = queue.bulk.iter().position(|item| item.stream == *stream)?;
        queue.bulk.remove(at)
    }

    async fn send(&self, item: Item) -> Result<(), ()> {
        if self.link.record(&item.stream, &item.record).await? {
            let _ = item.sent.send(());
            return Ok(());
        }
        // Another record took the room between the look and the seal: it keeps its turn.
        lock(&self.outbox.queue).bulk.push_front(item);
        self.outbox.wake.notified().await;
        Ok(())
    }
}

struct Item {
    stream: String,
    record: Vec<u8>,
    sent: oneshot::Sender<()>,
}

#[derive(Default)]
struct Queue {
    closed: bool,
    said: VecDeque<Value>,
    /// What is given back of each stream.
    credits: VecDeque<(String, usize)>,
    bulk: VecDeque<Item>,
}

/// What waits for the session, taken by the one [`Inner::pump`].
#[derive(Default)]
struct Outbox {
    queue: Mutex<Queue>,
    wake: Notify,
}

impl Outbox {
    fn say(&self, message: Value) {
        let mut queue = lock(&self.queue);
        if !queue.closed {
            queue.said.push_back(message);
            self.wake.notify_one();
        }
    }

    fn credit(&self, id: &str, bytes: usize) {
        let mut queue = lock(&self.queue);
        if queue.closed {
            return;
        }
        match queue.credits.iter_mut().find(|(of, _)| of == id) {
            Some((_, unsent)) => *unsent += bytes,
            None => queue.credits.push_back((id.to_owned(), bytes)),
        }
        self.wake.notify_one();
    }

    /// The stream `id` is over: it is given nothing back.
    fn forget(&self, id: &str) {
        lock(&self.queue).credits.retain(|(of, _)| of != id);
    }
}

/// The session is over: nothing more is sent.
struct Gone;

/// Where one stream's records go.
struct Out {
    id: String,
    outbox: Arc<Outbox>,
    site: Arc<Site>,
}

impl Out {
    /// Resolves once `record` is in the session's stream.
    async fn record(&self, record: Vec<u8>) -> Result<(), Gone> {
        let (sent, taken) = oneshot::channel();
        {
            let mut queue = lock(&self.outbox.queue);
            if queue.closed {
                return Err(Gone);
            }
            queue.bulk.push_back(Item { stream: self.id.clone(), record, sent });
        }
        self.outbox.wake.notify_one();
        taken.await.map_err(|_| Gone)
    }

    /// A data record of `bytes`, which the phone's credit covers.
    async fn data(&self, flags: u8, bytes: &[u8]) -> Result<(), Gone> {
        self.site.down.fetch_add(bytes.len() as u64, Ordering::Relaxed);
        self.record(wire::data_record(&self.id, flags, bytes)).await
    }
}

/// What the phone still takes of a stream.
struct Credit {
    left: Mutex<usize>,
    wake: Notify,
}

impl Default for Credit {
    fn default() -> Self {
        Self { left: Mutex::new(PAGE_DOWN_BYTES), wake: Notify::new() }
    }
}

impl Credit {
    /// The bytes the phone takes now, once it takes any.
    async fn some(&self) -> usize {
        loop {
            let left = *lock(&self.left);
            if left > 0 {
                return left;
            }
            self.wake.notified().await;
        }
    }

    fn spend(&self, bytes: usize) {
        *lock(&self.left) -= bytes;
    }

    fn give(&self, bytes: usize) -> Result<(), Fault> {
        let mut left = lock(&self.left);
        if *left + bytes > PAGE_DOWN_BYTES {
            return Err(Fault);
        }
        *left += bytes;
        self.wake.notify_one();
        Ok(())
    }
}

/// What the phone sent of one stream and its server has not taken yet.
struct Upload {
    id: String,
    outbox: Arc<Outbox>,
    /// The bytes of a request's body; none for a socket.
    length: Option<u64>,
    state: Mutex<UploadState>,
}

#[derive(Default)]
struct UploadState {
    parts: VecDeque<Part>,
    /// Bytes in `parts`.
    queued: usize,
    /// Bytes sent and not yet given back as credit.
    owed: usize,
    /// Of those, the ones the server's connection has taken.
    taken: usize,
    received: u64,
    /// A socket's message whose parts are still coming: its bytes so far, and whether it is text.
    message: Option<(usize, bool)>,
    closed: bool,
    /// More waited than may: the socket ends as one whose server is gone.
    full: bool,
    reader: Option<Waker>,
}

enum Part {
    Data {
        flags: u8,
        bytes: Vec<u8>,
    },
    /// The phone's `socket-close`.
    Close {
        code: u16,
        reason: String,
    },
}

impl Upload {
    fn new(id: &str, outbox: Arc<Outbox>, length: Option<u64>) -> Self {
        Self { id: id.to_owned(), outbox, length, state: Mutex::default() }
    }

    fn put(&self, flags: u8, bytes: &[u8]) -> Result<(), Fault> {
        let mut state = lock(&self.state);
        if state.closed {
            return Ok(());
        }
        if state.owed + bytes.len() > PAGE_UP_BYTES {
            return Err(Fault);
        }
        match self.length {
            Some(length) => {
                if flags != 0 || state.received + bytes.len() as u64 > length {
                    return Err(Fault);
                }
                if bytes.is_empty() {
                    return Ok(());
                }
            }
            None => {
                let text = flags & wire::TEXT != 0;
                let (so_far, as_text) = state.message.unwrap_or((0, text));
                let whole = so_far + bytes.len();
                if flags & !(wire::TEXT | wire::MORE) != 0 || as_text != text || whole > PAGE_SOCKET_MESSAGE_BYTES {
                    return Err(Fault);
                }
                state.message = (flags & wire::MORE != 0).then_some((whole, text));
                if state.parts.len() == MAX_WAITING {
                    // As a browser closes a socket whose buffer is full (WHATWG WebSockets, `send`).
                    (state.full, state.closed, state.queued) = (true, true, 0);
                    state.parts.clear();
                    state.wake();
                    return Ok(());
                }
            }
        }
        state.received += bytes.len() as u64;
        state.owed += bytes.len();
        state.queued += bytes.len();
        match state.parts.back_mut() {
            // A request's body has no parts of its own.
            Some(Part::Data { bytes: last, .. }) if self.length.is_some() => last.extend_from_slice(bytes),
            _ => state.parts.push_back(Part::Data { flags, bytes: bytes.to_vec() }),
        }
        state.wake();
        Ok(())
    }

    /// The phone says the request's body is complete.
    fn end(&self) -> Result<(), Fault> {
        if self.length == Some(lock(&self.state).received) { Ok(()) } else { Err(Fault) }
    }

    /// The phone's `socket-close`; what it sends after that is not taken.
    fn close(&self, code: u16, reason: String) -> Result<(), Fault> {
        if self.length.is_some() {
            return Err(Fault);
        }
        let mut state = lock(&self.state);
        if !std::mem::replace(&mut state.closed, true) {
            state.parts.push_back(Part::Close { code, reason });
            state.wake();
        }
        Ok(())
    }

    /// The next part, for the one reader: the server's connection. What it takes is given back as credit once that is a quarter
    /// of the window, or it waits for more.
    fn poll(&self, cx: &mut Context<'_>) -> Poll<Part> {
        let mut state = lock(&self.state);
        let part = state.parts.pop_front();
        if let Some(Part::Data { bytes, .. }) = &part {
            state.queued -= bytes.len();
            state.taken += bytes.len();
        }
        let whole = self.length == Some(state.received);
        if state.taken > 0 && !whole && !state.closed && (part.is_none() || state.taken >= PAGE_UP_BYTES / 4) {
            let taken = std::mem::take(&mut state.taken);
            state.owed -= taken;
            self.outbox.credit(&self.id, taken);
        }
        match part {
            Some(part) => Poll::Ready(part),
            None => {
                state.reader = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }

    /// Resolves once the phone closed the socket.
    fn poll_closed(&self, cx: &mut Context<'_>) -> Poll<()> {
        let mut state = lock(&self.state);
        if state.closed {
            return Poll::Ready(());
        }
        state.reader = Some(cx.waker().clone());
        Poll::Pending
    }

    /// Resolves once more waits for the server than may.
    fn poll_full(&self, cx: &mut Context<'_>) -> Poll<()> {
        let mut state = lock(&self.state);
        if state.full {
            return Poll::Ready(());
        }
        state.reader = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl UploadState {
    fn held_bytes(&self) -> usize {
        self.queued + self.parts.len() * size_of::<Part>()
    }

    fn wake(&mut self) {
        if let Some(reader) = self.reader.take() {
            reader.wake();
        }
    }
}
