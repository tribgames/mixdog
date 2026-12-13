//! The account's quota asked of the agent's own server: a command the server answers itself, with no model turn
//! ([`crate::preset::UsageReport::Server`]). A shared server is asked on one session kept for it beside the sessions it
//! serves, and only while it runs and serves another: the quota session never keeps a process running that would
//! otherwise end. A preset whose every session runs a server of its own is asked on a server started for the read, as a
//! question's is, under the same sign-in, which ends with the answer.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::Weak;

use mixdog_core_api::domain::common::AbsPath;
use mixdog_rt::TaskClass;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

use crate::agents::Agents;
use crate::agents::lock;
use crate::connection::Incoming;
use crate::connection::RpcError;
use crate::host::OwnHostOwner;
use crate::preset::AgentPreset;
use crate::preset::ProcessScope;
use crate::session::AgentSession;
use crate::session::Open;
use crate::session::Program;
use crate::session::not_offered;
use crate::shared::SharedServer;

/// What the agent is told when it calls a Mixdog tool or asks a permission on the quota session: it runs no turn.
const NO_TURN: &str = "This session only reads the account's quota.";

/// The quota session while a read holds it. It goes back to be kept when the read ends, whatever it read: ending a
/// session on a server that closes none stops that server from taking the sessions after it. Only a read that ends
/// with its command sent and unanswered ends the session, which cannot be asked again with a prompt open on it.
struct Asking<'a> {
    kept: &'a Mutex<Option<Arc<AgentSession>>>,
    session: Arc<AgentSession>,
    open: bool,
    prompt: Option<u64>,
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        if self.open {
            if self.prompt.is_some() {
                self.session.cancel(self.prompt);
            }
            self.session.end();
        } else {
            *lock(self.kept) = Some(self.session.clone());
        }
    }
}

/// Marks a server as one that is not asked the quota, unless disarmed: a server that does not list the command, or
/// lists nothing while the read waits, would hand the text to its model.
struct Unlisted<'a> {
    unread: &'a Mutex<Weak<SharedServer>>,
    server: Weak<SharedServer>,
    armed: bool,
}

impl Drop for Unlisted<'_> {
    fn drop(&mut self) {
        if self.armed {
            *lock(self.unread) = self.server.clone();
        }
    }
}

