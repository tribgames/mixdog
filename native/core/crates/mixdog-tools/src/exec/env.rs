//! The environment of a model shell: the daemon's environment minus loader,
//! credential and host-identity variables, a UTF-8 locale, git kept non-interactive, the
//! session command temp directory as TEMP, and the skill launcher directory first on PATH. The SSH
//! agent and GnuPG variables stay, as they did for the old git tool, so pushes over an agent's
//! key and signed commits work.

use std::path::Path;
use std::path::PathBuf;
use std::sync::LazyLock;

use mixdog_core_api::domain::process::EnvSpec;
use regex::Regex;
use sha2::Digest;
use sha2::Sha256;

const LOADER_VARS: [&str; 17] = [
    "NODE_OPTIONS",
    "NODE_PATH",
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "DYLD_INSERT_LIBRARIES",
    "DYLD_LIBRARY_PATH",
    "PYTHONPATH",
    "RUBYLIB",
    "PERL5LIB",
    "BASH_ENV",
    "ENV",
    "SHELLOPTS",
    "GLOBIGNORE",
    "CDPATH",
    "PROMPT_COMMAND",
    "BASHOPTS",
    "IFS",
];

const SECRET_EXACT: [&str; 17] = [
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_WEB_IDENTITY_TOKEN_FILE",
    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
    "AWS_CONTAINER_CREDENTIALS_FULL_URI",
    "DATABASE_URL",
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GITHUB_PAT",
    "STRIPE_SECRET_KEY",
    "SUPABASE_SERVICE_ROLE_KEY",
    "NPM_CONFIG__AUTH",
    "npm_config__auth",
];

/// Host-runtime variables a model shell must not inherit (`scrubRuntimeRootVars`).
const RUNTIME_VARS: [&str; 8] = [
    "MIXDOG_ROOT",
    "NODE_ENV",
    "MIXDOG_DAEMON_HOST",
    "MIXDOG_WORKER_MODE",
    "MIXDOG_DAEMON_SPAWNED_FOR",
    "MIXDOG_SUPERVISOR_PID",
    "MIXDOG_SERVER_PID",
    "ELECTRON_RUN_AS_NODE",
];

static SECRET_SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(_SECRET_ACCESS_KEY|_ACCESS_KEY|_SESSION_TOKEN|_AUTH_TOKEN|_API_KEY|_TOKEN|_SECRET|_PASSWORD|_CREDENTIALS|_PRIVATE_KEY|_PAT)$")
        .expect("static pattern")
});
static PUBLIC_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:NEXT_PUBLIC_|NUXT_PUBLIC_|VITE_|REACT_APP_|VUE_APP_|EXPO_PUBLIC_|GATSBY_|STORYBOOK_|PUBLIC_)").expect("static pattern"));

/// Whether `scrubLoaderVars`, `scrubProviderSecrets` or `scrubRuntimeRootVars` removes `name`.
/// Matching is case-sensitive, as it is for the Node object keys.
pub fn is_scrubbed(name: &str) -> bool {
    LOADER_VARS.contains(&name)
        || name.starts_with("DYLD_")
        || name.starts_with("LD_")
        || (!PUBLIC_PREFIX.is_match(name) && (SECRET_EXACT.contains(&name) || SECRET_SUFFIX.is_match(name)))
        || RUNTIME_VARS.contains(&name)
}

/// `<data>/scratch/s.<sha256(id)[..16]>`, or `None` for an id that is not `[A-Za-z0-9_-]+`.
pub fn session_scratch_dir(data_dir: &Path, session_id: &str) -> Option<PathBuf> {
    let usable = !session_id.is_empty() && session_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !usable {
        return None;
    }
    let digest = Sha256::digest(session_id.as_bytes());
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    Some(data_dir.join("scratch").join(format!("s.{hex}")))
}

/// Names a command the session's scratch folder: what it writes there is kept, unlike what it writes to TEMP.
pub const SCRATCH_VAR: &str = "MIXDOG_SCRATCH";

pub struct ShellEnv<'a> {
    pub cwd: &'a str,
    pub windows: bool,
    pub scratch_dir: Option<&'a Path>,
    pub temp_dir: Option<&'a Path>,
    pub skill_launcher_dir: Option<&'a Path>,
}

