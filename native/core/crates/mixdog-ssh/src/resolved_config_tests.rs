//! Tests of the per-target ssh config (cases of the desktop's `ssh-resolved-config.test.mjs`). `ssh -G` is scripted
//! and, for a run with `-F`, reads the generated file back; no process starts.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;

use super::*;
use crate::command::parse_ssh_target;
use crate::context::{ConfigFiles, LaneFiles, Platform, PreparedSpawn, SshChild, SshSpawner, ToolRunner};
use crate::diagnostics::Diagnostics;

fn dump(extra: &str) -> String {
    format!(
        "user ops\nhostname 10.0.0.9\nport 22\nidentityfile ~/.ssh/id_ed25519\nforwardagent yes\nforwardx11 yes\nlocalforward [127.0.0.1]:8080 [127.0.0.1]:80\nremoteforward [0.0.0.0]:9 [127.0.0.1]:9\ndynamicforward [127.0.0.1]:1080\npermitlocalcommand yes\nlocalcommand echo hi\nuserknownhostsfile ~/.ssh/known_hosts\nserveraliveinterval 30\n{extra}"
    )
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

/// An ssh stand-in: `ssh -G` answers from the user's config (by destination), `ssh -G -F <file>` reads the generated
/// file back. `faithful: false` makes the generated file say something else than what was resolved.
struct Ssh {
    dumps: BTreeMap<String, String>,
    faithful: bool,
    fail: bool,
    /// Told when the generated config is being checked, and the check then never answers.
    stuck_check: Option<Arc<tokio::sync::Notify>>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl Ssh {
    fn new(dumps: &[(&str, String)]) -> Arc<Self> {
        Arc::new(Self {
            dumps: dumps.iter().map(|(destination, text)| ((*destination).to_owned(), text.clone())).collect(),
            faithful: true,
            fail: false,
            stuck_check: None,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().map(|calls| calls.clone()).unwrap_or_default()
    }
}

/// The lines of the `Host "<name>"` block of a generated config.
fn block_of(text: &str, name: &str) -> Vec<String> {
    let head = format!("Host \"{name}\"");
    let mut inside = false;
    let mut lines = Vec::new();
    for line in text.lines() {
        if line.starts_with("Host ") {
            inside = line == head;
        } else if inside && !line.trim().is_empty() {
            lines.push(line.trim().to_owned());
        }
    }
    lines
}

#[async_trait]
impl ToolRunner for Ssh {
    async fn run(&self, _command: &Path, args: &[String], _timeout: Duration) -> io::Result<ToolOutput> {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(args.to_vec());
        }
        if self.fail {
            return Ok(ToolOutput { exit_code: Some(255), stdout: String::new(), stderr: "boom".to_owned() });
        }
        let destination = args.last().cloned().unwrap_or_default();
        if let (Some(stuck), Some("-F")) = (&self.stuck_check, args.get(1).map(String::as_str)) {
            stuck.notify_one();
            std::future::pending::<()>().await;
        }
        let stdout = if args.get(1).map(String::as_str) == Some("-F") {
            if !self.faithful {
                "user nobody\n".to_owned()
            } else {
                let text = std::fs::read_to_string(&args[2])?;
                block_of(&text, destination.rsplit('@').next().unwrap_or_default()).join("\n")
            }
        } else {
            self.dumps.get(&destination).cloned().unwrap_or_default()
        };
        Ok(ToolOutput { exit_code: Some(0), stdout, stderr: String::new() })
    }
}

fn env_for(folder: &Path, tools: Arc<Ssh>) -> SshEnv {
    SshEnv {
        platform: Platform::Linux,
        env: BTreeMap::from([("MIXDOG_DATA_DIR".to_owned(), folder.to_string_lossy().into_owned())]),
        home: PathBuf::from("/home/tester"),
        askpass_helper: None,
        server_cores_dir: None,
        files: Arc::new(LaneFiles(&mixdog_fsio::Unlaned)) as Arc<dyn ConfigFiles + Send + Sync>,
        config_files: Arc::new(NoConfig),
        tools,
        spawner: Arc::new(NoSpawn),
        diagnostics: Arc::new(Diagnostics::new()),
    }
}

async fn configured(folder: &Path, tools: &Arc<Ssh>) -> (SshEnv, Arc<ResolvedConfigs>) {
    let env = env_for(folder, Arc::clone(tools));
    let config = MixdogSshConfig::configure(&env).await.expect("configured");
    (env, ResolvedConfigs::new(config))
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|arg| (*arg).to_owned()).collect()
}

fn text(path: &Path) -> String {
    String::from_utf8_lossy(&mixdog_fsio::read(&mixdog_fsio::Unlaned, path).expect("a readable file")).into_owned()
}

fn target(raw: &str) -> SshTarget {
    parse_ssh_target(raw).expect("a valid target")
}

/// The config written for an inspection that could read the server, held as the attempt holds it.
#[derive(Debug)]
struct Found {
    file: PathBuf,
    /// The route's own options (else the user's config as read).
    generated: bool,
    forwards: Vec<String>,
    reviewed: ReviewedConfig,
}

/// Resolves the route once and writes the config from it, as an inspection that could read the server does.
async fn resolve(configs: &ResolvedConfigs, env: &SshEnv, target: &SshTarget) -> Found {
    let ctx = AttemptContext::default();
    let route = crate::host_key::resolve_route(env, &ctx, target).await.expect("a route");
    let user_config = env.files.read_text(&env.home.join(".ssh").join("config"));
    let (reviewed, forwards) = configs.write_reviewed(env, &ctx, target, &route, user_config.as_deref()).await.expect("written");
    let file = reviewed.file.as_ref().expect("a file").path().to_path_buf();
    Found { generated: text(&file).starts_with(GENERATED_HEADER), file, forwards, reviewed }
}

/// The generated files of the ssh folder.
fn generated(folder: &Path) -> Vec<String> {
    mixdog_fsio::read_dir(&mixdog_fsio::Unlaned, folder.join("ssh"))
        .expect("a folder")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("t-"))
        .collect()
}

fn name_of(path: &Path) -> String {
    path.file_name().expect("a name").to_string_lossy().into_owned()
}

#[test]
fn the_generated_block_carries_every_resolved_option_except_forwarding_ones_with_mixdogs_known_hosts_first() {
    let lines = parse_dump(&dump(""));
    let host = ResolvedHost {
        hostname: "10.0.0.9".to_owned(),
        port: 22,
        user: None,
        known_hosts_files: vec!["/h/.ssh/known_hosts".to_owned()],
        global_known_hosts_files: vec!["/etc/ssh/ssh_known_hosts".to_owned()],
        host_key_algorithms: Vec::new(),
        host_key_signatures: Vec::new(),
        proxy_jump: None,
        proxy_command: false,
        proxied: false,
        forwards: Vec::new(),
    };
    let body = resolved_block_text("gate", &lines, &host, "/data/known_hosts");
    assert!(body.starts_with(
        "Host \"gate\"\n  UpdateHostKeys no\n  StrictHostKeyChecking yes\n  UserKnownHostsFile \"/data/known_hosts\" \"/h/.ssh/known_hosts\"\n  GlobalKnownHostsFile \"/etc/ssh/ssh_known_hosts\"\n"
    ));
    let kept: Vec<&str> = body.lines().map(str::trim).collect();
    for wanted in ["user ops", "hostname 10.0.0.9", "identityfile ~/.ssh/id_ed25519", "serveraliveinterval 30"] {
        assert!(kept.contains(&wanted), "{wanted}");
    }
    for gone in ["forward", "localcommand", "permitlocalcommand"] {
        assert!(!kept.iter().any(|line| line.contains(gone)), "{gone}");
    }
    // A key file with spaces, printed bare by some builds, is quoted.
    let spaced = resolved_block_text("g", &parse_dump("identityfile C:/Users/John Doe/.ssh/id\n"), &host, "/k");
    assert!(spaced.contains("identityfile \"C:/Users/John Doe/.ssh/id\""));
}

#[tokio::test]
async fn a_faithful_per_target_config_replaces_the_users_and_every_ssh_of_the_target_uses_it() {
    let folder = tempfile::tempdir().expect("a folder");
    let tools = Ssh::new(&[("ops@gate", dump(""))]);
    let (env, configs) = configured(folder.path(), &tools).await;
    let found = resolve(&configs, &env, &target("ops@gate")).await;
    assert!(found.generated);
    assert!(found.forwards.is_empty(), "no forward of the user's applies");
    assert!(found.file.starts_with(folder.path()));
    let body = text(&found.file);
    assert!(!body.to_lowercase().contains("include"), "the user's config is not included");
    assert!(!body.contains("localforward") && !body.contains("remoteforward") && !body.contains("dynamicforward"));
    // exec, probe and tunnel arguments all pick it; other targets and ports do not.
    let own = Some(found.file.clone());
    assert_eq!(configs.for_args(&args(&["-o", "BatchMode=yes", "-T", "--", "ops@gate", "true"])), own);
    assert_eq!(configs.for_args(&args(&["-N", "-L", "1:2:3", "--", "ops@gate"])), own);
    assert_eq!(configs.for_args(&args(&["-p", "2200", "--", "ops@gate", "true"])), None);
    assert_eq!(configs.for_args(&args(&["--", "ops@other", "true"])), None);
    assert_eq!(configs.for_args(&args(&["-G"])), None);
    assert_eq!(configs.generic(), Some(folder.path().join("ssh").join("config")));
}

#[tokio::test]
async fn targets_that_differ_only_in_host_case_share_one_config_and_one_removed_by_hand_is_still_named_so_ssh_refuses() {
    let folder = tempfile::tempdir().expect("a folder");
    let tools = Ssh::new(&[("ops@BOX", dump(""))]);
    let (env, configs) = configured(folder.path(), &tools).await;
    let found = resolve(&configs, &env, &target("ops@BOX")).await;
    let owner = crate::pins::owner_of(&target("ops@box"));
    let name = name_of(&found.file);
    assert!(name.starts_with(&format!("t-v2-{owner}-")) && name.ends_with(".conf"), "{name}");
    assert_eq!(configs.for_args(&args(&["--", "ops@box", "true"])), Some(found.file.clone()));
    assert_eq!(configs.for_args(&args(&["--", "Ops@box", "true"])), None, "the user name keeps its case");
    mixdog_fsio::remove_file(&mixdog_fsio::Unlaned, &found.file).expect("removed");
    assert_eq!(configs.for_args(&args(&["--", "ops@box", "true"])), Some(found.file.clone()), "never another config instead");
}

#[tokio::test]
async fn each_proxy_jump_hop_gets_its_own_resolved_block_so_the_hops_ssh_resolves_from_the_same_file() {
    let folder = tempfile::tempdir().expect("a folder");
    let tools = Ssh::new(&[
        ("ops@inner", dump("proxyjump jump@bastion:2200\n")),
        ("jump@bastion", "user jump\nhostname bastion.example.com\nport 2200\nlocalforward [127.0.0.1]:1 [127.0.0.1]:2\nserveraliveinterval 15\n".to_owned()),
    ]);
    let (env, configs) = configured(folder.path(), &tools).await;
    let found = resolve(&configs, &env, &target("ops@inner")).await;
    let body = text(&found.file);
    assert!(block_of(&body, "inner").iter().any(|line| line == "proxyjump jump@bastion:2200"));
    let hop = block_of(&body, "bastion");
    assert!(hop.iter().any(|line| line == "hostname bastion.example.com") && hop.iter().any(|line| line == "port 2200"));
    assert!(!body.contains("localforward"), "a hop's forwards are left out too");
    assert!(tools.calls().iter().any(|call| call.first().map(String::as_str) == Some("-G") && call.last().map(String::as_str) == Some("jump@bastion")));
}
