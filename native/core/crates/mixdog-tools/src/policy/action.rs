//! What a remembered grant is keyed by: an action kind (for outbound actions,
//! block rules and legacy/migrated browser kind grants), a tool's identity
//! (`tool:<name>`, for a hook's own `ask` on an unclassified tool and for
//! legacy 1.5.0 per-tool grants), or a browser site (`browser_site:<origin>`,
//! registrable origin for Browser Use send-type steps).

use mixdog_core_api::domain::approval::ActionKind;
use url::Url;

pub const fn kind_name(kind: ActionKind) -> &'static str {
    match kind {
        ActionKind::Comment => "comment",
        ActionKind::Review => "review",
        ActionKind::Message => "message",
        ActionKind::Email => "email",
        ActionKind::Publish => "publish",
        ActionKind::Form => "form",
        ActionKind::Payment => "payment",
        ActionKind::Delete => "delete",
        ActionKind::Trash => "trash",
        ActionKind::BrowserSubmit => "browser_submit",
        ActionKind::BrowserPost => "browser_post",
        ActionKind::BrowserUpload => "browser_upload",
    }
}

pub fn parse_kind(text: &str) -> Option<ActionKind> {
    ActionKind::ALL.into_iter().find(|kind| kind_name(*kind) == text)
}

const TOOL_PREFIX: &str = "tool:";
const TOOL_NAME_LIMIT: usize = 120;
const BROWSER_SITE_PREFIX: &str = "browser_site:";
const BROWSER_UPLOAD_SITE_PREFIX: &str = "browser_upload_site:";

/// Tools whose approvals change what agents may do, or are the user prompt
/// itself: always answered once, whatever asked.
const UNREMEMBERED_TOOLS: [&str; 3] = ["setup", "ask_user", "handoff_user"];

