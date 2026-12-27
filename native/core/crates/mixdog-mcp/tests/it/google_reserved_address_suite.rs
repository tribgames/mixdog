//! The built-in Google connectors answer at a reserved address that never resolves (`https://<service>.mixdog.invalid/mcp`): which
//! URLs are theirs, and how transport, authentication and tool failures are reported.

use async_trait::async_trait;
use mixdog_mcp::google_mcp::GoogleFetch;
use mixdog_mcp::google_mcp::GoogleReply;
use mixdog_mcp::google_mcp::GoogleRequest;
use mixdog_mcp::google_mcp::answer;
use mixdog_mcp::google_mcp::mcp_url;
use mixdog_mcp::google_mcp::service;
use serde_json::json;
use url::Url;

/// Google is never reached by what these tests ask.
struct NoGoogle;

#[async_trait]
impl GoogleFetch for NoGoogle {
    async fn fetch(&self, request: GoogleRequest) -> Result<GoogleReply, String> {
        panic!("a request to Google was made: {}", request.url)
    }
}

const NOW_MS: i64 = 1_800_000_000_000;

async fn ask(url: &str, method: &str, authorization: Option<&str>, body: &str) -> mixdog_mcp::google_mcp::Answer {
    answer(&Url::parse(url).unwrap(), method, authorization, body.as_bytes(), &NoGoogle, NOW_MS).await.unwrap()
}

#[test]
fn only_https_addresses_of_the_three_reserved_hosts_are_the_connectors() {
    for (name, url) in
        [("gmail", "https://gmail.mixdog.invalid/mcp"), ("calendar", "https://calendar.mixdog.invalid/mcp"), ("drive", "https://drive.mixdog.invalid/anything")]
    {
        assert_eq!(service(&Url::parse(url).unwrap()), Some(name), "{url}");
    }
    assert_eq!(mcp_url("gmail"), "https://gmail.mixdog.invalid/mcp");
    for url in [
        "http://gmail.mixdog.invalid/mcp",
        "https://mail.mixdog.invalid/mcp",
        "https://gmail.example.com/mcp",
        "https://gmail.mixdog.invalid.evil.example/mcp",
        "https://xgmail.mixdog.invalid/mcp",
    ] {
        assert_eq!(service(&Url::parse(url).unwrap()), None, "{url}");
    }
}

#[tokio::test]
async fn only_post_reaches_the_server_and_without_a_bearer_token_it_is_told_where_to_sign_in() {
    let get = ask("https://gmail.mixdog.invalid/mcp", "GET", Some("Bearer t"), "").await;
    assert_eq!((get.status, get.allow, get.body), (405, Some("POST"), None));
    let challenge = "Bearer resource_metadata=\"https://gmail.mixdog.invalid/.well-known/oauth-protected-resource/mcp\"";
    for authorization in [None, Some("Basic abc"), Some("Bearer"), Some("Bearer two words")] {
        let refused = ask("https://gmail.mixdog.invalid/mcp", "post", authorization, "{}").await;
        assert_eq!(refused.status, 401, "{authorization:?}");
        assert_eq!(refused.www_authenticate.as_deref(), Some(challenge), "{authorization:?}");
        assert_eq!(refused.body, Some(json!({"error": "invalid_token"})));
    }
}

#[tokio::test]
async fn google_dispatch_does_not_coerce_method_names_or_argument_types() {
    let reply = ask(
        &mcp_url("calendar"),
        "POST",
        Some("Bearer t"),
        r#"[
        {"id":1,"method":["tools/list"]},
        {"id":2,"method":"tools/call","params":{"name":["list_events"]}},
        {"id":3,"method":"tools/call","params":{"name":"list_events","arguments":false}},
        {"id":4,"method":"tools/call","params":{"name":"list_events","arguments":{"maxResults":"2"}}}
    ]"#,
    )
    .await
    .body
    .unwrap();
    assert_eq!(reply[0]["error"]["code"], -32600);
    assert_eq!(reply[1]["error"]["code"], -32602);
    assert_eq!(reply[2]["error"]["code"], -32602);
    assert_eq!(reply[3]["result"]["isError"], true);
}
