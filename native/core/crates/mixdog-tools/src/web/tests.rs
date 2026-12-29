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
    async fn the_addresses_of_a_call_share_one_result() {
        let server = MockServer::start().await;
        for (route, letter) in [("/a", "a"), ("/b", "b"), ("/c", "c")] {
            page(&server, route, &letter.repeat(100_000)).await;
        }
        page(&server, "/wide", &format!("x{}", "😀".repeat(50_000))).await;
        page(&server, "/short", "just this").await;
        Mock::given(path("/gone")).respond_with(ResponseTemplate::new(404)).mount(&server).await;
        let web = service(|_| {});
        let url = |route: &str| format!("{}{route}", server.uri());
        let routes = ["/a", "/short", "/gone", "/b", "/wide", "/c"];
        for name in ["web_fetch", "local_fetch"] {
            for length in [None, Some(40_000)] {
                let mut args = json!({"url": routes.map(url)});
                if let Some(length) = length {
                    args["maxLength"] = json!(length);
                }
                let out = call(&web, name, args).await;
                assert!(out.is_ok(), "{out:?}");
                let shown = text(&out);
                let held = shown.encode_utf16().count();
                assert!((48_000..=crate::fs::RESULT_INLINE_MAX).contains(&held), "{name}: {held}");
                assert!(shown.contains("just this") && shown.contains("404"), "a short page and a failure stand whole");
                let parts = ["a", "b", "c"].map(|letter| shown.matches(letter).count());
                assert!(parts.iter().all(|part| (11_000..13_000).contains(part)), "{name}: {parts:?}");
                assert_eq!(shown.matches("; fetch this URL alone with startIndex:").count(), 4, "{name}");
                assert!(!shown.contains('\u{fffd}'));
            }
        }
        let next: u64 = {
            let shown = text(&call(&web, "web_fetch", json!({"url": [url("/a"), url("/b")]})).await);
            shown.split_once("startIndex:").unwrap().1.split(' ').next().unwrap().parse().unwrap()
        };
        let rest = text(&call(&web, "web_fetch", json!({"url": url("/a"), "startIndex": next})).await);
        assert!(rest.contains(&format!("range={next}..{}/100000", next + 48_000)), "the named place goes on where the part ended");
        let whole = text(&call(&web, "web_fetch", json!({"url": [url("/a"), url("/b")], "maxLength": 0})).await);
        assert!(whole.len() > 200_000, "0 stays unlimited");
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

    #[test]
    fn runtime_only_targets_are_public_false() {
        let web = service(|_| {});
        let hidden: Vec<(String, bool)> = web.tools().iter().map(|t| (t.spec().name.clone(), !t.spec().public)).collect();
        assert_eq!(
            hidden,
            [("web_search".to_string(), false), ("web_fetch".to_string(), false), ("local_fetch".to_string(), true), ("image_fetch".to_string(), true),]
        );
        let local = web.tools().into_iter().find(|t| t.spec().name == "local_fetch").unwrap();
        assert_eq!(local.spec().annotations.open_world_hint, Some(false));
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
}

/// Values below were produced by Node 22 (`JSON.stringify`, `crypto`, `trim`, `/\s+/g`).
mod search_semantics {
    use super::super::search::SearchArgs;
    use super::super::search::cache_key;

    fn args(query: &str, site: Option<&str>) -> SearchArgs {
        SearchArgs { query: query.into(), listed: false, site: site.map(str::to_string), locale: None, context_size: "low".into(), max_results: 10 }
    }

    #[test]
    fn cache_keys_cannot_collide_across_fields() {
        let a = cache_key(&args("q\0s", Some("t")));
        let b = cache_key(&args("q", Some("s\0t")));
        assert_ne!(a, b);
        assert_eq!(a, "web_search:c35b8ddb6061776b27a7a925cabe6cf12c723919f1306c073ab679b0149d5670");
        assert_eq!(b, "web_search:256be9b82ed1c531cec5a9a717e332beecd4978d2030cacc4ebad3ffbfc3ffe4");
    }
}
