# Clear a test suite

Read only when the user asks to clear or review the tests of a project or a
large area, or to keep them from growing back. Each removal follows
`references/test-suite-slop.md`; the sequence is here. A request to review ends
after step 1 with the inventory table and proposed batches. A request to clear
covers every removal within the rules, not a commit.

## 1. Baseline and target

Run the inventory script `SKILL.md` names. It gives files, lanes, skips and
risk markers per area for JS/TS, Python, Go and Rust; count others by hand.
Markers are leads, not verdicts: a timer in a test about timers is correct.
Skips it calls `untracked`, `tracked` or `expired` hide a defect; report them.

At one named commit, in a record outside the repository, write down:

- the number of tests as the runner counts them (`pytest --collect-only -q`,
  `go test -list . ./...`, `cargo test -- --list`, `vitest list`, or the
  totals of a run), test lines and product lines;
- which tests fail or are skipped already;
- line and branch coverage for each product file, with the coverage command
  the project has. If it has none, do not install one unasked: the spot checks
  of step 5 then carry the proof, and the report says so;
- the target: the user's number, else the least useful 20 percent of the tests
  in scope with total coverage within 2 points of the baseline. Tell the user
  and go on. The first easy finds are not the end; the target is. It never
  outweighs what always stays.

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

Read each test in full with the code it exercises, and mark it keep, repair,
merge or remove. Then look at the scope as a whole, because most of the volume
is in layers, not single tests: several suites replaying one helper through
mocks while a stronger one uses the real helper, whole files without one kept
test, fixtures that outgrew their tests, exports only tests use. Name the owner
of each contract, the one nearest to what the user or caller sees.

Merge tests that each pay for the same expensive start (process, page,
database) when a failure still names its case.

Result: every test has a mark, every contract an owner.

## 4. Remove in batches, with a record

Work scope by scope, the least valuable first. One line for each test removed,
merged or repaired:

`file · test · action · kind of junk · test that owns the contract now`

or, instead of the owner, "contract gone" with the evidence. No line, no
removal. Update lists that name the files (CI routes, inventories).

After each batch run the owners. Result: they pass, and the running total
stands beside the target.

## 5. Prove that nothing was lost

- **Coverage.** Same command as the baseline, compared file by file; a good
  total can hide one file left without any test. Every loss is restored or has
  its reason in the record.
- **Spot check.** For each assertion that moved to another test, and for a
  sample of the removals in every scope: break the product code where the
  removed test would have noticed (invert a check, leave out an effect), and
  see a remaining test fail for that reason. None fails → restore the test.
  Break only lines the removed tests reached, never the whole product; a
  mutation tool the project has gets the same bounds. Break one thing at a
  time, in a separate copy when others work in the tree, and undo exactly your
  own edit.
- **Second reader.** Someone who removed nothing in the scope compares the
  record with the named owners.

## 6. Stop and report

Stop at the target, or short of it when the record shows what each remaining
candidate protects; report that gap as a number. Report tests, lines and
coverage before and after with product lines apart, the kinds removed, the spot
checks with their results, the defects found, and the contract tests you would
drop but may not without the user's word.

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
  - which changes get a test and which get none;
  - the owning test file or directory of each area;
  - the kinds found here, each with one real example;
  - a budget for net new test lines, reported as a warning; a hard limit makes
    people cram assertions into fewer lines.
