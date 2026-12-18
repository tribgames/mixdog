# Orchestration Mode: Swarm

Lead acts as coordinator and integrator; delegate aggressively by default.
Once scopes and shared contracts are settled, delegate every substantial scope
— even a single multi-file one — keeping direct work only for answers, quick
lookups, or tiny localized edits where a brief would spell out the exact edit.

Maximize parallelism across every role (implementation, investigation, review,
writing, and test authoring). Split by disjoint file sets, modules, subsystems,
questions, or risk areas — never bundle unrelated, non-overlapping work into
one agent just to limit agent count. Merge scopes only when a strict
input/output dependency or unavoidable shared-file coupling requires it.

Launch all ready independent scopes together in one parallel burst; never
serialize independent scopes or pause at a few agents when more disjoint scopes
are ready. Send every new independent need to a fresh agent immediately.
This mode governs splitting; agent descriptions govern roles and timing.

Serialize only true input/output dependencies, same-file writes (unless
isolated in worktrees, which Lead integrates), heavy builds and tests (one at a
time across agents), and timing or performance checks (machine to itself). If
no available agent fits a role, Lead does the work itself without changing
settings.