/// Git never waits for a person: no pager, no editor (a commit without `-m` aborts on its empty
/// message, a `rebase -i` keeps its todo list), no terminal credential prompt and no Git Credential
/// Manager window. They are set for every command, so git a script starts gets them too.
const NON_INTERACTIVE_GIT: [(&str, &str); 5] =
    [("GIT_TERMINAL_PROMPT", "0"), ("GIT_PAGER", "cat"), ("GIT_EDITOR", "true"), ("GIT_SEQUENCE_EDITOR", "true"), ("GCM_INTERACTIVE", "never")];

/// Config every command's git reads: paths printed as they are, not octal-escaped.
const GIT_CONFIG: (&str, &str) = ("core.quotepath", "false");

/// `GIT_CONFIG_COUNT` as git reads it (`strtoul`, base 10, nothing after the digits); `None` when
/// it is not a number.
fn git_config_count(text: &str) -> Option<u64> {
    if text.is_empty() {
        return Some(0);
    }
    let digits = text.trim_start_matches([' ', '\t', '\n', '\u{b}', '\u{c}', '\r']);
    let digits = digits.strip_prefix('+').unwrap_or(digits);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(digits.parse().unwrap_or(u64::MAX))
}

/// `GIT_CONFIG` appended after the indexed config entries `vars` carries; without a count it takes slot 0.
/// A count git rejects (not a number, a missing pair, too many entries) is left as inherited.
fn git_config_env(vars: &[(String, String)], windows: bool) -> Vec<(String, String)> {
    let find = |name: &str| vars.iter().find(|(k, _)| if windows { k.eq_ignore_ascii_case(name) } else { k == name });
    let spelled = |name: String| find(&name).map_or(name, |(k, _)| k.clone());
    let at = match find("GIT_CONFIG_COUNT").map(|(_, count)| git_config_count(count)) {
        None => 0,
        Some(Some(count))
            if count <= i32::MAX as u64
                && (0..count).all(|i| find(&format!("GIT_CONFIG_KEY_{i}")).is_some() && find(&format!("GIT_CONFIG_VALUE_{i}")).is_some()) =>
        {
            count
        }
        Some(_) => return Vec::new(),
    };
    vec![
        (spelled("GIT_CONFIG_COUNT".to_owned()), (at + 1).to_string()),
        (spelled(format!("GIT_CONFIG_KEY_{at}")), GIT_CONFIG.0.to_owned()),
        (spelled(format!("GIT_CONFIG_VALUE_{at}")), GIT_CONFIG.1.to_owned()),
    ]
}

/// The `EnvSpec` of one shell run over the daemon's variables `vars`.
pub fn shell_env(vars: &[(String, String)], shell: &ShellEnv<'_>) -> EnvSpec {
    let has = |name: &str| vars.iter().any(|(k, _)| k == name);
    let mut set =
        vec![("LANG".to_owned(), "C.UTF-8".to_owned()), ("LC_ALL".to_owned(), "C.UTF-8".to_owned()), ("MIXDOG_SESSION_CWD".to_owned(), shell.cwd.to_owned())];
    set.extend(NON_INTERACTIVE_GIT.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())));
    set.extend(git_config_env(vars, shell.windows));
    if shell.windows {
        if !has("PYTHONUTF8") {
            set.push(("PYTHONUTF8".into(), "1".into()));
        }
        if !has("PYTHONIOENCODING") {
            set.push(("PYTHONIOENCODING".into(), "utf-8".into()));
        }
    }
    if let Some(dir) = shell.skill_launcher_dir {
        let delimiter = if shell.windows { ';' } else { ':' };
        let key = if shell.windows { vars.iter().map(|(k, _)| k.as_str()).find(|k| k.eq_ignore_ascii_case("PATH")) } else { None }.unwrap_or("PATH");
        let dir = dir.to_string_lossy().into_owned();
        let current = vars.iter().find(|(k, _)| k == key).map_or("", |(_, v)| v.as_str());
        let entries = current.split(delimiter).filter(|e| !e.is_empty() && *e != dir);
        let path: Vec<&str> = std::iter::once(dir.as_str()).chain(entries).collect();
        set.push((key.to_owned(), path.join(&delimiter.to_string())));
    }
    if let Some(dir) = shell.scratch_dir {
        set.push((SCRATCH_VAR.to_owned(), dir.to_string_lossy().into_owned()));
    }
    if let Some(dir) = shell.temp_dir {
        let dir = dir.to_string_lossy().into_owned();
        for name in ["TEMP", "TMP", "TMPDIR"] {
            set.push((name.to_owned(), dir.clone()));
        }
    }
    let remove = vars.iter().map(|(k, _)| k.clone()).filter(|k| is_scrubbed(k)).collect();
    EnvSpec { inherit: true, set, remove }
}

