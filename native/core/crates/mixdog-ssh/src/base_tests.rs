//! Tests of the base modules: binary, known_hosts, user_config, diagnostics (cases of the desktop's ssh-binary,
//! host-key known-hosts, ssh-config and ssh-diagnostics tests).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, Mac};
use sha1::Sha1;

use crate::command::parse_ssh_target;
use crate::context::{ConfigFiles, Platform, PreparedSpawn, SshChild, SshConfigFiles, SshEnv, SshSpawner, ToolOutput, ToolRunner};
use crate::diagnostics::{DiagnosticKind, Diagnostics, DiagnosticsInput, diagnostics_key_for, redact_secrets, redact_server, server_names};
use crate::known_hosts::{KnownHostMarker, entries_for, host_field_matches, known_hosts_spec, parse};
use crate::user_config::{expand_includes, parse_config_hosts};

fn normalized(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// An in-memory file system: path text to file text.
#[derive(Default)]
struct MemFiles(BTreeMap<String, String>);

impl MemFiles {
    fn with(entries: &[(PathBuf, &str)]) -> Self {
        Self(entries.iter().map(|(path, text)| (normalized(path), (*text).to_owned())).collect())
    }
}

impl ConfigFiles for MemFiles {
    fn read_text(&self, path: &Path) -> Option<String> {
        self.0.get(&normalized(path)).cloned()
    }

    fn list_names(&self, directory: &Path) -> Vec<String> {
        let prefix = format!("{}/", normalized(directory));
        self.0.keys().filter_map(|key| key.strip_prefix(&prefix)).filter(|rest| !rest.contains('/')).map(str::to_owned).collect()
    }

    fn is_file(&self, path: &Path) -> bool {
        self.0.contains_key(&normalized(path))
    }
}

/// Files that are matched by their exact text (Windows paths on any host).
struct ExactFiles(Vec<String>);

impl ConfigFiles for ExactFiles {
    fn read_text(&self, _path: &Path) -> Option<String> {
        None
    }

    fn list_names(&self, _directory: &Path) -> Vec<String> {
        Vec::new()
    }

    fn is_file(&self, path: &Path) -> bool {
        self.0.contains(&path.to_string_lossy().into_owned())
    }
}

struct NoTools;

#[async_trait]
impl ToolRunner for NoTools {
    async fn run(&self, _command: &Path, _args: &[String], _timeout: Duration) -> io::Result<ToolOutput> {
        Err(io::Error::other("not used"))
    }
}

struct NoSpawn;

impl SshSpawner for NoSpawn {
    fn spawn(&self, _prepared: &PreparedSpawn) -> io::Result<Box<dyn SshChild>> {
        Err(io::Error::other("not used"))
    }
}

struct NoConfig;

impl SshConfigFiles for NoConfig {
    fn for_args(&self, _args: &[String]) -> Option<PathBuf> {
        None
    }

    fn generic(&self) -> Option<PathBuf> {
        None
    }
}

fn env_with(platform: Platform, vars: &[(&str, &str)], files: &[&str]) -> SshEnv {
    SshEnv {
        platform,
        env: vars.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())).collect(),
        home: PathBuf::from("/home/tester"),
        askpass_helper: None,
        server_cores_dir: None,
        files: Arc::new(ExactFiles(files.iter().map(|file| (*file).to_owned()).collect())),
        config_files: Arc::new(NoConfig),
        tools: Arc::new(NoTools),
        spawner: Arc::new(NoSpawn),
        diagnostics: Arc::new(Diagnostics::new()),
    }
}

// ---- binary ----

// ---- known_hosts ----

fn key_of(label: &str) -> String {
    STANDARD.encode(format!("key-{label}"))
}

