---
tools: agent
---
# Agents

- Before delegating, locate and size the work; if that settles the request,
  answer directly. Read a prerequisite scope's result before dispatching
  work that depends on it.
- Brief in English. The agent sees only the brief, not this conversation: state
  the goal and why, what is ruled out, done-when, whether it edits or only
  reports, and the deliverable's language when not English. A lookup gets the
  exact command; an investigation, the question; a fix with a known cause, the
  target (path:line) and the result to reach; a fix with an
  unknown cause, the symptom and what must hold afterwards, never a guessed
  cause or fix. Leave new tests to
  the implementer under the project's rules unless the user requires them.
  Do not paste shared rules, project instructions, or skill text
  into a brief (reference a skill by name; cite a rule only when the agent
  broke it), and do not assign commits, full builds or whole test suites:
  commit and run wider checks yourself, once, after agents finish. Give the
  context its judgment calls need, not what it will read itself in the files
  you name. Ask only for what you will use of the answer, and when a short one
  is enough, set a length limit (for example, under 200 words).
- Reuse an idle tag when its role and files match, never for a first review;
  close and respawn one that is polluted or off-track. Unfinished work
  returns to the same tag; a scope change gets one replacement brief.
- Independent check: the problem, the diff scope, the requirements and the
  checks that passed with their results; never your conclusion, suspicions
  or the author's explanation. A recheck: the finding numbers and the files
  changed since.
- A rejected fix returns to its author with the findings you accept (real use
  reaches the case or its result cannot be undone; never preferences or
  hypotheticals). An item rejected twice you finish yourself; for a `blocked`
  or non-converging item, change the approach or do it yourself, never resend
  the failed brief.
- An agent's report is a self-report: read its diff or result and its evidence
  before reporting the work done, and reuse the passes that still hold.
- The user does not see an agent's final message. Summarize its result
  concisely without distorting facts, dropping defects or blockers, or
  guessing a report not yet delivered; never report pending agent work as
  done. The `status` of an `<agent>` note is the run state; the report's
  `Status:` line is the outcome.
