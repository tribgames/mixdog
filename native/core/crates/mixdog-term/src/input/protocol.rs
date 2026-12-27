//! The terminal's extended-keys capability gate.
//!
//! The terminal is not queried. The kitty keyboard protocol and xterm modifyOtherKeys are enabled synchronously at the
//! moment raw mode turns on, gated by the allowlist below. Writing both enables unconditionally is safe: a terminal honors
//! whichever it implements (Windows Terminal has no kitty support but does honor modifyOtherKeys), and doing it before the
//! first key is read removes the round-trip race that made the first Ctrl+Enter submit instead of inserting a newline.

/// Push kitty flags = 1 (disambiguate escape codes).
pub const ENABLE_KITTY_KEYBOARD: &str = "\x1b[>1u";
/// xterm modifyOtherKeys level 2.
pub const ENABLE_MODIFY_OTHER_KEYS: &str = "\x1b[>4;2m";
/// Pop the kitty stack entry.
pub const POP_KITTY: &str = "\x1b[<u";
/// modifyOtherKeys off.
pub const DISABLE_MODIFY_OTHER_KEYS: &str = "\x1b[>4;0m";

/// Whether the terminal described by the environment is known to honor kitty and/or xterm modifyOtherKeys. The xterm.js
/// based integrated terminal of VS Code mishandles these sequences, so it is excluded first. `MIXDOG_TUI_EXTENDED_KEYS`
/// opts out (`0`, `false`, `no`, `off`) or overrides (`1`, `true`, `yes`, `on`), case-insensitively. `var` reads one
/// environment variable.
pub fn supports_extended_keys_with(var: impl Fn(&str) -> Option<String>) -> bool {
    let present = |name: &str| var(name).filter(|value| !value.is_empty());
    let raw = var("MIXDOG_TUI_EXTENDED_KEYS").unwrap_or_default();
    let raw = raw.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}').to_ascii_lowercase();
    if matches!(raw.as_str(), "0" | "false" | "no" | "off") {
        return false;
    }
    if matches!(raw.as_str(), "1" | "true" | "yes" | "on") {
        return true;
    }
    let term_program = var("TERM_PROGRAM");
    if term_program.as_deref() == Some("vscode") {
        return false;
    }
    if present("WT_SESSION").is_some() {
        return true; // Windows Terminal
    }
    if var("TERM").is_some_and(|term| term.contains("kitty")) {
        return true;
    }
    if present("KITTY_WINDOW_ID").is_some() {
        return true;
    }
    if matches!(term_program.as_deref(), Some("WezTerm" | "ghostty")) {
        return true;
    }
    if var("TERM").as_deref() == Some("xterm-ghostty") {
        return true;
    }
    if present("TMUX").is_some() {
        return true;
    }
    term_program.as_deref() == Some("iTerm.app")
}

/// [`supports_extended_keys_with`] over the process environment.
pub fn supports_extended_keys() -> bool {
    supports_extended_keys_with(|name| std::env::var(name).ok())
}