impl Agents {
    /// A session left `server`: the quota session kept on it is ended once it is the last one there, so the server
    /// ends as it would with no quota read of it. A read under way is waited for first.
    pub(crate) fn release_quota(self: &Arc<Self>, server: &Arc<SharedServer>) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let (agents, server) = (self.clone(), server.clone());
        drop(mixdog_rt::spawn("acp.quota.release", TaskClass::Work, async move {
            let Ok(_permit) = agents.quota_gate.acquire().await else { return };
            let ended = {
                let mut kept = lock(&agents.quota);
                if kept.as_ref().is_some_and(|session| session.on_server(&server) && !server.serves_besides(Some(&session.session_id))) {
                    kept.take()
                } else {
                    None
                }
            };
            if let Some(session) = ended {
                session.end();
            }
        }));
    }

    /// The quota as `preset`'s server answers its slash command `command`, in the shape of the CLI's report
    /// (`command.data`). `None`: the server is not asked (a shared one that is not running, serves no other session, or
    /// did not answer with a quota report before), or its answer was no quota report.
    pub(crate) async fn asked_report(self: &Arc<Self>, preset: &AgentPreset, command: &str) -> Option<Value> {
        let Ok(_permit) = self.quota_gate.acquire().await else { return None };
        if preset.scope == ProcessScope::PerSessionServer {
            return self.asked_own_server(preset, command).await;
        }
        let (server, held) = {
            let mut kept = lock(&self.quota);
            // The kept session is asked for as long as its server serves another session, whether or not that server is
            // the one new sessions open on: a server that takes no more serves the sessions it has until they leave.
            let on_kept = kept.as_ref().and_then(|session| {
                let server = session.shared_server().filter(|server| server.serves_besides(Some(&session.session_id)))?;
                (!session.gone().is_cancelled()).then_some(server)
            });
            match on_kept {
                Some(server) => (server, kept.take()),
                None => {
                    if let Some(session) = kept.take() {
                        session.end();
                    }
                    let server = self.running_shared(&preset.id).filter(|server| server.serves_besides(None))?;
                    (server, None)
                }
            }
        };
        let mark = Arc::downgrade(&server);
        if lock(&self.quota_unread).ptr_eq(&mark) {
            *lock(&self.quota) = held;
            return None;
        }
        let session = match held {
            // The kept session is asked on a server that takes no new one as well.
            Some(session) => session,
            None => self.open_quota_session(preset, &server).await?,
        };
        let mut asking = Asking { kept: &self.quota, session: session.clone(), open: false, prompt: None };
        let Ok(_in_use) = session.try_enter_use() else { return None };
        let mut unlisted = Unlisted { unread: &self.quota_unread, server: mark.clone(), armed: true };
        if !session.lists_command(command).await {
            return None;
        }
        unlisted.armed = false;
        let said = said_to(preset, &session, command, &mut asking.open, &mut asking.prompt).await?;
        match report_of(&said) {
            Ok(report) => Some(report),
            Err(why) => {
                *lock(&self.quota_unread) = mark;
                tracing::warn!("[usage] {}'s server answered /{command} with no quota report ({why}); it is not asked again", preset.label);
                None
            }
        }
    }

    /// [`Self::asked_report`] of a [`ProcessScope::PerSessionServer`] preset, on a server of the read's own: no server
    /// another session runs on takes a second session. Ending the read ends that server.
    async fn asked_own_server(self: &Arc<Self>, preset: &AgentPreset, command: &str) -> Option<Value> {
        let program = self.quota_program(preset);
        let open = self.quota_open(preset, &program)?;
        self.await_ephemeral_stops(&preset.id).await;
        let opening = self.begin_session_open();
        let files = self.parts.files.clone();
        let owned = match self.open_own_server(preset, &program, OwnHostOwner::Ephemeral(None), None, files, open, Arc::new(|| {}), Box::new(|| {})).await {
            Ok(owned) => owned,
            Err(fault) => {
                tracing::warn!("[usage] {}'s server opened no session to read the quota on: {fault}", preset.label);
                return None;
            }
        };
        let session = owned.session().clone();
        let _live = opening.into_live_ephemeral(preset.id.clone(), session.session_id.clone());
        if !session.lists_command(command).await {
            return None;
        }
        let said = said_to(preset, &session, command, &mut false, &mut None).await?;
        report_of(&said).map_err(|why| tracing::warn!("[usage] {}'s server answered /{command} with no quota report ({why})", preset.label)).ok()
    }

    async fn open_quota_session(&self, preset: &AgentPreset, server: &Arc<SharedServer>) -> Option<Arc<AgentSession>> {
        let lease = server.lease()?;
        let program = self.quota_program(preset);
        let open = self.quota_open(preset, &program)?;
        match AgentSession::open_on_shared_owned(lease, open, Arc::new(|| {}), Box::new(|| {})).await {
            Ok(owned) => Some(owned.into_parts().0),
            Err(fault) => {
                tracing::warn!("[usage] {}'s server opened no session to read the quota on: {fault}", preset.label);
                None
            }
        }
    }

    fn quota_program(&self, preset: &AgentPreset) -> Program {
        lock(&self.slots).get(&preset.id).and_then(|slot| slot.program.clone()).unwrap_or_else(|| Program::at(preset.command.clone()))
    }

    /// The quota session's open: no conversation, no tools, no rules, in the folder the agent is checked in.
    fn quota_open<'a>(&'a self, preset: &'a AgentPreset, program: &'a Program) -> Option<Open<'a>> {
        Some(Open {
            preset,
            program,
            cwd: AbsPath::new(self.parts.probe_cwd.clone())?,
            definitions: &self.parts.definitions,
            stored: None,
            rules: None,
            held: None,
            grants: Arc::default(),
            handed: None,
            temp: None,
        })
    }
}

/// What `session`'s server said to `/command`, which it lists; `open` and `prompt` follow the command from the session's
/// attach to its answer. `None`: no whole answer, a failed or a cancelled one.
async fn said_to(preset: &AgentPreset, session: &AgentSession, command: &str, open: &mut bool, prompt: &mut Option<u64>) -> Option<String> {
    let (waiting, mut stream) = session.attach(true);
    *open = true;
    let sent = session.prompt(vec![json!({ "type": "text", "text": format!("/{command}") })]).await.ok()?;
    *prompt = Some(sent);
    let mut said = String::new();
    let answer = collect_command_answer(session, sent, waiting, &mut stream, &mut said).await?;
    (*open, *prompt) = (false, None);
    session.detach_quiet(stream).await;
    match answer {
        Err(error) => {
            tracing::warn!("[usage] {}'s server did not answer /{command}: {}", preset.label, error.message);
            None
        }
        // What was said before a cancelled answer is not the whole report.
        Ok(answer) if answer["stopReason"] == "cancelled" => None,
        Ok(_) => Some(said),
    }
}

