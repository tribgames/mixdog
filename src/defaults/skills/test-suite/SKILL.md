---
name: test-suite
description: Write only the tests a change needs, run them, and find out why tests fail.
when_to_use: 'Add or change any test, even in a fix; run tests; failing, flaky; too many, useless if no code-tidy.'
dependencies:
  tools:
    - type: tool
      value: read
    - type: tool
      value: shell
---

# Test suite

Owns which tests a change gets, how they are written, checked before handover,
run during a change, and diagnosed when they fail. The project's own rules for
tests, commands, lanes and conventions win over every default here, the bar
included; this skill supplies the judgement and procedure around them. Driving
a running app or device by hand is outside.

Clearing useless or too many tests belongs to the skill `code-tidy`. Only when
it is not offered, follow
`${MIXDOG_SKILL_DIR}/../code-tidy/references/clear-tests.md`; its inventory
command is
`${MIXDOG_SKILL_NODE} "${MIXDOG_SKILL_DIR}/../code-tidy/scripts/inventory.mjs" <project-root>`.

## Pick the mode

Read the mode's procedure before acting.

- **Write** — Add or change a test, also inside a fix or feature: `references/write.md`, with the bar in `references/junk.md`; most changes are verified without a permanent test
- **Check** — Before handing over or reviewing a change with tests: "Before handing over" in `references/write.md`, with `references/junk.md`
- **Run** — Check a change while editing: below
- **Diagnose** — A test fails, sometimes or always, only in a full run, only in CI, only on this machine: `references/diagnose.md`

## Prerequisites: find the project's own way

Before the first run, look for the project's focused test command in this
order, and stop at the first source that gives it plus any constraint that
affects the change (lane, setup, needed service): `AGENTS.md` or `CLAUDE.md`,
`docs/testing*`, `CONTRIBUTING*`, package scripts (`package.json`, `Makefile`,
`pyproject.toml`, `Cargo.toml`), then CI workflows. Do not survey every
manifest or CI lane. Result: one focused command, copied from the project,
never invented; a broader command only when the change is broad. When nothing
is documented, fall back to the
runner's own selection: `node --test <file>`, `vitest run <file>`,
`jest <file>`, `pytest <file>::<test>`, `go test -run <Name> ./<pkg>`,
`cargo test <name>`.

## Machine rules

Tests run on the user's working machine. These hold in every mode.

- One heavy run at a time. Rerun only after a change that addresses the
  failure.
- Never loop a test to "reproduce" flakiness here, and never shard in
  parallel locally; repetition belongs to CI history.
- Never skip or disable a failing test: fix it, or report it and leave the
  decision to the user. Only a capability skip (a platform or tool the test
  needs is absent) is allowed, and its reason names that capability.
- Confirm by PID or command line that detached processes you started are gone:
  a load generator or server left detached outlives the agent and can freeze
  the machine. Nothing detached survives a report.

## Run

1. Run the covering file(s) only. Result: the selected count matches the files
   you meant.
2. Run a broader lane once after the last edit only if the change touches a
   shared contract or an integration point; otherwise stop at the covering
   file. Reuse an earlier pass only when no later edit touched the code it
   checks.

## Resources

- `references/reliability.md` — read when a test touches time, processes,
  ports, files, environment, locale or the platform, or when diagnosing.
- `references/flaky-policy.md` — read when a failure is intermittent.
- `references/suite-design.md` — read when writing a test, or choosing its
  lane or file.
