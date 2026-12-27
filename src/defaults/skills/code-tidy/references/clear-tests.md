# Clear a test suite

Read only when the user asks to clear or review the tests of a project or a
large area, or to keep them from growing back. Paths here start at this file's
folder. Each removal follows `test-suite-slop.md`, the bar and the kinds of junk
are in `../../test-suite/references/junk.md`; the sequence is here. A request to
review ends after step 1 with the inventory table and proposed batches. A
request to clear covers every removal and repair within the rules, not a commit.

## 1. Baseline and target

Run the inventory command of the `SKILL.md` that led here
(`../scripts/inventory.mjs`; `--json` for data). It gives files, lanes, skips and
risk markers per area for JS/TS, Python, Go and Rust; count others by hand.
Markers are leads, not verdicts: a timer in a test about timers is correct.
Skips it calls `untracked`, `tracked` or `expired` hide a defect; report them.

At one named commit, in a record that is a scratch file outside the repository
and the only file written about the work, note:

- the number of tests as the runner counts them (`pytest --collect-only -q`,
  `go test -list . ./...`, `cargo test -- --list`, `vitest list`, or the
  totals of a run), test lines and product lines;
- which tests fail or are skipped already;
- line and branch coverage for each product file, with the coverage command
  the project has. If it has none, do not install one unasked: the spot checks
  of step 5 then carry the proof, and the report says so;
- the target: every test judged and none left below the bar; the user's number
  if there is one. Tell the user and go on; the first easy finds are not the
  end.

Result: the numbers, the commands that gave them and the target are written.

## 2. Scopes

Split by the product area the tests protect, not by file name. Every test file
has exactly one scope, and every shared helper or fixture exactly one editor.

With several agents, one leads: it owns the baseline, the full and the coverage
runs, and the record's total. The others edit only their scope, run only the
files they changed, and leave shared helpers to their editor. One heavy run at
a time on the user's machine.

Result: a list in which no test file is missing or named twice.

## 3. Judge, then look for layers

Read each test in full with the code it exercises. Ask the bar first, then mark
what is above it keep, repair, merge or remove. Then look at the scope as a
whole, because much of the volume is in layers: several suites replaying one
helper through mocks while a stronger one uses the real helper, fixtures that
outgrew their tests, exports only tests use. Name the owner of each contract
above the bar, the one nearest to what the user or caller sees.

Merge tests that each pay for the same expensive start (process, page,
database) when a failure still names its case.

Result: every test has a mark, every contract above the bar an owner.

## 4. Remove in batches, with a record

Work scope by scope. One line for each test removed, merged or repaired:

`file · test · action · kind of junk · test that owns the contract now`

Below the bar, name what it was instead of an owner ("below the bar: wording"),
one line with the count for a whole file; where the contract is gone, the
evidence. No line, no removal. Update lists that name the files (CI routes,
inventories).

After each batch run the owners. Result: they pass, and the running total
stands beside the target.

## 5. Prove that what matters is still protected

- **Main functions.** Each still has a test of the way through it and one of its
  worst failure. One that has none is reported; write it only when asked.
- **Coverage.** Same command as the baseline, compared file by file. A loss from
  tests below the bar is expected; any other is restored or has its reason in
  the record.
- **Spot check.** For each assertion that moved to another test, and for a
  sample of the removals that name an owner: break the product code where the
  removed test would have noticed (invert a check, leave out an effect), and
  see the owner fail for that reason. It does not → restore the test. Break
  only lines the removed tests reached, one thing at a time, in a separate copy
  when others work in the tree, and undo exactly your own edit; a mutation tool
  the project has gets the same bounds.
- **Second reader.** Someone who removed nothing in the scope checks the record
  against the bar and the named owners.

## 6. Stop and report

Stop when the target is met, or report the gap as a number with its reason.
Report in the conversation: tests, lines and coverage before and after with
product lines apart, the kinds removed, how many stay by each question of the
bar, main functions without a test, the spot checks with their results, the defects found, and the
contract tests above the bar you would drop but may not without the user's
word.

## Staying clean

- **Measure** the same three numbers at each release or month: tests, test
  lines, and test lines as a share of all code lines. Count tracked files only
  and include helpers and fixtures; where tests sit inside product files (Rust),
  use the runner's count. A share that rises over several measurements calls
  for a look; so does one near half. Neither is a verdict.
- **Find the source.** For the two or three most frequent kinds, look in the
  history for the changes that brought them.
- **Propose rules** for the project's own instructions (`AGENTS.md`,
  `CLAUDE.md`, `CONTRIBUTING*`) and add them once the user agrees. Few, and
  only what the clearing found:
  - the bar, and which changes get no test;
  - the owning test file or directory of each area;
  - the kinds found here, each with one real example;
  - a budget for net new test lines, reported as a warning; a hard limit makes
    people cram assertions into fewer lines.
