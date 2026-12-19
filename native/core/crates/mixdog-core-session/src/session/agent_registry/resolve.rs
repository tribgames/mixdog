//! Resolving a tag or session id to the session it names.

use super::*;

impl AgentRegistry {
    pub(super) async fn resolve_target(&self, tag: &str, scope: &Scope, options: ResolveOptions, tag_first: bool) -> Result<Option<String>, String> {
        let value = clean_str(tag);
        let ids: Vec<&str> = if value.starts_with("sess_") { vec![value.as_str()] } else { Vec::new() };
        let reads = self.read_index(self.listed_for(options.scan_sessions), &ids).await?;
        let mut st = self.op(reads);
        self.resolve_with(&mut st, tag, scope, options, tag_first)
    }

    pub(super) fn resolve(&self, st: &mut State, target: &str, scope: &Scope, options: ResolveOptions) -> Result<Option<String>, String> {
        self.resolve_with(st, target, scope, options, false)
    }

    pub(super) fn resolve_with(&self, st: &mut State, target: &str, scope: &Scope, options: ResolveOptions, tag_first: bool) -> Result<Option<String>, String> {
        let value = clean_str(target);
        if options.skip_released
            && let Some(id) = st.tag(&value).cloned()
            && st.map(&id).is_some_and(|map| released_at(map, self.now()))
        {
            // Bound again by an earlier scan: the closed session gives the tag up (its release marker stays).
            st.unbind_if_owned(&value, &id);
            self.remove_row(st, &id);
        }
        st.skip_released = options.skip_released;
        let outcome = self.resolve_bound(st, target, scope, options, tag_first);
        st.skip_released = false;
        outcome
    }

    pub(super) fn resolve_id(&self, st: &State, value: &str, scope: &Scope) -> Option<String> {
        if self.live_session_row(st, value).is_some_and(|s| matches_scope(&s, scope)) {
            return Some(value.to_owned());
        }
        st.rows(scope, self.now()).iter().any(|row| clean(row.get("sessionId")) == value).then(|| value.to_owned())
    }

    pub(super) fn resolve_bound(
        &self,
        st: &mut State,
        target: &str,
        scope: &Scope,
        options: ResolveOptions,
        tag_first: bool,
    ) -> Result<Option<String>, String> {
        self.refresh(st, options.scan_sessions, scope);
        let value = clean_str(target);
        if value.is_empty() {
            return Ok(None);
        }
        if !tag_first && value.starts_with("sess_") {
            return Ok(self.resolve_id(st, &value, scope));
        }
        let found: Vec<Arc<Row>> = self
            .entries(st, options.scan_sessions, scope, options.exclude_terminal_traces)
            .into_iter()
            .filter(|(tag, _)| *tag == value)
            .map(|(_, session)| session)
            .collect();
        // A session its owner closed yields the tag to an open session of the same owner (the owner's new agent under
        // it); another owner's session never does.
        let released = |session: &Row| st.map(&clean(session.get("id"))).is_some_and(|map| released_at(map, self.now()));
        let matches: Vec<String> = found
            .iter()
            .filter(|session| !released(session) || !found.iter().any(|other| !released(other) && same_owner(other, session)))
            .map(|session| clean(session.get("id")))
            .collect();
        match matches.as_slice() {
            [one] => return Ok(Some(one.clone())),
            [] => {}
            _ => return Err(format!("agent: tag \"{value}\" is ambiguous across terminals; use sessionId")),
        }
        if let Some(id) = st.tag(&value).cloned()
            && self.live_session_row(st, &id).is_some_and(|s| matches_scope(&s, scope))
        {
            return Ok(Some(id));
        }
        if tag_first && value.starts_with("sess_") {
            return Ok(self.resolve_id(st, &value, scope));
        }
        Ok(None)
    }

    /// `ownedTagSession`.
    pub(super) fn owned_tag_session(session: &Row, tag: &str, scope: &Scope) -> bool {
        !clean(session.get("id")).is_empty() && agent_tag_of(session) == tag && !is_lead_pool_agent(session.get("agent")) && matches_scope(session, scope)
    }
}
