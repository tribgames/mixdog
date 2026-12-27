//! One client held for the process — on Linux the Secret Service connection and the session it opened — so every call
//! reaches the provider as the same client: a provider that remembers per client what the user allowed (KeePassXC's
//! access confirmation, an open KWallet wallet) asks once, not on every call. A failure that says the client itself is
//! gone (the provider restarted, the bus went away) drops it, and a later call connects again.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::future::Future;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use tokio::sync::OnceCell;

pub(crate) struct Held<C> {
    slot: Mutex<Arc<OnceCell<Arc<C>>>>,
}

/// Whether an operation runs again on a new client after the held one turned out gone. A read does. A change does only
/// when the provider said it was not made ([`Loss::Unmade`]): otherwise whether it took effect before its reply was
/// lost is not known, and running it again could overwrite or delete what another call saved since.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Read,
    Change,
}

/// How a failed call found the client gone.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Loss {
    /// The provider answered that it does not know the client: the call was not made.
    Unmade,
    /// The connection failed: whether the call was made is not known.
    Unknown,
}

impl<C> Held<C> {
    pub(crate) fn new() -> Self {
        Self { slot: Mutex::new(Arc::new(OnceCell::new())) }
    }

    /// The held client, connected first when none is held (concurrent first calls share that one connection), and
    /// whether this call connected it.
    async fn client<E, Fut>(&self, connect: impl FnOnce() -> Fut) -> Result<(Arc<C>, bool), E>
    where
        Fut: Future<Output = Result<C, E>>,
    {
        let cell = Arc::clone(&self.slot.lock().unwrap_or_else(PoisonError::into_inner));
        let mut connected = false;
        let client = cell
            .get_or_try_init(|| {
                connected = true;
                async move { connect().await.map(Arc::new) }
            })
            .await?;
        Ok((Arc::clone(client), connected))
    }

    /// Stops holding `client`, unless a newer one already replaced it.
    fn drop_client(&self, client: &Arc<C>) {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.get().is_some_and(|held| Arc::ptr_eq(held, client)) {
            *slot = Arc::new(OnceCell::new());
        }
    }

    /// Stops holding the client, whichever it is: the next call connects again, a call already running keeps its own.
    pub(crate) fn forget(&self) {
        *self.slot.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(OnceCell::new());
    }

