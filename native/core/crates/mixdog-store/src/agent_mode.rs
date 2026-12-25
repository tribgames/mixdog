//! Which mode a Lead session runs in (1.4.5 `session/agent-mode.mjs`) and the reserved
//! session-id grammars it reads: an agent's home thread (`agent-home.mjs`), a group room and
//! its member sessions (`agent-room.mjs`), and the agent owner (`agent-owner.mjs`).

use mixdog_js::js_trim;
use serde_json::Value;

use crate::schema::shared_header::HeaderFields;
use crate::summary::truthy;

const HOME_PREFIX: &str = "sess_home_";
const ROOM_PREFIX: &str = "sess_room_";
const MEMBER_PREFIX: &str = "sess_rmem_";
const MAX_AGENT_ID_LENGTH: usize = 200;

/// The home session id of `agent_id`, or "" when it is not a normalized id.
pub fn agent_home_session_id(agent_id: &str) -> String {
    let mut bytes = agent_id.bytes();
    let first_ok = bytes.next().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let rest_ok = agent_id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-');
    if agent_id.len() > MAX_AGENT_ID_LENGTH || !first_ok || !rest_ok {
        return String::new();
    }
    format!("{HOME_PREFIX}{}", agent_id.replace('.', "_"))
}

/// The agent id a home session belongs to, or "" for any other session.
pub fn agent_id_of_home_session(session_id: &str) -> String {
    let Some(rest) = session_id.strip_prefix(HOME_PREFIX) else { return String::new() };
    let id = rest.replace('_', ".");
    if agent_home_session_id(&id) == session_id { id } else { String::new() }
}

fn is_room_id(v: &str) -> bool {
    (6..=32).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// The room a log session belongs to, or "" for any other session.
pub fn room_id_of_session(session_id: &str) -> String {
    match session_id.strip_prefix(ROOM_PREFIX) {
        Some(id) if is_room_id(id) => id.to_owned(),
        _ => String::new(),
    }
}

fn room_member_session_id(room_id: &str, agent_id: &str) -> String {
    let home = agent_home_session_id(agent_id);
    if !is_room_id(room_id) || home.is_empty() {
        return String::new();
    }
    format!("{MEMBER_PREFIX}{room_id}_{}", &home[HOME_PREFIX.len()..])
}

/// The agent id of a member session; `None` for any other session.
fn room_member_agent(session_id: &str) -> Option<String> {
    let rest = session_id.strip_prefix(MEMBER_PREFIX)?;
    let cut = rest.find('_')?;
    let (room_id, agent_id) = (&rest[..cut], rest[cut + 1..].replace('_', "."));
    (room_member_session_id(room_id, &agent_id) == session_id).then_some(agent_id)
}

/// Header field of a session whose newest turn only the runtime's notices started, while it runs and once it ended with nothing to
/// say: of what such a turn adds, only a reply is news.
pub const NOTICE_TURN: &str = "noticeTurn";

/// Whether the row of the session of `header` lists the messages that arrived, past which it is unread: a bot's home thread, a
/// room's log, or a session on a turn only notices started ([`NOTICE_TURN`]).
pub fn wants_incoming_tail<H: HeaderFields + ?Sized>(session_id: &str, header: &H) -> bool {
    !agent_id_of_home_session(session_id).is_empty() || !room_id_of_session(session_id).is_empty() || truthy(header.field(NOTICE_TURN))
}

fn js_text(v: Option<&Value>) -> String {
    if truthy(v) { mixdog_js::value_to_string(v.expect("truthy")) } else { String::new() }
}

fn valid_agent_id(v: Option<&Value>) -> String {
    let id = match v {
        Some(Value::String(s)) => js_trim(s),
        _ => "",
    };
    if !id.is_empty() && !agent_home_session_id(id).is_empty() { id.to_owned() } else { String::new() }
}

/// `resolveSessionMode({ session }).mode` for a session record header.
fn resolve_mode<H: HeaderFields + ?Sized>(session: &H) -> &'static str {
    if is_agent_owner(session) || session.field("visibility").and_then(Value::as_str) == Some("agent-only") {
        return "coding";
    }
    let id = js_text(session.field("id"));
    let agent = room_member_agent(&id)
        .or_else(|| Some(agent_id_of_home_session(&id)).filter(|a| !a.is_empty()))
        .unwrap_or_else(|| valid_agent_id(session.field("ownerAgentId")));
    if agent.is_empty() { "coding" } else { "agent" }
}

/// `sessionModeOf(session)`: the stored mode; older records resolve it.
pub fn session_mode_of<H: HeaderFields + ?Sized>(session: &H) -> &'static str {
    match session.field("sessionMode").and_then(Value::as_str) {
        Some("agent") => "agent",
        Some("coding") => "coding",
        _ => resolve_mode(session),
    }
}

/// `isAgentOwner(session)`: `String(session.owner).trim().toLowerCase() === 'agent'`, a delegated worker's session.
pub fn is_agent_owner<H: HeaderFields + ?Sized>(session: &H) -> bool {
    session.field("owner").is_some_and(|owner| is_agent_owner_text(&mixdog_js::value_to_string(owner)))
}

/// The `is_agent_owner` rule for an owner already read as text.
pub fn is_agent_owner_text(owner: &str) -> bool {
    js_trim(owner).to_lowercase() == "agent"
}

#[cfg(test)]
mod owner_tests {
    use serde_json::{Map, Value, json};

    use super::{is_agent_owner, is_agent_owner_text};

    #[test]
    fn an_owner_is_the_agent_when_its_trimmed_lower_cased_text_is_agent() {
        let cases = [
            (json!("agent"), true),
            (json!("Agent"), true),
            (json!(" AGENT "), true),
            (json!("\u{feff}agent\u{3000}"), true),
            (json!(["agent"]), true),
            (json!([" agent\n"]), true),
            (json!("agent\u{85}"), false),
            (json!("agents"), false),
            (json!("lead"), false),
            (json!(""), false),
            (json!(null), false),
            (json!(1), false),
            (json!(true), false),
            (json!({"owner": "agent"}), false),
            (json!(["agent", "x"]), false),
        ];
        for (owner, expected) in cases {
            let mut header = Map::new();
            header.insert("owner".into(), owner.clone());
            assert_eq!(is_agent_owner(&header), expected, "{owner}");
        }
        assert!(!is_agent_owner(&Map::<String, Value>::new()));
    }

    #[test]
    fn an_owner_text_is_the_agent_when_trimmed_and_lower_cased() {
        for (owner, expected) in [("agent", true), (" Agent", true), ("AGENT \n", true), ("agents", false), ("lead", false), ("", false)] {
            assert_eq!(is_agent_owner_text(owner), expected, "{owner:?}");
        }
    }
}
