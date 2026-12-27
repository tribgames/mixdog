# Write a test

Read before adding or changing a test, also when it is only part of a fix.

## Does the change need one

Verify every change, but proof is not a permanent test. A one-off check, a run
or a picture proves most changes, and "no new test" is the normal result: say
in one line what you checked and what you saw. One-off checks and reproductions
live in a temp directory outside the repository, are never committed, and are
deleted when the task ends.

A test stays only above the bar in `references/junk.md`. Then search the
existing tests for the behaviour, by the function, command, message or screen
it shows in, and take the first line that applies:

1. An existing test fails when the behaviour breaks → add nothing.
2. An existing test owns the behaviour but misses this case → extend it.
3. Nothing would catch the failure → write one test, at the strongest boundary
   that reaches it.

A test that needs an export, flag or hook only tests would use is at the wrong
boundary: move it to one that exists.

| Change                                   | Permanent tests                                                                                      |
| ---------------------------------------- | ---------------------------------------------------------------------------------------------------- |
| Fix of a bug                             | One regression test above the bar; below it none, the reproduction run before and after is the proof |
| New behaviour                            | Above the bar: the way through it and its worst failure                                              |
| Refactor, rename, move                   | None; the existing tests must still pass unchanged                                                   |
| Removal                                  | None; delete the removed behaviour's tests, never assert the absence                                 |
| Docs, copy, style, config values, wiring | None                                                                                                 |

## Steps

1. Name the behaviour and the one test that owns it, beside the code it
   exercises (`references/suite-design.md`). Result: one file and test name
   chosen.
2. Write it through the user's interface (caller, CLI, HTTP, rendered output).
   Assert the rendered output, not the inputs: render tests passed while the
   real screen hid a row. Show a new regression test failing first: the failure
   names the missing behaviour, not a broken import or fixture. An existing
   failing test already counts as that evidence.
3. Apply `references/reliability.md` for any time, process, port, file,
   environment, locale or platform dependency. Result: no fixed sleep, no
   fixed port, no unrestored global, no host-locale assumption.
4. Make it pass with the smallest change, then rerun the same file. Add no
   further tests unless the user asks.
5. Put it in the lane its duration and needs call for (`suite-design.md`).

## Before handing over

1. Put each added or changed test through the bar and the kinds in
   `references/junk.md`; repair, merge or remove what fails. Remove an older
   test only when the change removed its behaviour or a stronger test you name
   owns it. Leave tests the change did not touch alone.
2. Count the net new test lines (`git diff --numstat` against the change's
   base, plus untracked files; tests inside product files by hand) and hold
   them against the change. Tests that outweigh it are a reason to look again,
   though a one-line fix with one regression test is normal.
3. The budget is the project's number, else 400 net new test lines for one
   change. Over it, merge or remove tests of the same area, or give the reason
   in the report. It is advice: never cram assertions together, shorten names
   or drop a needed case to get under it.

## Done when

The change is verified. With a test: the focused file passes, a new regression
test also failed before, and the report quotes both runs, the net test lines
and which question of the bar the test answers.
