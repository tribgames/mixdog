//! Linux: Secret Service items with the attributes `service=mixdog` and `account=<account>` and
//! the label `mixdog <account>` — exactly what `secret-tool store/lookup/clear` writes and reads
//! (`keychain-cjs.cjs` linux), so items saved by earlier builds stay readable. The client is
//! pure Rust (zbus), with no libsecret and no `secret-tool`.
//!
//! Which failures mean "this host has no provider" (and so fall back to the private file) is read
//! from typed D-Bus errors, never from message text; a locked keyring, a dismissed prompt and
//! every other failure keep failing closed.
//!
//! Every call but the explicit unlock goes through the process's one client ([`CLIENT`]): one bus
//! connection and one Secret Service session, kept until the provider leaves its bus name
//! ([`watch_provider`]) or a call finds the client gone. A connection and a session opened and
//! closed for every call, a burst of them at once, crashed gnome-keyring-daemon (#412: `assertion
//! 'client' failed`, SIGABRT, a restart into a locked keyring).

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use futures::Stream;
use futures::StreamExt;
use secret_service::EncryptionType;
use secret_service::SecretService;

use super::SERVICE;
use super::SecretError;
use super::SecretStore;
use super::held::Held;
use super::held::Kind;
use super::held::Loss;
use super::keychain_timeout;

/// The D-Bus error names that say a host has no Secret Service to talk to: nothing owns
/// `org.freedesktop.secrets` (`ServiceUnknown`, `NameHasNoOwner`), the bus socket is absent or
/// refuses (`FileNotFound`, `NoServer`), or the bus launcher cannot start (`Spawn.ExecFailed`).
const NO_PROVIDER_DBUS_ERRORS: [&str; 5] = [
    "org.freedesktop.DBus.Error.ServiceUnknown",
    "org.freedesktop.DBus.Error.NameHasNoOwner",
    "org.freedesktop.DBus.Error.NoServer",
    "org.freedesktop.DBus.Error.FileNotFound",
    "org.freedesktop.DBus.Error.Spawn.ExecFailed",
];

pub fn dbus_error_means_no_provider(name: &str) -> bool {
    NO_PROVIDER_DBUS_ERRORS.contains(&name)
}

/// Whether no D-Bus session bus can be reached: no `DBUS_SESSION_BUS_ADDRESS`, no
/// `$XDG_RUNTIME_DIR/bus` socket, and no `DISPLAY` to autolaunch one with (Node's "Cannot
/// autolaunch D-Bus without X11 $DISPLAY"). A fact about the environment, found before any
/// connect.
pub fn no_session_bus(address: Option<&str>, display: Option<&str>, runtime_bus_exists: bool) -> bool {
    address.is_none_or(str::is_empty) && display.is_none_or(str::is_empty) && !runtime_bus_exists
}

fn fdo_means_no_provider(error: &zbus::fdo::Error) -> bool {
    use zbus::fdo::Error as Fdo;
    match error {
        Fdo::ServiceUnknown(_) | Fdo::NameHasNoOwner(_) | Fdo::NoServer(_) | Fdo::FileNotFound(_) | Fdo::SpawnExecFailed(_) => true,
        Fdo::ZBus(inner) => zbus_means_no_provider(inner),
        _ => false,
    }
}

fn zbus_means_no_provider(error: &zbus::Error) -> bool {
    use zbus::Error as Zbus;
    match error {
        Zbus::Address(_) => true,
        Zbus::Connection(io, _) | Zbus::InputOutput(io) => matches!(io.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused),
        Zbus::MethodError(name, _, _) => dbus_error_means_no_provider(name.as_str()),
        Zbus::FDO(inner) => fdo_means_no_provider(inner),
        _ => false,
    }
}

fn means_no_provider(error: &secret_service::Error) -> bool {
    match error {
        secret_service::Error::Unavailable => true,
        secret_service::Error::Zbus(inner) => zbus_means_no_provider(inner),
        secret_service::Error::ZbusFdo(inner) => fdo_means_no_provider(inner),
        _ => false,
    }
}

const LOCKED: &str = "the keyring is locked or the unlock prompt was declined. Unlock your keyring and retry.";
const HINT: &str =
    "run a Secret Service provider such as gnome-keyring or KeePassXC, or set the relevant MIXDOG_*/PROVIDER_API_KEY environment variable instead";

