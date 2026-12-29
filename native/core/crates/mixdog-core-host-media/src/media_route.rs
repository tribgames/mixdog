//! What the route a session stands on does with the media it is sent: whether it reads images at all, and whose limits it meets.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use mixdog_core_api::domain::provider::MediaHost;
use mixdog_protocol::ProviderId;

/// How the provider counts and limits the media of one request.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct MediaRules {
    /// A PDF counts as its pages, not as one.
    pub counts_pdf_pages: bool,
    /// Whose limits a request's media meets.
    pub host: MediaHost,
}

/// Whether a request to a route carries its images, or the text that stands for one the model cannot see.
#[async_trait]
pub trait RouteImages: Send + Sync {
    async fn takes_images(&self, provider: &str, model: &str) -> bool;

    async fn media_rules(&self, provider: &str, model: &str) -> MediaRules {
        let _ = (provider, model);
        MediaRules::default()
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Stand {
    provider: ProviderId,
    model: String,
    /// Whether it takes images, and its rules; `None` until they are learned.
    learned: Option<(bool, MediaRules)>,
}

pub struct MediaRoute {
    stand: Mutex<Stand>,
    images: Arc<dyn RouteImages>,
}

impl MediaRoute {
    pub fn new(provider: &str, model: &str, images: Arc<dyn RouteImages>) -> Self {
        let stand = Stand { provider: ProviderId::from(provider), model: model.to_owned(), learned: None };
        Self { stand: Mutex::new(stand), images }
    }

    pub(crate) fn provider(&self) -> ProviderId {
        locked(&self.stand).provider.clone()
    }

    /// The session moved to another route in the middle of its turn.
    pub(crate) fn changed(&self, provider: &str, model: &str) {
        *locked(&self.stand) = Stand { provider: ProviderId::from(provider), model: model.to_owned(), learned: None };
    }

    /// Asks once whether the route reads images and what its rules are; [`Self::takes_images`] and [`Self::rules`] answer from it.
    pub(crate) async fn learn(&self) {
        let (provider, model) = {
            let stand = locked(&self.stand);
            if stand.learned.is_some() {
                return;
            }
            (stand.provider.clone(), stand.model.clone())
        };
        let learned = (self.images.takes_images(provider.as_str(), &model).await, self.images.media_rules(provider.as_str(), &model).await);
        let mut stand = locked(&self.stand);
        if stand.provider == provider && stand.model == model {
            stand.learned = Some(learned);
        }
    }

    pub(crate) fn takes_images(&self) -> bool {
        locked(&self.stand).learned.is_none_or(|(images, _)| images)
    }

    pub(crate) fn rules(&self) -> MediaRules {
        locked(&self.stand).learned.map_or_else(MediaRules::default, |(_, rules)| rules)
    }
}
