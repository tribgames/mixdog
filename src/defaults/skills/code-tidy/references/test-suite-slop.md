# Removing tests

Read when tests are in scope. The kinds of junk are in the list `SKILL.md` §1
names; this file says when a test may go. The project's own test rules win.

An ordinary cleanup looks only at the tests of the code it touches. There a
removal is CAREFUL, and a test that needs repair is reported as a defect.
Anything beyond is offered in the report, not started.

## Rules for each removal

- Name the test that still owns the contract, and check that it asserts it. If
  it lacks a case, move that case there first; never weaken an assertion.
- Without such a test, show that the contract is gone: current requirements,
  real callers or a specification say so. A test existing only for a branch,
  or a fallback and a test justifying each other, is no evidence, and
  unresolved intent blocks deletion.
- Removing the last test of a contract that still holds needs the user's word.
- A skipped test is run once without its skip before it is judged; a skip for a
  missing capability stays.
- A test in the wrong place moves to its owner's file. One that passes only
  alone, or only sometimes, has a cause to find: report it.
- Take helpers, fixtures and test-only exports with their last user.

Result: the owning tests pass, and the report names for each removal the test
that covers the contract now, or the evidence that the contract is gone.

## What always stays

- Each distinct success, rejection, error, cancellation and compatibility case.
- The regression test of a real bug, unless a named test fails on the same bug.
- Anything guarding data loss, money, permissions, secrets, migrations, stored
  formats, or protocols between versions or languages, unless a named test
  asserts exactly the same.
- An exact value, order or call count that callers or outside systems rely on.
- A test that fails now: it may show a product defect. Report it.

None of these alone is a reason to remove a test: it covers the same lines as
another (coverage shows what ran, not what was checked), it never failed, it is
slow, it is flaky, it is skipped.