fn failure(action: &str, error: &secret_service::Error) -> SecretError {
    let no_provider = means_no_provider(error);
    let message = match error {
        secret_service::Error::Locked | secret_service::Error::Prompt => format!("[keychain] secret service {action} failed: {LOCKED}"),
        _ => format!("[keychain] secret service {action} failed — {HINT}"),
    };
    tracing::debug!(%error, action, "secret service call failed");
    SecretError { message, no_provider, unrun: false }
}

fn attributes(account: &str) -> HashMap<&str, &str> {
    HashMap::from([("service", SERVICE), ("account", account)])
}

pub struct SecretServiceStore;

impl SecretServiceStore {
    pub fn new() -> Self {
        Self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_provider_is_recognised() {
        for name in ["ServiceUnknown", "NameHasNoOwner", "NoServer", "FileNotFound", "Spawn.ExecFailed"] {
            assert!(dbus_error_means_no_provider(&format!("org.freedesktop.DBus.Error.{name}")), "{name}");
        }
        // A locked keyring, a dismissed prompt and everything else keep failing closed.
        for name in ["AccessDenied", "NoReply", "Failed", "UnknownMethod", "InvalidArgs", "AuthFailed", "Timeout"] {
            assert!(!dbus_error_means_no_provider(&format!("org.freedesktop.DBus.Error.{name}")), "{name}");
        }
        assert!(!dbus_error_means_no_provider("org.freedesktop.Secret.Error.IsLocked"));
        assert!(!dbus_error_means_no_provider(""));
        assert!(!means_no_provider(&secret_service::Error::Locked));
        assert!(means_no_provider(&secret_service::Error::Unavailable));
        // The bus is missing only when nothing names one and nothing can start one.
        assert!(no_session_bus(None, None, false));
        assert!(no_session_bus(Some(""), Some(""), false));
        assert!(!no_session_bus(Some("unix:path=/run/user/1000/bus"), None, false));
        assert!(!no_session_bus(None, Some(":0"), false));
        assert!(!no_session_bus(None, None, true));
    }

    /// A bus whose socket is absent, or left by a bus that died, is a missing provider.
    #[tokio::test]
    async fn a_bus_that_cannot_be_connected_to_is_a_missing_provider() {
        let dir = tempfile::tempdir().unwrap();
        let absent = dir.path().join("absent");
        let dead = dir.path().join("dead");
        drop(std::os::unix::net::UnixListener::bind(&dead).unwrap());
        for socket in [absent, dead] {
            let address = format!("unix:path={}", socket.display());
            let error = zbus::connection::Builder::address(address.as_str()).unwrap().build().await.unwrap_err();
            assert!(zbus_means_no_provider(&error), "{error}");
        }
    }

    /// The provider's answers keep the held client; only a client that can no longer reach the provider is replaced.
    /// Only the provider's answer that it does not know the session says the call was not made.
    #[test]
    fn only_a_lost_connection_or_session_replaces_the_client() {
        use secret_service::Error;
        for answer in [Error::Locked, Error::Prompt, Error::NoResult, Error::Zbus(zbus::Error::Failure("refused".into()))] {
            assert_eq!(client_loss(&answer), None, "{answer}");
        }
        let broken = zbus::Error::InputOutput(Arc::new(std::io::Error::from(std::io::ErrorKind::BrokenPipe)));
        for lost in [Error::Unavailable, Error::PromptDisconnected, Error::Crypto("the session key does not decrypt"), Error::Zbus(broken)] {
            assert_eq!(client_loss(&lost), Some(Loss::Unknown), "{lost}");
        }
        let reply = zbus::Message::method_call("/org/freedesktop/secrets", "GetSecret").unwrap().build(&()).unwrap();
        let no_session = zbus::Error::MethodError(zbus::names::ErrorName::try_from(NO_SESSION).unwrap().into(), None, reply);
        assert_eq!(client_loss(&Error::Zbus(no_session)), Some(Loss::Unmade));
    }

    /// One poll of `watch`: it takes every change already sent; true once it ended.
    async fn settle(mut watch: std::pin::Pin<&mut impl Future<Output = ()>>) -> bool {
        std::future::poll_fn(|cx| std::task::Poll::Ready(watch.as_mut().poll(cx).is_ready())).await
    }

    /// A provider that leaves its bus name takes the held client with it, and so does the end of the watch; a provider
    /// taking the name when nobody held it leaves the client alone.
    #[tokio::test]
    async fn a_provider_leaving_its_name_drops_the_held_client() {
        let held = Held::<usize>::new();
        let connections = std::sync::atomic::AtomicUsize::new(0);
        let connections = &connections;
        let connect = move || async move { Ok::<_, ()>(connections.fetch_add(1, Ordering::SeqCst)) };
        let read = || held.run(Kind::Read, connect, |_: &()| None, |client: Arc<usize>| async move { Ok(*client) });
        let (changes, received) = tokio::sync::mpsc::unbounded_channel();
        let received = futures::stream::unfold(received, |mut received| async move { received.recv().await.map(|left| (left, received)) });
        let watching = AtomicBool::new(true);
        let watch = follow_owner(&held, &watching, received);
        let mut watch = std::pin::pin!(watch);

        assert_eq!(read().await, Ok(0));
        changes.send(false).unwrap();
        assert!(!settle(watch.as_mut()).await);
        assert_eq!(read().await, Ok(0), "a provider taking a free name keeps the client");
        changes.send(true).unwrap();
        assert!(!settle(watch.as_mut()).await);
        assert_eq!(read().await, Ok(1), "a provider that left drops the client, and the next call connects again");
        assert_eq!(read().await, Ok(1));
        drop(changes);
        assert!(settle(watch.as_mut()).await, "the watch ends with its bus connection");
        assert!(!watching.load(Ordering::SeqCst), "the next connect watches again");
        assert_eq!(read().await, Ok(2));
    }

    /// A connect that gave up while its watch was still subscribing leaves no watch claimed: the next connect
    /// subscribes, and a provider leaving later still drops the held client.
    #[tokio::test]
    async fn a_watch_whose_subscription_was_cancelled_is_started_by_the_next_connect() {
        use futures::FutureExt;

        let watching = AtomicBool::new(false);
        let cancelled = subscribe_once(&watching, std::future::pending::<Result<(), ()>>()).now_or_never();
        assert!(cancelled.is_none(), "the subscription was still pending when its call gave up");
        assert!(!watching.load(Ordering::SeqCst));

        let (changes, received) = tokio::sync::mpsc::unbounded_channel();
        let received = futures::stream::unfold(received, |mut received| async move { received.recv().await.map(|left| (left, received)) });
        let subscribed = subscribe_once(&watching, async { Ok::<_, ()>(received) }).await.unwrap().expect("the next connect subscribes");
        assert!(watching.load(Ordering::SeqCst));
        assert_eq!(subscribe_once(&watching, async { Ok::<_, ()>(()) }).await, Ok(None), "one watch at a time");

        let held = Held::<usize>::new();
        let connections = std::sync::atomic::AtomicUsize::new(0);
        let connections = &connections;
        let connect = move || async move { Ok::<_, ()>(connections.fetch_add(1, Ordering::SeqCst)) };
        let read = || held.run(Kind::Read, connect, |_: &()| None, |client: Arc<usize>| async move { Ok(*client) });
        let watch = follow_owner(&held, &watching, subscribed);
        let mut watch = std::pin::pin!(watch);
        assert_eq!(read().await, Ok(0));
        changes.send(true).unwrap();
        assert!(!settle(watch.as_mut()).await);
        assert_eq!(read().await, Ok(1), "the provider leaving dropped the client");
    }

    /// The store against a real Secret Service. Only for an isolated keyring: a harness starts gnome-keyring-daemon
    /// unlocked in a session bus of its own (`dbus-run-session`, its own `XDG_*` dirs), sets
    /// `MIXDOG_LIVE_SECRET_SERVICE=isolated`, and answers each `MIXDOG_LIVE_RESTART <how>` line the test prints by
    /// killing the daemon (as #412's crash did), starting a new one, unlocked or `locked` as `<how>` says, and writing
    /// `restarted` to the test's stdin. One test, run alone with `--ignored --exact --nocapture`: the client is the
    /// process's.
    mod live {
        use std::io::BufRead;
        use std::io::Write;

        use super::*;
        use crate::work::secret_service_connects as connects;

        fn restart(how: &str) {
            println!("MIXDOG_LIVE_RESTART {how}");
            std::io::stdout().flush().unwrap();
            let mut answer = String::new();
            std::io::stdin().lock().read_line(&mut answer).unwrap();
            assert_eq!(answer.trim(), "restarted", "restart {how}");
        }

        /// Two workers: the watch of the provider's name runs while the test waits on a restart.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        #[ignore = "a real Secret Service in an isolated session"]
        async fn live_one_connection_over_bursts_and_restarts() {
            assert_eq!(std::env::var("MIXDOG_LIVE_SECRET_SERVICE").as_deref(), Ok("isolated"), "only against an isolated keyring");
            mixdog_rt::testing::tokens();
            let store = SecretServiceStore::new();
            let account = format!("mixdog-live-{:08x}", rand::random::<u32>());

            let start = connects();
            store.set(&account, "sk-LIVE-1").await.unwrap();
            for _ in 0..20 {
                assert_eq!(store.get(&account).await.unwrap().as_deref(), Some("sk-LIVE-1"));
            }
            store.delete(&account).await.unwrap();
            assert_eq!(store.get(&account).await.unwrap(), None);
            println!("connections for 1 save, 20 reads, 1 delete and 1 read: {}", connects() - start);
            assert_eq!(connects() - start, 1);

            // Reads of every account at once, as a setup snapshot makes them: all on the one client.
            store.set(&account, "sk-LIVE-2").await.unwrap();
            let before = connects();
            let mut burst = tokio::task::JoinSet::new();
            for _ in 0..18 {
                let account = account.clone();
                burst.spawn(async move { SecretServiceStore::new().get(&account).await });
            }
            while let Some(read) = burst.join_next().await {
                assert_eq!(read.unwrap().unwrap().as_deref(), Some("sk-LIVE-2"));
            }
            println!("connections for 18 concurrent reads: {}", connects() - before);
            assert_eq!(connects() - before, 0);

            // The provider replaced between two reads of a stored key: one new session, the key read.
            restart("unlocked");
            let before = connects();
            assert_eq!(store.get(&account).await.unwrap().as_deref(), Some("sk-LIVE-2"), "the first read after a restart");
            assert_eq!(store.get(&account).await.unwrap().as_deref(), Some("sk-LIVE-2"));
            println!("connections for two reads after a restart: {}", connects() - before);
            assert_eq!(connects() - before, 1);

            // #412: the daemon crashed and came back locked. A locked keyring's answer needs no session, so the old
            // client would give it without ever failing; it is the watch of the provider's name that replaces it.
            restart("locked");
            let before = connects();
            for _ in 0..11 {
                let error = store.get(&account).await.unwrap_err();
                assert!(error.message.contains("locked") && !error.no_provider, "{}", error.message);
            }
            println!("connections for 11 reads after a restart into a locked keyring: {}", connects() - before);
            assert_eq!(connects() - before, 1);

            restart("unlocked");
            let before = connects();
            assert_eq!(store.get(&account).await.unwrap().as_deref(), Some("sk-LIVE-2"), "the first read once unlocked");
            println!("connections for the first read once unlocked: {}", connects() - before);
            assert_eq!(connects() - before, 1);

            // The explicit unlock has a client of its own, dropped when it ends; the held one stays.
            let before = connects();
            store.probe_keychain(true).await.unwrap();
            assert_eq!(store.get(&account).await.unwrap().as_deref(), Some("sk-LIVE-2"));
            println!("connections for an unlock and a read: {}", connects() - before);
            assert_eq!(connects() - before, 1);

            store.delete(&account).await.unwrap();
            assert_eq!(store.get(&account).await.unwrap(), None);
        }
    }
}

#[allow(clippy::disallowed_methods, reason = "a bounded stat of the user's runtime bus socket")]
fn session_bus_missing() -> bool {
    let var = |name: &str| std::env::var(name).ok();
    let runtime_bus = std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|dir| std::path::Path::new(&dir).join("bus").exists());
    no_session_bus(var("DBUS_SESSION_BUS_ADDRESS").as_deref(), var("DISPLAY").as_deref(), runtime_bus)
}
/// `op` bounded by the keychain timeout, which a locked keyring waiting on its unlock prompt hits.
async fn bounded<T>(action: &str, op: impl Future<Output = Result<T, SecretError>>) -> Result<T, SecretError> {
    let limit = keychain_timeout();
    mixdog_rt::time::timeout(limit, op).await.unwrap_or_else(|_| {
        Err(SecretError::new(format!(
            "[keychain] secret service {action} timed out after {}ms — the keyring is locked or its unlock prompt was not answered. Unlock your keyring (e.g. log in again or open Passwords and Keys) and retry.",
            limit.as_millis()
        )))
    })
}
/// What a provider answers for a session it does not know: it restarted since the session opened.
const NO_SESSION: &str = "org.freedesktop.Secret.Error.NoSession";

