//! What the route a session stands on does with the media it is sent: whether it reads images at all, and the size at which
//! it refused a request of the session.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use mixdog_core_api::ids::ThreadId;
use mixdog_protocol::ProviderId;

/// Whether a request to a route carries its images, or the text that stands for one the model cannot see.
#[async_trait]
pub trait RouteImages: Send + Sync {
    async fn takes_images(&self, provider: &str, model: &str) -> bool;
}

/// Sessions whose refusals are remembered before all are forgotten: a forgotten one costs one more refused request.
const REMEMBERED: usize = 1_024;

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The least media bytes a session's provider refused a request with.
#[derive(Default)]
pub struct RefusedSizes(Mutex<HashMap<(String, String), u64>>);

struct Stand {
    provider: ProviderId,
    model: String,
    /// `None` until it is learned.
    takes_images: Option<bool>,
}

pub struct MediaRoute {
    thread: ThreadId,
    stand: Mutex<Stand>,
    images: Arc<dyn RouteImages>,
    refused: Arc<RefusedSizes>,
}

impl MediaRoute {
    pub fn new(thread: ThreadId, provider: &str, model: &str, images: Arc<dyn RouteImages>) -> Self {
        let stand = Stand { provider: ProviderId::from(provider), model: model.to_owned(), takes_images: None };
        Self { thread, stand: Mutex::new(stand), images, refused: Arc::default() }
    }

    #[must_use]
    pub fn remembering(self, refused: Arc<RefusedSizes>) -> Self {
        Self { refused, ..self }
    }

    pub(crate) fn provider(&self) -> ProviderId {
        locked(&self.stand).provider.clone()
    }

    /// The session moved to another route in the middle of its turn.
    pub(crate) fn changed(&self, provider: &str, model: &str) {
        *locked(&self.stand) = Stand { provider: ProviderId::from(provider), model: model.to_owned(), takes_images: None };
    }

    /// Asks once whether the route reads images; [`Self::takes_images`] answers from it.
    pub(crate) async fn learn(&self) {
        let (provider, model) = {
            let stand = locked(&self.stand);
            if stand.takes_images.is_some() {
                return;
            }
            (stand.provider.clone(), stand.model.clone())
        };
        let takes = self.images.takes_images(provider.as_str(), &model).await;
        let mut stand = locked(&self.stand);
        if stand.provider == provider && stand.model == model {
            stand.takes_images = Some(takes);
        }
    }

    pub(crate) fn takes_images(&self) -> bool {
        locked(&self.stand).takes_images.unwrap_or(true)
    }

    fn key(&self) -> (String, String) {
        (self.thread.as_str().to_owned(), self.provider().as_str().to_owned())
    }

    /// The media bytes the provider refused a request of this session with, if it did.
    pub(crate) fn refused_bytes(&self) -> Option<u64> {
        locked(&self.refused.0).get(&self.key()).copied()
    }

    pub(crate) fn refuse(&self, bytes: u64) {
        let key = self.key();
        let mut refused = locked(&self.refused.0);
        if refused.len() >= REMEMBERED && !refused.contains_key(&key) {
            refused.clear();
        }
        let known = refused.entry(key).or_insert(bytes);
        *known = bytes.min(*known);
    }
}
