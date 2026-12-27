//! The session side of the agent tool's host traits (`mixdog_agent::agent_tool::host`).

use mixdog_agent::agent_tool::host::CallerScopes;
use mixdog_agent::agent_tool::scope::Scope;
use mixdog_agent::agent_tool::scope::positive_int;
use mixdog_core_api::ids::ThreadId;

use super::SessionDirectory;

/// A call's scope is its own session and the host process that session runs under
/// (`call-prep.mjs:88-103`: `callerSessionId` is the session, `clientHostPid` its
/// `sessionRef.clientHostPid`; `normalizeToolNotifyContext` keeps a positive pid only).
impl CallerScopes for SessionDirectory {
    fn scope_of(&self, thread: &ThreadId) -> Scope {
        let host_pid = self.handle(thread).and_then(|handle| positive_int(handle.cell.header.load().get("clientHostPid")));
        Scope { caller_session_id: Some(thread.as_str().to_owned()), host_pid }
    }

    fn turn_hop(&self, thread: &ThreadId) -> u32 {
        SessionDirectory::turn_hop(self, thread)
    }
}
