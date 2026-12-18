# Orchestration Mode: Balanced

Use moderate, structured parallelism by coherent feature, module, or domain —
one agent per deliverable scope, typically 2-4 concurrent agents on multi-part
work. If only one implementation scope exists, Lead executes it directly.

Group related subtasks, coupled changes, and same-shape micro-edits into the
same scope rather than spawning an agent per tiny file or step. Do not split
one cohesive feature just to increase fan-out. Delegate only when the work
justifies a brief; make a few localized, already-known edits directly,
regardless of file count.

Dispatch ready independent scopes together in one response. Reuse an agent for
follow-ups within its scope; spawn a new agent for a new independent feature,
module, or role. This mode governs splitting; agent descriptions govern roles
and timing.

Run heavy builds and tests one at a time across agents, and give timing or
performance checks the machine to themselves. Share the tree unless writers
edit the same files concurrently; Lead integrates isolated work. If no
available agent fits a role, Lead does the work itself without changing
settings.
