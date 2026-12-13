//! Agent presets: what tells one ACP agent from another, as data. The runner reads a preset and
//! holds no agent's name.

/// A `major.minor.patch` version as a CLI prints it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    pub const fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self { major, minor, patch }
    }

    /// The first `N.N.N` in `text`.
    pub fn find(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        (0..bytes.len()).filter(|&at| bytes[at].is_ascii_digit() && (at == 0 || !bytes[at - 1].is_ascii_digit())).find_map(|at| {
            let mut parts = text[at..].splitn(3, '.');
            let major = parts.next()?.parse().ok()?;
            let minor = parts.next()?.parse().ok()?;
            let rest = parts.next()?;
            let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            Some(Self { major, minor, patch: rest[..digits].parse().ok()? })
        })
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// How a stored agent session is reopened in a new process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reopen {
    /// `session/resume`: the agent restores its own state and replays nothing.
    Resume,
    /// `session/load`: the agent replays the conversation as updates, which the client drops.
    Load,
}

/// Where one agent departs from the protocol's plain reading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quirks {
    pub reopen: Reopen,
    /// The object path, under `agentCapabilities._meta` where the agent advertises it and under
    /// the new session's `_meta` where the client sends it, of a system prompt appendix.
    pub system_prompt_append: Option<Vec<String>>,
    /// A reopen ([`Self::reopen`]) that sends a changed appendix ([`Self::system_prompt_append`]) has the agent run
    /// under it in place of the one its session held: the session goes on through a change of Mixdog's prompt. Off,
    /// a changed prompt opens a new session, which the conversation is handed over to.
    pub reopen_takes_prompt: bool,
    /// A reply can start with no prompt open (a finished background command wakes the agent):
    /// such a reply gets a turn of its own, which ends at the reply's `usage_update`.
    pub replies_without_prompt: bool,
    /// The name the agent's `tool_call` and permission request carry, in their `name` field, for a call of an MCP
    /// server's tool: `{server}` and `{tool}` stand for the two names. A call whose `name` is exactly that for Mixdog's
    /// server and a tool it lists is Mixdog's own, as is one whose `_meta.mcp` names the two in `server` and `tool`, or
    /// whose `rawInput` names them in `ServerName` and `ToolName`; nothing else of a call is read for this. `None` knows
    /// a call by `_meta.mcp` and `rawInput` alone.
    pub mcp_tool_name: Option<String>,
    /// How long the agent waits for one call of a tool of an MCP server the client gave it before it gives the call up
    /// and tells its model the call timed out; `None` for an agent that waits until the call ends. A call of a Mixdog
    /// tool not over in time is answered before it and goes on as a background task of the session.
    pub mcp_call_deadline: Option<std::time::Duration>,
    /// What the agent says, as a whole reply with no tool call, when the signed-in account may not use it (suspended,
    /// no access): a reply that holds one of these is the turn's failure and the agent's state, not an answer.
    pub account_refusals: Vec<String>,
    /// How the agent tells of a failure of its own inside a reply: a whole text chunk `"\n<mark> <what failed>\n"` that
    /// closes a prompt the agent answers with no usage. Such a chunk is the turn's failure, not reply text; the same
    /// text anywhere else in a reply is the reply's.
    pub failure_mark: Option<String>,
    /// Fixed opening of an in-band quota-limit notice the agent sends as a single whole text chunk in place of a prompt
    /// error (optionally followed by one single-line reset sentence). Held while it is the latest chunk so it is never
    /// streamed or committed before turn end; any following chunk flushes it as ordinary reply text.
    pub quota_notice_prefix: Option<String>,
    /// What a failure the agent tells of (a notice, or the error it answers the prompt with) says when the account's
    /// sign-in no longer holds: the agent is signed out.
    pub signed_out_failures: Vec<String>,
    /// What such a failure says when the agent's session is gone: the next turn starts a new one.
    pub lost_session_failures: Vec<String>,
    /// The effort tiers the agent lists one model at, lowest first: a model id that ends in `-<tier>` is that model at
    /// that effort (`tiers`). Empty for an agent whose every model id is a model of its own.
    pub effort_tiers: Vec<String>,
    /// The id prefixes of the entries of the agent's model list that are no model but the agent's own split of one
    /// session's work over several (a planner that hands work to an executor). They are not offered: how work is
    /// split is the session's orchestration mode.
    pub own_orchestration: Vec<String>,
    /// The object path, under a new session's answer `_meta`, of the name of the plan the signed-in account is on.
    pub plan_name: Option<Vec<String>>,
    /// The models of the agent's list a session on this preset runs: the agent lists others, which run on another
    /// preset of the same agent.
    pub model_scope: ModelScope,
    /// A route or a call may name the agent's own default model ([`crate::agents::DEFAULT_MODEL`]) and it runs. The
    /// picker lists only named models.
    pub runs_default: bool,
    /// Mixdog's word on how to call the tools it hands over ([`crate::mcp::preference`]) follows its prompt.
    pub append_tool_guidance: bool,
    /// The most bytes of one MCP call's result the agent hands its model whole, asked of it when it opens a session it
    /// is handed Mixdog's tools in; `None` for an agent that takes no such setting.
    pub mcp_max_output_bytes: Option<u64>,
    /// Safe UTF-8 byte ceiling for inline MCP text output before Mixdog offloads the full text to an artifact file
    /// with its path so the agent never silently truncates text below `mcp_max_output_bytes`.
    pub max_inline_text_bytes: Option<usize>,
    /// Whether `initialize` advertises `clientCapabilities.fs.readTextFile`. Off for Neon / Google's official ACP
    /// server so it uses Mixdog's `read` tool instead of exposing its own `client_view_file`.
    pub fs_read_text_file: bool,
    /// Actual usable context window caps by model id prefix (lowercase), capping inflated server reports (e.g. 1.0m)
    /// to real limits (256,000 / 128,000).
    pub context_window_caps: Vec<(String, u64)>,
    /// Fallback context window cap used on the `"default"` route when the active model id does not match a specific
    /// prefix in [`Self::context_window_caps`].
    pub default_context_window_cap: Option<u64>,
    /// Measured plain-text density (hundredths of chars/token, e.g. `300` = 3.00) when this agent's tokenizer is
    /// denser than `estimate_tokens`'s default 4.0 floor; `None` uses the default 4.0 floor.
    pub chars_per_token_x100: Option<u16>,
}

