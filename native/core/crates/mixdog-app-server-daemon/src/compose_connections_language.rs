//! The desktop's UI language for the texts the connections service puts in front of the person: the errors of a pair code and the
//! fixed texts of a server's notifications (the attachment word of a toast title among them).
//!
//! The language is what the desktop publishes in `host/state/set` key `displayPreferences` (`language`: one of its supported tags).
//! The catalogs are the desktop's native ones (`apps/desktop/src/shared/native-ui-catalogs.json`, written by `i18n:sync` from the
//! phrases of `scripts/i18n/core-native-keys.json`), built into the binary: a phrase is looked up by its English text, and the English
//! text itself is the answer where the language is not known, is English, or has no entry.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use mixdog_connections::notifier::{AttachmentKind, NotifyTexts};
use mixdog_core_api::state::SectionChange;
use mixdog_core_base::state::SectionFeedState;
use mixdog_protocol::SectionName;

type Catalogs = BTreeMap<String, BTreeMap<String, String>>;

const CATALOGS: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../apps/desktop/src/shared/native-ui-catalogs.json"));

fn catalogs() -> &'static Catalogs {
    static PARSED: OnceLock<Catalogs> = OnceLock::new();
    PARSED.get_or_init(|| serde_json::from_str(CATALOGS).unwrap_or_default())
}

/// `key` in `language`, or `key` itself.
fn translated(catalogs: &Catalogs, language: Option<&str>, key: &str) -> String {
    language
        .and_then(|language| catalogs.get(language))
        .and_then(|catalog| catalog.get(key))
        .filter(|text| !text.is_empty())
        .map_or_else(|| key.to_owned(), Clone::clone)
}

/// Translates through the language the desktop host last published.
#[derive(Clone)]
pub struct UiLanguage {
    read: Arc<dyn Fn() -> Option<String> + Send + Sync>,
}

impl UiLanguage {
    pub fn new(read: Arc<dyn Fn() -> Option<String> + Send + Sync>) -> Self {
        Self { read }
    }

    /// Over the app feed's sections: the `language` of the host state's `displayPreferences`.
    pub fn over_sections(sections: Arc<SectionFeedState>) -> Self {
        Self::new(Arc::new(move || {
            let SectionChange::Set(bytes) = sections.current(SectionName::HostState, Some("displayPreferences"))?.1 else { return None };
            serde_json::from_slice::<serde_json::Value>(&bytes).ok()?.get("language")?.as_str().map(str::to_owned)
        }))
    }

    pub fn translate(&self, key: &str) -> String {
        translated(catalogs(), (self.read)().as_deref(), key)
    }
}

/// The fixed texts of a server's notifications, in the desktop's language.
pub struct CatalogTexts(pub UiLanguage);

impl NotifyTexts for CatalogTexts {
    fn approval_waiting(&self) -> String {
        self.0.translate("A tool is waiting for your approval.")
    }

    fn turn_failed(&self) -> String {
        self.0.translate("The turn stopped with an error.")
    }

    fn lost_title(&self) -> String {
        self.0.translate("Connection to {{name}} lost")
    }

    fn lost_reconnecting(&self) -> String {
        self.0.translate("Mixdog is reconnecting automatically.")
    }

    fn lost_stopped(&self) -> String {
        self.0.translate("Open the server window to reconnect.")
    }

    fn restored_title(&self) -> String {
        self.0.translate("Reconnected to {{name}}")
    }

    fn restored_body(&self) -> String {
        self.0.translate("The server window is working again.")
    }

    fn attachment_label(&self, kind: AttachmentKind) -> String {
        self.0.translate(match kind {
            AttachmentKind::Image => "Image",
            AttachmentKind::Video => "Video",
            AttachmentKind::File => "File",
        })
    }
}
