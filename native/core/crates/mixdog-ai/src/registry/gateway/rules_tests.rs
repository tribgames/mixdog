//! The gateway's own rules: which refusals mean "this model is not served on this wire", how a reroute lowers the
//! history, and how the gateway's transport shapes a request (key mirrored as a bearer, path moved, headers in the order
//! the vendor SDK writes them, redirects refused).

use std::sync::Arc;

use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::AccountRouting;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::WireRequest;
use serde_json::Value;
use serde_json::json;

use super::GatewayHttp;
use super::Refusal;
use super::lowered;
use super::wire_unsupported;
use crate::providers::listing_row::testing::Replay;
use crate::transport::HttpSend;
use crate::transport::deadlines::TOKEN_GROK;

fn refused(message: &str) -> ProviderError {
    let mut error = ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::Accepted);
    error.message = message.to_owned();
    error
}

fn refusal(status: u16, body: Value) -> Refusal {
    Refusal { status, headers: Vec::new(), body }
}

// which refusals reroute

#[test]
fn a_refusal_naming_the_endpoint_as_unsupported_means_the_model_is_not_served_on_this_wire() {
    for status in [405, 501] {
        assert!(wire_unsupported(&refused("nope"), Some(&refusal(status, Value::Null))), "{status}: the endpoint itself");
    }
    for status in [400, 404, 415, 422] {
        let body = json!({"error": {"message": "The /v1/messages endpoint is not supported for this model"}});
        assert!(wire_unsupported(&refused("x"), Some(&refusal(status, body))), "{status}");
    }
    let chat = json!({"error": {"message": "this model does not support chat completions"}});
    assert!(wire_unsupported(&refused("x"), Some(&refusal(404, chat))));
}

#[test]
fn a_refusal_that_is_about_anything_else_does_not_reroute() {
    let wrong = |status: u16, body: Value| !wire_unsupported(&refused("x"), Some(&refusal(status, body)));
    // Endpoint words alone, or "unsupported" alone, are not enough.
    assert!(wrong(404, json!({"error": {"message": "model not found on this endpoint"}})));
    assert!(wrong(400, json!({"error": {"message": "unsupported value"}})));
    // A parameter, quota or auth problem is the request's, not the wire's.
    assert!(wrong(400, json!({"error": {"message": "Unsupported parameter: temperature on the /v1/responses endpoint"}})));
    assert!(wrong(404, json!({"error": {"code": "insufficient_quota", "message": "the /v1/messages endpoint is not supported"}})));
    assert!(wrong(404, json!({"error": {"type": "authentication_error", "message": "the /v1/messages endpoint is not supported"}})));
    assert!(wrong(404, json!({"error": {"param": "stream", "message": "the /v1/messages endpoint is not supported"}})));
    assert!(wrong(400, json!({"error": {"message": "rate limit on the /v1/messages endpoint: not supported"}})));
    // Only the listed statuses can mean it.
    assert!(wrong(500, json!({"error": {"message": "the /v1/messages endpoint is not supported"}})));
    assert!(wrong(401, Value::Null));
}

#[test]
fn a_failure_that_showed_output_or_needs_a_new_sign_in_or_left_no_refusal_never_reroutes() {
    let body = || json!({"error": {"message": "the /v1/messages endpoint is not supported"}});
    let mut shown = refused("x");
    shown.exposure.text_emitted = true;
    assert!(!wire_unsupported(&shown, Some(&refusal(404, body()))));
    let mut dispatched = refused("x");
    dispatched.exposure.tool_dispatched = true;
    assert!(!wire_unsupported(&dispatched, Some(&refusal(404, body()))));
    let mut auth = refused("x");
    auth.reauth_required = true;
    assert!(!wire_unsupported(&auth, Some(&refusal(404, body()))));
    assert!(!wire_unsupported(&refused("x"), None));
    // The error's own code counts as the typed reason too.
    let mut quota = refused("x");
    quota.code = Some("billing_hard_limit".into());
    assert!(!wire_unsupported(&quota, Some(&refusal(405, Value::Null))));
}

// lowering the history

fn assistant(account: &str) -> Message {
    let mut message = Message::new(Role::Assistant, Content::Text("a".into()));
    message.account_routing = Some(AccountRouting { provider: "p".into(), account_id: account.into(), session_account_id: None });
    message
}

fn history() -> Arc<ModelRequest> {
    Arc::new(ModelRequest {
        model: "m".into(),
        messages: vec![
            Message::new(Role::User, Content::Text("u".into())),
            assistant("one"),
            Message::new(Role::User, Content::Text("u2".into())),
            assistant("two"),
        ],
        tools: Vec::new(),
        options: Default::default(),
    })
}

#[test]
fn a_reroute_sends_the_first_assistant_turns_without_their_wire_native_state() {
    let request = history();
    assert!(Arc::ptr_eq(&lowered(request.clone(), 0), &request), "nothing to lower is the same request");
    let one = lowered(request.clone(), 1);
    assert!(one.messages[1].account_routing.is_none());
    assert!(one.messages[3].account_routing.is_some(), "only the first count of assistant turns");
    let both = lowered(request.clone(), 5);
    assert!(both.messages[3].account_routing.is_none());
    assert_eq!(both.messages.len(), 4);
    assert!(request.messages[1].account_routing.is_some(), "the caller's request is not changed");
}

// the gateway's transport

fn post(url: &str, headers: &[(&str, &str)], body: &str) -> WireRequest {
    WireRequest {
        transport: TransportKind::Http1,
        method: "POST".to_owned(),
        url: url.to_owned(),
        headers: headers.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(),
        body: body.as_bytes().to_vec(),
    }
}

fn answering(status: u16) -> Arc<Replay> {
    Arc::new(Replay::new(move |_| (status, b"{}".to_vec())))
}

#[tokio::test]
async fn a_model_request_never_follows_a_redirect_so_the_gateways_key_cannot_leave_it() {
    let http = GatewayHttp::new(answering(302)).refusing_redirects();
    let error = http.send(post("https://gw.test/v1/chat/completions", &[], "{}"), TOKEN_GROK).await.err().expect("refused");
    assert_eq!(error.message, "Connection error.");
    assert_eq!(error.delivery, DeliveryState::Ambiguous);

    let labelled = GatewayHttp::new(answering(307)).refusing_redirects_as("xai");
    let error = labelled.send(post("https://api.x.ai/v1/chat/completions", &[], "{}"), TOKEN_GROK).await.err().expect("refused");
    assert_eq!(error.message, "xAI API answered with a redirect from api.x.ai, which is not followed");

    let mut listing = post("https://gw.test/v1/models", &[], "");
    listing.method = "GET".into();
    let answered = GatewayHttp::new(answering(302)).refusing_redirects().send(listing, TOKEN_GROK).await.unwrap();
    assert_eq!(answered.status, 302, "a listing read is a plain fetch");
}

// header order