async fn collect_command_answer(
    session: &AgentSession,
    prompt: u64,
    waiting: Vec<Incoming>,
    stream: &mut mpsc::UnboundedReceiver<Incoming>,
    said: &mut String,
) -> Option<Result<Value, RpcError>> {
    let mut queue: VecDeque<Incoming> = waiting.into();
    loop {
        let next = match queue.pop_front() {
            Some(next) => Some(next),
            None => tokio::select! {
                biased;
                () = session.gone().cancelled() => None,
                next = stream.recv() => next,
            },
        };
        match next? {
            Incoming::Notification { method, params, .. } if method == "session/update" => {
                let update = &params["update"];
                if update["sessionUpdate"] == "agent_message_chunk"
                    && let Some(chunk) = update["content"]["text"].as_str()
                {
                    said.push_str(chunk);
                }
            }
            Incoming::Request { id, method, .. } if method == "session/request_permission" => session.refuse(id),
            Incoming::Request { id, method, .. } => {
                session.answer(id, Err(not_offered(&method)));
            }
            Incoming::Tool(ask) => ask.refuse(NO_TURN),
            Incoming::Response { id, result } if id == prompt => return Some(result),
            Incoming::Notification { .. } | Incoming::Response { .. } => {}
        }
    }
}

/// The server's quota answer as the CLI's report (`groups` of `buckets`, each with an `id`, a `window`, a
/// `remaining_fraction` and a `reset_time` where the answer names one): the lines under `### Quota Limits`, a group
/// per `- **name**` and a bucket per `- **label:** N% remaining (resets …)` under it. An answer that is not that, in
/// any line it would be read from, is an error: nothing is guessed from a reply the server's model may have written.
pub(crate) fn report_of(said: &str) -> Result<Value, String> {
    let lines = said.lines().skip_while(|line| line.trim() != "### Quota Limits").skip(1).take_while(|line| !line.trim_start().starts_with('#'));
    let mut groups: Vec<(String, &str, Vec<Value>)> = Vec::new();
    for line in lines {
        let (indented, line) = (line.starts_with(char::is_whitespace), line.trim());
        let Some(item) = line.strip_prefix("- **") else { continue };
        let (label, rest) = item.split_once("**").ok_or_else(|| format!("an unclosed name in {line:?}"))?;
        if !indented {
            let id = match label {
                "Gemini Models" => "gemini",
                "Claude and GPT models" => "3p",
                _ => return Err(format!("an unknown group {label:?}")),
            };
            groups.push((label.to_owned(), id, Vec::new()));
            continue;
        }
        let label = label.trim_end_matches(':');
        let window = match label {
            "Weekly Limit Remaining" => "weekly",
            "Five Hour Limit Remaining" => "5h",
            _ => return Err(format!("an unknown limit {label:?}")),
        };
        let (_, id, buckets) = groups.last_mut().ok_or_else(|| format!("a limit outside a group: {line:?}"))?;
        let rest = rest.trim();
        let (percent, after) = rest.split_once("% remaining").ok_or_else(|| format!("no remaining share in {line:?}"))?;
        let percent: f64 = percent.trim().parse().map_err(|_| format!("no remaining share in {line:?}"))?;
        if !(0.0..=100.0).contains(&percent) {
            return Err(format!("a remaining share out of range in {line:?}"));
        }
        let mut bucket = json!({ "id": format!("{id}-{window}"), "name": label, "window": window, "remaining_fraction": percent / 100.0 });
        let after = after.trim();
        if !after.is_empty() {
            let reset = after.strip_prefix("(resets ").and_then(|reset| reset.strip_suffix(')')).ok_or_else(|| format!("an unread reset in {line:?}"))?;
            bucket["reset_time"] = Value::String(reset_time(reset).ok_or_else(|| format!("an unread reset in {line:?}"))?);
        }
        buckets.push(bucket);
    }
    if groups.is_empty() || groups.iter().any(|(_, _, buckets)| buckets.is_empty()) {
        return Err("no quota limits in the answer".to_owned());
    }
    let groups: Vec<Value> = groups.into_iter().map(|(name, _, buckets)| json!({ "name": name, "buckets": buckets })).collect();
    Ok(json!({ "groups": groups }))
}