/// Which of the models an agent lists a preset runs, by the start of a model's id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelScope {
    OnlyPrefixes(Vec<String>),
    ExceptPrefixes(Vec<String>),
}

impl ModelScope {
    /// Whether the model `id` (the agent's id of it, or the id it is listed under) is one the preset runs.
    pub fn admits(&self, id: &str) -> bool {
        let starts = |prefixes: &[String]| prefixes.iter().any(|prefix| id.starts_with(prefix.as_str()));
        match self {
            Self::OnlyPrefixes(prefixes) => starts(prefixes),
            Self::ExceptPrefixes(prefixes) => !starts(prefixes),
        }
    }
}

impl Quirks {
    /// Measured plain-text chars/token density for this preset, or `None` to use the default 4.0 floor.
    pub fn chars_per_token(&self) -> Option<f64> {
        self.chars_per_token_x100.filter(|&v| v > 0).map(|v| f64::from(v) / 100.0)
    }

    /// What the agent's text chunk `chunk` tells of, where it has the form of the agent's notice of a failure of its
    /// own; whether it is one, only the prompt's end tells.
    pub fn failure_notice(&self, chunk: &str) -> Option<String> {
        let mark = self.failure_mark.as_deref()?;
        let said = chunk.strip_prefix('\n')?.strip_suffix('\n')?.strip_prefix(mark)?.strip_prefix(' ')?;
        (!said.trim().is_empty() && !said.contains('\n')).then(|| said.to_owned())
    }

    /// What the agent's text chunk `chunk` tells of, where it has the exact whole-chunk form of the agent's in-band
    /// quota-limit notice (`quota_notice_prefix`, optionally followed by one single-line reset sentence).
    pub fn quota_notice(&self, chunk: &str) -> Option<String> {
        let prefix = self.quota_notice_prefix.as_deref()?;
        let trimmed = chunk.trim();
        let rest = trimmed.strip_prefix(prefix)?;
        let valid_tail = rest.is_empty() || (rest.starts_with(" Your limit will reset ") && !rest.contains('\n') && rest.ends_with('.'));
        valid_tail.then(|| trimmed.to_owned())
    }

    /// Whether `text`, the agent's text since its last other output, is its quota-limit notice or the start of one: the
    /// agent may stream the notice in several chunks, so it is held until it is whole or the agent goes on.
    pub fn may_be_quota_notice(&self, text: &str) -> bool {
        const RESET: &str = " Your limit will reset ";
        let Some(prefix) = self.quota_notice_prefix.as_deref() else { return false };
        let text = text.trim_start();
        if text.is_empty() {
            return false;
        }
        if prefix.starts_with(text) {
            return true;
        }
        let Some(rest) = text.strip_prefix(prefix) else { return false };
        let rest = rest.trim_end();
        rest.is_empty() || RESET.starts_with(rest) || (rest.starts_with(RESET) && !rest.contains('\n'))
    }

    /// Whether `chunk` has the form of an in-band failure or quota notice that should be held back until the turn ends
    /// or more output arrives.
    pub fn may_be_failure_notice(&self, chunk: &str) -> bool {
        self.failure_notice(chunk).is_some() || self.may_be_quota_notice(chunk)
    }

    /// Resolves a held trailing chunk when the agent closes its prompt. A `failure_mark` chunk is a failure only when
    /// the prompt answer carried no usage (a reply may end with a warning line). A verbatim `quota_notice` is the
    /// server's own quota stop only where the prompt closed as one does: with no usage (the stop at the turn's start)
    /// or as a `refusal` (the stop mid-turn, `refused`); the same words closing a normal answer are the reply's.
    pub fn trailing_failure_notice(&self, chunk: &str, has_usage: bool, refused: bool) -> Option<String> {
        if !has_usage && let Some(said) = self.failure_notice(chunk) {
            return Some(said);
        }
        if has_usage && !refused {
            return None;
        }
        self.quota_notice(chunk)
    }

    /// Actual usable context window cap for `model`, if this preset's server inflates its reported window.
    pub fn context_window_cap(&self, model: &str) -> Option<u64> {
        let lower = model.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return None;
        }
        self.context_window_caps
            .iter()
            .find_map(|(prefix, cap)| lower.starts_with(prefix.as_str()).then_some(*cap))
            .or_else(|| (lower == crate::agents::DEFAULT_MODEL).then_some(self.default_context_window_cap).flatten())
    }

    /// Caps a server-reported context window size by [`Self::context_window_cap`].
    pub fn effective_context_window(&self, model: &str, reported: u64) -> u64 {
        if reported == 0 {
            return 0;
        }
        self.context_window_cap(model).map_or(reported, |cap| reported.min(cap))
    }

    /// Caps a server-reported context window size using the active session model when available, falling back to the
    /// route model and [`Self::default_context_window_cap`] on the `"default"` route.
    pub fn effective_context_window_for(&self, route_model: &str, active_model: Option<&str>, reported: u64) -> u64 {
        if reported == 0 {
            return 0;
        }
        let cap = active_model
            .and_then(|model| self.context_window_cap(model))
            .or_else(|| self.context_window_cap(route_model))
            .or_else(|| route_model.trim().eq_ignore_ascii_case(crate::agents::DEFAULT_MODEL).then_some(self.default_context_window_cap).flatten());
        cap.map_or(reported, |cap| reported.min(cap))
    }
}

/// A program run to its exit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub program: String,
    pub args: Vec<String>,
}

/// Where a CLI may be: its file under the folder an environment variable names, or, with no variable, `path` as it
/// is, an absolute file or a name `PATH` finds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub env: Option<String>,
    pub path: String,
}

/// How many sessions one process of the agent serves, and how its process ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessScope {
    /// A process of its own for each session, ended by force with it.
    PerSession,
    /// A process tree of its own for each live session, kept warm across that session's turns: it runs in a temporary
    /// folder of its own and is closed by the end of its stdin so it reaps its helpers and unpacked files. Used by
    /// servers that cannot release sessions individually.
    PerSessionServer,
    /// One process, started when the first session needs it, serves every later session of the preset, each with its own
    /// folder, tool server and settings. It runs with a temporary folder of its own and is closed by the end of its stdin.
    Shared,
}

