//! Whom the app credits (`stats/getCreditedPeople`): the list the home page publishes, asked for at most once an hour and only
//! when a client asks.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use mixdog_ai::transport::HttpSend;
use mixdog_app_protocol::v2::stats::CreditedNames;
use serde::Deserialize;

use super::server::Server;

const ADDRESS: &str = "https://mixdog.ai";
const AGAIN_MS: i64 = 3_600_000;
const MAX_ANSWER: usize = 64 * 1024;

#[derive(Deserialize)]
struct File {
    v: u32,
    sponsors: Vec<String>,
    contributors: Vec<String>,
}

#[derive(Default)]
struct Kept {
    asked_at: Option<i64>,
    names: Option<CreditedNames>,
}

pub struct People {
    server: Server,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    kept: Mutex<Kept>,
}

/// The entries that can be GitHub logins, each once whatever its case.
fn logins(mut names: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    names.retain(|name| {
        (1..=39).contains(&name.len())
            && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && !name.starts_with('-')
            && seen.insert(name.to_ascii_lowercase())
    });
    names
}

fn read(body: &[u8]) -> Option<CreditedNames> {
    if body.len() > MAX_ANSWER {
        return None;
    }
    let File { v: 1, sponsors, contributors } = serde_json::from_slice(body).ok()? else { return None };
    Some(CreditedNames { sponsors: logins(sponsors), contributors: logins(contributors) })
}

impl People {
    pub fn new(http: Arc<dyn HttpSend>, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Self { server: Server { address: ADDRESS.to_owned(), http }, now, kept: Mutex::default() }
    }

    /// The last list read; none until one was.
    pub async fn names(&self) -> Option<CreditedNames> {
        let kept = || self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        {
            let mut kept = kept();
            let now = (self.now)();
            if kept.asked_at.is_some_and(|at| (0..AGAIN_MS).contains(&(now - at))) {
                return kept.names.clone();
            }
            kept.asked_at = Some(now);
        }
        let answer = self.server.ask("GET", "/people.json", Vec::new(), Vec::new()).await;
        let read = answer.filter(|answer| answer.status == 200).and_then(|answer| read(&answer.body));
        let mut kept = kept();
        if read.is_some() {
            kept.names = read;
        }
        kept.names.clone()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicI64;
    use std::sync::atomic::Ordering;

    use async_trait::async_trait;
    use bytes::Bytes;
    use mixdog_ai::transport::BodyStream;
    use mixdog_ai::transport::Exchange;
    use mixdog_ai::transport::HttpResponse;
    use mixdog_core_api::domain::provider::DeliveryState;
    use mixdog_core_api::domain::provider::ErrorKind;
    use mixdog_core_api::domain::provider::ProviderError;
    use mixdog_core_api::domain::provider::TransportFault;
    use mixdog_core_api::domain::provider::WireRequest;

    use super::*;

    struct OneChunk(Option<Bytes>);

    #[async_trait]
    impl BodyStream for OneChunk {
        async fn next(&mut self) -> Option<Result<Bytes, TransportFault>> {
            self.0.take().map(Ok)
        }
    }

    /// Answers each request with the next of `answers`; `None` is no answer at all.
    #[derive(Default)]
    struct Fake {
        answers: Mutex<VecDeque<Option<(u16, String)>>>,
        asked: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl HttpSend for Fake {
        async fn send(&self, request: WireRequest, _: Exchange) -> Result<HttpResponse, ProviderError> {
            self.asked.lock().unwrap().push(request.url);
            match self.answers.lock().unwrap().pop_front().flatten() {
                Some((status, body)) => Ok(HttpResponse { status, headers: Vec::new(), body: Box::new(OneChunk(Some(body.into()))) }),
                None => Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent)),
            }
        }
    }

    fn rig(answers: Vec<Option<(u16, String)>>) -> (People, Arc<Fake>, Arc<AtomicI64>) {
        let fake = Arc::new(Fake { answers: Mutex::new(answers.into()), ..Fake::default() });
        let clock = Arc::new(AtomicI64::new(0));
        let now = clock.clone();
        (People::new(fake.clone(), Arc::new(move || now.load(Ordering::Relaxed))), fake, clock)
    }

    fn list(body: &str) -> Option<(u16, String)> {
        Some((200, body.to_owned()))
    }

    fn sponsors(names: Option<CreditedNames>) -> Vec<String> {
        names.map(|names| names.sponsors).unwrap_or_default()
    }

    #[tokio::test]
    async fn the_list_is_taken_over_with_logins_alone_and_asked_once_an_hour() {
        let (people, fake, clock) = rig(vec![
            list(r#"{"v":1,"sponsors":["a-1","A-1","-x","x/y","","b"],"contributors":["c[bot]","d"]}"#),
            list(r#"{"v":1,"sponsors":["new"],"contributors":[]}"#),
        ]);
        let first = people.names().await.unwrap();
        assert_eq!(first, CreditedNames { sponsors: vec!["a-1".into(), "b".into()], contributors: vec!["d".into()] });
        clock.store(AGAIN_MS - 1, Ordering::Relaxed);
        assert_eq!(people.names().await, Some(first));
        assert_eq!(*fake.asked.lock().unwrap(), ["https://mixdog.ai/people.json"]);
        clock.store(AGAIN_MS, Ordering::Relaxed);
        assert_eq!(sponsors(people.names().await), ["new"]);
    }

    #[tokio::test]
    async fn a_bad_answer_or_none_leaves_the_last_list() {
        let large = format!(r#"{{"v":1,"sponsors":[],"contributors":[],"x":"{}"}}"#, "x".repeat(MAX_ANSWER));
        let (people, fake, clock) = rig(vec![
            Some((404, "Not found".to_owned())),
            list(r#"{"v":1,"sponsors":["kept"],"contributors":[]}"#),
            None,
            Some((500, r#"{"v":1,"sponsors":[],"contributors":[]}"#.to_owned())),
            list(r#"{"v":2,"sponsors":[],"contributors":[]}"#),
            list(r#"{"v":1,"sponsors":[]}"#),
            list("<html>"),
            list(&large),
        ]);
        assert_eq!(people.names().await, None);
        for hour in 1..8 {
            clock.store(hour * AGAIN_MS, Ordering::Relaxed);
            assert_eq!(sponsors(people.names().await), ["kept"]);
        }
        assert_eq!(fake.asked.lock().unwrap().len(), 8);
    }
}