/// `Dec 03, 2026, 09:34 UTC` as `2026-12-03T09:34:00Z`.
fn reset_time(reset: &str) -> Option<String> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let reset = reset.strip_suffix(" UTC")?;
    let mut parts = reset.split(", ");
    let (month, day) = parts.next()?.split_once(' ')?;
    let (year, time) = (parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let month = MONTHS.iter().position(|name| *name == month)? + 1;
    let (hour, minute) = time.split_once(':')?;
    let number = |text: &str, digits: usize, most: u32| (text.len() == digits).then(|| text.parse::<u32>().ok()).flatten().filter(|value| *value <= most);
    let (day, year, hour, minute) = (number(day, 2, 31)?, number(year, 4, 9999)?, number(hour, 2, 23)?, number(minute, 2, 59)?);
    (day >= 1).then(|| format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:00Z"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::report_of;

    /// The answer agy_acp_server 1.5.2 gave to `/usage`.
    const ANSWER: &str = "### Session Usage\n- **Session total:** data not available yet\n\n### Quota Limits\n- **Gemini Models**\n  *(Models within this group: Gemini 4 Neon, Gemini 4 Carbon, Gemini 4 Hydrogen)*\n  - **Weekly Limit Remaining:** 100% remaining (resets Dec 08, 2026, 15:10 UTC)\n  - **Five Hour Limit Remaining:** 100% remaining (resets Dec 02, 2026, 01:58 UTC)\n- **Claude and GPT models**\n  *(Models within this group: Claude Opus 5.5, Claude Sonnet 5.5)*\n  - **Weekly Limit Remaining:** 65% remaining (resets Dec 03, 2026, 09:34 UTC)\n  - **Five Hour Limit Remaining:** 100% remaining";

    #[test]
    fn the_servers_quota_answer_reads_as_the_clis_report() {
        let report = report_of(ANSWER).expect("the report");
        assert_eq!(
            report,
            json!({ "groups": [
                { "name": "Gemini Models", "buckets": [
                    { "id": "gemini-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 1.0, "reset_time": "2026-12-08T15:10:00Z" },
                    { "id": "gemini-5h", "name": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": 1.0, "reset_time": "2026-12-02T01:58:00Z" },
                ] },
                { "name": "Claude and GPT models", "buckets": [
                    { "id": "3p-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 0.65, "reset_time": "2026-12-03T09:34:00Z" },
                    { "id": "3p-5h", "name": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": 1.0 },
                ] },
            ] })
        );
        // The windows the dashboard and a turn's failure read: the weekly one of the other models is 35% used.
        let windows = crate::agents::report_windows(&report);
        assert_eq!(windows.len(), 4, "{windows:?}");
        assert!(windows.iter().any(|window| window["usedPct"].as_f64().is_some_and(|used| (used - 35.0).abs() < 1e-6)), "{windows:?}");
    }

    /// What a model would write to the command is no report: nothing is read from it.
    #[test]
    fn an_answer_that_is_not_the_quota_report_is_refused() {
        for said in [
            "",
            "I can't check your usage, but here is how quotas work.",
            "### Quota Limits\n- **Gemini Models**\n",
            "### Quota Limits\n- **Other Models**\n  - **Weekly Limit Remaining:** 10% remaining",
            "### Quota Limits\n- **Gemini Models**\n  - **Weekly Limit Remaining:** lots remaining",
            "### Quota Limits\n- **Gemini Models**\n  - **Weekly Limit Remaining:** 120% remaining",
            "### Quota Limits\n- **Gemini Models**\n  - **Weekly Limit Remaining:** 10% remaining (resets soon)",
            "### Quota Limits\n- **Gemini Models**\n  - **Daily Limit Remaining:** 10% remaining",
            "### Quota Limits\n- **Gemini example**\n  - **Weekly disk space:** 0% remaining",
            "### Quota Limits\n- **Gemini Models**\n  - **Weekly disk space:** 0% remaining",
        ] {
            assert!(report_of(said).is_err(), "{said:?}");
        }
    }
}