/// Registrable origin (`scheme://registrable-domain[:port]`) of an `http`/`https` URL.
/// Subdomains of the same registrable domain collapse (`https://app.hackernoon.com/mobile`
/// → `https://hackernoon.com`); private suffixes stay distinct (`https://a.github.io`);
/// localhost and IPs keep their host and non-default port (`http://127.0.0.1:5173`).
/// Returns `None` for non-http(s) or unparseable URLs.
pub fn registrable_origin(raw: &str) -> Option<String> {
    let origin = mixdog_browser_engine::approval::classify::registrable_origin(raw);
    (!origin.is_empty()).then_some(origin)
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum GrantKey {
    Kind(ActionKind),
    /// A validated tool name, without the `tool:` prefix.
    Tool(String),
    /// A registrable origin for Browser Use submit/post steps, without the `browser_site:` prefix.
    BrowserSite(String),
    /// A registrable origin for Browser Use upload steps, without the `browser_upload_site:` prefix.
    BrowserUploadSite(String),
}

impl GrantKey {
    /// The key of a tool's hook ask; `None` when that tool is never remembered.
    pub fn tool(name: &str) -> Option<Self> {
        let valid = (1..=TOOL_NAME_LIMIT).contains(&mixdog_js::utf16_len(name))
            && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'));
        (valid && !UNREMEMBERED_TOOLS.contains(&name)).then(|| Self::Tool(name.to_owned()))
    }

    fn canonical_site_origin(origin: &str) -> Option<String> {
        if origin.is_empty() || origin.chars().any(char::is_whitespace) {
            return None;
        }
        let parsed = Url::parse(origin).ok()?;
        if !parsed.username().is_empty() || parsed.password().is_some() || parsed.query().is_some() || parsed.fragment().is_some() {
            return None;
        }
        if parsed.path() != "/" && !parsed.path().is_empty() {
            return None;
        }
        let canonical = registrable_origin(origin)?;
        (canonical == origin).then_some(canonical)
    }

    /// Validates a stored `browser_site:<origin>` payload: must already be a canonical registrable origin with no path, query,
    /// fragment, userinfo or whitespace.
    pub fn browser_site(origin: &str) -> Option<Self> {
        Self::canonical_site_origin(origin).map(Self::BrowserSite)
    }

    /// Validates a stored `browser_upload_site:<origin>` payload.
    pub fn browser_upload_site(origin: &str) -> Option<Self> {
        Self::canonical_site_origin(origin).map(Self::BrowserUploadSite)
    }

    /// The per-site browser submit/post grant key for any page URL, normalizing to its registrable origin.
    pub fn for_browser_url(url: &str) -> Option<Self> {
        registrable_origin(url).map(Self::BrowserSite)
    }

    /// The per-site browser upload grant key for any page URL, separate from submit/post grants.
    pub fn for_browser_upload_url(url: &str) -> Option<Self> {
        registrable_origin(url).map(Self::BrowserUploadSite)
    }

    /// Reads the stored form: an action kind name, `tool:<name>`, `browser_site:<origin>`, or `browser_upload_site:<origin>`.
    pub fn parse(text: &str) -> Option<Self> {
        if let Some(name) = text.strip_prefix(TOOL_PREFIX) {
            return Self::tool(name);
        }
        if let Some(site) = text.strip_prefix(BROWSER_SITE_PREFIX) {
            return Self::browser_site(site);
        }
        if let Some(site) = text.strip_prefix(BROWSER_UPLOAD_SITE_PREFIX) {
            return Self::browser_upload_site(site);
        }
        parse_kind(text).map(Self::Kind)
    }

    /// The stored form.
    pub fn render(&self) -> String {
        match self {
            Self::Kind(kind) => kind_name(*kind).to_owned(),
            Self::Tool(name) => format!("{TOOL_PREFIX}{name}"),
            Self::BrowserSite(origin) => format!("{BROWSER_SITE_PREFIX}{origin}"),
            Self::BrowserUploadSite(origin) => format!("{BROWSER_UPLOAD_SITE_PREFIX}{origin}"),
        }
    }

    /// Whether "don't ask again" or an `allow` mode may exist for this key.
    pub fn rememberable(&self) -> bool {
        match self {
            Self::Kind(kind) => kind.rememberable(),
            Self::Tool(_) | Self::BrowserSite(_) | Self::BrowserUploadSite(_) => true,
        }
    }

    /// Whether a stored `allow` for this key may exist: any rememberable
    /// action category (everything except payments and permanent deletes), a
    /// rememberable tool, or an existing browser site key.
    pub fn may_be_allowed(&self) -> bool {
        self.rememberable()
    }

    pub fn is_tool(&self) -> bool {
        matches!(self, Self::Tool(_))
    }

    pub fn is_browser_site(&self) -> bool {
        matches!(self, Self::BrowserSite(_) | Self::BrowserUploadSite(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_round_trips_through_its_stored_name() {
        for kind in ActionKind::ALL {
            assert_eq!(parse_kind(kind_name(kind)), Some(kind));
        }
        assert_eq!(parse_kind("unknown"), None);
    }

    #[test]
    fn tool_keys_exclude_prompts_and_setup_and_bad_names() {
        assert_eq!(GrantKey::parse("tool:shell"), Some(GrantKey::Tool("shell".into())));
        assert_eq!(GrantKey::parse("tool:mcp__srv__do.it-1:x").map(|k| k.render()), Some("tool:mcp__srv__do.it-1:x".to_owned()));
        for name in ["setup", "ask_user", "handoff_user", "", "has space", "no/slash"] {
            assert_eq!(GrantKey::tool(name), None, "{name}");
        }
        assert_eq!(GrantKey::tool(&"a".repeat(121)), None);
        assert!(GrantKey::tool(&"a".repeat(120)).is_some());
    }

    #[test]
    fn browser_site_keys_normalize_to_registrable_origin_and_round_trip() {
        assert_eq!(registrable_origin("https://app.hackernoon.com/mobile/draft"), Some("https://hackernoon.com".into()));
        assert_eq!(registrable_origin("https://a.example.co.kr:8443/x"), Some("https://example.co.kr:8443".into()));
        assert_eq!(registrable_origin("https://user.github.io/repo"), Some("https://user.github.io".into()));
        assert_eq!(registrable_origin("http://127.0.0.1:5173/app"), Some("http://127.0.0.1:5173".into()));
        assert_eq!(registrable_origin("https://hackernoon.com:443/"), Some("https://hackernoon.com".into()));
        for invalid in ["about:blank", "file:///C:/a", "data:text/html,x", "", "not a url"] {
            assert_eq!(registrable_origin(invalid), None, "{invalid}");
        }
        let parsed = GrantKey::parse("browser_site:https://hackernoon.com").expect("valid site key");
        assert_eq!(parsed, GrantKey::BrowserSite("https://hackernoon.com".into()));
        assert_eq!(parsed.render(), "browser_site:https://hackernoon.com");
        assert!(parsed.rememberable() && parsed.is_browser_site() && !parsed.is_tool());
        assert_eq!(GrantKey::parse("browser_site:https://app.hackernoon.com"), None, "must be canonical registrable origin");
        assert_eq!(GrantKey::parse("browser_site:https://hackernoon.com/path"), None);

        let upload = GrantKey::parse("browser_upload_site:https://hackernoon.com").expect("valid upload site key");
        assert_eq!(upload, GrantKey::BrowserUploadSite("https://hackernoon.com".into()));
        assert_eq!(upload.render(), "browser_upload_site:https://hackernoon.com");
        assert_ne!(upload, parsed);
        assert!(upload.rememberable() && upload.is_browser_site() && !upload.is_tool());
        assert_eq!(GrantKey::for_browser_upload_url("https://app.hackernoon.com/upload"), Some(upload));
        assert_eq!(GrantKey::parse("browser_upload_site:https://app.hackernoon.com"), None);
        assert_eq!(GrantKey::parse("browser_upload_site:https://hackernoon.com/path"), None);
    }

    #[test]
    fn payments_and_permanent_deletes_are_not_rememberable() {
        assert!(!GrantKey::Kind(ActionKind::Payment).rememberable());
        assert!(!GrantKey::Kind(ActionKind::Delete).rememberable());
        assert!(GrantKey::Kind(ActionKind::Trash).rememberable());
        assert!(GrantKey::Kind(ActionKind::BrowserSubmit).rememberable());
        assert!(GrantKey::Kind(ActionKind::BrowserPost).rememberable());
        assert!(GrantKey::Kind(ActionKind::BrowserUpload).rememberable());
        assert!(GrantKey::Tool("shell".into()).rememberable());
        assert!(GrantKey::for_browser_url("https://a.test").unwrap().rememberable());
        assert!(GrantKey::for_browser_upload_url("https://a.test").unwrap().rememberable());
    }
}
