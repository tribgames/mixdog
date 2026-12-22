//! The actions `host/browser/command` carries, each named in one table (`browser_actions.json` is the same three tables, which the
//! desktop's own lists are tested against). An action in none of them is refused wherever a command enters.

/// The contract of the `browser` and `browser_devtools` tools.
pub const TOOL: [&str; 33] = [
    "navigate",
    "snapshot",
    "locate",
    "evaluate",
    "emulate",
    "cookies",
    "storage",
    "performance",
    "click",
    "fill",
    "type",
    "select",
    "hover",
    "drag",
    "upload",
    "handle_dialog",
    "press",
    "scroll",
    "back",
    "sequence",
    "read",
    "extract",
    "wait",
    "status",
    "console",
    "network",
    "intercept",
    "init_script",
    "list_tabs",
    "close_tab",
    "downloads",
    "open",
    "hide",
];

/// What a window or a paired phone asks through `browser/command` beside a tool's action.
pub const CLIENT: [&str; 9] =
    ["input", "tabOpen", "release", "history", "pageIdentity", "credentialSuggestions", "credentialFill", "importSources", "importStart"];

/// What this core's own code alone asks the desktop of this PC: their answers carry stored passwords and page facts, so no caller's
/// command may name one, and the desktop runs one only when the command says `internal`.
pub const INTERNAL: [&str; 11] = [
    "begin_turn",
    "finish_turn",
    "secret_bind",
    "login_accounts",
    "page_url",
    "page_card",
    "secret_precheck",
    "secret_fill",
    "saved_login_admit",
    "saved_login_value",
    "saved_login_release",
];

/// Whether a command from outside the core may name `action`.
pub fn is_public(action: &str) -> bool {
    TOOL.contains(&action) || CLIENT.contains(&action)
}

/// Whether only a paired device may name `action`: the pictures of pages this PC's user saw go to a paired viewer over the
/// encrypted relay, never to a window's own socket, an SSH server's core or any other client.
pub fn is_paired_only(action: &str) -> bool {
    action == "pageIdentity"
}

pub fn is_internal(action: &str) -> bool {
    INTERNAL.contains(&action)
}

/// The refusal of an action a caller may not name; an internal one reads as any unknown one.
pub fn unknown(action: &str) -> String {
    format!("unknown browser action \"{action}\"")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tables_are_the_shared_file_and_share_no_action() {
        let file: std::collections::HashMap<String, Vec<String>> = serde_json::from_str(include_str!("browser_actions.json")).unwrap();
        assert_eq!(
            (&file["tool"][..], &file["client"][..], &file["internal"][..]),
            (&TOOL.map(str::to_owned)[..], &CLIENT.map(str::to_owned)[..], &INTERNAL.map(str::to_owned)[..])
        );
        assert!(INTERNAL.iter().all(|action| is_internal(action) && !is_public(action)));
        assert!(TOOL.iter().chain(&CLIENT).all(|action| is_public(action) && !is_internal(action)));
    }
}