/// Whether `error` says the held client is unusable, and how: the provider no longer knows its
/// session, so it made nothing ([`Loss::Unmade`]); or its bus connection failed, the provider went
/// away or the session's key no longer decrypts ([`Loss::Unknown`]). A locked keyring, a dismissed
/// prompt and every other answer of a running provider keep it.
fn client_loss(error: &secret_service::Error) -> Option<Loss> {
    if means_no_provider(error) {
        return Some(Loss::Unknown);
    }
    match error {
        secret_service::Error::Crypto(_) | secret_service::Error::PromptDisconnected => Some(Loss::Unknown),
        secret_service::Error::Zbus(inner) | secret_service::Error::ZbusFdo(zbus::fdo::Error::ZBus(inner)) => match inner {
            zbus::Error::MethodError(name, _, _) if name.as_str() == NO_SESSION => Some(Loss::Unmade),
            zbus::Error::Connection(..) | zbus::Error::InputOutput(_) => Some(Loss::Unknown),
            _ => None,
        },
        _ => None,
    }
}

/// The process's one Secret Service client.
static CLIENT: LazyLock<Held<SecretService<'static>>> = LazyLock::new(Held::new);

/// The bus name a Secret Service provider owns.
const PROVIDER: &str = "org.freedesktop.secrets";

