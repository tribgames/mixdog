//! The public pages: `/app`, `/app/latest.json`, `/connect`, the update-your-PC page, and the pairing CSS they share.

use mixdog_fsio::Unlaned;
use mixdog_relay::logline::Stream;
use mixdog_relay::pages::app::{ANDROID_FALLBACK_URL, AppPages, read_android_url};
use mixdog_relay::pages::update_pc::{render_update_pc_page, update_pc_page};
use mixdog_relay::pages::{PageReply, PageRequest};
use serde_json::Value;

const RELEASE_URL: &str = "https://github.com/tribgames/mixdog/releases/download/mobile-v0.1.13/Mixdog-0.1.13.apk";
const ANDROID_AGENT: &str = "Mozilla/5.0 (Linux; Android 14; Pixel 8)";

fn request<'a>(method: &'a str, user_agent: Option<&'a str>) -> PageRequest<'a> {
    PageRequest { method, user_agent }
}

fn header<'a>(reply: &'a PageReply, name: &str) -> Option<&'a str> {
    reply.headers.iter().find(|(key, _)| *key == name).map(|(_, value)| value.as_str())
}

fn text(reply: &PageReply) -> &str {
    std::str::from_utf8(reply.body.as_deref().expect("a body")).expect("utf-8")
}

// ---- /app and /app/latest.json ----

#[test]
fn latest_json_reports_the_version_and_apk_of_the_deployed_release() {
    let pages = AppPages::new(RELEASE_URL);
    let ok = pages.latest_release(request("GET", None));
    assert_eq!(ok.status, 200);
    let body: Value = serde_json::from_str(text(&ok)).expect("json");
    assert_eq!(body, serde_json::json!({"version": "0.1.13", "url": RELEASE_URL}));
    assert_eq!(header(&ok, "Cache-Control"), Some("no-store"));
    assert_eq!(header(&ok, "X-Content-Type-Options"), Some("nosniff"));
    assert!(header(&ok, "Content-Type").expect("type").starts_with("application/json"));
    assert_eq!(pages.latest_release(request("HEAD", None)).body, None);
    assert_eq!(pages.latest_release(request("POST", None)).status, 405);
}

#[test]
fn app_sends_an_android_phone_straight_to_the_apk_and_others_to_the_install_page() {
    let pages = AppPages::new(RELEASE_URL);
    let android = pages.app_page(request("GET", Some(ANDROID_AGENT)));
    assert_eq!(android.status, 302);
    assert_eq!(header(&android, "Location"), Some(RELEASE_URL));
    assert_eq!(header(&android, "Cache-Control"), Some("no-store"));
    let iphone = pages.app_page(request("GET", Some("Mozilla/5.0 (iPhone; CPU iPhone OS 17_0)")));
    assert_eq!(iphone.status, 200);
    assert!(text(&iphone).contains("Get it for iPhone"));
    // Without a known APK, Android sees the page whose button opens the releases list.
    assert_eq!(AppPages::new(ANDROID_FALLBACK_URL).app_page(request("GET", Some("Android"))).status, 200);
}

#[test]
fn app_falls_back_to_the_releases_list_without_a_usable_deployed_link() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("mobile-release.json");
    assert_eq!(read_android_url(&file), (ANDROID_FALLBACK_URL.to_owned(), None), "a missing file is silent");
    let bad = [
        "{not json".to_owned(),
        "{}".to_owned(),
        serde_json::json!({"androidUrl": 42}).to_string(),
        serde_json::json!({"androidUrl": "javascript:alert(1)"}).to_string(),
        serde_json::json!({"androidUrl": "https://evil.example/releases/tag/mobile-v1.0.0"}).to_string(),
        serde_json::json!({"androidUrl": format!("{RELEASE_URL}\"><script>")}).to_string(),
        serde_json::json!({"androidUrl": "https://github.com/tribgames/mixdog/releases/tag/mobile-v0.1.13"}).to_string(),
        serde_json::json!({"androidUrl": "https://github.com/other/repo/releases/download/mobile-v0.1.13/a.apk"}).to_string(),
        serde_json::json!({"androidUrl": "https://github.com/tribgames/mixdog/releases/download/v1.2.3/a.apk"}).to_string(),
        serde_json::json!({"androidUrl": "https://github.com/tribgames/mixdog/releases/download/mobile-v0.1.13/a.zip"}).to_string(),
        serde_json::json!({"androidUrl": "https://github.com/tribgames/mixdog/releases/tag/v1.2.3"}).to_string(),
    ];
    for contents in &bad {
        mixdog_fsio::write(&Unlaned, &file, contents).expect("write");
        let (url, line) = read_android_url(&file);
        assert_eq!(url, ANDROID_FALLBACK_URL, "{contents}");
        let line = line.expect("a malformed file is reported");
        assert_eq!(line.stream, Stream::Err);
        assert!(line.text.starts_with("[relay] ignoring malformed file:///"), "{}", line.text);
        assert!(line.text.ends_with("/mobile-release.json; /app links the releases list"), "{}", line.text);
    }
}

// ---- /connect ----

// ---- the shared layout CSS ----

// ---- byte equality with the Node pages ----

#[test]
fn the_update_page_is_always_served_and_shows_the_versions_escaped() {
    let reply = update_pc_page("GET", "1.4.0", "1.5.0");
    assert_eq!(reply.status, 200);
    assert!(header(&reply, "Content-Type").expect("type").starts_with("text/html"));
    assert!(header(&reply, "Content-Security-Policy").is_some());
    assert!(text(&reply).contains("data-current=\"1.4.0\" data-min=\"1.5.0\""));
    assert_eq!(update_pc_page("HEAD", "1.4.0", "1.5.0").body, None);
    let page = render_update_pc_page("<b>", "\"x\" & 'y'");
    assert!(page.contains("data-current=\"&#60;b&#62;\" data-min=\"&#34;x&#34; &#38; &#39;y&#39;\""));
}
