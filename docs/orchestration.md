# Multi-model orchestration

Mixdog lets you start with a single coding agent and scale up to a parallel team
in the same window — mixing models from different providers by role without
external CLIs or config files.

## From solo to team

Every session can run a single model or switch workflows mid-conversation so a
strong lead agent plans and verifies while specialized sub-agents work in
parallel.

| Built-in role | Typical use |
| --- | --- |
| **Lead** | Plans the approach, dispatches scoped work, and verifies final results |
| **Worker** | Default implementation agent for features, fixes, refactors, and tests |
| **Heavy Worker** | Complex debugging, concurrency, lifetime, or state-invariant fixes |
| **Reviewer** | Read-only independent review of diffs and regressions |
| **Front Worker** | Frontend, UI layout, visual presentation, and asset implementation |
| **Advisor** | Read-only architectural and design guidance on hard trade-offs |
| **Writer** | Documentation, translation, editing, and copy polishing |

You can edit built-in agent instructions or add your own roles directly inside
the app.

## Role-based models and fallbacks

Each role can use a different provider, model, and reasoning effort — for
example, a frontier model for planning and review paired with faster, cheaper
models for search and implementation.

- **Fallback chains:** Assign backup models per role so work continues
  automatically if a provider hits a rate limit or transient outage.
- **Live progress & cost:** Track every active sub-agent's status, token usage,
  cache hit rate, and estimated cost in real time.

## Parallel isolation and workspace

- **Managed Git worktrees:** Run independent tasks in separate worktrees and
  integrate changes cleanly once verified.
- **Split panes:** Open multiple independent sessions side by side in one
  window.
- **Built-in tools:** Code with the integrated LSP editor, terminals,
  [Git & GitHub integration](git-github-integration.md), code graph, and
  [Code Tidy](code-tidy.md) without leaving the app.

## Related docs

- [Built-in Rust harness](harness.md)
- [Context efficiency](context-efficiency.md)
- [Auto reasoning effort](auto-reasoning-effort.md)
- [Terminal-Bench 2.1 benchmarks](../benchmarks/terminal-bench-2.1/)
