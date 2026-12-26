//! Extraction corpus gate (D4) and web tool behaviour against local fake servers.

#![allow(clippy::disallowed_methods, reason = "tests read their corpus and write fixture files on the test thread")]

use std::path::PathBuf;

use serde_json::Value;
use url::Url;

use super::extract::extract_document;
use super::ssrf::AddressPolicy;

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/web/corpus/cases")
}

struct Case {
    name: String,
    url: Url,
    content_type: String,
    body: String,
    expected: Value,
}

fn corpus() -> Vec<Case> {
    let mut names: Vec<String> = std::fs::read_dir(corpus_dir())
        .expect("corpus directory")
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            name.strip_suffix(".json").map(str::to_string)
        })
        .collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let meta: Value = serde_json::from_str(&std::fs::read_to_string(corpus_dir().join(format!("{name}.json"))).unwrap()).unwrap();
            let body = std::fs::read_to_string(corpus_dir().join(format!("{name}.body"))).unwrap();
            Case {
                url: Url::parse(meta["url"].as_str().unwrap()).unwrap(),
                content_type: meta["contentType"].as_str().unwrap().to_string(),
                expected: meta["expected"].clone(),
                name,
                body,
            }
        })
        .collect()
}

/// Multiset F1 over whitespace-separated words.
fn word_f1(got: &str, want: &str) -> f64 {
    use std::collections::HashMap;
    let count = |text: &str| {
        let mut map: HashMap<String, usize> = HashMap::new();
        for word in text.split_whitespace() {
            *map.entry(word.to_string()).or_default() += 1;
        }
        map
    };
    let (a, b) = (count(got), count(want));
    let shared: usize = a.iter().map(|(word, n)| (*n).min(*b.get(word).unwrap_or(&0))).sum();
    let (na, nb) = (a.values().sum::<usize>(), b.values().sum::<usize>());
    if na + nb == 0 {
        return 1.0;
    }
    2.0 * shared as f64 / (na + nb) as f64
}

