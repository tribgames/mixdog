---
name: code-tidy
description: Format, lint and clean up user-selected code, and clear out useless tests.
when_to_use: 'Tidy, format, lint, deslop, clean up code; remove useless or too many tests; not features or fixes.'
metadata:
  requires: tidy
dependencies:
  tools:
    - type: tool
      value: tidy
---

# Code tidy (tidy tool)

**Follow every applicable step in §§1–7 in order.** A clean tool result does
not replace agent review, verification, or the final report. Report **complete**
only when every required step is done and every required check has passed.
Otherwise report **partial**, naming the affected paths and what remains.

Layers, cheapest and safest first: project formatters and linters through
`tidy`, structural rule packs, then agent-level cleanup. Every layer preserves
behavior and public API; this is not a bug hunt. The `tidy` schema owns action
fields; this file owns scope, order, and boundaries.

## 1. Job and mode

- New behavior and public-API refactors are out of scope. A correctness defect
  found while cleaning is reported, never fixed in a cleanup edit; a linter
  finding that points at one (a wrong result, a swallowed failure, a test that
  checks nothing) is such a defect, however small its fix.
- Never add or change formatter or linter configuration (rules, ignores,
  overrides, schema versions) unless the user asks; propose it in the
  decision list. A configuration the engine cannot read is a blocker.
- Mode is `apply` unless the user asks to check, review, or "just report";
  report-only stays read-only on every layer and lists what would change.
- An explicit focus restricts every layer. If the tool cannot isolate it, use
  targeted edits, or report the limitation and ask before widening.
- **Tests.** An ordinary cleanup judges only the tests of the code it touches
  (`references/test-suite-slop.md`) and never starts clearing the suite. Only
  when the user asks to clear or review tests, follow
  `references/clear-tests.md` in place of §§3–4; §§1, 2 and 5–7 still hold.
  Its inventory is
  `${MIXDOG_SKILL_NODE} "${MIXDOG_SKILL_DIR}/scripts/inventory.mjs" <project-root>`
  (read-only; `--json` for data). Both judge tests by the bar and the kinds in
  `${MIXDOG_SKILL_DIR}/../test-suite/references/junk.md`.

## 2. Scope

1. Scope comes from the user: named files, directories, a feature area
   resolved to confirmed paths, or an explicitly requested whole project; ask
   first when absent or ambiguous. Never infer it from a diff, branch, commit,
   or recent activity.
2. Recommend (do not require) committing existing work before an apply run;
   a dirty tree means preserve those edits.
3. Drop deleted, binary, generated, vendored files and lockfiles unless
   explicitly included, and treat a file whose exact bytes something pins (a
   manifest hash, a provenance record) as generated: changing it means
   regenerating the pin, which is RISKY. Include new non-ignored files. Consumers and covering
   tests may be read; editing them outside the scope needs approval.
4. Pass the approved paths on every `scan`/`check`/`fix`; `paths:["."]` only
   for an explicitly requested whole project.
5. A pre-release pass over the whole project is a normal use once the user
   requests it; run it as partitions per "Whole-project runs" in
   `references/agent-cleanup.md`.
6. Review large scopes in bounded partitions once, keeping completion state;
   report blocked partitions without restarting finished work. Read per-rule
   and per-directory counts first, then page only relevant rows
   (`tidy action:'results'` filters). Truncation, timeouts, or scope leakage
   mark a partition **unfinished**, not clean; blocked checks stop dependent
   edits only.

## 3. Deterministic layers

1. `tidy action:'scan'` first (languages, engines, `installHint`; never downloads). Files come from `git ls-files`: non-git dirs or unhonourable `.mixdog/tidy.json` fail — report, never treat as clean.
2. Read `emptyPaths` (empty requested path + reason) and `unprocessed` (missing/failed coverage, or engine-unprocessed incl. unparseable; `error` summarizes). Unprocessed files are unchecked, not clean; structural rules don't replace a formatter. `skipped` = intentionally excluded (engine config `ignoredCount`, `languages`/`engines` filters, `structural.exclude`): neither unchecked nor clean, no report line needed. `.mixdog/tidy.json` `structural` takes `disable` (rule/pack ids) and `exclude` (project paths); editing it is a config change (§1).
3. `filesChanged` = formatting changes; `lineEndings` = EOL-only changes. Report apart: EOL changes aren't formatting findings.
4. Managed engines auto-download under `auto` for engines that will run. Under `tidy.downloads=ask`, `needsApproval` lists engines/bytes — ask once, re-call with `approveDownloads:true` (if declined, skip and report).
5. Run engines only via `tidy`, never install manually or verify via ad-hoc `npx`/global/package scripts; report `installHint` and continue. Unresolved engines or unavailable structural engine (`check`/`fix` fail with rebuild remedy; `scan` works; retry `structural:false`) leave checks blocked, not clean.
6. Plan with `fix` without `apply:true` (diagnostics + candidates, not a frozen patch). Avoid combined apply touching unrelated code on restricted focus.
7. Apply with `apply:true` when settled (skip if dry run proposes nothing), then review; apply writes what its check found, EOL changes included. Keep engine changes distinct from semantic edits. Stop affected writes on failure, truncation, or rejected edit (partial != success; `not run` wrote nothing). Structural fixes only write matching text inside project; others are rejected or `unprocessed`.

## 4. Agent-level cleanup

Read `references/principles.md` and `references/agent-cleanup.md` first (plus `references/test-suite-slop.md` for tests, `references/cleanup-report.md` for the report).

1. **Pin behavior.** Find affected source-text guards and tests. Pin uncovered units before structural changes (`references/principles.md`); without a pin, SAFE changes only.
2. **Ladder → lenses → structure → principles** per unit; structural findings need evidence + reader benefit and rank first. Findings need path+symbol evidence. Check history only when intent is unclear; unresolved intent blocks deletion.
3. **Apply by tier.** SAFE in one batch; CAREFUL one unit at a time wired into callers; RISKY reported with evidence and applied only after approval. Dead code: `references/dead-code.md`.
4. Report defects and out-of-scope changes without fixing. If principles tie between two rewrites, apply neither and record both.

## 5. Verify

Use scoped `tidy check` plus behavioral/type checks only where edits can break contracts. Reuse valid passes. Attribute failures from evidence. Broken, skipped, failed, or blocked checks leave scope unverified — never count as passed.

If unfixable failures remain, undo this run's edits with targeted patches preserving other work (never `git checkout`/`reset`/`restore`/`stash`); if inseparable, leave and report blocker.

## 6. Keep: never remove or rename

Trust-boundary validation, contracts (exports, routes, flags, columns, keys, event/wire names — renaming is RISKY), never-dead list, intentional complexity, directives/public/security docs, project idioms (`references/agent-cleanup.md`).

## 7. Reporting

Report once after the last partition using `references/cleanup-report.md`, listing all user decisions together. Don't declare done before delivering it or postpone for later work; pause only for blockers/approvals. No report file unless asked.
