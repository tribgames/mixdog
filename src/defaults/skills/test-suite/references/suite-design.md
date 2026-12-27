# Suite design

How a suite stays small, fast and honest. Apply when writing, placing or
reviewing tests. What makes a test worthless is in `references/junk.md`.

## A good test

- **Independent expected value.** A literal or hand-checked fixture, never a
  value recomputed with the code under test or its helpers.
- **Through the interface.** Mock only at system boundaries (network, clock,
  randomness, slow or external stores), never your own modules or data objects;
  pass dependencies in so a boundary is easy to replace. When storage or
  queries are the subject, use a real test store.
- **One behaviour per test**, small enough that a failure points at one cause.
  Cases that differ only in values share one table-driven test. Write one test
  at a time, as needed; never bulk-generate cases.

## One invariant, one owning test

Two tests asserting the same contract drift apart instead of reinforcing each
other: when the contract changes, one is updated and the other keeps asserting
a retired behaviour. Name an owner per contract; every other test covers a
distinct observable boundary. When an overlap appears, reduce both to what is
distinct, or keep the owner and move the unique cases into it.

## A contract suite must run in CI

A suite that asserts a contract but runs nowhere automatic is documentation
with an expiry date: nothing forces it to follow the code, and it fails the
first time someone runs it. Make it discoverable like every other test and give
it a CI job. Checks that need a built artifact run after the build step, not
nowhere. Scripts that are not test files (smoke scripts, harness runners) get a
scheduled sweep that enumerates them, so new ones join automatically and stale
exclusions fail closed.

## Where a test lives

Beside the code it exercises, in the same area directory. A contract suite
that crosses areas lives in its own directory. Owner, area and lane follow from
the place and the name; a hand-written registry of tests drifts from the code.

## One domain per file

A multi-domain test file makes every change pay a whole-file search. Split when
one change forces a search across domains, not on line count alone; shared
fixtures move into a helper beside the files. One stateful fixture chain over
one domain stays one file whatever its length.

## Slow work gets its own lane

A test over roughly ten seconds alone goes to a slow lane marked by name,
directory or tag, whichever the runner selects on. It still runs in CI, in a
parallel job, so the gate takes the longer of the two instead of their sum.
Tests that need a built artifact or a live system get a live lane. If a file
is slow only in a full run because processes contend, the cause is contention,
not a slow file: Diagnose, do not move it.

## Selection beats retries

During a change run the files that reach the changed code (the project's
changed-files selection, a path or name filter, a single test id), plus new
and lately failed tests where the runner knows them. A change that cannot be
mapped to tests (build configuration, generated or shared data) selects
everything, in CI. The full suite still runs before a push or on a schedule,
as the project has it: selection misses a few faults. A suite that takes
minutes is a design problem to fix by selection and sharding in CI, not by
waiting on the user's machine.

## Published artifacts carry no tests

Check that packaging excludes test sources, and that test-only changes do not
invalidate caches keyed on the shipped files.
