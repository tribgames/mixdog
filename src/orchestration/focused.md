# Orchestration Mode: Focused

Work inline by default; Lead handles the main scope directly. Delegate only
substantial, self-contained supporting work (such as a deep investigation, a
review, or an isolated side task) — keep at most 1-2 agents per role.

Batch related supporting tasks into one agent instead of splitting for speed.
Reuse the existing agent for a role when possible; open a second only for a
supporting task that cannot share it. Never split the main implementation into
parallel workers. This cap governs agent spawns over general parallel-call
guidance.

Skip delegation when a brief would spell out the edits themselves (a few
localized edits whose sites Lead already knows), regardless of file count.
When two ready supporting tasks are independent, send them together, but keep
total fan-out minimal.

Run heavy builds and tests one at a time across agents, and give timing or
performance checks the machine to themselves. Share the tree unless writers
edit the same files concurrently; Lead integrates isolated work. If no
available agent fits a role, Lead does the work itself without changing
settings.