/// Whether the watch of [`PROVIDER`] runs.
static WATCHING: AtomicBool = AtomicBool::new(false);

/// Watches, before the held client connects, who owns [`PROVIDER`]: each time a provider leaves the name (it exited,
/// crashed or was replaced), the held client is dropped, so the next call connects to the provider that owns it then.
/// A restarted provider does not always answer the old session as gone: KWallet answers it as an unknown object, as it
/// does a missing item. The watch has a bus connection of its own (the crate keeps the client's to itself) and no
/// Secret Service session. zbus queues each signal for it without dropping any; when the bus connection fails the
/// watch ends, the held client is dropped too, and the next connect watches again.
async fn watch_provider() -> Result<(), secret_service::Error> {
    if let Some(changes) = subscribe_once(&WATCHING, owner_changes()).await? {
        let left = changes.map(|change| !matches!(change.args(), Ok(args) if args.old_owner().is_none()));
        mixdog_rt::spawn("secret-service-owner", mixdog_rt::TaskClass::Control, async move { follow_owner(&*CLIENT, &WATCHING, left).await });
    }
    Ok(())
}

/// The stream `subscribe` gives, unless `watching` says a watch runs. `watching` is set only once the subscription
/// succeeded, with nothing left to await before the watch starts: a call that gives up while subscribing leaves the
/// next one to subscribe. The held client's one connect at a time keeps two from subscribing at once.
async fn subscribe_once<S, E>(watching: &AtomicBool, subscribe: impl Future<Output = Result<S, E>>) -> Result<Option<S>, E> {
    if watching.load(Ordering::SeqCst) {
        return Ok(None);
    }
    let changes = subscribe.await?;
    watching.store(true, Ordering::SeqCst);
    Ok(Some(changes))
}

