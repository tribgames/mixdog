//! The 33 names of the command contract (the table of `mixdog-tools` `desktop/browser.rs`, `contracts()`), each one a variant the
//! runner dispatches on.

use crate::limits::TABLESS_ACTIONS;

macro_rules! actions {
    ($($variant:ident => $name:literal,)*) => {
        /// One action of the command contract.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Action {
            $($variant,)*
        }

        impl Action {
            /// Every action, in the order of the contract.
            pub const ALL: &'static [Action] = &[$(Action::$variant,)*];

            /// The name the command carries.
            pub const fn name(self) -> &'static str {
                match self {
                    $(Action::$variant => $name,)*
                }
            }

            /// The action named `name` (trimmed and lower-cased, as `normalizeBrowserAction` reads it); `None` when the contract has none.
            pub fn parse(name: &str) -> Option<Self> {
                let name = mixdog_js::js_to_lowercase(mixdog_js::js_trim(name));
                match name.as_str() {
                    $($name => Some(Action::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

actions! {
    Navigate => "navigate",
    Snapshot => "snapshot",
    Locate => "locate",
    Evaluate => "evaluate",
    Emulate => "emulate",
    Cookies => "cookies",
    Storage => "storage",
    Performance => "performance",
    Click => "click",
    Fill => "fill",
    Type => "type",
    Select => "select",
    Hover => "hover",
    Drag => "drag",
    Upload => "upload",
    HandleDialog => "handle_dialog",
    Press => "press",
    Scroll => "scroll",
    Back => "back",
    Sequence => "sequence",
    Read => "read",
    Extract => "extract",
    Wait => "wait",
    Status => "status",
    Console => "console",
    Network => "network",
    Intercept => "intercept",
    InitScript => "init_script",
    ListTabs => "list_tabs",
    CloseTab => "close_tab",
    Downloads => "downloads",
    Open => "open",
    Hide => "hide",
}

impl Action {
    /// The action addresses the session, never a page: it neither opens nor creates one.
    pub fn is_tabless(self) -> bool {
        TABLESS_ACTIONS.contains(&self.name())
    }
}

/// Whether `name` is an action of the contract: what the approval policy checks the names of its lists against.
pub fn is_action(name: &str) -> bool {
    Action::ALL.iter().any(|action| action.name() == name)
}
