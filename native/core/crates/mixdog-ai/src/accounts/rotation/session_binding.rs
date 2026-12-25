//! Which account a session runs on: the session bindings the headroom policy keeps, the account a send would try first,
//! and the selection a served send commits.

use std::collections::HashSet;

use super::super::Account;
use super::super::AccountError;
use super::super::Policy;
use super::super::Pool;
use super::super::policy;
use super::AccountRotation;
use super::SendContext;
use super::is_custom_key_provider;

const SESSION_ACCOUNT_LIMIT: usize = 1000;

impl AccountRotation {
    fn session_binding(&self, key: &str) -> Option<String> {
        self.state().sessions.get(key).cloned()
    }

    fn remember_session(&self, key: &str, id: &str) {
        let mut state = self.state();
        state.session_order.retain(|k| k != key);
        state.session_order.push(key.to_owned());
        state.sessions.insert(key.to_owned(), id.to_owned());
        if state.session_order.len() > SESSION_ACCOUNT_LIMIT {
            let oldest = state.session_order.remove(0);
            state.sessions.remove(&oldest);
        }
    }

    pub(super) fn session_key(provider: &str, ctx: &SendContext) -> Option<String> {
        ctx.session_id.as_ref().map(|s| format!("{provider}:{s}"))
    }

    pub(super) fn bound_id(&self, key: Option<&str>, ctx: &SendContext) -> Option<String> {
        key.and_then(|k| self.session_binding(k)).or_else(|| ctx.bound_hint.clone())
    }

    /// The account a send of `ctx.model` would try first right now, or `None`
    /// when the provider has no roster account or none is eligible.
    pub async fn planned_account_id(&self, provider: &str, ctx: &SendContext) -> Result<Option<String>, AccountError> {
        let pool = self.pool_for_send(provider, ctx).await?;
        Ok(self.planned_in(provider, &pool, ctx))
    }

    /// [`Self::planned_account_id`] over the roster as it is on disk, touching nothing: `Ok(None)` when the roster is damaged
    /// and a send would recover it first.
    pub async fn peeked_planned_account_id(&self, provider: &str, ctx: &SendContext) -> Result<Option<Option<String>>, AccountError> {
        let Some(pool) = self.store.peek_pool(provider).await? else { return Ok(None) };
        let pool = ctx.pinned(self.scoped_pool(provider, pool, ctx.plan_meters_apply).await);
        Ok(Some(self.planned_in(provider, &pool, ctx)))
    }

    /// The account the session of `ctx` stays on with its next send: the one [`Self::pool_send`] prefers, while it can serve,
    /// `default` for a provider with no roster. `None` where the send would be refused, or would leave that account for one
    /// only its own fresh readings choose.
    pub async fn kept_account_id(&self, provider: &str, ctx: &SendContext) -> Result<Option<String>, AccountError> {
        let pool = self.pool_for_send(provider, ctx).await?;
        if ctx.pin_missing(&pool) {
            return Ok(None);
        }
        if pool.accounts.is_empty() {
            let refused = !is_custom_key_provider(provider) && self.plan_quota_spent(provider, &pool, ctx).is_some();
            return Ok((!refused).then(|| "default".to_owned()));
        }
        let bound = self.bound_id(Self::session_key(provider, ctx).as_deref(), ctx);
        let preferred = if pool.policy() == Policy::Headroom { bound } else { pool.selected_id.clone() };
        Ok(self.planned_in(provider, &pool, ctx).filter(|planned| Some(planned) == preferred.as_ref()))
    }

    fn planned_in(&self, provider: &str, pool: &Pool, ctx: &SendContext) -> Option<String> {
        if pool.accounts.is_empty() {
            return None;
        }
        let key = Self::session_key(provider, ctx);
        let bound = self.bound_id(key.as_deref(), ctx);
        policy::choose_account(pool, &HashSet::new(), self.now(), &ctx.model, bound.as_deref()).map(|r| r.id.clone())
    }

    /// Commit only a successful fallback, without overwriting a newer
    /// selection (compared under the write's lock). A fallback forced by a
    /// model-scoped limit serves this request only.
    pub(super) async fn commit_fallback(&self, provider: &str, pool: &Pool, row: &Account, model: &str, binding: &Binding<'_>) -> Result<bool, AccountError> {
        if pool.selected_id.as_deref() == Some(row.id.as_str()) || binding.refusal_scoped {
            return Ok(false);
        }
        if self.exhausted_for_model_only(provider, pool.selected_id.as_deref(), model, binding.plan_meters_apply).await? {
            return Ok(false);
        }
        Ok(self.store.select_if(provider, pool.selected_id.as_deref(), &row.id, Some(binding.policy)).await?.is_some())
    }

    /// Headroom policy: a session's first pick, or its move off its account
    /// on a limit, becomes the selection; continuing on its account does not.
    /// Returns `(scoped, commit)`.
    pub(super) async fn bind_served(
        &self,
        provider: &str,
        sender_stamp: impl FnOnce(&str),
        row_id: &str,
        model: &str,
        b: &Binding<'_>,
    ) -> Result<(bool, bool), AccountError> {
        let left_bound = b.bound_id.is_some_and(|bound| row_id != bound);
        let scoped = if b.switched {
            b.refusal_scoped
        } else {
            b.policy == Policy::Headroom && left_bound && self.exhausted_for_model_only(provider, b.bound_id, model, b.plan_meters_apply).await?
        };
        let binding = if scoped { b.bound_id.unwrap_or(row_id) } else { row_id };
        sender_stamp(binding);
        if let Some(key) = b.session_key
            && b.policy == Policy::Headroom
            && !scoped
        {
            self.remember_session(key, row_id);
        }
        Ok((scoped, b.policy != Policy::Headroom || b.bound_id.is_none() || left_bound))
    }
}

pub(super) struct Binding<'a> {
    pub(super) policy: Policy,
    pub(super) bound_id: Option<&'a str>,
    pub(super) session_key: Option<&'a str>,
    pub(super) switched: bool,
    pub(super) refusal_scoped: bool,
    pub(super) plan_meters_apply: bool,
}