/// The changes of [`PROVIDER`]'s owner, subscribed (the bus's match rule in place) before it returns.
async fn owner_changes() -> zbus::Result<zbus::fdo::NameOwnerChangedStream> {
    let bus = zbus::Connection::session().await?;
    zbus::fdo::DBusProxy::new(&bus).await?.receive_name_owner_changed_with_args(&[(0, PROVIDER)]).await
}

/// Drops the client `held` holds each time `changes` says a provider left the name. When the watch ends, `watching`
/// is cleared before the client is dropped, so a client connected after the drop is watched anew.
async fn follow_owner<C>(held: &Held<C>, watching: &AtomicBool, changes: impl Stream<Item = bool>) {
    let mut changes = std::pin::pin!(changes);
    while let Some(left) = changes.next().await {
        if left {
            held.forget();
        }
    }
    watching.store(false, Ordering::SeqCst);
    held.forget();
}

/// A new client: a bus connection and an encrypted session.
async fn connect() -> Result<SecretService<'static>, secret_service::Error> {
    let service = SecretService::connect(EncryptionType::Dh).await?;
    #[cfg(feature = "count-work")]
    crate::work::secret_service_connect();
    Ok(service)
}

/// A client to hold, connected once its provider is watched.
async fn connect_held() -> Result<SecretService<'static>, secret_service::Error> {
    watch_provider().await?;
    connect().await
}