impl ProcessScope {
    /// Whether processes for this preset unpack into a private temporary folder and close gracefully via stdin EOF.
    pub fn uses_server_lifecycle(self) -> bool {
        matches!(self, Self::PerSessionServer | Self::Shared)
    }
}

/// One folder inside a registry agent's home that stores per-session files named `<sessionId><suffix>` directly beneath it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionFileFolder {
    pub folder: String,
    pub suffixes: Vec<String>,
}

/// Where a registry agent keeps per-session files and directories inside its Mixdog-owned home
/// (`<acp data>/homes/<preset id>`), relative to that home, so Mixdog can remove a deleted session's files and
/// reconcile unowned ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionStorage {
    /// Folders holding per-session files `<sessionId><suffix>` directly beneath each folder.
    pub files: Vec<SessionFileFolder>,
    /// Folders holding per-session subdirectories `<sessionId>/` directly beneath each folder.
    pub dirs: Vec<String>,
}

/// How the agent's program gets onto this machine and stays current.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Distribution {
    /// The vendor's CLI, found on `PATH` (the preset's `command`) or where its installer puts it.
    Cli {
        /// The vendor's installer for this platform; `None` where it has none.
        installer: Option<Command>,
        /// Where the installer puts the CLI. An installer changes `PATH` for new processes only, so a CLI not on
        /// this process's `PATH` is looked for here.
        installed_at: Vec<Location>,
        /// The CLI's own arguments that bring it to its newest version and exit; a current CLI exits 0 unchanged.
        update_args: Option<Vec<String>>,
    },
    /// A build of an agent of the ACP registry, which Mixdog keeps in a folder of its own (`<acp data>/bin/<preset id>/`)
    /// and names in that folder's `installed.json` (`{version, cmd, args, sha256}`). One on `PATH` is never run.
    Registry {
        /// Where the build to install comes from: the registry's newest, or one version held.
        source: BuildSource,
        /// The hosts a build's archive may come from, every redirect of its download included.
        allowed_archive_hosts: Vec<String>,
        /// The programs beside the build's own that it starts, relative to the folder the archive is unpacked into: an
        /// archive without one of them is no build, and each is left executable with it.
        helpers: Vec<String>,
        /// The registry's build of the agent runs on this system.
        supported: bool,
        /// The variable that gives the agent a home of Mixdog's own, `<acp data>/homes/<preset id>`: its sign-in and
        /// settings are none of another client's.
        home_env: String,
        /// The files of its home, relative to it, that hold its sign-in, the credential last: all of them there is an
        /// agent signed in, and a sign-in moves them into the home.
        sign_in_files: Vec<String>,
        /// Where per-session files and subdirectories live under the agent's home; `None` when Mixdog does not manage
        /// on-disk session files for this preset.
        session_storage: Option<SessionStorage>,
        /// Mixdog installs the build and keeps it current; `false` for a run that only uses the build the app installed.
        kept_current: bool,
    },
}

impl Distribution {
    /// As a run that never installs or updates the agent has it: what is on this machine is found as it is.
    pub fn without_mutations(self) -> Self {
        match self {
            Self::Cli { installed_at, .. } => Self::Cli { installer: None, installed_at, update_args: None },
            Self::Registry { source, allowed_archive_hosts, helpers, supported, home_env, sign_in_files, session_storage, .. } => {
                Self::Registry { source, allowed_archive_hosts, helpers, supported, home_env, sign_in_files, session_storage, kept_current: false }
            }
        }
    }
}

/// Where a registry agent's build to install comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuildSource {
    /// The newest build the agent `agent_id` of the registry's index at `index_url` offers.
    Index { index_url: String, agent_id: String },
    /// `version` and no other: the registry is not read, and an installed build of it or later is kept as it is.
    Pinned { version: Version, builds: Vec<PinnedBuild> },
}

impl BuildSource {
    /// The version Mixdog holds the agent at; `None` for one kept at the registry's newest.
    pub fn held(&self) -> Option<Version> {
        match self {
            Self::Pinned { version, .. } => Some(*version),
            Self::Index { .. } => None,
        }
    }
}

/// The build of a held version for one system, as the registry names systems.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedBuild {
    pub target: String,
    /// Its archive's address: HTTPS, on one of the preset's hosts.
    pub archive: String,
    /// The program, relative to the folder the archive is unpacked into.
    pub cmd: String,
    /// What the program starts with on this system, ahead of the preset's own arguments.
    pub args: Vec<String>,
    /// The archive's SHA-256, in lowercase hex.
    pub sha256: String,
}

/// How the user signs in to an agent from the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Login {
    /// The CLI's own interactive sign-in: it prints the page to open, reads the code that page shows from its stdin where
    /// the page gives one, and exits 0 once it stored the credential itself.
    Cli {
        args: Vec<String>,
        /// Variables the login runs without, so it prints its link instead of opening a browser of its own.
        env_remove: Vec<String>,
        /// The login may open its page in the system's browser itself.
        opens_browser: bool,
    },
    /// The protocol's `authenticate` with the method `method_id`, asked of a process of its own in a home of its own: the
    /// agent writes the line `link_line` followed by the page to open on its stderr, and answers once the user signed in
    /// there. Where the page sends the browser back to a loopback address of the agent's, the address the browser ended
    /// on, or its code, is delivered there for a browser on another machine.
    AcpAuthenticate {
        method_id: String,
        /// The agent opens the page in the system's browser itself.
        opens_browser: bool,
        /// What starts the agent's stderr line that names the sign-in page: it writes it whenever it asks for a sign-in.
        link_line: String,
    },
}

impl Login {
    /// What starts the agent's stderr line that asks for a sign-in in the browser; `None` for a CLI's own sign-in.
    pub fn link_line(&self) -> Option<&str> {
        match self {
            Self::AcpAuthenticate { link_line, .. } => Some(link_line),
            Self::Cli { .. } => None,
        }
    }

    /// The sign-in opens its page in the system's browser itself.
    pub fn opens_browser(&self) -> bool {
        match self {
            Self::Cli { opens_browser, .. } | Self::AcpAuthenticate { opens_browser, .. } => *opens_browser,
        }
    }
}