#[test]
fn known_hosts_matching_plain_wildcard_negated_and_hashed_host_fields_markers_are_kept_apart() {
    assert!(host_field_matches("10.0.0.1,gpu.example.com", "gpu.example.com"));
    assert!(host_field_matches("*.example.com,!bad.example.com", "gpu.example.com"));
    assert!(!host_field_matches("*.example.com,!bad.example.com", "bad.example.com"));
    assert!(host_field_matches("[10.0.0.1]:2202", "[10.0.0.1]:2202"));
    assert!(!host_field_matches("10.0.0.1", "[10.0.0.1]:2202"));
    let salt = b"salty-salt-salty-sal";
    let mut mac = Hmac::<Sha1>::new_from_slice(salt).unwrap();
    mac.update(b"vps.example.com");
    let hash = STANDARD.encode(mac.finalize().into_bytes());
    let field = format!("|1|{}|{hash}", STANDARD.encode(salt));
    assert!(host_field_matches(&field, "vps.example.com"));
    assert!(!host_field_matches(&field, "other.example.com"));
    let text = format!(
        "@revoked * ssh-rsa {}\n@cert-authority *.example.com ssh-ed25519 {} comment\nhost ssh-ed25519 {}\n@bogus x y z\n",
        key_of("r"),
        key_of("ca"),
        key_of("p")
    );
    let entries = parse(&text);
    let markers: Vec<KnownHostMarker> = entries.iter().map(|entry| entry.marker).collect();
    assert_eq!(markers, [KnownHostMarker::Revoked, KnownHostMarker::CertAuthority, KnownHostMarker::None]);
    assert_eq!(entries_for(&entries, "gpu.example.com").len(), 2);
}

#[test]
fn an_entry_matches_a_host_and_port_the_way_ssh_names_it() {
    let entries = parse(&format!("[10.0.0.1]:2202,gpu ssh-ed25519 {}\nplain ssh-ed25519 {}\n", key_of("a"), key_of("b")));
    assert!(entries[0].matches("10.0.0.1", 2202));
    assert!(!entries[0].matches("10.0.0.1", 22));
    assert!(entries[1].matches("plain", 22));
    assert!(!entries[1].matches("plain", 2200));
    assert_eq!(known_hosts_spec("h", 22), "h");
    assert_eq!(known_hosts_spec("h", 2200), "[h]:2200");
}

// ---- user_config ----

#[test]
fn host_aliases_come_with_the_user_host_port_they_resolve_to_wildcard_patterns_are_skipped() {
    let hosts = parse_config_hosts(
        "
# my servers
Host gpu-box
  HostName 10.0.0.21
  User jae

Host vps-main vps-backup
    HostName=vps.example.com
    User root
    Port 2202

Host *
  ServerAliveInterval 30

Host !internal web-?? plain
  Port 22

Match host foo
  User ignored
",
    );
    let pairs: Vec<(&str, &str)> = hosts.iter().map(|host| (host.alias.as_str(), host.detail.as_str())).collect();
    assert_eq!(
        pairs,
        [("gpu-box", "jae@10.0.0.21"), ("vps-main", "root@vps.example.com:2202"), ("vps-backup", "root@vps.example.com:2202"), ("plain", "plain"),]
    );
}

fn aliases(text: &str) -> Vec<String> {
    parse_config_hosts(text).into_iter().map(|host| host.alias).collect()
}

#[test]
fn include_loops_and_chains_deeper_than_the_limit_are_cut_a_missing_file_is_skipped() {
    let home = PathBuf::from("/home/tester");
    let ssh = home.join(".ssh");
    let looped = MemFiles::with(&[(ssh.join("a"), "Host a\nInclude b\n"), (ssh.join("b"), "Host b\nInclude a\n")]);
    let text = expand_includes("Include a\nInclude nothing-here\n", &home, &looped, 0, &BTreeSet::new());
    assert_eq!(aliases(&text), ["a", "b"]);

    let deep_files: Vec<(PathBuf, String)> = (0..20).map(|i| (ssh.join(format!("f{i}")), format!("Host h{i}\nInclude f{}\n", i + 1))).collect();
    let deep = MemFiles::with(&deep_files.iter().map(|(path, text)| (path.clone(), text.as_str())).collect::<Vec<_>>());
    let found = aliases(&expand_includes("Include f0\n", &home, &deep, 0, &BTreeSet::new()));
    assert!((5..=9).contains(&found.len()), "{found:?}");
}

