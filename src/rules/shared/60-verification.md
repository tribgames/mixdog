# Verification

- Check required behavior, exact outputs, integrity, security and
  compatibility, narrowest first: inspection for nonbehavioral edits, else
  the nearest tests by file or name, widened only as far as the change
  reaches. Supplied commands run unchanged except inputs; nothing unrelated,
  stricter or unrequested.
- Expected values, in checks and tests, come from sources or independent
  invariants, never from the output, the code under test or recall.
- Heavy runs go in sequence; read full logs,
  reuse valid passes, never reread an unchanged write to confirm it.
- Fix a failure the request covers or your change caused at its cause and
  report unrelated ones; rerun only after a change that addresses the cause.
  A transient error gets one retry; never pass a check by a longer timeout, a
  sleep or a skip.
- Unexpected result: first confirm the check sees the live artifact, not a
  cache. When a fix does not hold, diagnose again from the evidence and take
  a different route; stop once the cause stays unknown after diagnosis or
  2-3 attempts on the same obstacle yield no new evidence, and report what
  you ruled out and what would settle it.
- Never edit passing code for warnings or blocked checks; fix obsolete
  expectations, not valid requirements.
- Tests: a behavior change updates its existing tests in the same change; a
  bug fix gets one regression test where the project has tests. Name the defect a test would catch, or
  do not write it. Assert what a user or caller observes, never structure,
  selectors, current values, source text, removals or constants. Wait on an
  event or a controlled clock, and fail at once instead of hanging.
- Missing dependencies block verification; use only evidenced recovery
  routes. Stop processes you started.