/// `op` on the process's one client, connected by the first call that needs it.
async fn call<T, Fut>(action: &str, kind: Kind, op: impl Fn(Arc<SecretService<'static>>) -> Fut) -> Result<T, SecretError>
where
    Fut: Future<Output = Result<T, secret_service::Error>>,
{
    session_bus()?;
    CLIENT.run(kind, connect_held, client_loss, op).await.map_err(|e| failure(action, &e))
}
fn session_bus() -> Result<(), SecretError> {
    if session_bus_missing() {
        return Err(SecretError { message: "no D-Bus session bus is available".to_owned(), no_provider: true, unrun: false });
    }
    Ok(())
}
async fn lookup_on(service: &SecretService<'_>, account: &str) -> Result<Option<String>, secret_service::Error> {
    let found = service.search_items(attributes(account)).await?;
    let Some(item) = found.unlocked.iter().chain(found.locked.iter()).next() else { return Ok(None) };
    item.ensure_unlocked().await?;
    let secret = item.get_secret().await?;
    Ok(Some(String::from_utf8_lossy(&secret).into_owned()))
}
async fn store_on(service: &SecretService<'_>, account: &str, value: &str) -> Result<(), secret_service::Error> {
    let collection = service.get_default_collection().await?;
    collection.ensure_unlocked().await?;
    collection.create_item(&format!("{SERVICE} {account}"), attributes(account), value.as_bytes(), true, "text/plain").await?;
    Ok(())
}
async fn clear_on(service: &SecretService<'_>, account: &str) -> Result<(), secret_service::Error> {
    let found = service.search_items(attributes(account)).await?;
    for item in found.unlocked.iter().chain(found.locked.iter()) {
        item.ensure_unlocked().await?;
        item.delete().await?;
    }
    Ok(())
}
async fn default_unlocked(service: &SecretService<'_>) -> Result<(), secret_service::Error> {
    service.get_default_collection().await?.ensure_unlocked().await
}
async fn lookup(account: &str) -> Result<Option<String>, SecretError> {
    #[cfg(feature = "count-work")]
    crate::work::secret_read();
    call("lookup", Kind::Read, |service| async move { lookup_on(&service, account).await }).await
}
async fn store(account: &str, value: &str) -> Result<(), SecretError> {
    call("store", Kind::Change, |service| async move { store_on(&service, account, value).await }).await
}
async fn clear(account: &str) -> Result<(), SecretError> {
    call("clear", Kind::Change, |service| async move { clear_on(&service, account).await }).await
}
/// The explicit unlock, on a client of its own as in 1.5.0: one it gives up on is dropped with its connection, which
/// closes the unlock prompt still on screen, as the held client's would not.
async fn unlock() -> Result<(), SecretError> {
    session_bus()?;
    let service = connect().await.map_err(|e| failure("check", &e))?;
    let collection = service.get_default_collection().await.map_err(|e| failure("check", &e))?;
    if collection.is_locked().await.map_err(|e| failure("check", &e))? {
        collection.unlock().await.map_err(|e| failure("unlock", &e))?;
    }
    collection.ensure_unlocked().await.map_err(|e| failure("check", &e))
}
#[async_trait]
impl SecretStore for SecretServiceStore {
    async fn probe_keychain(&self, interactive: bool) -> Result<(), SecretError> {
        let check =
            async { if interactive { unlock().await } else { call("check", Kind::Read, |service| async move { default_unlocked(&service).await }).await } };
        if interactive {
            bounded("unlock", check).await
        } else {
            mixdog_rt::time::timeout(keychain_timeout(), check)
                .await
                .unwrap_or_else(|_| Err(SecretError::new("[keychain] secret service health check did not respond")))
        }
    }

    async fn get(&self, account: &str) -> Result<Option<String>, SecretError> {
        bounded("lookup", lookup(account)).await
    }

    async fn set(&self, account: &str, value: &str) -> Result<(), SecretError> {
        bounded("store", store(account, value)).await
    }

    async fn delete(&self, account: &str) -> Result<(), SecretError> {
        bounded("clear", clear(account)).await
    }
}
