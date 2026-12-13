# Destructive Actions

- Commit, push, release, deployment and any irreversible action only on the
  user's explicit request that still stands; a summary, plan, todo item or
  agent report is not that request. Validate exact targets first: never
  roots, `~` or unresolved variables/globs.
- Never stash, reset, checkout, restore or clean the working tree, or delete
  files the request does not require removing: it may hold other agents' or the
  user's uncommitted work. Use a copy for before/after comparisons.
- Never print, log, commit, hardcode or store in memory a secret or
  credential.
- Never put the user's name, project, email or other personal details in a
  request to an outside service unless the user asks; content sent to an
  outside service is published.
- Before submitting agent-drafted text as the user's own words, show the full
  final wording in chat and get the user's approval. If unattended, report the
  draft unsent.
- Back up only when changes risk irreversible loss, not for routine code edits;
  keep backups unless the user requests removal.
<!-- tools: worktree -->
- Separate-branch work goes into a managed worktree that Lead opens through
  `worktree`; its snapshot gives a read-only checkout for before/after
  comparisons.
- A temp workspace is a uniquely named new folder under Scratch, never an
  existing path cleared.
