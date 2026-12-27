//! What the app charges, for `scripts/price-check.mjs`: loads both price catalogues from the network as the daemon does and
//! answers each request on stdin with the rates `price_usage` applies to it, so that no rate or fee is stated twice.
//!
//! stdin `{"requests": [UsageArgs], "providers": [models.dev-backed provider]}`; stdout `{"rates": [{}], "models": {"<provider>": ["<id>"]}}`.

use std::collections::BTreeMap;
use std::sync::Arc;

use mixdog_ai::catalog::CatalogService;
use mixdog_ai::catalog::CatalogSnapshot;
use mixdog_ai::catalog::UsageArgs;
use mixdog_ai::oauth::CredentialIo;
use mixdog_ai::transport::KeepaliveSchedule;
use mixdog_ai::transport::ReqwestLink;
use serde_json::json;

#[derive(serde::Deserialize)]
struct Question {
    requests: Vec<UsageArgs>,
    providers: Vec<String>,
}

#[tokio::main]
async fn main() {
    let question: Question = serde_json::from_reader(std::io::stdin()).expect("the requests to price");
    let dir = tempfile::tempdir().expect("a directory for the catalogues");
    let tokens = mixdog_rt::testing::tokens();
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let http = Arc::new(ReqwestLink::new(&KeepaliveSchedule::SPEC, false).expect("an HTTP client"));
    let service = CatalogService::composed(CatalogSnapshot::default(), Vec::new(), http, dir.path().to_path_buf(), io, tokens.cpu_bulk).await;
    let service = Arc::new(service);
    service.refresh_metadata().await;
    let prices = service.pricing().expect("models.dev and the LiteLLM table answered");
    let rates: Vec<_> = question.requests.iter().map(|request| prices.price_usage(request).rates).collect();
    let models: BTreeMap<_, Vec<String>> = question
        .providers
        .into_iter()
        .map(|provider| {
            let ids = service.models_dev_models(&provider).into_iter().flatten().map(|(id, _)| id).collect();
            (provider, ids)
        })
        .collect();
    println!("{}", json!({ "rates": rates, "models": models }));
}
