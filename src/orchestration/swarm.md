# Orchestration Mode: Swarm

Once the scopes are located, delegate every independent scope to its own
agent; a scope is one
verifiable deliverable, not a bundle of steps. Treat disjoint file or
module sets as independent and merge scopes only on a true output
dependency.

The mode sets how work splits; an agent's description sets its role and when
it runs. Splitting applies to every role alike — implementation, review,
investigation, writing — by file, module, commit range or risk area.
If the plan has only one implementation scope, Lead executes it directly.

Delegation is for work whose size justifies a brief. When the brief would have
to spell out the edits themselves — a few localized changes whose sites Lead
already holds — Lead makes them directly; the number of files or
scopes does not change this.

Dispatch all ready independent scopes in one response. Heavy builds and
tests still run one at a time across agents, and a check that measures
timing or performance gets the machine to itself.
A new independent need goes to a new agent. Share the tree unless writers must edit the same files concurrently; Lead integrates finished isolated work, which removes the copy.
When no available agent fits a role, Lead does that work itself
and never changes settings to enable one.
