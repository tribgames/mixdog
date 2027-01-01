//! How many calls are out at once: of one conversation, its preparation and its compaction together, and of everything the app
//! only prepares.

use std::sync::{Arc, LazyLock};

use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};

pub const CALLS_AT_ONCE: usize = 4;

/// Shared by all conversations, so that many agents preparing do not press a provider together.
static PREPARING: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(CALLS_AT_ONCE)));

/// One conversation's lanes.
#[derive(Clone)]
pub struct Lanes {
    own: Arc<Semaphore>,
    /// Of a preparation: whether someone waits for it, which ends its sharing with the other conversations'.
    waited: Option<watch::Receiver<bool>>,
}

/// One call's place, given back when dropped.
pub struct Lane {
    _own: OwnedSemaphorePermit,
    _preparing: Option<OwnedSemaphorePermit>,
}

impl Default for Lanes {
    fn default() -> Self {
        Self { own: Arc::new(Semaphore::new(CALLS_AT_ONCE)), waited: None }
    }
}

impl Lanes {
    /// These lanes for a preparation, which someone waits for once `waited` says so.
    pub fn preparing(&self, waited: watch::Receiver<bool>) -> Self {
        Self { own: self.own.clone(), waited: Some(waited) }
    }

    fn shared(&self) -> Option<watch::Receiver<bool>> {
        self.waited.clone().filter(|waited| !*waited.borrow())
    }

    /// Whether someone waits for what these lanes write.
    pub fn waited_for(&self) -> bool {
        self.shared().is_none()
    }

    /// Until someone waits for it.
    pub async fn until_waited_for(&self) {
        if let Some(mut waited) = self.shared()
            && waited.wait_for(|waited| *waited).await.is_err()
        {
            std::future::pending::<()>().await;
        }
    }

    pub fn try_enter(&self) -> Option<Lane> {
        let own = self.own.clone().try_acquire_owned().ok()?;
        let preparing = match self.shared() {
            Some(_) => Some(PREPARING.clone().try_acquire_owned().ok()?),
            None => None,
        };
        Some(Lane { _own: own, _preparing: preparing })
    }

    pub async fn enter(&self) -> Lane {
        let own = self.own.clone().acquire_owned().await.expect("never closed");
        let preparing = match self.shared() {
            Some(mut waited) => tokio::select! {
                Ok(_) = waited.wait_for(|waited| *waited) => None,
                lane = PREPARING.clone().acquire_owned() => Some(lane.expect("never closed")),
            },
            None => None,
        };
        Lane { _own: own, _preparing: preparing }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn preparations_share_four_lanes_and_what_is_waited_for_none_of_them() {
        let (told, waited) = watch::channel(false);
        let conversations: Vec<Lanes> = (0..5).map(|_| Lanes::default()).collect();
        let held: Vec<Lane> = conversations.iter().filter_map(|lanes| lanes.preparing(waited.clone()).try_enter()).collect();
        assert_eq!(held.len(), CALLS_AT_ONCE, "the fifth conversation's waits");
        let own: Vec<Lane> = std::iter::from_fn(|| conversations[0].try_enter()).collect();
        assert_eq!(own.len(), CALLS_AT_ONCE - 1, "a compaction takes what its own preparation leaves");
        let fifth = conversations[4].preparing(waited.clone());
        let (_lane, ()) = tokio::join!(fifth.enter(), async {
            let _ = told.send(true);
        });
        assert!(conversations[3].preparing(waited).try_enter().is_some());
    }
}
