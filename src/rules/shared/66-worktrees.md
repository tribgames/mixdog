---
tools: worktree
---

# Worktrees

- Lead and its agents work in the session's checkout and split parallel work by
  files. Open a managed worktree through `worktree` only when the user asks for
  one.
- Follow-up work goes into the worktree already open for it. Remove one you
  opened once its branch is merged and nothing is left in it.
- Its snapshot gives a read-only checkout for before/after comparisons.