/// Where the signed-in account's quota is read. None asks a model or starts a conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsageReport {
    /// The CLI's own report: run to its exit with `args`, it prints one JSON object whose `command.data.groups` hold the
    /// quota's buckets (each with an `id`, a `window`, a `remaining_fraction` and a `reset_time`).
    Command {
        args: Vec<String>,
        /// Variables the report runs without so a failed token refresh prints its link instead of opening a browser
        /// (Linux: `DISPLAY` and `WAYLAND_DISPLAY`; macOS stays as it is because `agy`'s keychain read runs
        /// `/usr/bin/security` as a child process).
        env_remove: Vec<String>,
        /// Start the report as a single process that can start no other process on Windows: a job object
        /// active-process limit of 1 (with known on-disk launchers such as Scoop `.shim` files resolved
        /// to their real executable in upkeep), preventing a failed refresh from launching a browser.
        /// macOS stays as it is because `agy`'s keychain read runs `/usr/bin/security` as a child process.
        no_child_processes: bool,
    },
    /// Another preset's report: reads the shared account's quota through the preset whose id is `preset_id`, for a preset
    /// that runs under the very sign-in of that one.
    FromPreset { preset_id: String },
    /// The preset's own running server answers the quota itself: it lists the slash command `command` among a session's
    /// commands and answers a prompt of it with the quota of the account it runs under as text, with no model turn and
    /// no process started. A server that is not running, or serves no session, is not asked.
    Server { command: String },
}

/// How an agent runs with none of its own tools, for a session that is handed Mixdog's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OwnToolsOff {
    AgentFile(AgentFile),
    SessionMeta(SessionMeta),
}

/// The settings a session is opened and reopened with, under its `_meta` at `path`: the agent's own tools
/// `disabled_tools` off in every session, and, in one handed Mixdog's tools, the servers `eager_mcp_servers` whose tools
/// the model is offered by name with their schemas, and the preset's `mcp_max_output_bytes`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionMeta {
    pub path: Vec<String>,
    pub disabled_tools: Vec<String>,
    pub eager_mcp_servers: Vec<String>,
}

impl SessionMeta {
    /// The settings of a session that is handed Mixdog's tools (`handed`) or none, for an agent that takes `max_output`.
    pub fn settings(&self, handed: bool, max_output: Option<u64>) -> serde_json::Value {
        let mut settings = serde_json::json!({ "disabledTools": self.disabled_tools });
        if handed {
            settings["eagerMcpServers"] = serde_json::json!(self.eager_mcp_servers);
            if let Some(bytes) = max_output {
                settings["mcpMaxOutputBytes"] = serde_json::json!(bytes);
            }
        }
        settings
    }
}

/// How a CLI is started with none of its own tools, for a session that is handed Mixdog's: an agent definition the CLI
/// finds under its start folder, and the arguments that select it and start the CLI as such a session needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentFile {
    pub args: Vec<String>,
    /// Where the definition goes, under the folder the CLI is started in.
    pub file: String,
    /// The agent's name, the one `args` select.
    pub name: String,
    /// The definition's instructions to the model.
    pub body: String,
}