    /// `op` on the held client. When it fails because the client is gone (`lost` says how), the client is dropped; on a
    /// client an earlier call had connected (it can outlive the provider's session), a read, or a change the provider
    /// said was not made, then runs once more on a new connection. A client this call just connected is not replaced at
    /// once, so a provider that is really away costs one connection per call, not a loop.
    pub(crate) async fn run<T, E, ConnectFut, OpFut>(
        &self,
        kind: Kind,
        connect: impl Fn() -> ConnectFut,
        lost: impl Fn(&E) -> Option<Loss>,
        op: impl Fn(Arc<C>) -> OpFut,
    ) -> Result<T, E>
    where
        ConnectFut: Future<Output = Result<C, E>>,
        OpFut: Future<Output = Result<T, E>>,
    {
        let (client, connected) = self.client(&connect).await?;
        let result = op(Arc::clone(&client)).await;
        let Some(loss) = result.as_ref().err().and_then(&lost) else { return result };
        self.drop_client(&client);
        if connected || (kind == Kind::Change && loss == Loss::Unknown) {
            return result;
        }
        let (client, _) = self.client(&connect).await?;
        let result = op(Arc::clone(&client)).await;
        if result.as_ref().err().and_then(&lost).is_some() {
            self.drop_client(&client);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    use super::*;

    /// A client numbered by the connection that made it.
    struct Client(usize);

    /// "gone": the connection failed; "unknown session": the provider does not know the client.
    fn gone(error: &&str) -> Option<Loss> {
        match *error {
            "gone" => Some(Loss::Unknown),
            "unknown session" => Some(Loss::Unmade),
            _ => None,
        }
    }

    /// A burst of calls, concurrent from the first one or one after another, reaches the provider as one client.
    #[tokio::test]
    async fn a_burst_of_calls_shares_one_connection() {
        let held = Held::<Client>::new();
        let connections = AtomicUsize::new(0);
        let connections = &connections;
        let connect = move || async move {
            tokio::task::yield_now().await;
            Ok::<_, &str>(Client(connections.fetch_add(1, Ordering::SeqCst)))
        };
        let op = |client: Arc<Client>| async move { Ok::<_, &str>(client.0) };
        let read = || held.run(Kind::Read, connect, gone, op);
        let first = tokio::join!(read(), read(), read());
        assert_eq!(first, (Ok(0), Ok(0), Ok(0)), "concurrent first calls wait for the one connection");
        for _ in 0..20 {
            assert_eq!(read().await, Ok(0));
        }
        assert_eq!(connections.load(Ordering::SeqCst), 1);
    }

    /// A held client that turns out gone (the provider restarted) is replaced and the call runs once more; a client the
    /// call just connected is not replaced at once; a locked keyring's answer, or a connection that failed, holds nothing
    /// new and drops nothing.
    #[tokio::test]
    async fn only_a_gone_client_is_replaced_and_only_once_per_call() {
        let held = Held::<Client>::new();
        let connections = AtomicUsize::new(0);
        let connections = &connections;
        let refuse = Mutex::new(true);
        let refuse = &refuse;
        let connect = move || async move {
            if std::mem::take(&mut *refuse.lock().unwrap()) {
                return Err("no bus");
            }
            Ok(Client(connections.fetch_add(1, Ordering::SeqCst)))
        };
        let answers = Mutex::new(vec![Ok(()), Err("locked"), Ok(()), Err("gone"), Ok(()), Err("gone"), Err("gone"), Err("gone"), Ok(())]);
        let answers = &answers;
        let op = move |client: Arc<Client>| {
            let answer = answers.lock().unwrap().remove(0);
            async move { answer.map(|()| client.0) }
        };
        let read = || held.run(Kind::Read, connect, gone, op);
        assert_eq!(read().await, Err("no bus"));
        assert_eq!(read().await, Ok(0), "a failed connection is not held");
        assert_eq!(read().await, Err("locked"));
        assert_eq!(read().await, Ok(0), "an answer of the provider keeps the client");
        assert_eq!(read().await, Ok(1), "a gone client is replaced and the read runs again");
        assert_eq!(read().await, Err("gone"), "the replacement failing too ends the call");
        assert_eq!(read().await, Err("gone"), "a client this call connected is not replaced at once");
        assert_eq!(read().await, Ok(4));
        assert_eq!(connections.load(Ordering::SeqCst), 5);
        assert!(answers.lock().unwrap().is_empty());
    }

    /// A save or a delete whose connection failed is made once, as its outcome is not known: its error ends the call and
    /// drops the client, and the next call connects again. One the provider refused for an unknown session was not made,
    /// and is made once more on a new client.
    #[tokio::test]
    async fn a_change_is_made_again_only_when_the_provider_said_it_was_not_made() {
        let held = Held::<Client>::new();
        let connections = AtomicUsize::new(0);
        let connections = &connections;
        let connect = move || async move { Ok::<_, &str>(Client(connections.fetch_add(1, Ordering::SeqCst))) };
        let made = AtomicUsize::new(0);
        let made = &made;
        let change_failing = |failure: &'static str| {
            move |client: Arc<Client>| async move {
                made.fetch_add(1, Ordering::SeqCst);
                if client.0.is_multiple_of(2) { Err(failure) } else { Ok(client.0) }
            }
        };
        assert_eq!(held.run(Kind::Read, connect, gone, |client: Arc<Client>| async move { Ok(client.0) }).await, Ok(0));
        assert_eq!(held.run(Kind::Change, connect, gone, change_failing("gone")).await, Err("gone"));
        assert_eq!(made.load(Ordering::SeqCst), 1, "a change whose outcome is not known is made once");
        assert_eq!(held.run(Kind::Change, connect, gone, change_failing("gone")).await, Ok(1), "the next call connects again");

        held.forget();
        assert_eq!(held.run(Kind::Read, connect, gone, |client: Arc<Client>| async move { Ok(client.0) }).await, Ok(2));
        made.store(0, Ordering::SeqCst);
        assert_eq!(held.run(Kind::Change, connect, gone, change_failing("unknown session")).await, Ok(3), "made again on a new client");
        assert_eq!(made.load(Ordering::SeqCst), 2);
        assert_eq!(connections.load(Ordering::SeqCst), 4);
    }
}