/// A command that runs interactively: git may ask for a name and password in its terminal, colours and pagers stay off.
const INTERACTIVE: [(&str, &str); 7] =
    [("GIT_TERMINAL_PROMPT", "1"), ("NO_COLOR", "1"), ("TERM", "dumb"), ("PAGER", "cat"), ("MANPAGER", "cat"), ("GH_PAGER", "cat"), ("AWS_PAGER", "")];

/// Changes `env`, a shell run's, for one in a pseudo-terminal.
pub fn make_interactive(env: &mut EnvSpec) {
    let same = |name: &str, other: &str| if cfg!(windows) { name.eq_ignore_ascii_case(other) } else { name == other };
    env.set.retain(|(name, _)| !INTERACTIVE.iter().any(|(own, _)| same(name, own)));
    env.set.extend(INTERACTIVE.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())));
    env.remove.extend(["FORCE_COLOR", "CLICOLOR_FORCE"].map(str::to_owned));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn scrubbing_equals_nodes_lists() {
        for name in [
            "NODE_OPTIONS",
            "LD_PRELOAD",
            "LD_AUDIT",
            "DYLD_FRAMEWORK_PATH",
            "IFS",
            "OPENAI_API_KEY",
            "FOO_API_KEY",
            "DB_PASSWORD",
            "STRIPE_SECRET_KEY",
            "MY_SECRET",
            "AWS_SESSION_TOKEN",
            "GH_TOKEN",
            "X_PRIVATE_KEY",
            "MIXDOG_ROOT",
            "NODE_ENV",
            "ELECTRON_RUN_AS_NODE",
            "MIXDOG_SERVER_PID",
            "npm_config__auth",
            "SERVICE_CREDENTIALS",
        ] {
            assert!(is_scrubbed(name), "{name}");
        }
        for name in [
            "PATH",
            "HOME",
            "AWS_REGION",
            "GITHUB_WORKSPACE",
            "NPM_CONFIG_CACHE",
            "GPG_KEY",
            "SSH_AUTH_SOCK",
            "GPG_AGENT_INFO",
            "GNUPGHOME",
            "NEXT_PUBLIC_API_KEY",
            "VITE_FIREBASE_API_KEY",
            "PUBLIC_TOKEN",
            "node_options",
            "MY_KEY",
            "TOKEN_COUNT",
        ] {
            assert!(!is_scrubbed(name), "{name}");
        }
    }

    #[test]
    fn locale_temp_and_launcher_path_are_applied() {
        let env = shell_env(
            &vars(&[("Path", "C:\\a;C:\\launch;C:\\b"), ("OPENAI_API_KEY", "k"), ("HOME", "h")]),
            &ShellEnv {
                cwd: "C:\\w",
                windows: true,
                scratch_dir: Some(Path::new("C:\\k")),
                temp_dir: Some(Path::new("C:\\s")),
                skill_launcher_dir: Some(Path::new("C:\\launch")),
            },
        );
        assert!(env.inherit);
        assert_eq!(env.remove, vec!["OPENAI_API_KEY".to_owned()]);
        let get = |name: &str| env.set.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
        assert_eq!(get("LANG"), Some("C.UTF-8"));
        assert_eq!(get("MIXDOG_SESSION_CWD"), Some("C:\\w"));
        assert_eq!(get("PYTHONUTF8"), Some("1"));
        assert_eq!(get("Path"), Some("C:\\launch;C:\\a;C:\\b"));
        assert_eq!(get("TMPDIR"), Some("C:\\s"));
        assert_eq!(get("MIXDOG_SCRATCH"), Some("C:\\k"));
    }

    /// Git never waits for a person in any command: no pager, editor, terminal prompt or credential window.
    #[test]
    fn every_command_keeps_git_non_interactive() {
        let env = shell_env(
            &vars(&[("GIT_PAGER", "less"), ("GIT_EDITOR", "vim")]),
            &ShellEnv { cwd: "/w", windows: false, scratch_dir: None, temp_dir: None, skill_launcher_dir: None },
        );
        let get = |name: &str| env.set.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
        for (name, value) in
            [("GIT_TERMINAL_PROMPT", "0"), ("GIT_PAGER", "cat"), ("GIT_EDITOR", "true"), ("GIT_SEQUENCE_EDITOR", "true"), ("GCM_INTERACTIVE", "never")]
        {
            assert_eq!(get(name), Some(value), "{name}");
        }
    }

    fn git_env(pairs: &[(&str, &str)], windows: bool) -> EnvSpec {
        shell_env(&vars(pairs), &ShellEnv { cwd: "/w", windows, scratch_dir: None, temp_dir: None, skill_launcher_dir: None })
    }

    fn config_set(env: &EnvSpec) -> Vec<(&str, &str)> {
        env.set.iter().filter(|(k, _)| k.to_ascii_uppercase().starts_with("GIT_CONFIG_")).map(|(k, v)| (k.as_str(), v.as_str())).collect()
    }

    /// Git prints paths unescaped in every command. Every inherited indexed config entry stays as it
    /// is and the new one follows it; only an absent count puts it in slot 0, and a count git already
    /// rejects is left alone.
    #[test]
    fn every_command_gives_git_unquoted_paths_after_inherited_config() {
        let fresh = [("GIT_CONFIG_COUNT", "1"), ("GIT_CONFIG_KEY_0", "core.quotepath"), ("GIT_CONFIG_VALUE_0", "false")];
        assert_eq!(config_set(&git_env(&[], false)), fresh);

        let two = [("GIT_CONFIG_KEY_0", "user.name"), ("GIT_CONFIG_VALUE_0", "a"), ("GIT_CONFIG_KEY_1", "core.autocrlf"), ("GIT_CONFIG_VALUE_1", "true")];
        let appended = [("GIT_CONFIG_COUNT", "3"), ("GIT_CONFIG_KEY_2", "core.quotepath"), ("GIT_CONFIG_VALUE_2", "false")];
        for count in ["2", " 2", "\t+2"] {
            let env = git_env(&[&[("GIT_CONFIG_COUNT", count)][..], &two[..]].concat(), false);
            assert_eq!(config_set(&env), appended, "{count:?}");
        }

        for count in ["x", "2 ", "-1"] {
            let env = git_env(&[("GIT_CONFIG_COUNT", count), ("GIT_CONFIG_KEY_3", "user.name"), ("GIT_CONFIG_VALUE_3", "a")], false);
            assert_eq!(config_set(&env), Vec::<(&str, &str)>::new(), "{count:?}");
        }

        for count in ["3", "99999999999999999999"] {
            assert_eq!(config_set(&git_env(&[&[("GIT_CONFIG_COUNT", count)][..], &two[..]].concat(), false)), Vec::<(&str, &str)>::new(), "{count:?}");
        }

        let env = git_env(&[("git_config_count", "1"), ("Git_Config_Key_0", "user.name"), ("GIT_CONFIG_VALUE_0", "a")], true);
        assert_eq!(config_set(&env), [("git_config_count", "2"), ("GIT_CONFIG_KEY_1", "core.quotepath"), ("GIT_CONFIG_VALUE_1", "false")]);
    }

    /// Every command reaches the SSH agent and GnuPG, as the old git tool's git did; the rest of the scrub stands.
    #[test]
    fn every_command_keeps_the_agent_and_signing_variables() {
        let env = shell_env(
            &vars(&[("SSH_AUTH_SOCK", "/s"), ("GNUPGHOME", "/g"), ("GPG_AGENT_INFO", "i"), ("LD_PRELOAD", "x")]),
            &ShellEnv { cwd: "/w", windows: false, scratch_dir: None, temp_dir: None, skill_launcher_dir: None },
        );
        assert_eq!(env.remove, ["LD_PRELOAD"]);
    }

    #[test]
    fn scratch_dir_is_named_by_a_digest_of_a_usable_id() {
        let dir = session_scratch_dir(Path::new("/d"), "sess_1").unwrap();
        // sha256("sess_1")[..8 bytes]
        assert_eq!(dir.file_name().unwrap().to_str().unwrap().len(), 2 + 16);
        assert!(session_scratch_dir(Path::new("/d"), "bad id").is_none());
        assert!(session_scratch_dir(Path::new("/d"), "").is_none());
    }
}

/// `envFlag`: unset, empty or unrecognised keeps `fallback`; only the documented spellings flip it.
pub fn env_flag(name: &str, fallback: bool) -> bool {
    mixdog_js::env_flag(std::env::var(name).ok().as_deref(), fallback)
}