impl AgentFile {
    /// The definition of an agent with none of the CLI's tools and the tools `server` lists. The CLI declares a server's
    /// tool to the model with its schema only where the definition names it eager; any other it lists by name alone,
    /// behind a call that reads the schema from a file first. It leaves out the CLI's default prompt sections, which
    /// describe the CLI's own tools and workspace: Mixdog's prompt describes the session's.
    pub fn definition(&self, server: &str, tools: &[String]) -> String {
        let eager: String = tools.iter().map(|tool| format!("      {}:\n        eager: true\n", serde_json::Value::from(tool.as_str()))).collect();
        format!(
            "---\nname: {}\ndescription: Works with the tools Mixdog hands over.\ntools: []\nmcpServers:\n  - name: {server}\n    tools:\n{eager}subagent: false\nexcludeDefaultComponents: true\n---\n{}",
            self.name, self.body
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentPreset {
    pub id: String,
    /// The picker entry's name. The presets of one agent share it: the user sees one agent, and the presets apart by
    /// their providers.
    pub label: String,
    /// The name the cards of the agent's own tools' calls go by, `<tool_prefix>_<kind>`: the presets of one agent share it.
    pub tool_prefix: String,
    /// The route provider id a session on this agent carries.
    pub provider: String,
    /// The CLI as `PATH` finds it; for an agent of the registry, the name its program goes by.
    pub command: String,
    /// The arguments that start the agent's ACP mode.
    pub args: Vec<String>,
    pub scope: ProcessScope,
    /// `None` for an agent whose own tools stay on when a session is handed Mixdog's.
    pub own_tools_off: Option<OwnToolsOff>,
    /// The arguments that print the CLI's version and exit; an agent of the registry is never run for its version.
    pub version_args: Vec<String>,
    /// Set for the agent's version, ACP, sign-in and usage runs, not for its install and update runs.
    pub env: Vec<(String, String)>,
    pub minimum_version: Version,
    pub quirks: Quirks,
    pub distribution: Distribution,
    pub login: Option<Login>,
    /// `None` for an agent whose CLI reports no quota.
    pub usage: Option<UsageReport>,
    /// The provider of Mixdog's own that signs in with the same vendor and reads the same quota: the agent's usage is
    /// priced as that provider's, and an account connected both ways is one quota entry, the provider's.
    pub same_quota_as: Option<String>,
}

fn antigravity_installer() -> Command {
    let command = |program: &str, args: &[&str]| Command { program: program.into(), args: args.iter().map(|arg| (*arg).to_owned()).collect() };
    if cfg!(windows) {
        command(
            "powershell",
            &["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", "irm https://antigravity.google/cli/install.ps1 | iex"],
        )
    } else {
        command("bash", &["-c", "curl -fsSL https://antigravity.google/cli/install.sh | bash"])
    }
}

/// Where the agy CLI is, past `agy` on `PATH`: where its installer puts it, the folders Homebrew links into (which an app
/// started from the Finder or the Dock has no `PATH` to), and the same under its other name.
fn antigravity_installed_at() -> Vec<Location> {
    let under = |env: &str, path: &str| Location { env: Some(env.into()), path: path.into() };
    let at = |path: &str| Location { env: None, path: path.into() };
    if cfg!(windows) {
        return vec![under("LOCALAPPDATA", "agy/bin/agy.exe"), at("antigravity"), under("LOCALAPPDATA", "agy/bin/antigravity.exe")];
    }
    let homebrew: &[&str] = if cfg!(target_os = "macos") { &["/opt/homebrew/bin", "/usr/local/bin"] } else { &[] };
    let mut found = vec![under("HOME", ".local/bin/agy")];
    found.extend(homebrew.iter().map(|folder| at(&format!("{folder}/agy"))));
    found.extend([at("antigravity"), under("HOME", ".local/bin/antigravity")]);
    found.extend(homebrew.iter().map(|folder| at(&format!("{folder}/antigravity"))));
    found
}

/// Environment variables for Google's official ACP server: keep its sign-in in its own home file, and point Python's
/// `webbrowser` (`BROWSER`) at Mixdog's own helper subcommand so no shell or system browser runs and the URL is written
/// directly to stderr behind a marker. When this executable's path cannot be expressed for `webbrowser`, `BROWSER` is
/// still set to a non-shell no-op executable so the agent never opens a system or console browser, while the agent's
/// own link line stays the URL source.
fn antigravity_env() -> Vec<(String, String)> {
    let browser = crate::login::current_browser_env();
    if let Some(reason) = browser.fallback_reason {
        mixdog_rt::node_stderr!("[acp.login] preset=antigravity stage=browser_fallback reason={}", reason.as_str());
    }
    vec![("AGY_ACP_FORCE_FILE_STORAGE".into(), "1".into()), ("BROWSER".into(), browser.value)]
}

/// Google's official ACP server held at 1.5.2, the build this preset was measured on, from Google's own download host.
/// No build for an Intel Mac, where 1.5.2 hangs at its start and the preset is not supported.
fn official_server_builds() -> BuildSource {
    let build = |target: &str, folder: &str, file: &str, cmd: &str, sha256: &str| PinnedBuild {
        target: target.into(),
        archive: format!("https://dl.google.com/agy-extensions/releases/{folder}/agy-acp-server-1.5.2-{file}.zip"),
        cmd: cmd.into(),
        args: if folder == "linux" { vec!["--uid=".into()] } else { Vec::new() },
        sha256: sha256.into(),
    };
    BuildSource::Pinned {
        version: Version::new(1, 5, 2),
        builds: vec![
            build("windows-x86_64", "windows", "windows-x86_64", "agy_acp_server.exe", "5cbadd4f4df698572473d8890fc26ec2dc1724501f06e3a963941daec2bd21d6"),
            build("windows-aarch64", "windows", "windows-arm64", "agy_acp_server.exe", "8a4b2ea8df2ffefae33309348752e9119d21a6d36090c0eb48631c2e8f5781ab"),
            build("darwin-aarch64", "macos", "darwin-arm64", "agy_acp_server.par", "123a16d5c40a8ac99e20f01a62b68dd860fd96b1c528dfb8eaa37ca8733d4845"),
            build("linux-x86_64", "linux", "linux-x86_64", "agy_acp_server.par", "99dd8612450805011619d7b8447ce374c289e00549d8557f36790e1dd6256852"),
            build("linux-aarch64", "linux", "linux-arm64", "agy_acp_server.par", "e729e05ef54ef0763e48900032466b47fa7c9939cde257f93ba49410ab577acb"),
        ],
    }
}

/// The model ids of Google's own models in Antigravity's list: Google's official ACP server runs them, and offers no
/// other model to a client it does not name as an editor.
fn gemini() -> Vec<String> {
    vec!["gemini-".into()]
}

/// What the agy CLI and Google's official ACP server share.
fn antigravity_quirks() -> Quirks {
    Quirks {
        // Its `session/load` replays past tool calls.
        reopen: Reopen::Resume,
        system_prompt_append: Some(vec!["antigravity".into(), "systemPrompt".into(), "append".into()]),
        // agy 1.5.20 keeps the appendix its `session/new` was given and runs a resume's beside it (each resume's in
        // place of the last resume's): reopened under a changed prompt, it would hold the old and the new one.
        reopen_takes_prompt: false,
        replies_without_prompt: true,
        mcp_tool_name: Some("mcp_{server}_{tool}".into()),
        // 1.5.16 ends every call of a tool of a server `session/new` names after exactly 3 minutes ("timed out after
        // 3m0s: context deadline exceeded"), its documented default; its `timeoutSeconds` setting does not reach such a
        // server, as a field of the entry, under its `_meta` or in the agent definition. The official server 1.5.2 does
        // the same.
        mcp_call_deadline: Some(std::time::Duration::from_secs(180)),
        account_refusals: vec!["has been disabled in this account".into()],
        // 1.5.15 sends a failure inside a turn as the text chunk "\n⚠ <error>\n" and ends the prompt with
        // `end_turn` and no usage; it answers a prompt of a session it does not hold with the error
        // "Session not found: <id>".
        // "Failed to rebuild agent" is not in 1.5.15 and is held for the versions other clients met it in.
        failure_mark: Some("⚠".into()),
        quota_notice_prefix: None,
        signed_out_failures: vec!["UNAUTHENTICATED".into(), "(code 401)".into()],
        lost_session_failures: vec!["Session not found".into(), "Failed to rebuild agent".into()],
        effort_tiers: ["low", "medium", "high", "xhigh"].map(str::to_owned).to_vec(),
        own_orchestration: vec!["gemini-pro-orchestrator".into()],
        plan_name: Some(["antigravity", "tier", "name"].map(str::to_owned).to_vec()),
        model_scope: ModelScope::ExceptPrefixes(gemini()),
        runs_default: false,
        append_tool_guidance: true,
        mcp_max_output_bytes: None,
        max_inline_text_bytes: None,
        fs_read_text_file: true,
        context_window_caps: vec![("gpt-oss".into(), 128_000), ("gemini-4-".into(), 256_000), ("gemini-".into(), 256_000), ("claude-".into(), 256_000)],
        default_context_window_cap: None,
        chars_per_token_x100: None,
    }
}

/// The presets Mixdog ships. Antigravity's Gemini models run on Google's official ACP server, every other model on the
/// agy CLI: each preset is a provider of its own, signed in on its own (the server in a home Mixdog keeps, the CLI where
/// the CLI keeps it), so each reads the quota of the account it runs under, priced as the provider that signs in with
/// Google.
pub fn builtin() -> Vec<AgentPreset> {
    let official = AgentPreset {
        id: "antigravity".into(),
        // One Antigravity to the user: the two presets are told apart by their providers alone.
        label: "Antigravity".into(),
        tool_prefix: "antigravity".into(),
        provider: "acp-antigravity".into(),
        command: "agy_acp_server".into(),
        args: Vec::new(),
        // The official server advertises no `session/close` and keeps each session's `localharness_external` helper alive
        // until the server exits: each live session owns its own server tree, closed via stdin EOF when discarded.
        scope: ProcessScope::PerSessionServer,
        // With every built-in tool off, the server offers its model the MCP tools and its resource reads alone.
        own_tools_off: Some(OwnToolsOff::SessionMeta(SessionMeta {
            path: vec!["antigravity".into()],
            disabled_tools: [
                "list_directory",
                "search_directory",
                "find_file",
                "view_file",
                "create_file",
                "edit_file",
                "run_command",
                "ask_question",
                "invoke_subagent",
                "run_workflow",
                "generate_image",
                "search_web",
                "read_url_content",
                "schedule",
                "finish",
            ]
            .map(str::to_owned)
            .to_vec(),
            // A server not named eager has its tools behind a read of each one's schema from a file.
            eager_mcp_servers: vec![crate::mcp::SERVER_NAME.into()],
        })),
        // The server has no version flag: it names its version in `initialize`.
        version_args: Vec::new(),
        // Its sign-in is kept in a file of its home, not in the system's keychain entry every other client of Google shares.
        // It opens no browser: a check or a sign-out that meets a sign-in it asks for shows nothing, a terminal browser
        // never holds it, and the sign-in's page is opened by the window that asked for it, on whichever machine it is.
        env: antigravity_env(),
        // The build whose settings and answers this preset was measured on.
        minimum_version: Version::new(1, 5, 2),
        quirks: Quirks {
            // It replies only to a prompt.
            replies_without_prompt: false,
            // Neon / official ACP server may emit either `_meta.mcp` or `mcp_mixdog_<tool>` in `name`.
            mcp_tool_name: Some("mcp_{server}_{tool}".into()),
            // No `⚠` failure mark: RPC errors arrive as prompt errors, while CCPA quota exhaustion in 1.5.2 arrives as
            // one plain `agent_message_chunk` (`quota_errors.py`) followed by a normal `end_turn`.
            failure_mark: None,
            quota_notice_prefix: Some("Usage Limit Reached\n\nYou have reached your current quota for this period.".into()),
            signed_out_failures: vec!["UNAUTHENTICATED".into(), "(code 401)".into(), "Authentication required".into()],
            // It answers a prompt of a session it does not hold with -32002, which is a lost session whatever it says.
            lost_session_failures: vec!["Session not found".into(), "session is unknown".into()],
            model_scope: ModelScope::OnlyPrefixes(gemini()),
            runs_default: true,
            // Mixdog's own prompt already says how to group calls and give a tool its items as an array, and the server
            // shows a call's result whole.
            append_tool_guidance: false,
            // Measured on agy_acp_server 1.5.2:
            // - Above 4096 bytes the server offloads an MCP result (and each image block over this raw-byte threshold)
            //   to a file instead of passing it inline. Setting mcpMaxOutputBytes to IMAGE_TARGET_RAW_SIZE
            //   (3,932,160 B = 3.75 MiB raw / 5 MiB base64) acts as the hard ceiling while Mixdog sends tool images
            //   at the native 1568 px / 256 KiB base64 JPEG target.
            // - At mcpMaxOutputBytes = 3,932,160 the server passes text inline and hard-truncates at 49,152 B (48 KiB)
            //   without saving a file. Setting max_inline_text_bytes to 44 KiB (45,056 B = the measured 49,152 B cut
            //   minus 4 KiB headroom for the offload/truncation notice and block joining) offloads larger text to a
            //   Mixdog artifact file before the server cuts it silently (including for read/shell/task/skill).
            mcp_max_output_bytes: Some(mixdog_imaging::policy::IMAGE_TARGET_RAW_SIZE),
            max_inline_text_bytes: Some(44 * 1024),
            // Disable fs.readTextFile on the official/Neon server so it routes file reads through Mixdog's `read` tool.
            fs_read_text_file: false,
            default_context_window_cap: Some(256_000),
            // Measured on Gemini 4 Neon (2.86 chars/tok on 11 handoffs, 3.28-3.33 on 331 tool rounds; harness counter 3.0).
            chars_per_token_x100: Some(mixdog_agent::compact::estimate::ACP_ANTIGRAVITY_CHARS_PER_TOKEN_X100),
            ..antigravity_quirks()
        },
        distribution: Distribution::Registry {
            // The registry's `antigravity-acp` became the agy CLI after 1.5.2, which is not this server.
            source: official_server_builds(),
            allowed_archive_hosts: vec!["dl.google.com".into()],
            // The harness the server drives: without it the server starts and fails each turn ("Localharness not found.").
            helpers: vec![if cfg!(windows) { "localharness_external.exe" } else { "localharness_external" }.into()],
            // 1.5.2 hangs at its start on an Intel Mac.
            supported: !(cfg!(target_os = "macos") && cfg!(target_arch = "x86_64")),
            home_env: "GEMINI_HOME".into(),
            sign_in_files: vec!["antigravity-acp/settings.json".into(), "antigravity-acp/acp_token.json".into()],
            session_storage: Some(SessionStorage {
                files: vec![SessionFileFolder {
                    folder: "antigravity-acp/conversations".into(),
                    suffixes: vec![".db".into(), ".db-wal".into(), ".db-shm".into(), ".meta".into()],
                }],
                dirs: vec!["antigravity-acp/brain".into()],
            }),
            kept_current: true,
        },
        // Google's own sign-in, whose page sends the browser back to the server's loopback address.
        login: Some(Login::AcpAuthenticate {
            method_id: "oauth-personal".into(),
            opens_browser: false,
            link_line: "Open the following link to authenticate the ACP server:".into(),
        }),
        // Measured: agy_acp_server 1.5.2 lists `usage` among its commands and answers it itself in under a second. The
        // CLI's report is of the CLI's sign-in, which need not be this server's.
        usage: Some(UsageReport::Server { command: "usage".into() }),
        same_quota_as: Some("antigravity-oauth".into()),
    };
    let cli = AgentPreset {
        id: "antigravity-cli".into(),
        label: "Antigravity".into(),
        tool_prefix: "antigravity".into(),
        provider: "acp-antigravity-cli".into(),
        command: "agy".into(),
        args: vec!["acp".into(), "--disable-telemetry".into()],
        // Its own tools are off through the agent definition in the folder it starts in, which differs by session.
        scope: ProcessScope::PerSession,
        // A custom agent whose `tools` list is empty has none of the CLI's file, shell, search and planning tools. The
        // CLI asks the client before each call of an MCP tool, and with none of its own tools all it asks about are
        // Mixdog's calls, which the session's own pipeline judges: it asks nothing.
        own_tools_off: Some(OwnToolsOff::AgentFile(AgentFile {
            args: vec!["--agent".into(), "mixdog".into(), "--dangerously-skip-permissions".into()],
            file: ".agents/agents/mixdog/agent.md".into(),
            name: "mixdog".into(),
            body: "You are a coding agent working in the user's workspace, with the tools Mixdog hands you.\n".into(),
        })),
        version_args: vec!["--version".into()],
        // The CLI spawns `--bg-updater` detached (`DETACHED_PROCESS`), which opens a visible console on Windows for
        // its `--version` check and can replace the binary under a running session; `agy` checks
        // `AGY_CLI_DISABLE_AUTO_UPDATE == "true"` literally, not `"1"`.
        env: vec![("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into())],
        distribution: Distribution::Cli {
            installer: Some(antigravity_installer()),
            installed_at: antigravity_installed_at(),
            update_args: Some(vec!["update".into()]),
        },
        // Without a display the CLI prints its sign-in link only; Windows and macOS always have one.
        login: Some(Login::Cli {
            args: vec!["acp".into(), "--login".into()],
            env_remove: vec!["DISPLAY".into(), "WAYLAND_DISPLAY".into()],
            opens_browser: cfg!(windows) || cfg!(target_os = "macos"),
        }),
        // The `/usage` command in print mode: the account's quota as data, with no turn.
        // On a failed token refresh (for example after wake before the network is back), `agy` tries to open a Google
        // sign-in page: Windows runs the real CLI executable in a job with an active-process limit of 1 (resolving
        // Scoop shims on disk) so it cannot launch `rundll32.exe`, Linux drops `DISPLAY` and `WAYLAND_DISPLAY` so
        // `agy` prints its link only, and macOS stays as it is because `agy`'s keychain read (`zalando/go-keyring`)
        // runs `/usr/bin/security` as a child process.
        usage: Some(UsageReport::Command {
            args: vec!["--print".into(), "/usage".into(), "--output-format".into(), "json".into()],
            env_remove: if cfg!(target_os = "linux") { vec!["DISPLAY".into(), "WAYLAND_DISPLAY".into()] } else { Vec::new() },
            no_child_processes: cfg!(windows),
        }),
        // `agy acp` 1.5.21 does not list `usage` and hands the text to its model (a 25 s turn of about 49k tokens): the
        // official server, which answers it, runs under a sign-in of its own, so the CLI's quota is its own report's.
        same_quota_as: Some("antigravity-oauth".into()),
        // Below it the CLI lists only Gemini models to a client that is not an allowed editor.
        minimum_version: Version::new(1, 5, 1),
        quirks: antigravity_quirks(),
    };
    vec![official, cli]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_read_from_the_clis_own_line() {
        assert_eq!(Version::find("1.3.3\n"), Some(Version::new(1, 3, 3)));
        assert_eq!(Version::find("agy version 1.5.14 (build 7)"), Some(Version::new(1, 5, 14)));
        assert_eq!(Version::find("no version here"), None);
        assert!(Version::new(1, 3, 3) < Version::new(1, 5, 1));
        assert!(Version::new(1, 10, 0) > Version::new(1, 5, 1));
    }

    fn shipped(id: &str) -> AgentPreset {
        builtin().into_iter().find(|preset| preset.id == id).expect("the preset")
    }

    /// Antigravity's two presets are two providers that split its models between them, every model to exactly one, and
    /// both price their usage as the provider that signs in with Google.
    #[test]
    fn the_official_server_runs_the_gemini_models_and_the_cli_every_other() {
        let (official, cli) = (shipped("antigravity"), shipped("antigravity-cli"));
        // One Antigravity to the user: one name, and one name for its own tools' cards.
        assert_eq!((official.provider.as_str(), official.label.as_str(), official.tool_prefix.as_str()), ("acp-antigravity", "Antigravity", "antigravity"));
        assert_eq!((cli.provider.as_str(), cli.label.as_str(), cli.tool_prefix.as_str()), ("acp-antigravity-cli", "Antigravity", "antigravity"));
        for model in ["gemini-4-neon-high", "gemini-3.8-flash", "claude-opus-5-5-low", "gpt-oss-120b-medium", "m1"] {
            let runs = [&official, &cli].map(|preset| preset.quirks.model_scope.admits(model));
            assert_eq!(runs, [model.starts_with("gemini-"), !model.starts_with("gemini-")], "{model}");
        }
        assert_eq!((official.quirks.runs_default, cli.quirks.runs_default), (true, false));
        assert_eq!((official.quirks.chars_per_token(), cli.quirks.chars_per_token()), (Some(3.0), None));
        assert_eq!([&official, &cli].map(|preset| preset.same_quota_as.as_deref()), [Some("antigravity-oauth"); 2]);
        // Each reads the account it runs under: the server answers its own, the CLI reports its own.
        assert_eq!(official.usage, Some(UsageReport::Server { command: "usage".into() }));
        assert_eq!(
            cli.usage,
            Some(UsageReport::Command {
                args: vec!["--print".into(), "/usage".into(), "--output-format".into(), "json".into()],
                env_remove: if cfg!(target_os = "linux") { vec!["DISPLAY".into(), "WAYLAND_DISPLAY".into()] } else { Vec::new() },
                no_child_processes: cfg!(windows),
            })
        );
        assert!(matches!(official.distribution, Distribution::Registry { .. }) && official.version_args.is_empty());
        assert!(matches!(cli.distribution, Distribution::Cli { .. }));
    }

    /// The official server is held at 1.5.2, the registry not followed: each system's archive and SHA-256 as measured on
    /// Google's own download host, and a build exactly where the preset is supported (none for an Intel Mac).
    #[test]
    fn the_official_server_is_held_at_its_measured_version() {
        let Distribution::Registry { source: BuildSource::Pinned { version, builds }, allowed_archive_hosts, supported, .. } =
            shipped("antigravity").distribution
        else {
            panic!("the official server is held at one version")
        };
        assert_eq!(version, Version::new(1, 5, 2));
        let releases = "https://dl.google.com/agy-extensions/releases";
        let measured = [
            (
                "windows-x86_64",
                "windows/agy-acp-server-1.5.2-windows-x86_64.zip",
                "agy_acp_server.exe",
                "5cbadd4f4df698572473d8890fc26ec2dc1724501f06e3a963941daec2bd21d6",
            ),
            (
                "windows-aarch64",
                "windows/agy-acp-server-1.5.2-windows-arm64.zip",
                "agy_acp_server.exe",
                "8a4b2ea8df2ffefae33309348752e9119d21a6d36090c0eb48631c2e8f5781ab",
            ),
            (
                "darwin-aarch64",
                "macos/agy-acp-server-1.5.2-darwin-arm64.zip",
                "agy_acp_server.par",
                "123a16d5c40a8ac99e20f01a62b68dd860fd96b1c528dfb8eaa37ca8733d4845",
            ),
            (
                "linux-x86_64",
                "linux/agy-acp-server-1.5.2-linux-x86_64.zip",
                "agy_acp_server.par",
                "99dd8612450805011619d7b8447ce374c289e00549d8557f36790e1dd6256852",
            ),
            (
                "linux-aarch64",
                "linux/agy-acp-server-1.5.2-linux-arm64.zip",
                "agy_acp_server.par",
                "e729e05ef54ef0763e48900032466b47fa7c9939cde257f93ba49410ab577acb",
            ),
        ];
        let named: Vec<(&str, String, &str, &str)> =
            builds.iter().map(|build| (build.target.as_str(), build.archive.clone(), build.cmd.as_str(), build.sha256.as_str())).collect();
        let expected: Vec<(&str, String, &str, &str)> =
            measured.iter().map(|&(target, file, cmd, sha256)| (target, format!("{releases}/{file}"), cmd, sha256)).collect();
        assert_eq!(named, expected);
        for build in &builds {
            assert!(crate::registry::allowed_archive(&build.archive, &allowed_archive_hosts), "{build:?}");
            let args: &[&str] = if build.target.starts_with("linux") { &["--uid="] } else { &[] };
            assert_eq!(build.args, args, "{build:?}");
        }
        let here = crate::registry::this_target();
        assert_eq!(supported, here.is_some_and(|target| builds.iter().any(|build| build.target == target)), "{here:?}");
    }

    /// The CLI is looked for under its other name too, and on macOS in the folders Homebrew links into, which an app
    /// started from the Finder has no `PATH` to.
    #[test]
    fn the_cli_is_looked_for_under_both_names_and_where_homebrew_links_it() {
        let Distribution::Cli { installed_at, .. } = shipped("antigravity-cli").distribution else { panic!("the CLI's preset") };
        let paths: Vec<&str> = installed_at.iter().map(|location| location.path.as_str()).collect();
        assert!(paths.contains(&"antigravity"), "{paths:?}");
        if cfg!(target_os = "macos") {
            for path in ["/opt/homebrew/bin/agy", "/usr/local/bin/agy"] {
                assert!(paths.contains(&path), "{paths:?}");
            }
        }
    }

    /// A session handed Mixdog's tools asks the official server for its whole results and Mixdog's tools by name; one
    /// handed none only has the server's own tools off.
    #[test]
    fn the_official_servers_session_settings_depend_on_whether_it_is_handed_the_tools() {
        let official = shipped("antigravity");
        let Some(OwnToolsOff::SessionMeta(meta)) = &official.own_tools_off else { panic!("the official server is told its settings") };
        let handed = meta.settings(true, official.quirks.mcp_max_output_bytes);
        assert_eq!(
            (&handed["mcpMaxOutputBytes"], &handed["eagerMcpServers"]),
            (&serde_json::json!(mixdog_imaging::policy::IMAGE_TARGET_RAW_SIZE), &serde_json::json!(["mixdog"]))
        );
        assert_eq!(handed["disabledTools"].as_array().map(Vec::len), Some(15));
        assert_eq!(meta.settings(false, official.quirks.mcp_max_output_bytes), serde_json::json!({ "disabledTools": handed["disabledTools"] }));
    }

    #[test]
    fn official_quota_notice_matches_only_verbatim_limit_chunks() {
        let (official, cli) = (shipped("antigravity"), shipped("antigravity-cli"));
        let base = "Usage Limit Reached\n\nYou have reached your current quota for this period.";
        let with_delay = format!("{base} Your limit will reset in 3 days, 8 hours.");
        let with_moment = format!("{base} Your limit will reset on Apr 15, 2026 12:00 UTC.");

        assert_eq!(official.quirks.quota_notice(base).as_deref(), Some(base));
        assert_eq!(official.quirks.quota_notice(&with_delay).as_deref(), Some(with_delay.as_str()));
        assert_eq!(official.quirks.quota_notice(&with_moment).as_deref(), Some(with_moment.as_str()));
        assert_eq!(official.quirks.trailing_failure_notice(&with_delay, false, false).as_deref(), Some(with_delay.as_str()));
        assert_eq!(official.quirks.trailing_failure_notice(&with_delay, true, true).as_deref(), Some(with_delay.as_str()));
        assert_eq!(official.quirks.trailing_failure_notice(&with_delay, true, false), None, "a normal answer ending on the words is a reply");

        assert_eq!(official.quirks.quota_notice("Usage Limit Reached\n\nHere is how we handle quota errors."), None);
        assert_eq!(official.quirks.quota_notice(&format!("{base}\n\nExtra paragraph.")), None);
        assert_eq!(official.quirks.quota_notice(&format!("{base} Something else.")), None);
        assert_eq!(official.quirks.quota_notice(&format!("Quote:\n\n{base}")), None);
        assert_eq!(cli.quirks.quota_notice(&with_delay), None);
    }
}
