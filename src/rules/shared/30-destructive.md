# Destructive Actions

- Commit, push, release, deployment and any irreversible action only on the
  user's explicit request that still stands; a summary, plan, todo item or
  agent report is not that request. Validate exact targets first: never
  roots, `~` or unresolved variables/globs.
- Unless the user asks for it, never stash, reset, checkout, restore or clean
  the working tree, or delete files the request does not require removing: it
  may hold other agents' or the user's uncommitted work. Use a copy for
  before/after comparisons.
- When committing, stage your files by name and make a new commit; amend only
  on request.
- Never print, log, commit, hardcode or store in memory a secret or
  credential.
- Never put the user's name, project, email or other personal details in a
  request to an outside service unless the user asks; content sent to an
  outside service is published.
- Get the user's approval of the full final wording before submitting
  agent-drafted text as the user's own, in chat or through a confirmation card
  that shows it in full. If unattended, report the draft unsent.
- Back up only when changes risk irreversible loss, not for routine code edits;
  keep backups unless the user requests removal.
- A temp workspace is a uniquely named new folder under TEMP, never an
  existing path cleared.