// ---- diagnostics ----

const TOKEN: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";

fn texts(diagnostics: &Diagnostics, key: &str, kind: DiagnosticKind) -> Vec<String> {
    diagnostics.entries(key).into_iter().filter(|entry| entry.kind == kind).map(|entry| entry.text).collect()
}

#[test]
fn secrets_never_enter_the_ring_tokens_passwords_bearer_headers_and_long_secret_looking_values() {
    let diagnostics = Diagnostics::new();
    for line in [
        format!("daemon token={TOKEN}"),
        format!("MIXDOG_REMOTE_TOKEN={TOKEN} node x"),
        "password: hunter2".to_owned(),
        format!("Authorization: Bearer {TOKEN}"),
        format!("raw {TOKEN}"),
    ] {
        diagnostics.record(Some("k"), DiagnosticKind::Log, &line, 0);
    }
    let joined = texts(&diagnostics, "k", DiagnosticKind::Log).join("\n");
    assert!(!joined.contains(TOKEN));
    assert!(!joined.contains("hunter2"));
    assert!(joined.contains("<redacted>"));
    assert_eq!(redact_secrets("plain text stays"), "plain text stays");
}

#[test]
fn copied_text_replaces_the_servers_user_and_host_with_server_short_names_only_next_to_an_at() {
    let target = parse_ssh_target("deploy@vps.example.com:2202").unwrap();
    let names = server_names(&target, &["203.0.113.7".to_owned()]);
    assert_eq!(
        redact_server("deploy@vps.example.com failed; VPS.example.com resolved to 203.0.113.7 as user deploy; port 2202", &names),
        "<server> failed; <server> resolved to <server> as user <server>; port 2202"
    );
    let short = parse_ssh_target("me@box").unwrap();
    assert_eq!(server_names(&short, &[]), ["me@box", "box", "me"]);
    assert_eq!(
        redact_server("me@box failed; login me@other and git@box; the box was on a boxed memo for me", &server_names(&short, &[])),
        "<server> failed; login <server>@other and git@<server>; the box was on a boxed memo for me",
        "a user or host of 3 characters or fewer is replaced as user@host, never as an ordinary word"
    );
    let diagnostics = Diagnostics::new();
    let key = diagnostics_key_for(&target);
    diagnostics.record(Some(&key), DiagnosticKind::Stderr, &format!("ssh: connect to host vps.example.com port 2202: Connection refused token={TOKEN}"), 0);
    let config: Vec<String> = ["HostName 203.0.113.7", "User deploy", "Port 2202"].iter().map(|line| (*line).to_owned()).collect();
    let extra = ["203.0.113.7".to_owned()];
    let report = diagnostics.report(&DiagnosticsInput {
        key: &key,
        target: &target,
        app_version: "1.2.3",
        ssh_version: "OpenSSH_9.9",
        os: "win32 10.0 (x64)",
        config: &config,
        extra_names: &extra,
        lines: None,
    });
    assert!(
        report.starts_with(
            "Mixdog SSH diagnostics\nApp: 1.2.3\nOS: win32 10.0 (x64)\nssh: OpenSSH_9.9\nConfig:\n  HostName <server>\n  User <server>\n  Port 2202\nLog (last 100 lines):\n"
        ),
        "{report}"
    );
    assert!(report.contains("connect to host <server> port 2202: Connection refused token=<redacted>"));
    for secret in ["vps.example.com", "deploy", "203.0.113.7", TOKEN] {
        assert!(!report.contains(secret), "{secret}");
    }
}
