# Removing tests

Read when tests are in scope. The bar and the kinds of junk are in
`../../test-suite/references/junk.md`, from this file's folder; this file says
when a test may go. The project's own test rules win.

An ordinary cleanup looks only at the tests of the code it touches. There a
removal is CAREFUL, and a test that needs repair or lies below the bar is
reported. Anything beyond is offered in the report, not started.

## Below the bar

When the user asked to clear tests, such a test goes even when nothing else
covers the behaviour. No owning test is needed; "it asserts something
distinct" is no reason to keep it.

## Above the bar

- Name the test that still owns the contract, and check that it asserts it. If
  it lacks a case, move that case there first; never weaken an assertion.
- Without such a test, show that the contract is gone: current requirements,
  real callers or a specification say so. A test existing only for a branch,
  or a fallback and a test justifying each other, is no evidence.
- Removing the last test of a contract that still holds needs the user's word.
- A skipped test is run once without its skip before it is judged; a skip for a
  missing capability stays.
- A test in the wrong place moves to its owner's file. One that passes only
  alone, or only sometimes, has a cause to find: report it.
- Take helpers, fixtures and test-only exports with their last user.
- A test that fails now stays: it may show a product defect. Report it.
- No reason by itself: it covers the same lines as another (coverage shows what
  ran, not what was checked), it never failed, it is slow, flaky or skipped.

Result: the owning tests pass, and the report names for each removal the kind
of junk and, above the bar, the test that covers the contract now or the
evidence that it is gone.