/// Extraction corpus: pages whose text sits in a semantic container, raw documents and
/// empty shells must extract exactly to their recorded content. The article
/// extractor (no container holds text) is held to an exact-match share and word-level F1.
#[test]
fn corpus_gate() {
    let mut article_cases = 0usize;
    let mut article_exact = 0usize;
    let mut article_f1 = 0.0;
    let mut failures = Vec::new();
    let cases = corpus();
    assert!(cases.len() >= 60, "corpus is recorded");
    for case in &cases {
        let got = extract_document(&case.url, &case.body, &case.content_type);
        let want = &case.expected;
        if !want["ok"].as_bool().unwrap() {
            match got {
                Err(error) => assert_eq!(error.code(), "EMPTY_CONTENT", "{}", case.name),
                Ok(_) => failures.push(format!("{}: expected an empty-content error", case.name)),
            }
            continue;
        }
        let page = match got {
            Ok(page) => page,
            Err(error) => {
                failures.push(format!("{}: unexpected error {error}", case.name));
                continue;
            }
        };
        let (content, title) = (want["content"].as_str().unwrap(), want["title"].as_str().unwrap());
        if want["extractor"] == "readability" {
            article_cases += 1;
            article_f1 += word_f1(&page.content, content);
            if page.extractor == "readability" && page.content == content && page.title == title {
                article_exact += 1;
            }
        } else if page.extractor != want["extractor"].as_str().unwrap() || page.content != content || page.title != title {
            failures.push(format!("{}: differs from the corpus extraction", case.name));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
    assert!(article_cases >= 20);
    assert!(article_exact * 100 >= article_cases * 55, "article exact {article_exact}/{article_cases}");
    assert!(article_f1 / article_cases as f64 >= 0.94, "article mean F1 {}", article_f1 / article_cases as f64);
}

fn url(text: &str) -> Url {
    Url::parse(text).unwrap()
}

#[test]
fn missing_href_and_src_make_no_link() {
    let body = "<main><p><a>plain</a> <img alt=\"x\"></p></main>";
    let page = extract_document(&url("https://e.com/d/p"), body, "text/html").unwrap();
    assert_eq!(page.content, "plain");
}

#[test]
fn public_policy_blocks_non_global_addresses() {
    let public = AddressPolicy::PublicOnly;
    for blocked in [
        "http://127.0.0.1/",
        "http://localhost/",
        "http://10.1.2.3/",
        "http://172.16.0.1/",
        "http://192.168.1.1/",
        "http://169.254.169.254/",
        "http://100.64.0.1/",
        "http://0.0.0.0/",
        "http://224.0.0.1/",
        "http://[::1]/",
        "http://[::]/",
        "http://[fe80::1]/",
        "http://[fc00::1]/",
        "http://[::ffff:127.0.0.1]/",
        "http://[::ffff:7f00:1]/",
        "http://[64:ff9b::7f00:1]/",
        "http://[2002:7f00:1::]/",
        "http://[2001:db8::1]/",
        "http://0x7f.1/",
        "http://2130706433/",
        "ftp://example.com/",
        "http://user:pw@example.com/",
    ] {
        assert!(public.check_url(&url(blocked)).is_err(), "{blocked}");
    }
    for allowed in ["http://93.184.216.34/", "https://example.com/x", "http://[2606:2800:220:1::1]/"] {
        assert!(public.check_url(&url(allowed)).is_ok(), "{allowed}");
    }
}

#[test]
fn loopback_policy_allows_only_loopback() {
    let local = AddressPolicy::LoopbackOnly;
    for allowed in ["http://127.0.0.1:8080/", "http://localhost/", "http://[::1]/"] {
        assert!(local.check_url(&url(allowed)).is_ok(), "{allowed}");
    }
    for blocked in ["http://example.com/", "http://10.0.0.1/", "http://127.0.0.1@evil.com/"] {
        assert!(local.check_url(&url(blocked)).is_err(), "{blocked}");
    }
}

mod pagination {
    use super::super::format::continuation;
    use super::super::format::paginate;

    #[test]
    fn windows_are_utf16_and_never_split_a_pair() {
        let text = "a\u{1F600}b";
        let first = paginate(text, 0, Some(2));
        assert_eq!((first.content.as_str(), first.end, first.next_start), ("a", 1, Some(1)));
        let rest = paginate(text, 1, Some(0));
        assert_eq!((rest.content.as_str(), rest.total_length, rest.has_more), ("\u{1F600}b", 4, false));
    }

    #[test]
    fn default_window_is_capped_and_marked() {
        let text = "x".repeat(60_000);
        let window = paginate(&text, 0, None);
        assert_eq!((window.end, window.capped), (48_000, true));
        assert!(continuation(&window).contains("startIndex:48000 for more"));
        let asked = paginate(&text, 0, Some(100));
        assert!(!asked.capped);
        assert!(continuation(&asked).starts_with("\n\n[chars 0-100 of 60000;"));
    }

    #[test]
    fn start_past_end_is_empty() {
        let window = paginate("abc", 9, None);
        assert_eq!((window.content.as_str(), window.has_more, window.next_start), ("", false, None));
    }
}

mod tools {
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use async_trait::async_trait;
    use mixdog_core_api::domain::common::AbsPath;
    use mixdog_core_api::domain::mock::MockApprovalGate;
    use mixdog_core_api::domain::mock::MockFileService;
    use mixdog_core_api::domain::mock::MockProcessManager;
    use mixdog_core_api::domain::mock::MockProgress;
    use mixdog_core_api::domain::tool::*;
    use mixdog_protocol::ThreadId;
    use mixdog_protocol::ToolCallId;
    use mixdog_protocol::TurnId;
    use serde_json::json;
    use tokio_util::sync::CancellationToken;
    use url::Url;
    use wiremock::Mock;
    use wiremock::MockServer;
    use wiremock::ResponseTemplate;
    use wiremock::matchers::header;
    use wiremock::matchers::method;
    use wiremock::matchers::path;

    use super::super::*;
    use super::AddressPolicy;

    fn text(outcome: &ToolOutcome) -> String {
        match outcome {
            Ok(output) => {
                output.parts.iter().filter_map(|part| if let ToolPart::Text(t) = part { Some(t.as_str()) } else { None }).collect::<Vec<_>>().join("\n")
            }
            Err(error) => error.message_for_model.clone(),
        }
    }

    fn html(body: &str) -> ResponseTemplate {
        ResponseTemplate::new(200).set_body_raw(body.as_bytes().to_vec(), "text/html; charset=utf-8")
    }

    async fn page(server: &MockServer, route: &str, body: &str) {
        Mock::given(method("GET")).and(path(route)).respond_with(html(body)).mount(server).await;
    }

    struct FakeRenderer;

    #[async_trait]
    impl PageRenderer for FakeRenderer {
        async fn render(&self, url: &Url, _budget: Duration) -> Result<StagePage, FetchError> {
            Ok(StagePage {
                url: url.to_string(),
                title: "Rendered".into(),
                content: "rendered body".into(),
                extractor: "puppeteer".into(),
                excerpt_json_len: 2,
                ..StagePage::default()
            })
        }
    }

    struct FakeSearch {
        calls: AtomicUsize,
        cancelled: AtomicUsize,
    }

    #[test]
    fn lookup_resolves_literals_through_the_shared_resolver_path() {
        let ips = super::super::gai::lookup("127.0.0.1").unwrap();
        assert_eq!(ips, vec![std::net::IpAddr::from([127, 0, 0, 1])]);
    }

    fn ctx(tool: &str, cancel: CancellationToken) -> ToolContext {
        let tokens = mixdog_rt::testing::tokens();
        ToolContext {
            call_id: ToolCallId::from("c"),
            thread_id: ThreadId::from("t"),
            turn_id: TurnId::from("r"),
            tool: tool.into(),
            cwd: AbsPath::new(std::env::temp_dir()).unwrap(),
            surface: SurfaceKind::Lead,
            cancel,
            deadline: None,
            progress: Arc::new(MockProgress::default()),
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
            approvals: Arc::new(MockApprovalGate::default()),
            files: Arc::new(MockFileService::default()),
            processes: Arc::new(MockProcessManager::default()),
            options: Default::default(),
            review: None,
        }
    }
    fn service(configure: impl FnOnce(&mut WebConfig)) -> Arc<WebService> {
        let mut config = WebConfig::new(
            "test",
            super::super::lanes::WebLanes { extract: mixdog_rt::testing::tokens().cpu_interactive, dns: mixdog_rt::testing::tokens().interactive_io },
        );
        config.public_policy = AddressPolicy::AnyForTest;
        configure(&mut config);
        WebService::new(config).unwrap()
    }
    async fn call(service: &Arc<WebService>, name: &str, args: serde_json::Value) -> ToolOutcome {
        let tool = service.tools().into_iter().find(|t| t.spec().name == name).unwrap();
        tool.call(&ctx(name, CancellationToken::new()), args).await
    }
    #[tokio::test]
    async fn web_fetch_extracts_titles_and_windows() {
        let server = MockServer::start().await;
        page(&server, "/p", "<title>Hello</title><main><h1>Hi</h1><p>Body text here.</p></main>").await;
        let web = service(|_| {});
        let out = call(&web, "web_fetch", json!({"url": format!("{}/p", server.uri())})).await;
        let shown = text(&out);
        assert!(shown.contains("title: Hello"), "{shown}");
        assert!(shown.ends_with("# Hi\n\nBody text here."), "{shown}");
        assert!(shown.contains("range=0.."), "{shown}");
        let windowed = call(&web, "web_fetch", json!({"url": format!("{}/p", server.uri()), "maxLength": 4})).await;
        assert!(text(&windowed).contains("startIndex:4 for more"), "{}", text(&windowed));
    }
    #[tokio::test]
    async fn identical_fetches_hit_the_cache() {
        let server = MockServer::start().await;
        Mock::given(path("/c")).respond_with(html("<main>cached</main>")).expect(1).mount(&server).await;
        let web = service(|_| {});
        let args = json!({"url": format!("{}/c", server.uri())});
        assert!(call(&web, "web_fetch", args.clone()).await.is_ok());
        assert!(call(&web, "web_fetch", args).await.is_ok());
    }

    #[tokio::test]
    async fn a_mixed_batch_retains_ordered_duplicate_slots_with_one_scrape_per_url() {
        let server = MockServer::start().await;
        Mock::given(path("/once")).respond_with(html("<main>same page</main>")).expect(1).mount(&server).await;
        Mock::given(path("/missing")).respond_with(ResponseTemplate::new(404)).expect(1).mount(&server).await;
        let web = service(|_| {});
        let url = format!("{}/once", server.uri());
        let missing = format!("{}/missing", server.uri());
        let out = call(&web, "web_fetch", json!({"url": [&url, &missing, &url]})).await;
        assert!(out.is_ok(), "partial failure batch must succeed: {out:?}");
        let shown = text(&out);
        let slots: Vec<_> = shown.split("\n\n---\n\n").collect();
        assert_eq!(slots.len(), 3);
        assert!(slots[0].starts_with("[web_fetch] 1/3 failed\n\n"));
        assert!(slots[0].ends_with("same page"));
        assert_eq!(slots[1], format!("[{missing}] HTTP_ERROR: HTTP 404"));
        assert!(slots[2].ends_with("same page"));
    }
    #[tokio::test]
    async fn public_policy_refuses_loopback_before_connecting() {
        let server = MockServer::start().await;
        Mock::given(path("/x")).respond_with(html("<main>secret</main>")).expect(0).mount(&server).await;
        let web = default_policy_web();
        let out = call(&web, "web_fetch", json!({"url": format!("{}/x", server.uri())})).await;
        let shown = text(&out);
        assert!(out.is_err());
        assert!(shown.contains("Error: Blocked request to private address: 127.0.0.1"), "{shown}");
    }
    #[tokio::test]
    async fn address_policy_block_is_nodes_plain_error_item() {
        let web = default_policy_web();
        let private = text(&call(&web, "web_fetch", json!({"url": "http://127.0.0.1:9/x"})).await);
        assert_eq!(private, "[http://127.0.0.1:9/x] Error: Blocked request to private address: 127.0.0.1");
        let userinfo = text(&call(&web, "web_fetch", json!({"url": "http://user:p@example.com/"})).await);
        assert_eq!(userinfo, "[http://user:p@example.com/] Error: Blocked URL with userinfo credentials: example.com");
    }
    #[tokio::test]
    async fn redirects_are_followed_and_bounded() {
        let server = MockServer::start().await;
        Mock::given(path("/a")).respond_with(ResponseTemplate::new(302).insert_header("location", "/b")).mount(&server).await;
        page(&server, "/b", "<main>landed</main>").await;
        Mock::given(path("/loop")).respond_with(ResponseTemplate::new(302).insert_header("location", "/loop")).mount(&server).await;
        let web = service(|_| {});
        let ok = text(&call(&web, "web_fetch", json!({"url": format!("{}/a", server.uri())})).await);
        assert!(ok.starts_with(&format!("{}/a → {}/b", server.uri(), server.uri())), "{ok}");
        let bad = text(&call(&web, "web_fetch", json!({"url": format!("{}/loop", server.uri())})).await);
        assert!(bad.contains("Too many redirects (max 5)"), "{bad}");
    }
    #[tokio::test]
    async fn cookies_live_for_one_fetch_chain() {
        let server = MockServer::start().await;
        Mock::given(path("/set"))
            .respond_with(ResponseTemplate::new(302).insert_header("set-cookie", "k=v; Path=/").insert_header("location", "/need"))
            .mount(&server)
            .await;
        Mock::given(path("/need")).and(header("cookie", "k=v")).respond_with(html("<main>has cookie</main>")).mount(&server).await;
        Mock::given(path("/need")).respond_with(ResponseTemplate::new(401)).mount(&server).await;
        let web = service(|_| {});
        let ok = text(&call(&web, "web_fetch", json!({"url": format!("{}/set", server.uri())})).await);
        assert!(ok.ends_with("has cookie"), "{ok}");
        let fresh = text(&call(&web, "web_fetch", json!({"url": format!("{}/need", server.uri())})).await);
        assert!(fresh.contains("LOGIN_REQUIRED"), "{fresh}");
    }
    #[tokio::test]
    async fn body_policies() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start().await;
        Mock::given(path("/img")).respond_with(ResponseTemplate::new(200).set_body_raw(vec![1u8, 2], "image/png")).mount(&server).await;
        Mock::given(path("/big")).respond_with(ResponseTemplate::new(200).set_body_raw(vec![b'a'; 10 * 1024 * 1024 + 1], "text/plain")).mount(&server).await;
        let web = service(|c| c.data_dir = Some(dir.path().to_path_buf()));
        let img_out = call(&web, "web_fetch", json!({"url": format!("{}/img", server.uri())})).await;
        assert!(img_out.is_ok(), "{img_out:?}");
        let img = text(&img_out);
        assert!(img.contains("Saved binary response (image/png, 2 bytes) to:"), "{img}");
        let big_out = call(&web, "web_fetch", json!({"url": format!("{}/big", server.uri())})).await;
        assert!(big_out.is_ok(), "{big_out:?}");
        let big = text(&big_out);
        assert!(big.contains("[response truncated at 10 MB]"), "{big}");
        assert!(big.contains("range=0..48000/10485760"), "{big}");
        assert!(big.contains(&"a".repeat(48_000)), "first window must be returned");
        assert!(big.encode_utf16().count() <= crate::fs::RESULT_INLINE_MAX, "a default window reaches the model whole, not as a preview");
    }
    #[tokio::test]
    async fn declared_charset_is_decoded() {
        let server = MockServer::start().await;
        let (bytes, _, _) = encoding_rs::EUC_KR.encode("<main><p>한국어 문서</p></main>");
        Mock::given(path("/k")).respond_with(ResponseTemplate::new(200).set_body_raw(bytes.into_owned(), "text/html; charset=euc-kr")).mount(&server).await;
        let web = service(|_| {});
        let out = text(&call(&web, "web_fetch", json!({"url": format!("{}/k", server.uri())})).await);
        assert!(out.ends_with("한국어 문서"), "{out}");
    }
    #[tokio::test]
    async fn meta_refresh_is_followed() {
        let server = MockServer::start().await;
        page(&server, "/stub", "<head><meta http-equiv=\"refresh\" content=\"0; url=/real\"></head><body>stub</body>").await;
        page(&server, "/real", "<main>the real page</main>").await;
        let web = service(|_| {});
        let out = text(&call(&web, "web_fetch", json!({"url": format!("{}/stub", server.uri())})).await);
        assert!(out.ends_with("the real page"), "{out}");
    }
    #[tokio::test]
    async fn transient_status_is_retried_once_and_traced() {
        let server = MockServer::start().await;
        Mock::given(path("/flaky")).respond_with(ResponseTemplate::new(503)).up_to_n_times(1).mount(&server).await;
        page(&server, "/flaky", "<main>second try</main>").await;
        let web = service(|_| {});
        let out = text(&call(&web, "web_fetch", json!({"url": format!("{}/flaky", server.uri())})).await);
        assert!(out.contains("attempts: http=HTTP_ERROR"), "{out}");
        assert!(out.contains("-> http=success"), "{out}");
        assert!(out.contains("failure: http [HTTP_ERROR] HTTP 503: HTTP 503"), "{out}");
        assert!(out.ends_with("second try"), "{out}");
    }
    #[tokio::test]
    async fn a_retry_after_no_clock_can_hold_neither_ends_the_fetch_nor_blocks_the_host() {
        let server = MockServer::start().await;
        for (route, wait) in [("/inf", "inf"), ("/huge", "1e30"), ("/far", "1e19")] {
            Mock::given(path(route)).respond_with(ResponseTemplate::new(503).insert_header("retry-after", wait)).up_to_n_times(1).mount(&server).await;
            page(&server, route, "<main>second try</main>").await;
        }
        let web = service(|_| {});
        for route in ["/inf", "/huge"] {
            let out = text(&call(&web, "web_fetch", json!({"url": format!("{}{route}", server.uri())})).await);
            assert!(out.ends_with("second try"), "{route}: {out}");
        }
        // A wait past the fetch's own budget is not waited for.
        let out = text(&call(&web, "web_fetch", json!({"url": format!("{}/far", server.uri())})).await);
        assert!(out.contains("HTTP_ERROR: HTTP 503"), "{out}");
    }
    #[tokio::test]
    async fn permanent_status_fails_without_retry() {
        let server = MockServer::start().await;
        Mock::given(path("/gone")).respond_with(ResponseTemplate::new(404)).expect(1).mount(&server).await;
        let web = service(|_| {});
        let out = call(&web, "web_fetch", json!({"url": format!("{}/gone", server.uri())})).await;
        let shown = text(&out);
        assert!(out.is_err());
        assert_eq!(shown, format!("[{}/gone] HTTP_ERROR: HTTP 404", server.uri()));
    }
    #[tokio::test]
    async fn blocked_page_falls_through_to_the_render_stage() {
        let server = MockServer::start().await;
        Mock::given(path("/wall")).respond_with(ResponseTemplate::new(403)).mount(&server).await;
        Mock::given(path("/limited")).respond_with(ResponseTemplate::new(404)).mount(&server).await;
        let web = service(|c| c.renderer = Some(Arc::new(FakeRenderer)));
        let out = text(&call(&web, "web_fetch", json!({"url": format!("{}/wall", server.uri())})).await);
        assert!(out.contains("title: Rendered") && out.ends_with("rendered body"), "{out}");
        assert!(out.contains("failure: http [HTTP_BLOCKED] HTTP 403"), "{out}");
        let missing = call(&web, "web_fetch", json!({"url": format!("{}/limited", server.uri())})).await;
        assert!(missing.is_err(), "a 404 is not rendered");
    }
    #[tokio::test]
    async fn invalid_urls_are_argument_errors() {
        let web = service(|_| {});
        for args in [json!({"url": "not a url"}), json!({"url": ["  "]}), json!({})] {
            let error = call(&web, "web_fetch", args).await.unwrap_err();
            assert!(matches!(error.code, ToolErrorCode::InvalidArgs { .. }));
        }
    }
    fn default_policy_web() -> Arc<WebService> {
        WebService::new(WebConfig::new(
            "test",
            super::super::lanes::WebLanes { extract: mixdog_rt::testing::tokens().cpu_interactive, dns: mixdog_rt::testing::tokens().interactive_io },
        ))
        .unwrap()
    }
    #[tokio::test]
    async fn local_fetch_returns_the_raw_body_of_a_loopback_target() {
        let server = MockServer::start().await;
        Mock::given(path("/t")).respond_with(ResponseTemplate::new(200).set_body_raw("local text", "text/plain")).mount(&server).await;
        let web = default_policy_web();
        let out = text(&call(&web, "local_fetch", json!({"url": format!("{}/t", server.uri())})).await);
        assert_eq!(out, format!("{}/t\n\nlocal text", server.uri()));
        let raw = "<html><body><h1>Hi</h1><script>var x = 1;</script></body></html>";
        page(&server, "/h", raw).await;
        let html = text(&call(&web, "local_fetch", json!({"url": format!("{}/h", server.uri())})).await);
        assert_eq!(html, format!("{}/h\n\n{raw}", server.uri()));
        // An empty body answers empty, as Node's raw text does, not as an unreadable page.
        Mock::given(path("/e")).respond_with(ResponseTemplate::new(200).set_body_raw("", "text/plain")).mount(&server).await;
        let empty = call(&web, "local_fetch", json!({"url": format!("{}/e", server.uri())})).await;
        assert_eq!(
            text(&empty),
            format!(
                "{}/e

",
                server.uri()
            )
        );
    }
    #[tokio::test]
    async fn local_fetch_refuses_a_remote_target() {
        let web = default_policy_web();
        let remote = text(&call(&web, "local_fetch", json!({"url": "http://example.com/"})).await);
        assert!(remote.contains("Blocked non-loopback local_fetch target: example.com"), "{remote}");
    }
    #[tokio::test]
    async fn local_fetch_refuses_a_batch_over_the_cap() {
        let web = default_policy_web();
        let many: Vec<String> = (0..9).map(|i| format!("http://127.0.0.1:1/{i}")).collect();
        let batch = text(&call(&web, "local_fetch", json!({"url": many})).await);
        assert!(batch.contains("fetch batch exceeds maximum of 8 URLs"), "{batch}");
    }
    #[tokio::test]
    async fn image_fetch_returns_bytes_and_stays_on_one_host() {
        let server = MockServer::start().await;
        Mock::given(path("/i.png")).respond_with(ResponseTemplate::new(200).set_body_raw(vec![7u8; 5], "image/png")).mount(&server).await;
        page(&server, "/not-image", "<main>x</main>").await;
        let hop = format!("http://localhost:{}/i.png", server.address().port());
        Mock::given(path("/away")).respond_with(ResponseTemplate::new(302).insert_header("location", hop.as_str())).mount(&server).await;
        let web = service(|_| {});
        let out = call(&web, "image_fetch", json!({"url": format!("{}/i.png", server.uri())})).await.unwrap();
        assert!(matches!(&out.parts[0], ToolPart::Text(t) if t.ends_with("(image/png, 5 bytes)")));
        assert!(matches!(&out.parts[1], ToolPart::Image { mime, data: ImageData::Bytes(b), .. } if mime == "image/png" && b.len() == 5));
        let wrong = text(&call(&web, "image_fetch", json!({"url": format!("{}/not-image", server.uri())})).await);
        assert!(wrong.contains("Blocked unsupported image content-type: text/html"), "{wrong}");
        let away = text(&call(&web, "image_fetch", json!({"url": format!("{}/away", server.uri())})).await);
        assert!(away.contains("cross-host redirect blocked"), "{away}");
    }

    #[tokio::test]
    async fn bounded_fetch_batches_deliver_successful_slots_on_both_sides_of_a_failure() {
        let server = MockServer::start().await;
        for (path_name, bytes) in [("/first", vec![1u8]), ("/last", vec![2u8])] {
            Mock::given(path(path_name)).respond_with(ResponseTemplate::new(200).set_body_raw(bytes, "image/png")).mount(&server).await;
        }
        for (path_name, body) in [("/first-text", "<p>first</p>"), ("/last-text", "<p>last</p>")] {
            page(&server, path_name, body).await;
        }
        Mock::given(path("/missing")).respond_with(ResponseTemplate::new(404)).mount(&server).await;
        let web = service(|_| {});
        let url = |path| format!("{}{path}", server.uri());
        for (name, first, last) in [("local_fetch", "/first-text", "/last-text"), ("image_fetch", "/first", "/last")] {
            let missing = url("/missing");
            let single = call(&web, name, json!({"url": &missing})).await.unwrap_err();
            assert!(matches!(single.code, ToolErrorCode::Failed { .. }));
            assert!(single.message_for_model.starts_with("Fetch failed: "));
            assert!(single.partial.is_none());
            let batch = call(&web, name, json!({"url": [url(first), &missing, url(last)]})).await.expect("partial batch must succeed");
            let parts = batch.parts;
            if name == "local_fetch" {
                assert!(matches!(parts.as_slice(), [ToolPart::Text(summary), ToolPart::Text(first), ToolPart::Text(error), ToolPart::Text(last)]
                    if summary == &format!("[{name}] 1/3 failed") && first.ends_with("<p>first</p>") && error.contains(missing.as_str()) && !error.contains('\n') && last.ends_with("<p>last</p>")));
            } else {
                assert!(
                    matches!(parts.as_slice(), [ToolPart::Text(summary), ToolPart::Text(first), ToolPart::Image { data: ImageData::Bytes(a), .. }, ToolPart::Text(error), ToolPart::Text(last), ToolPart::Image { data: ImageData::Bytes(b), .. }]
                    if summary == &format!("[{name}] 1/3 failed") && first.contains("/first") && a.as_slice() == [1] && error.contains(missing.as_str()) && !error.contains('\n') && last.contains("/last") && b.as_slice() == [2])
                );
            }
            let all_failed = call(&web, name, json!({"url": [&missing, &missing]})).await;
            assert!(all_failed.is_err(), "{name} all-failed batch must error");
        }
    }
    #[async_trait]
    impl NativeWebSearch for FakeSearch {
        async fn search(&self, request: NativeSearchRequest, cancel: CancellationToken) -> Result<NativeSearchResult, super::super::NativeSearchError> {
            use super::super::NativeSearchError::Failed;
            self.calls.fetch_add(1, Ordering::SeqCst);
            if request.query == "boom" {
                return Err(Failed("provider exploded".into()));
            }
            if request.query == "limited" {
                return Err(Failed(
                    r#"native web search failed: openai-oauth/gpt-5.4/web_search: 429 {"error":{"message":"Rate limit reached","type":"rate_limit"}}"#.into(),
                ));
            }
            let delay = if request.query == "slow" { 60_000 } else { 80 };
            tokio::select! {
                () = cancel.cancelled() => {
                    self.cancelled.fetch_add(1, Ordering::SeqCst);
                    Err(Failed("cancelled".into()))
                }
                () = mixdog_rt::time::sleep(Duration::from_millis(delay)) => Ok(NativeSearchResult {
                    provider: "fake".into(),
                    answer: format!("answer for {}", request.query),
                    citations: vec![
                        NativeSource { url: "https://a.example/1".into(), title: "First".into(), snippet: " snip  one ".into(), published_date: None },
                        NativeSource { url: "https://a.example/1".into(), title: "Dup".into(), ..NativeSource::default() },
                    ],
                    calls: vec![SearchCall { query: request.query.clone(), sources: vec![], urls: vec!["https://b.example/2".into()] }],
                    model: Some("fake-model".into()),
                    usage: Some(json!({ "input_tokens": 3 })),
                }),
            }
        }
    }
    fn searcher() -> (Arc<FakeSearch>, Arc<WebService>) {
        let fake = Arc::new(FakeSearch { calls: AtomicUsize::new(0), cancelled: AtomicUsize::new(0) });
        let web = service(|c| c.search = Some(fake.clone()));
        (fake, web)
    }
    #[tokio::test(start_paused = true)]
    async fn identical_searches_share_one_provider_call_and_cache() {
        let (fake, web) = searcher();
        let (a, b) = tokio::join!(call(&web, "web_search", json!({"query": "rust"})), call(&web, "web_search", json!({"query": " rust "})),);
        let first = text(&a);
        assert_eq!(first, text(&b));
        assert_eq!(first, "answer for rust\n\n1. First\n   https://a.example/1\n   snip one");
        call(&web, "web_search", json!({"query": "rust"})).await.unwrap();
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    }
    #[tokio::test(start_paused = true)]
    async fn last_waiter_leaving_cancels_the_provider_call() {
        let (fake, web) = searcher();
        let token = CancellationToken::new();
        let tool = web.tools().into_iter().find(|t| t.spec().name == "web_search").unwrap();
        let running = tokio::spawn({
            let token = token.clone();
            async move { tool.call(&ctx("web_search", token), json!({"query": "slow"})).await }
        });
        mixdog_rt::time::sleep(Duration::from_millis(100)).await;
        token.cancel();
        assert!(running.await.unwrap().is_err());
        mixdog_rt::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(fake.cancelled.load(Ordering::SeqCst), 1);
    }
    #[tokio::test(start_paused = true)]
    async fn batch_search_keeps_successes_and_reports_failures() {
        let (_, web) = searcher();
        let error = call(&web, "web_search", json!({"query": ["rust", "boom", "rust"]})).await.unwrap_err();
        assert!(error.message_for_model.starts_with("[web_search] 1/2 queries failed; successful results are retained.\n\n### Query: rust"));
        assert!(error.message_for_model.contains("### Query: boom\n\nWeb search failed: provider exploded"));
        assert!(error.partial.is_some());
    }

    #[tokio::test]
    async fn a_batch_with_no_successful_query_has_no_partial_output() {
        let (_, web) = searcher();
        let error = call(&web, "web_search", json!({"query": ["boom", "limited"]})).await.unwrap_err();
        assert!(error.message_for_model.starts_with("[web_search] 2/2 queries failed.\n\n"));
        assert!(error.message_for_model.contains("### Query: boom"));
        assert!(error.message_for_model.contains("### Query: limited"));
        assert!(error.partial.is_none());
    }
    /// `index.mjs:575,496`: Node fans out on the list as given and de-duplicates inside, so a list of the same query twice is one
    /// `### Query:` section, while a list of one has none.
    #[tokio::test(start_paused = true)]
    async fn a_list_of_one_query_twice_is_a_fanned_out_section() {
        let (_, web) = searcher();
        let twice = text(&call(&web, "web_search", json!({"query": ["rust", " rust "]})).await);
        assert!(twice.starts_with("### Query: rust\n\n"), "{twice}");
        assert!(!twice.contains("---"), "{twice}");
        let once = text(&call(&web, "web_search", json!({"query": ["rust"]})).await);
        assert!(!once.contains("### Query"), "{once}");
    }
    /// `Math.max(1, Number(process.env[name]) || default)`.
    #[test]
    fn the_env_limits_read_as_node_reads_them() {
        use super::super::tools::limit_from;
        assert_eq!(limit_from(None, 10), 10);
        assert_eq!(limit_from(Some(""), 10), 10);
        assert_eq!(limit_from(Some("abc"), 10), 10);
        assert_eq!(limit_from(Some("0"), 3), 3);
        assert_eq!(limit_from(Some("25"), 10), 25);
        assert_eq!(limit_from(Some("2.7"), 10), 2);
        assert_eq!(limit_from(Some("-4"), 10), 1);
    }
    /// Node's `toolFailure` words a provider's refusal as one reason (`web_search`, one query or a batch), not its status and body.
    #[tokio::test]
    async fn a_provider_refusal_is_presented_as_one_reason() {
        let (_, web) = searcher();
        let one = call(&web, "web_search", json!({"query": "limited"})).await.unwrap_err();
        assert_eq!(one.message_for_model, "Web search failed: Provider quota/rate limit hit.");
        let batch = call(&web, "web_search", json!({"query": ["rust", "limited"]})).await.unwrap_err();
        assert!(batch.message_for_model.contains("### Query: limited\n\nWeb search failed: Provider quota/rate limit hit."), "{}", batch.message_for_model);
    }
    #[tokio::test]
    async fn search_without_a_provider_is_unavailable() {
        let web = service(|_| {});
        let error = call(&web, "web_search", json!({"query": "x"})).await.unwrap_err();
        assert_eq!(error.message_for_model, "Web search failed: web search provider unavailable: open /websearch to choose a web search provider/model");
        assert!(matches!(error.code, ToolErrorCode::Unavailable { .. }));
        let bad = call(&web, "web_search", json!({"query": "x", "maxResults": 99})).await.unwrap_err();
        assert!(matches!(bad.code, ToolErrorCode::InvalidArgs { .. }));
    }
    #[test]
    fn tool_specs_match_the_published_surface() {
        let web = service(|_| {});
        let names: Vec<String> = web.tools().iter().map(|t| t.spec().name.clone()).collect();
        assert_eq!(names, ["web_search", "web_fetch", "local_fetch", "image_fetch"]);
        let local = web.tools().into_iter().find(|t| t.spec().name == "local_fetch").unwrap();
        assert_eq!(local.spec().annotations.open_world_hint, Some(false));
    }
    #[test]
    fn runtime_only_targets_are_public_false() {
        let web = service(|_| {});
        let hidden: Vec<(String, bool)> = web.tools().iter().map(|t| (t.spec().name.clone(), !t.spec().public)).collect();
        assert_eq!(
            hidden,
            [("web_search".to_string(), false), ("web_fetch".to_string(), false), ("local_fetch".to_string(), true), ("image_fetch".to_string(), true),]
        );
    }
    /// Every expected text is `JSON.stringify({ error: 'Invalid arguments', details: error.issues })`
    /// printed by Node 22 with zod 4.6 for the schema in `index.mjs`.
    fn union_missing(key: &str, other: &str) -> String {
        format!(
            r#"{{"error":"Invalid arguments","details":[{{"code":"invalid_union","errors":[[{{"expected":"string","code":"invalid_type","path":[],"message":"Invalid input: expected string, received {other}"}}],[{{"expected":"array","code":"invalid_type","path":[],"message":"Invalid input: expected array, received {other}"}}]],"path":["{key}"],"message":"Invalid input"}}]}}"#
        )
    }
    #[tokio::test]
    async fn fetch_invalid_arguments_match_nodes_zod_payload() {
        let web = service(|_| {});
        let fetch: Vec<(serde_json::Value, String)> = vec![
            (json!({}), union_missing("url", "undefined")),
            (json!({"url": []}), union_missing("url", "undefined")),
            (json!({"url": 5}), union_missing("url", "number")),
            (json!({"url": null}), union_missing("url", "null")),
            (json!({"url": {"a": 1}}), union_missing("url", "object")),
            (json!({"url": "not a url"}), r#"{"error":"Invalid arguments","details":[{"code":"invalid_format","format":"url","path":["url"],"message":"Invalid URL"}]}"#.into()),
            (json!({"url": ["x", "https://a.b"]}), r#"{"error":"Invalid arguments","details":[{"code":"invalid_format","format":"url","path":["url",0],"message":"Invalid URL"}]}"#.into()),
            (json!({"url": ["x", "y"]}), r#"{"error":"Invalid arguments","details":[{"code":"invalid_format","format":"url","path":["url",0],"message":"Invalid URL"},{"code":"invalid_format","format":"url","path":["url",1],"message":"Invalid URL"}]}"#.into()),
            (json!({"url": ["x", 3]}), r#"{"error":"Invalid arguments","details":[{"code":"invalid_union","errors":[[{"expected":"string","code":"invalid_type","path":[],"message":"Invalid input: expected string, received array"}],[{"code":"invalid_format","format":"url","path":[0],"message":"Invalid URL"},{"expected":"string","code":"invalid_type","path":[1],"message":"Invalid input: expected string, received number"}]],"path":["url"],"message":"Invalid input"}]}"#.into()),
            (json!({"url": [3]}), r#"{"error":"Invalid arguments","details":[{"code":"invalid_union","errors":[[{"expected":"string","code":"invalid_type","path":[],"message":"Invalid input: expected string, received array"}],[{"expected":"string","code":"invalid_type","path":[0],"message":"Invalid input: expected string, received number"}]],"path":["url"],"message":"Invalid input"}]}"#.into()),
            (json!({"url": "https://a.b", "startIndex": -1}), r#"{"error":"Invalid arguments","details":[{"origin":"number","code":"too_small","minimum":0,"inclusive":true,"path":["startIndex"],"message":"Too small: expected number to be >=0"}]}"#.into()),
            (json!({"url": "https://a.b", "startIndex": 1.5}), r#"{"error":"Invalid arguments","details":[{"expected":"int","format":"safeint","code":"invalid_type","path":["startIndex"],"message":"Invalid input: expected int, received number"}]}"#.into()),
            (json!({"url": "https://a.b", "startIndex": -1.5}), r#"{"error":"Invalid arguments","details":[{"expected":"int","format":"safeint","code":"invalid_type","path":["startIndex"],"message":"Invalid input: expected int, received number"}]}"#.into()),
            (json!({"url": "https://a.b", "startIndex": 1e300}), r#"{"error":"Invalid arguments","details":[{"code":"too_big","maximum":9007199254740991,"note":"Integers must be within the safe integer range.","origin":"int","inclusive":true,"path":["startIndex"],"message":"Too big: expected int to be <=9007199254740991"}]}"#.into()),
            (json!({"url": "https://a.b", "startIndex": -1e300}), r#"{"error":"Invalid arguments","details":[{"code":"too_small","minimum":-9007199254740991,"note":"Integers must be within the safe integer range.","origin":"int","inclusive":true,"path":["startIndex"],"message":"Too small: expected int to be >=-9007199254740991"},{"origin":"number","code":"too_small","minimum":0,"inclusive":true,"path":["startIndex"],"message":"Too small: expected number to be >=0"}]}"#.into()),
            (json!({"url": "https://a.b", "startIndex": null}), r#"{"error":"Invalid arguments","details":[{"expected":"number","code":"invalid_type","path":["startIndex"],"message":"Invalid input: expected number, received null"}]}"#.into()),
            (json!({"url": "https://a.b", "startIndex": true}), r#"{"error":"Invalid arguments","details":[{"expected":"number","code":"invalid_type","path":["startIndex"],"message":"Invalid input: expected number, received boolean"}]}"#.into()),
            (json!({"url": "https://a.b", "maxLength": "x"}), r#"{"error":"Invalid arguments","details":[{"expected":"number","code":"invalid_type","path":["maxLength"],"message":"Invalid input: expected number, received string"}]}"#.into()),
            (json!({"url": "https://a.b", "cwd": 3}), r#"{"error":"Invalid arguments","details":[{"expected":"string","code":"invalid_type","path":["cwd"],"message":"Invalid input: expected string, received number"}]}"#.into()),
            (json!([1]), r#"{"error":"Invalid arguments","details":[{"expected":"object","code":"invalid_type","path":[],"message":"Invalid input: expected object, received array"}]}"#.into()),
            (json!("x"), r#"{"error":"Invalid arguments","details":[{"expected":"object","code":"invalid_type","path":[],"message":"Invalid input: expected object, received string"}]}"#.into()),
        ];
        for (args, want) in fetch {
            for tool in ["web_fetch", "local_fetch", "image_fetch"] {
                let error = call(&web, tool, args.clone()).await.unwrap_err();
                assert_eq!(error.message_for_model, want, "{tool} {args}");
                assert!(matches!(error.code, ToolErrorCode::InvalidArgs { .. }));
            }
        }
    }
    #[tokio::test]
    async fn search_invalid_arguments_match_nodes_zod_payload() {
        let web = service(|_| {});
        let search: Vec<(serde_json::Value, String)> = vec![
            (json!({}), union_missing("query", "undefined")),
            (json!({"keywords": "  "}), union_missing("query", "undefined")),
            (json!({"keywords": 7}), union_missing("query", "number")),
            (json!({"keywords": []}), r#"{"error":"Invalid arguments","details":[{"origin":"array","code":"too_small","minimum":1,"inclusive":true,"path":["query"],"message":"Too small: expected array to have >=1 items"}]}"#.into()),
            (json!({"query": ["a", ""]}), r#"{"error":"Invalid arguments","details":[{"origin":"string","code":"too_small","minimum":1,"inclusive":true,"path":["query",1],"message":"Too small: expected string to have >=1 characters"}]}"#.into()),
            (json!({"keywords": [1, ""]}), r#"{"error":"Invalid arguments","details":[{"code":"invalid_union","errors":[[{"expected":"string","code":"invalid_type","path":[],"message":"Invalid input: expected string, received array"}],[{"expected":"string","code":"invalid_type","path":[0],"message":"Invalid input: expected string, received number"},{"origin":"string","code":"too_small","minimum":1,"inclusive":true,"path":[1],"message":"Too small: expected string to have >=1 characters"}]],"path":["query"],"message":"Invalid input"}]}"#.into()),
            (json!({"keywords": [[]]}), r#"{"error":"Invalid arguments","details":[{"code":"invalid_union","errors":[[{"expected":"string","code":"invalid_type","path":[],"message":"Invalid input: expected string, received array"}],[{"expected":"string","code":"invalid_type","path":[0],"message":"Invalid input: expected string, received array"},{"origin":"array","code":"too_small","minimum":1,"inclusive":true,"path":[0],"message":"Too small: expected array to have >=1 items"}]],"path":["query"],"message":"Invalid input"}]}"#.into()),
            (json!({"keywords": "a", "maxResults": 0}), r#"{"error":"Invalid arguments","details":[{"origin":"number","code":"too_small","minimum":1,"inclusive":true,"path":["maxResults"],"message":"Too small: expected number to be >=1"}]}"#.into()),
            (json!({"keywords": "a", "maxResults": 21}), r#"{"error":"Invalid arguments","details":[{"origin":"number","code":"too_big","maximum":20,"inclusive":true,"path":["maxResults"],"message":"Too big: expected number to be <=20"}]}"#.into()),
            (json!({"keywords": "a", "maxResults": 1e300}), r#"{"error":"Invalid arguments","details":[{"code":"too_big","maximum":9007199254740991,"note":"Integers must be within the safe integer range.","origin":"int","inclusive":true,"path":["maxResults"],"message":"Too big: expected int to be <=9007199254740991"},{"origin":"number","code":"too_big","maximum":20,"inclusive":true,"path":["maxResults"],"message":"Too big: expected number to be <=20"}]}"#.into()),
            (json!({"keywords": "a", "contextSize": "x"}), r#"{"error":"Invalid arguments","details":[{"code":"invalid_value","values":["low","medium","high"],"path":["contextSize"],"message":"Invalid option: expected one of \"low\"|\"medium\"|\"high\""}]}"#.into()),
            (json!({"keywords": "a", "site": 3}), r#"{"error":"Invalid arguments","details":[{"expected":"string","code":"invalid_type","path":["site"],"message":"Invalid input: expected string, received number"}]}"#.into()),
            (json!({"keywords": "a", "locale": 3}), r#"{"error":"Invalid arguments","details":[{"code":"invalid_union","errors":[[{"expected":"string","code":"invalid_type","path":[],"message":"Invalid input: expected string, received number"}],[{"expected":"object","code":"invalid_type","path":[],"message":"Invalid input: expected object, received number"}]],"path":["locale"],"message":"Invalid input"}]}"#.into()),
            (json!({"keywords": "a", "locale": {"country": 3}}), r#"{"error":"Invalid arguments","details":[{"code":"invalid_union","errors":[[{"expected":"string","code":"invalid_type","path":[],"message":"Invalid input: expected string, received object"}],[{"expected":"string","code":"invalid_type","path":["country"],"message":"Invalid input: expected string, received number"}]],"path":["locale"],"message":"Invalid input"}]}"#.into()),
            (json!({"keywords": "a", "site": 3, "maxResults": 0}), r#"{"error":"Invalid arguments","details":[{"expected":"string","code":"invalid_type","path":["site"],"message":"Invalid input: expected string, received number"},{"origin":"number","code":"too_small","minimum":1,"inclusive":true,"path":["maxResults"],"message":"Too small: expected number to be >=1"}]}"#.into()),
        ];
        for (args, want) in search {
            let error = call(&web, "web_search", args.clone()).await.unwrap_err();
            assert_eq!(error.message_for_model, want, "{args}");
        }
    }
    #[tokio::test]
    async fn a_file_pattern_is_not_a_web_search_query() {
        let web = service(|_| {});
        let pattern = call(&web, "web_search", json!({"pattern": "*.rs"})).await.unwrap_err();
        assert_eq!(pattern.message_for_model, "Error: web search requires query; use glob(pattern=...) for file paths.");
    }
    fn cache_file(dir: &std::path::Path) -> crate::web::cache::CacheFile {
        crate::web::cache::CacheFile { path: dir.join("cache.local.json"), lane: mixdog_rt::testing::tokens().maintenance_io }
    }
    #[tokio::test]
    async fn caches_persist_in_nodes_file_shape_and_load_at_start() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start().await;
        Mock::given(path("/p")).respond_with(html("<main>persisted body</main>")).expect(1).mount(&server).await;
        let url = format!("{}/p", server.uri());
        let first = service(|c| c.cache_file = Some(cache_file(dir.path())));
        assert!(call(&first, "web_fetch", json!({"url": url})).await.is_ok());
        // `web_fetch` writes the file before it answers, as Node's `flushCacheState` does.
        let stored: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.path().join("cache.local.json")).unwrap()).unwrap();
        let key = super::super::cache::node_cache_key("fetch:url", &json!({"url": url, "version": "document-pipeline-v3"}));
        let entry = &stored["entries"][key.as_str()];
        assert_eq!(entry["payload"]["tool"], "web_fetch");
        assert_eq!(entry["payload"]["content"], "persisted body");
        assert_eq!(entry["expiresAt"].as_u64().unwrap() - entry["cachedAt"].as_u64().unwrap(), 3_600_000);
        assert_eq!(stored["entries"].as_object().unwrap().len(), 1);
        assert!(stored["__approxBytes"].as_i64().unwrap() > 0);
        // A new service reads the file: the origin is not contacted again (`expect(1)` above).
        let second = service(|c| c.cache_file = Some(cache_file(dir.path())));
        let shown = text(&call(&second, "web_fetch", json!({"url": url})).await);
        assert!(shown.ends_with("persisted body"), "{shown}");
    }
    #[tokio::test]
    async fn expired_and_oversized_entries_are_dropped_at_load() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cache.local.json");
        let entry = |at: u64, expires: u64| json!({"cachedAt": at, "expiresAt": expires, "payload": {"tool": "web_fetch"}});
        let mut entries = serde_json::Map::new();
        entries.insert("fetch:url:old".into(), entry(1, 2));
        for n in 0..502u64 {
            entries.insert(format!("fetch:url:k{n}"), entry(1000 + n, 99_999_999_999_999));
        }
        std::fs::write(&file, json!({"entries": entries}).to_string()).unwrap();
        let cache = Arc::new(super::super::cache::NodeCache::new(Some(cache_file(dir.path()))));
        assert!(cache.get("fetch:url:old").await.is_none());
        // 502 live entries exceed Node's 500; the two oldest `cachedAt` went.
        assert!(cache.get("fetch:url:k0").await.is_none() && cache.get("fetch:url:k1").await.is_none());
        assert!(cache.get("fetch:url:k2").await.is_some() && cache.get("fetch:url:k501").await.is_some());
    }
    #[test]
    fn name_lookup_failures_are_classified_as_nodes_resolver_codes() {
        use super::super::error::FetchKind;
        use super::super::gai::LookupError;
        use super::super::gai::classify;
        use super::super::ssrf::lookup_failure;
        let failure = |code: i32| lookup_failure("h.example", LookupError { kind: classify(code), code });
        // The `getaddrinfo` result codes of the platform: EAI_NONAME / EAI_NODATA are ENOTFOUND / ENODATA,
        // EAI_AGAIN is retried, anything else is a plain network error.
        #[cfg(unix)]
        let (not_found, again, other) = {
            #[allow(unused_mut)]
            let mut not_found = vec![libc::EAI_NONAME];
            #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
            not_found.push(libc::EAI_NODATA);
            (not_found, libc::EAI_AGAIN, libc::EAI_FAIL)
        };
        #[cfg(windows)]
        let (not_found, again, other) = (vec![11001, 11004], 11002, 11003);
        for code in not_found {
            let error = failure(code);
            assert_eq!((error.kind, error.message.as_str()), (FetchKind::Policy, "DNS returned no addresses for h.example"));
        }
        let again = failure(again);
        assert_eq!(again.kind, FetchKind::NetworkTransient);
        assert_eq!(again.message, "fetch failed: getaddrinfo EAI_AGAIN h.example");
        assert_eq!(failure(other).kind, FetchKind::Network);
    }

    struct CountingRenderer(Arc<AtomicUsize>);

    #[async_trait]
    impl PageRenderer for CountingRenderer {
        async fn render(&self, url: &Url, _budget: Duration) -> Result<StagePage, FetchError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(StagePage { url: url.to_string(), content: "rendered".into(), extractor: "puppeteer".into(), ..StagePage::default() })
        }
    }

    #[tokio::test]
    async fn cloudflare_challenge_skips_browser_render_and_names_browser_tool() {
        let server = MockServer::start().await;
        Mock::given(path("/cf")).respond_with(ResponseTemplate::new(403).insert_header("cf-mitigated", "challenge")).expect(1).mount(&server).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let web = service(|c| c.renderer = Some(Arc::new(CountingRenderer(calls.clone()))));
        let url = format!("{}/cf", server.uri());
        let out = call(&web, "web_fetch", json!({"url": &url})).await;
        assert!(out.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let shown = text(&out);
        assert!(!shown.contains('\n'), "error must be one line: {shown}");
        assert!(shown.contains("BLOCKED_CONTENT") && shown.contains("browser"), "{shown}");
    }

    #[tokio::test]
    async fn pdf_response_is_saved_to_session_storage() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start().await;
        let pdf_bytes = b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n".to_vec();
        Mock::given(path("/paper.pdf")).respond_with(ResponseTemplate::new(200).set_body_raw(pdf_bytes.clone(), "application/pdf")).mount(&server).await;
        let web = service(|c| c.data_dir = Some(dir.path().to_path_buf()));
        let out = call(&web, "web_fetch", json!({"url": format!("{}/paper.pdf", server.uri())})).await;
        assert!(out.is_ok(), "{out:?}");
        let shown = text(&out);
        let prefix = format!("Saved binary response (application/pdf, {} bytes) to: ", pdf_bytes.len());
        let saved_line = shown.lines().find(|line| line.starts_with(&prefix)).unwrap_or_else(|| panic!("missing saved path line: {shown}"));
        let saved_path = std::path::Path::new(&saved_line[prefix.len()..]);
        assert_eq!(saved_path.extension().and_then(|e| e.to_str()), Some("pdf"));
        assert_eq!(std::fs::read(saved_path).unwrap(), pdf_bytes);
        assert!(shown.contains("read tool") && shown.contains("office tool"), "{shown}");
    }

    #[tokio::test]
    async fn a_saved_hangul_response_names_the_tool_that_reads_it() {
        let dir = tempfile::tempdir().unwrap();
        let server = MockServer::start().await;
        for (route, mime) in [("/a", "application/x-hwp"), ("/b", "application/vnd.hancom.hwpx")] {
            let answer = ResponseTemplate::new(200).set_body_raw(b"\xd0\xcf\x11\xe0\0\0".to_vec(), mime);
            Mock::given(path(route)).respond_with(answer).mount(&server).await;
        }
        let web = service(|c| c.data_dir = Some(dir.path().to_path_buf()));
        for (route, extension) in [("/a", ".hwp\n"), ("/b", ".hwpx\n")] {
            let shown = text(&call(&web, "web_fetch", json!({"url": format!("{}{route}", server.uri())})).await);
            assert!(shown.contains(extension) && shown.contains("Use the office tool to inspect this document."), "{shown}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn web_search_schema_and_ignored_context_size_cache_key() {
        let (fake, web) = searcher();
        let spec = web.tools().into_iter().find(|t| t.spec().name == "web_search").unwrap().spec().clone();
        let props = &spec.input_schema["properties"];
        let locale_branches = props["locale"]["anyOf"].as_array().expect("locale must document object form");
        assert!(locale_branches.iter().any(|b| b["type"] == "object" && b["properties"]["country"].is_object()));
        assert!(props["contextSize"]["description"].as_str().unwrap().contains("OpenAI"));
        assert!(props["site"]["description"].as_str().unwrap().contains("OR"));
        call(&web, "web_search", json!({"query": "rust", "contextSize": "low"})).await.unwrap();
        call(&web, "web_search", json!({"query": "rust", "contextSize": "high"})).await.unwrap();
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1, "ignored contextSize must not miss cache");
    }

    #[tokio::test]
    async fn redirect_and_target_in_one_batch_deduplicate_fetch_and_label_redirect() {
        let server = MockServer::start().await;
        Mock::given(path("/from")).respond_with(ResponseTemplate::new(302).insert_header("location", "/target")).expect(1).mount(&server).await;
        Mock::given(path("/target")).respond_with(html("<main>target body</main>")).expect(1).mount(&server).await;
        let web = service(|_| {});
        let from = format!("{}/from", server.uri());
        let target = format!("{}/target", server.uri());
        let out = call(&web, "web_fetch", json!({"url": [&from, &target]})).await;
        assert!(out.is_ok(), "{out:?}");
        let shown = text(&out);
        let slots: Vec<_> = shown.split("\n\n---\n\n").collect();
        assert_eq!(slots.len(), 2);
        assert!(slots[0].starts_with(&format!("{from} → {target} (")), "{}", slots[0]);
        assert!(slots[1].starts_with(&format!("{target} (")), "{}", slots[1]);
        assert!(slots[0].ends_with("target body") && slots[1].ends_with("target body"));
    }

    #[tokio::test]
    async fn fetch_errors_are_single_line_and_all_failed_batch_errors() {
        let server = MockServer::start().await;
        page(&server, "/ok", "<main>good</main>").await;
        Mock::given(path("/err1")).respond_with(ResponseTemplate::new(404)).mount(&server).await;
        Mock::given(path("/err2")).respond_with(ResponseTemplate::new(410)).mount(&server).await;
        let web = service(|_| {});
        let ok = format!("{}/ok", server.uri());
        let err1 = format!("{}/err1", server.uri());
        let err2 = format!("{}/err2", server.uri());
        let mixed = call(&web, "web_fetch", json!({"url": [&ok, &err1]})).await;
        assert!(mixed.is_ok(), "partial failure batch must return Ok: {mixed:?}");
        let mixed_text = text(&mixed);
        assert!(mixed_text.starts_with("[web_fetch] 1/2 failed\n\n"), "{mixed_text}");
        let slots: Vec<_> = mixed_text.split("\n\n---\n\n").collect();
        assert_eq!(slots[1], format!("[{err1}] HTTP_ERROR: HTTP 404"));
        let all_bad = call(&web, "web_fetch", json!({"url": [&err1, &err2]})).await;
        assert!(all_bad.is_err(), "all-failed batch must return Err");
        let all_text = text(&all_bad);
        let bad_slots: Vec<_> = all_text.split("\n\n---\n\n").collect();
        assert_eq!(bad_slots, [format!("[{err1}] HTTP_ERROR: HTTP 404"), format!("[{err2}] HTTP_ERROR: HTTP 410")]);
    }

    #[tokio::test]
    async fn fetch_footer_drops_env_var_and_bytes_and_search_errors_name_query() {
        let server = MockServer::start().await;
        page(&server, "/ko", "<main>한글</main>").await;
        let web = service(|_| {});
        let urls: Vec<String> = (0..11).map(|i| format!("{}/ko?i={i}", server.uri())).collect();
        let out = call(&web, "web_fetch", json!({"url": urls})).await;
        assert!(out.is_ok(), "{out:?}");
        let shown = text(&out);
        assert!(shown.starts_with("[fetched first 10 of 11 URLs; call web_fetch again for the rest]\n\n"), "{shown}");
        assert!(!shown.contains("FETCH_URL_CAP"), "{shown}");
        let header = shown.lines().nth(2).unwrap_or_default();
        assert!(header.contains("(range=0..2/2)") && !header.contains("bytes"), "{header}");
        let bad_search = call(&web, "web_search", json!({})).await.unwrap_err();
        assert!(bad_search.message_for_model.contains(r#""path":["query"]"#), "{}", bad_search.message_for_model);
        assert!(!bad_search.message_for_model.contains("keywords"), "{}", bad_search.message_for_model);
    }
}

mod page_entry_parity {
    use url::Url;

    use super::super::cache::node_entry_size;
    use super::super::extract::extract_document;
    use super::super::http::Redirect;
    use super::super::pipeline::Page;
    use super::super::tools::excerpt_size_gap;
    use super::super::tools::page_payload;

    fn page_entry_size(page: &Page, requested_url: &str) -> usize {
        node_entry_size(&page_payload(page, requested_url), std::time::Duration::from_secs(3600)) + excerpt_size_gap(page)
    }

    fn page(excerpt_source: &str, redirects: Option<Vec<Redirect>>) -> Page {
        let url = Url::parse("https://a.example/doc.txt").unwrap();
        let extracted = extract_document(&url, excerpt_source, "text/plain").unwrap();
        Page {
            url: url.to_string(),
            title: String::new(),
            content: extracted.content,
            extractor: extracted.extractor.to_string(),
            format: extracted.format.to_string(),
            content_type: extracted.content_type,
            excerpt: extracted.excerpt,
            excerpt_json_len: extracted.excerpt_json_len,
            redirects,
            truncated: false,
            has_cookies: false,
            binary: None,
            failures: Vec::new(),
            attempts: Vec::new(),
        }
    }

    #[test]
    fn redirects_are_carried_in_node_order_and_an_empty_list_too() {
        let hops = vec![
            Redirect { url: "https://a.example/".into(), status: Some(301), location: "https://b.example/".into() },
            Redirect { url: "https://b.example/".into(), status: None, location: "https://c.example/".into() },
        ];
        let with = mixdog_js::json_stringify(&page_payload(&page("hello", Some(hops)), "https://a.example/"));
        assert!(with.contains(r#""httpStatus":200,"redirects":[{"url":"https://a.example/","status":301,"location":"https://b.example/"},{"url":"https://b.example/","location":"https://c.example/","status":"meta-refresh"}],"requestedUrl""#), "{with}");
        let empty = mixdog_js::json_stringify(&page_payload(&page("hello", Some(Vec::new())), "https://a.example/"));
        assert!(empty.contains(r#""httpStatus":200,"redirects":[],"requestedUrl""#), "{empty}");
        let browser = mixdog_js::json_stringify(&page_payload(&page("hello", None), "https://a.example/"));
        assert!(!browser.contains("redirects"), "{browser}");
        assert!(page_entry_size(&page("hello", Some(Vec::new())), "https://a.example/") > page_entry_size(&page("hello", None), "https://a.example/"));
    }

    #[test]
    fn an_excerpt_cut_in_a_surrogate_pair_is_sized_like_node() {
        let source = format!("{}😀tail", "a".repeat(239));
        // Node: JSON.stringify({ excerpt: source.slice(0, 240) }).length === 259 (a lone \ud83d is 6 units).
        assert_eq!(mixdog_js::json_cut_utf16_len(&source, 240) + "{\"excerpt\":}".len(), 259);
        let cut = page(&source, Some(Vec::new()));
        assert_eq!(cut.excerpt_json_len, 247);
        // The visible excerpt still shows U+FFFD (1 unit): the size gains the five units.
        let whole = page(&format!("{}x", "a".repeat(239)), Some(Vec::new()));
        let gap = page_entry_size(&cut, "u") as i64 - page_entry_size(&whole, "u") as i64;
        // `whole`'s excerpt is 240 plain units (242 serialized); `cut`'s is 247: five more, plus the longer body.
        let body = |p: &Page| p.content.encode_utf16().count() as i64;
        assert_eq!(gap, body(&cut) - body(&whole) + 5);
    }
}

/// Values below were produced by Node 22 (`JSON.stringify`, `crypto`, `trim`, `/\s+/g`).
mod search_semantics {
    use std::time::Duration;

    use serde_json::json;

    use super::super::cache::node_entry_size;
    use super::super::search::NativeSearchResult;
    use super::super::search::SearchArgs;
    use super::super::search::SearchHit;
    use super::super::search::SearchPayload;
    use super::super::search::build_prompt;
    use super::super::search::cache_key;
    use super::super::search::collapse;
    use super::super::search::format_results;
    use super::super::search::node_payload;
    use super::super::search::normalize_for_site;

    fn args(query: &str, site: Option<&str>) -> SearchArgs {
        SearchArgs { query: query.into(), listed: false, site: site.map(str::to_string), locale: None, context_size: "low".into(), max_results: 10 }
    }

    fn normalize(result: NativeSearchResult, max_results: usize) -> SearchPayload {
        normalize_for_site(result, None, max_results)
    }

    #[test]
    fn whitespace_follows_javascript_not_rust() {
        // U+0085 is not JS whitespace; U+00A0 and U+FEFF are.
        assert_eq!(collapse("a\u{85}b\u{a0}c\u{feff}d  e"), "a\u{85}b c d e");
        let found = NativeSearchResult { answer: "\u{85}x\u{feff}\u{a0}".into(), ..NativeSearchResult::default() };
        assert_eq!(normalize(found, 5).answer, "\u{85}x");
    }

    #[test]
    fn cache_keys_cannot_collide_across_fields() {
        let a = cache_key(&args("q\0s", Some("t")));
        let b = cache_key(&args("q", Some("s\0t")));
        assert_ne!(a, b);
        assert_eq!(a, "web_search:c35b8ddb6061776b27a7a925cabe6cf12c723919f1306c073ab679b0149d5670");
        assert_eq!(b, "web_search:256be9b82ed1c531cec5a9a717e332beecd4978d2030cacc4ebad3ffbfc3ffe4");
    }

    #[test]
    fn entry_size_counts_dates_warnings_and_usage_like_node() {
        let payload = SearchPayload {
            provider: "fake".into(),
            answer: "ans".into(),
            results: vec![SearchHit {
                title: "T".into(),
                url: "https://a.example/1".into(),
                snippet: "s".into(),
                from_call: false,
                published_date: Some("2024-01-02".into()),
            }],
            warnings: vec!["w".into()],
            model: Some("m".into()),
            usage: Some(json!({ "a": 1 })),
        };
        let node = node_payload(&payload, &args("rust", None), 7);
        assert_eq!(
            mixdog_js::json_stringify(&node),
            r#"{"tool":"web_search","provider":"fake","response":{"usedProvider":"fake","query":"rust","rawQuery":"rust","answer":"ans","model":"m","durationMs":7,"usage":{"a":1},"results":[{"title":"T","url":"https://a.example/1","snippet":"s","source":"citation","provider":"native-web-search","publishedDate":"2024-01-02"}],"warnings":["w"],"site":null,"locale":null}}"#
        );
        // Node: JSON.stringify({ cachedAt, expiresAt, payload }).length with 13-digit stamps.
        assert_eq!(node_entry_size(&node, Duration::from_secs(30 * 60)), 419);
    }

    #[test]
    fn a_not_found_title_is_dropped_before_formatting() {
        let hit = |title: &str, url: &str| SearchHit { title: title.into(), url: url.into(), snippet: "gone".into(), from_call: false, published_date: None };
        let payload = SearchPayload {
            provider: "fake".into(),
            answer: String::new(),
            results: vec![
                hit(" Page Not Found ", "https://a.example/1"),
                hit("Error 404 - the page was Not Found", "https://a.example/2"),
                hit("Pagenotfound guide", "https://a.example/3"),
                hit("Not found: 404", "https://a.example/4"),
            ],
            warnings: Vec::new(),
            model: None,
            usage: None,
        };
        assert_eq!(format_results(&payload), "1. Pagenotfound guide\n   https://a.example/3\n   gone\n\n2. Not found: 404\n   https://a.example/4\n   gone");
    }

    #[test]
    fn bare_sources_dropped_with_answer_and_kept_without() {
        let cited =
            SearchHit { title: "Cited A".into(), url: "https://a.example/1".into(), snippet: "summary of A".into(), from_call: false, published_date: None };
        let bare = SearchHit {
            title: "https://b.example/2".into(),
            url: "https://b.example/2".into(),
            snippet: String::new(),
            from_call: false,
            published_date: None,
        };
        let with_answer = SearchPayload {
            provider: "xai".into(),
            answer: "Answer citing A.".into(),
            results: vec![cited.clone(), bare.clone()],
            warnings: Vec::new(),
            model: None,
            usage: None,
        };
        let rendered = format_results(&with_answer);
        assert!(rendered.contains("https://a.example/1") && !rendered.contains("https://b.example/2"), "{rendered}");
        let empty_answer = SearchPayload { provider: "xai".into(), answer: String::new(), results: vec![bare], warnings: Vec::new(), model: None, usage: None };
        assert_eq!(format_results(&empty_answer), "1. https://b.example/2");
    }

    #[test]
    fn the_search_request_states_the_current_date() {
        let args = SearchArgs { query: "q".into(), listed: false, site: None, locale: None, context_size: String::new(), max_results: 5 };
        let prompt = build_prompt(&args, chrono::NaiveDate::from_ymd_opt(2026, 12, 19).unwrap());
        assert!(prompt.starts_with("Perform a concise web research task for Mixdog web search.\nCurrent date: 2026-12-19\n\nQuery: q\n"), "{prompt}");
    }
}
