//! The production [`CatalogHttp`]: every catalog request rides the daemon's single
//! [`RoutedClients`] (`createRoutedProxyDispatcher`), so it follows the network proxy setting like
//! every other outbound request. No client of its own is built here.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_ai::netproxy::RoutedClients;

use super::adapter_http::{http_failure_from_client, http_failure_from_reqwest, redirect_refused};
use super::catalog_fetch::{CatalogHttp, HttpFailure, HttpReply};

pub struct RoutedCatalogHttp {
    clients: Arc<RoutedClients>,
}

impl RoutedCatalogHttp {
    pub fn new(clients: Arc<RoutedClients>) -> Self {
        Self { clients }
    }
}

#[async_trait]
impl CatalogHttp for RoutedCatalogHttp {
    async fn get(&self, url: &str, headers: &[(String, String)], timeout: Duration) -> Result<HttpReply, HttpFailure> {
        // A route the policy cannot decide fails the request; it never goes direct.
        let client = self.clients.client_for(url).await.map_err(|error| http_failure_from_client(&error))?;
        let mut request = client.get(url).timeout(timeout);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let response = request.send().await.map_err(|error| http_failure_from_reqwest(&error))?;
        // `redirect: 'error'`: a catalog that answers with a redirect is a failed fetch, not a
        // credential sent on to another host.
        let status = response.status();
        if status.is_redirection() {
            return Err(redirect_refused(Some(status.as_u16())));
        }
        if response.url().as_str() != url && !same_after_normalising(response.url().as_str(), url) {
            return Err(redirect_refused(None));
        }
        let body = response.text().await.map_err(|error| http_failure_from_reqwest(&error))?;
        Ok(HttpReply { status: status.as_u16(), body })
    }
}

/// `reqwest` reports the URL in its normalised form (`https://host` gains its `/`).
fn same_after_normalising(answered: &str, asked: &str) -> bool {
    reqwest::Url::parse(asked).is_ok_and(|asked| asked.as_str() == answered)
}
