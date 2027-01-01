# Testing

Repository mechanics for contributors and CI. Judgement on what and how to
test lives in the built-in `test-suite` skill, and on clearing out tests in
`code-tidy`, not here.

## Discovery and lanes

`npm test` (root and `apps/desktop`) runs `scripts/test.mjs`, which globs every
`*.test.mjs` and `*-test.mjs` under `src/` and `scripts/` of the invoking
package. A file joins the suite by existing; `package.json` lists no test
paths. The root package also discovers `packages/**` (the workspace packages,
`*.test.ts` included, run through tsx) and `apps/mixdogd-npm`, so those tests
run in the root fast and slow lanes. The lane comes from the file name:

| Name                  | Lane     | Runs                                                                                                             |
| --------------------- | -------- | ---------------------------------------------------------------------------------------------------------------- |
| `*.test.mjs`          | fast     | `npm test`; every push in `release-gate.yml`                                                                     |
| `*.slow.test.mjs`     | slow     | `npm run test:slow`; its own gate job beside the fast one                                                        |
| `*.live.test.mjs`     | live     | `npm run test:live --prefix apps/desktop` (the root has no live test); needs a built artifact or live system     |
| `*.electron.test.mjs` | electron | `npm run test:electron` (apps/desktop); needs a real Electron and window-capture surface, never two runs at once |

A file over ~10s alone is renamed `*.slow.test.mjs`; nothing else changes. The
desktop fast lane is split four ways and the slow lane six ways, one machine
per shard. `scripts/test.mjs` assigns files using `scripts/ci/desktop-shard-weights.json`
before calling `node --test`, and shard 1 warns with the names of files that have
no weight there. The root default lane is sharded by
`scripts/ci/node-shards.mjs`, which sizes the count from the files
the lane discovers (one shard per 250 files, at most three; one today).

## Writing fast tests

Each rule below was a slow or intermittent test in this repository. The general method is the built-in
`test-suite` skill.

- Wait on what the code produces: its promise or message, the server's close, a reply read to its framing.
  Never end a read on a silence window, a fixed frame count or a sleep. When time is the subject, use a
  fake or paused clock (`t.mock.timers`, `tokio::time::pause`) or the code's own timestamps.
- Dial the address the test server bound (`127.0.0.1` and the port it reported), never `localhost`:
  Windows tries `::1` first and spends the test's budget there.
- Start a browser, server or process once per file. Give each test a fresh context, page or data
  directory instead of a fresh launch. A page that draws a bundled part of the app costs about two
  seconds in a context of its own, and under a tenth of one from `warmPage`
  (`test-support/shared-chrome.mjs`) with its script and styles through `pageAssets`.
- A page a test opens loads only what the test reaches. The session-switch rig leaves out the editor,
  terminal, diagram, chart and PDF libraries, and a test that reaches one fails at once with its name.
- In the Rust core, a test of public behaviour goes in the crate's replay `it` target
  (`mixdog-core-session-replays`, `mixdog-core-replays`), not in a `#[cfg(test)]` module of a large
  crate. A test-only edit then rebuilds the small target in seconds, not the crate's unit tests.
  A test that needs private fixtures stays inline.
- Independent slow stages, such as the PostgreSQL profiles, run beside the main test run, not after it.
- Restore what a test changes in the process (environment, working directory, timers, mocks) in its
  teardown. A test that starts a process ends the whole tree before it finishes.
- A file over ~10s alone goes to the slow lane. A file that is slow only in a full run is contention:
  find its cause, do not move it.

## Runner flags

- One case instead of a whole file, while editing: name the file and part of the case's title (a regular expression):
  `npm run test:slow --silent -- src/renderer/approval-prompt-layout.slow.test.mjs --test-name-pattern="narrow pane"`.
  A pattern that matches no case fails the run. Run the file once at the end.
- `npm test -- src/runtime/office` narrows to a path substring; `--test-*`
  flags forward to `node --test`. Every run ends with the slowest files.
- `npm test -- --changed [filter...]` runs only discovered files whose relative
  references (`import … from`, `export … from`, `import()`, `require()`,
  `new URL(…, import.meta.url)`) reach a repository change against `HEAD`,
  including deletions and untracked files. To state the change set explicitly
  instead of diffing the whole working tree, pass `--changed-since <ref>` (a
  commit range like `A..B` omits untracked files), `--changed-paths
  <path[,path...]|@file>` (repeatable), or `--changed-paths-file <file>` (one
  path per line or NUL-separated; `-` reads stdin); explicit paths may be
  cwd-relative, repo-relative, or absolute. For computed inputs, put
  `// @test-input ./relative/path` in the reader; a trailing slash declares a
  directory's contents. References can cross package boundaries, and a changed
  `--import` preload (or any file it transitively reaches) selects every test
  of the lane, while test discovery and lanes stay local. Every changed path
  not accounted for by the selection is listed on stderr with why (`outside
  this package`, `no test reaches it`, `only reached in <lane> lane`, etc.);
  the exit code reflects only test results (0 when no tests run). Use a test
  path filter **without** `--changed` for an undeclared input. The full lanes
  still gate the push.
- `node scripts/test-direct.mjs [Node test options] <files...>` takes exact
  paths or globs with no discovery or lane filtering, the same summary and
  full-log reporting, and forwards Node options unchanged (heap limits,
  preloads). A named file or glob that matches nothing fails the run (Node
  itself exits 0 on it). An explicit `--test-concurrency` wins over the environment
  budget. Example:
  `node scripts/test-direct.mjs --test-name-pattern=parsing src/example.test.mjs`.
- On a developer's PC (no `CI` in the environment) all runs of one user, from any worktree or session, share one number
  of places: a fifth of the threads for `.slow`, `.electron` and `.live` files, one file each, and two fifths for fast
  files, in groups of at most 16 (4 and 8 on 20 threads). One more starts at a time, up to 12 and 19 there, while the
  idle processor time and free memory of the PC cover it. `MIXDOG_TEST_HEAVY_PLACES` and `MIXDOG_TEST_FAST_PLACES`
  fix the number; `--test-concurrency` and `MIXDOG_TEST_CONCURRENCY` only make one run take fewer. A run that waits says so,
  and a file's timeout starts with the file. Such a run is at below-normal priority, browsers included, and ends with
  its files and browsers when the process that started it ends or nobody reads its output; one whose output goes to
  a file completes (`scripts/lib/test-places.mjs`, `scripts/lib/test-run-owner.mjs`).
- The console summary omits passing test names; failures, warnings, skip/todo
  reasons, totals and slow-file timings remain. `Full test log:` points to an
  unfiltered report in a unique temporary directory.
- A `[slowdown]` line names a test file, lane or crate that has become clearly
  slower than its own recent runs, with both times. It never fails a run. Tests
  are compared by the CPU time of their process, then by elapsed time relative to
  the run's other files, so a busy machine names nothing; the history is
  `node_modules/.cache/mixdog-test-history.jsonl` of the package. The local build
  gate compares the CPU time of the crates it compiled and names a proc macro that
  keeps libraries out of the shared build cache (`scripts/build-slowdown.mjs`).
  Every limit is in `LIMITS`, `scripts/lib/duration-history.mjs`.
- The runner supplies a temporary `MIXDOG_TEST_OOXML_CACHE_DIR` for the pinned
  Office schema validator; downloads are lazy and serialized across processes.
- The desktop tests that bundle the renderer call `build` from
  `apps/desktop/src/renderer/test-support/cached-build.mjs`, not esbuild's: one
  entry per build's options in `MIXDOG_TEST_BUNDLE_CACHE_DIR` (the runner gives
  each run a temporary one; without it every call is a plain esbuild build),
  served only while every file the metafile lists,
  every plugin-loaded module and the package/tsconfig files beside them are
  byte-identical; processes asking for one entry at once build it once.

## Local gate

`npm run gate:local` (`scripts/gate-push.mjs`) checks what is about to be pushed: the commits past `origin/main` as last
fetched (`-- --base <ref>` for another base). Every check runs on the commit that was HEAD when the run began, in a checkout
of it alone: `.mixdog-gate-push` beside the repository. Nothing uncommitted counts, and the working tree may be edited or
committed to meanwhile. The checkout is kept between runs with its dependencies (its first run, and a changed lockfile, cost
an `npm ci`) and a Cargo build folder of its own: a crate's first build there compiles its tests from nothing, later ones
only what changed since.
It first warns when the last finished gate of main is red, with the run and its failed jobs, then runs one check at a time,
cheapest first, and goes on after a failure. The last line is the pass or the failures by name; before it stand what CI
runs for the change and this does not, and the changed files of `apps/desktop` that no test here reaches. `-- --list` prints
the checks and runs none; it selects from the working tree, uncommitted files included.

| Check | When |
| --- | --- |
| the `run` steps of job `checks` that call node, are not advisory and set no `id` | every change; `core-inputs`, `lane-core-reads` and `set-core-version` only when it touches what they read (`TRIGGERS`) |
| coverage inventory (ignored Rust tests and their exceptions included), `wrong leg` slots of named test files, stale Node, Python and shell exceptions | every change |
| `coverage.slow.test.mjs` | `.github/` or `scripts/ci/coverage/` |
| changelog locales | `CHANGELOG.md` or `changelog/` |
| test-feature drift | `core-select.mjs` selects a crate |
| rustfmt (the touched crates; everything when `rustfmt.toml` or the toolchain changes) | the gate's `rustfmt` |
| `apps/mobile` `check:source` | the gate's `relay` |
| `apps/mobile` `typecheck:shell` (otherwise) | the gate's `mobile`, `packages` or `desktop_sources` |
| desktop fast and slow files | those `--changed-since` reaches |
| `release-gate-wiring.slow.test.mjs` | the gate's `runtime` |
| clippy with `-D warnings` | a changed crate that CI lints (the daemon and its dependencies) |
| `cargo nextest -p` | each crate with a changed file; one whose tests start another package's program (`TEST_PROGRAMS`) runs in a step of its own that builds that program too |
| `mixdog-app-protocol` and `mixdog-testkit` `it` | `core-select.mjs` selects the crate |

"The gate's" names an output of the `paths` step of `release-gate.yml`, which the local gate runs itself (Git's bash), as for
a pull request. Cargo goes through `cargo-gate.ps1` where the machine has it (the desktop lanes' own `pretest` does not).
It cannot tell about macOS or Linux, and does not run dependent crates, the root Node lanes, or the `live` and `electron`
lanes; CI remains the complete gate.

### Full local pass

`npm run gate:local -- --full` or `npm run gate:local:clean` (`scripts/gate-local.mjs`) runs every Node lane instead, and
records a pass. It shares one worker budget across the four test lanes, desktop build and type checks. The default is half
the available cores, up to eight workers; `MIXDOG_TEST_CONCURRENCY` sets the total. All lanes run, including after one
fails. Local file timings take precedence over CI weights when planning desktop shards. Shards share a renderer bundle cache
for this gate only, removed when all shards finish. Each runner still has private test data.

`npm run gate:local -- --full --changed-since <ref>` narrows the test lanes with `scripts/test.mjs --changed-since <ref>`
(pass `HEAD` to include uncommitted working-tree edits and untracked files). Builds and type checks still run, output is
labeled `partial; NOT a full pass`, and the run **never touches** `.git/mixdog-gate-passes.json`.

## The Rust core's committed suite

The tests in git say what the product does, with the expectation written in the test (or derived from a stated rule). Comparisons
of the Rust core with the retired Node implementation (their recorders, the data they recorded and the tests built on it) are
not part of the repository, tracked or local: a working tree holds what git holds, and a clean checkout builds every crate and
test target and passes the `ci` nextest lane. Cargo builds every `tests/*.rs` (and `src/bin/*.rs`) file it finds in a crate, so
an untracked test file in a working tree would be built as a test target; `check-clean-checkout.mjs --build` refuses one in CI.

**Conventions for the committed tests.**

- A feature's tests live in the module of the code they test (`mod tests` of the file, or a `<feature>_tests.rs` beside it), and
  in `tests/<feature>.rs` for the crate's public surface; a test names the behaviour (`a_stopped_session_refuses_new_turns`), not
  an origin.
- Expectations are written in the test, or derived from a stated rule in a comment; they are not copied from a recording.
  Inputs are small and committed beside the test.
- Committed test code, comments and names do not refer to Node, recorders, recordings or parity.
- No tracked file declares, includes or reads an untracked file; a test that needs recorded data is not added to the tree.
- A test that needs a machine path, a prebuilt binary, a second volume or a user's data is `#[ignore]`d with its reason and run by
  the nextest profile that names it (`native/core/.config/nextest.toml`), never by `ci`.

## The Rust core's test set

The core (`native/core`) has one set of tests: every test in git (the committed suite). Each says what the product does with the
expectation written in the test. A clean checkout builds and runs all of it, and this is what CI runs.

### Running them

The tests run with `cargo nextest` from `native/core` (`cargo install cargo-nextest`; CI uses 0.9.151, the version
`.config/nextest.toml` is written for). A machine may have a wrapper that sets the build environment; the commands below are what
it runs.

```sh
cd native/core
cargo nextest run --workspace --profile ci            # the tracked feature tests, as CI runs them (no retries)
cargo nextest run -p <crate>                           # one crate, `default` profile
cargo nextest run --profile agent --workspace         # the build gate's profile; runs what `default` runs
```

For a single package with `test-features` in `[package.metadata.mixdog]`, add the listed features to the command
(for example, `-p mixdog-ai --features count-work,replay-bytes,test-support,virtual-clock`). The local Cargo gate and
the lane runner supply them automatically. A workspace build gets them from the other packages.

The commands above run exactly the tracked suite in any working tree that holds no untracked test file (see above).

The tests need no network. The tracked tests that run `node` need it on the search path, and `mixdog-office`'s
`tests/pptx_script.rs` also reads `node_modules/pptxgenjs` and `jszip` of the repository root: it returns early (a pass)
without them, so run `npm ci` at the root before a run you want to count.

### Nextest profiles

The list at the top of `native/core/.config/nextest.toml` is the one place that says where every test runs. In short:

| Profile                                              | Tests                                                                           | Where                    |
| ---------------------------------------------------- | ------------------------------------------------------------------------------- | ------------------------ |
| `default`                                            | every test that is not `#[ignore]`d                                             | locally; the merge check |
| `ci`                                                 | `default` with no retries and a log that names slow and failing tests           | CI `core-tests-*`        |
| `agent`                                              | the build gate's profile; runs what `default` runs                              | locally                  |
| `pg`                                                 | `#[ignore]`d composed-core tests of `mixdog-app-server-daemon` (needs Postgres) | CI `core-pg*`, locally   |
| `services-pg`                                        | `#[ignore]`d memory tests of `mixdog-services` (needs Postgres)                 | CI `core-pg*`, locally   |
| `services-models`, `migration-corpus`, `pwsh-50-mib` | `#[ignore]`d tests that need models, a user's data or a 414 MiB command         | by hand only             |

### The Postgres profiles

`pg` and `services-pg` run `#[ignore]`d tests, so they take `--run-ignored only`; they need an unpacked PostgreSQL
runtime named by `MIXDOG_PG_RUNTIME` (with it unset or broken they fail, they do not skip). The runtime is the asset the
repository manifest `src/runtime/memory/data/runtime-manifest.json` names for the platform (the one the product downloads).

```sh
node scripts/ci/provision-pg-runtime.mjs <folder>                 # downloads, hash-checks and unpacks it; prints MIXDOG_PG_RUNTIME=<folder>
export MIXDOG_PG_RUNTIME=<folder>
cd native/core
cargo nextest run --profile services-pg --run-ignored only -p mixdog-services --features assigned-pg-port,test-support
cargo nextest run --profile pg --run-ignored only -p mixdog-app-server-daemon --features replay-controls,test-hooks
```

The postmaster refuses to run as root or as an elevated user. Tests of both profiles share the `pg-cluster` group, so the tests
that start a cluster of their own run one at a time. The daemon's composed tests run their core in a child process under a budget
of 690 s and are given 720 s by an override in the config.

## Release coverage

Publication is impossible unless every tracked test file and Rust test target ran at least one case on each leg that must run it,
and every skip a runner reported is an exact reviewed exception, at the exact release commit. `coverage-gate` is a literal hard `needs` of every job that publishes the app (`release.yml` `publish`, `publish-npm`, `publish-mobile-android`, `publish-mobile-ios` and `submit-mobile-ios-review`, the sink workflow `build-runtime.yml` and the signing workflows `mobile-android.yml` and `mobile-ios.yml`, which are reachable only through
`workflow_call`). It has no `if`, and nothing reads run history to authorise a release: the gate runs for the resolved SHA on
every path. A release has this one full gate, at the app commit. The native assets a deploy publishes first (the PostgreSQL
runtime bundles, the voice runtime, the graph binaries) are certified by their own workers' builds, smokes and byte checks at the
native commit, not by a run of the whole tree there: that run could not test anything against assets that did not exist yet, and
the app commit that pins them is gated in full before any app ref, tag or package is written. **Refresh Runtime Manifest** dispatches from the default branch and runs the full gate. By default it re-smokes
and verifies the five public runtime pairs without editing them; `force_rebuild` instead takes the gated build and publication
path. The handoff downloads the worker's manifest by artifact ID and stages the same bytes at
`src/runtime/memory/data/runtime-manifest.json` in the handoff artifact, without updating a branch.

- **Order of writes.** No release-visible effect (default branch, tags, releases, packages, stores, deploys) happens before evidence; private candidate transport refs are written and cleaned outside it. `deploy.yml`
  `native-commit` and `prepare-app` make their commits locally and push them only to `refs/mixdog-candidates/<run>/...`, a ref
  no workflow, release or feed uses as a publication source (`candidate-cleanup` deletes them after a successful release and retains
  them after failure for retries; after a rehearsal it deletes them however it ended). Candidate commits and changelog dates derive from the dispatch commit, not the current clock or branch tip. Those refs are pushed before their
  SHA is gated only because the gate needs a remote ref to check out: they are transport, not release refs. The jobs that
  write any ref (the three candidate writers and the leased push) are not recognised by their commands: the plan pins each whole by
  content digest (`plan.json` `wiring.pinnedJobs`), so what they push is a reviewed change. The native workers (`runtime`, `voice`, `graph`) receive the native commit's
  SHA as `sha`: each checks out that SHA, asserts HEAD (`.github/actions/assert-sha`), and creates or verifies its tag and draft
  at it (`target_commitish` is the SHA, never the default branch). `release.yml` `push-release-refs` is the first write of the
  release: after its gate, one atomic push moves the default branch from the deploy's commit (a lease) to the gated commit and
  creates the app tag there, and it waits for the prepared-runtime join as well as the gate: no release ref is written before every
  replacement an exception promises (a case skipped in the gate and run in the Windows package job) has its evidence, and the
  wiring check requires every leased push to need every job that runs `cli.mjs join`. A release tag is never forced or moved; an
  existing tag at another commit fails the run. `publish`, `publish-npm`, `publish-mobile-android`, `publish-mobile-ios` and `submit-mobile-ios-review` need `push-release-refs`.
  `publish-npm`, `publish-mobile-android` and `publish-mobile-ios` also need `publish`: the npm package, Android APK (`mobile-vX.Y.Z`) and iOS archive (TestFlight) go out only once the desktop release is public.
  A failed `publish-npm` fails Deploy without blocking the mobile releases or `deploy-relay`, which serves the matching web client.
  `recover-relay.yml` is restricted to the public v1.5.8 release while it is Latest. It gates the recovery commit, builds its Linux x64 relay and verifies the original tag and staged-archive digest before deploying the released web client with that relay. It never republishes desktop, npm or mobile artifacts.
  A finished Deploy run's candidate refs are deleted seven days after it
  ended, with its staging artifacts (`candidate-refs-cleanup.yml`). Every artifact a gate
  call produces or consumes (manifest, evidence, listings, the core-tests archive, `mixdogd-dev`) is scoped to the run and named by
  `artifacts.mjs`: kind, the caller's `gate` name and the SHA. A rerun producer replaces its own named artifact; consumers reuse
  successful producers' artifacts without merging downloads. Distinct calls in one run never share evidence. The join
  evidence has its one exact name at both ends. A hidden draft is staged from the list of releases (`release-state.mjs`): a public
  release of the tag is refused, one draft is resumed only if it targets this commit and is then used by its id, only a complete listing
  that lacks the tag creates one, and a failed lookup stops the run. The macOS notarization submission in `desktop-package.yml` runs
  before the verdict because the package under test must be notarized to be tested; it publishes nothing.
- **Inventory.** `cli.mjs inventory` lists test _files and targets_, never cases, from `git ls-files` of the exact commit (HEAD
  must equal the SHA, tree clean). One convention decides what a test file is: a file named the way its runner discovers tests
  (Node `*.test.*`, `*.spec.*`, `*-test.mjs`, `*_test.*`; Python `test_*.py`, `*_test.py`; `*.test.sh`). The naming convention is the whole contract:
  a file named otherwise is not a test file. As a diagnostic only, a tracked JS or Python file not named so that directly imports a
  test runner (`node:test` by `import`, a side-effect `import`, `require` or `import()` of a literal, `import unittest`/`pytest`,
  also in `import os, unittest`) is reported unless classified; it removes comments with a regular expression, and it cannot see a
  runner loaded through a wrapper module, a computed load, or a global test API (`test/example.js`): such a misnamed test is not
  discovered by any run and not reported. Every Rust package of the tree is read too. A test file is assigned by a route of the plan to the legs
  that must run it, or carries a reviewed class (`plan.json` `classes`: `fixture`, `helper`, `template`, `vendor`,
  `non-test-target`, `not-run-in-ci` for a real test no hosted
  runner can run (a desktop, a real Office), `not-run-by-decision` for a test a hosted runner could run and that is not wired: it
  lists what is missing and is the owners' choice, not an impossibility, and `runs-after-packaging` for a test that checks a built
  package, whose receipt is a join slot the release's join requires before any sink); two classes matching one path are an error. The manifest names every Rust target the
  manifests declare (crate × target, never a case) of the workspace and of each standalone crate. Reconcile compares them with the
  targets each build variant's unfiltered `nextest list` shows, and a standalone run's own listing (`run-nextest.mjs --list`, kept
  in its receipt): a declared target no listing shows has vanished, a listed one no manifest declares is unexplained, an empty or
  malformed listing is an error, and a target that holds tests needs a pass of its own on its legs, whatever the other targets of
  its crate did. The comparison is per build variant and per platform of a standalone crate's
  clauses, never pooled: a target another platform shows does not satisfy one that vanished here, and a target that legitimately
  does not exist on a platform is declared in `plan.json` `rust.absent` by rule, never inferred from its absence. Each variant's
  listings are exactly its `all` listing, one per profile the plan names, and a binding of the invocation (the plan's list leg, at
  the SHA) that made them; anything else is an error. Receipt identities are validated by runner, family and kind: a case record
  carries the runner's case component, so a file-only record discharges nothing. Any other package, and any `.rs` file no target reaches through `mod`, `#[path]` or `include!`, is an error unless
  classified. Doctests are a target of their own, run by `run-doctest.mjs` (`cargo test --doc`) in the slot the plan's
  `rust.doctests` names; a file holding rustdoc blocks with neither is an error. An unassigned test file is an inventory error. A checkout that differs from its commit (a modified,
  deleted or untracked path) is refused by name before anything is read; locally, commit the intended content first.
- **Plan.** `scripts/ci/coverage/plan.json` is the reviewed contract: legs (`<os>/<job>/<n>of<m>`, with the workflow, job and
  slots that must produce a receipt; each slot names its producer, and a child slot the slot whose invocation launches it),
  routes from globs to the clauses of legs a file must run in (every clause needs one of its legs; a leg with several slots is
  named as `leg#slot`), join legs (prepared environments only `release.yml` builds), the Rust variants (list leg, test legs,
  profile legs) and owners. Legs declared and legs observed must be equal both ways; there is no pending producer.
- **Evidence.** Each leg's runner writes a receipt (`evidence.mjs`, version 2): an envelope (repository, SHA, workflow, run, attempt,
  leg, OS, slot, parent slot and parent invocation, producer), one terminal record per case the runner reported (and per suite it skipped or failed), and a trailer with
  the record count and content hash. The SHA is read from the checkout the runner starts in (`git rev-parse HEAD`), never from
  the environment. Node uses `scripts/ci/skip-reporter.mjs` through `node-runner.mjs` (the synthetic file
  event is dropped), Python `run-receipt.mjs` with `py-runner.py`, shell suites `run-shell-suite.mjs` (a case is each `ok:`
  line, failed by a `FAIL:` line of its name), Rust nextest's own JUnit through `run-nextest.mjs` and `adapters.mjs`: an
  ignored test is an ignore only where nextest itself reported it skipped in a default run, never from a listing, and under
  `--run-ignored` a skipped testcase is refused. The `upload-evidence` action uploads them; a job with declared legs and no
  upload step fails the wiring check.
- **Reconcile.** `cli.mjs reconcile` trusts an artifact only for this repository, workflow, SHA and run. A partial rerun can
  reuse a successful leg's earlier attempt, but all slots within one leg must come from a single producer attempt. It requires an intact
  file (trailer and hash), complete, exit status 0, on the platform of the leg it names, in a slot the leg declares, written by
  the producer the plan names for that slot. A child slot counts only from the children folder of its declared parent slot's
  receipt, naming that invocation; a top-level slot never from a children folder. It then fails on: a missing leg or
  slot, an undeclared leg, a reported case whose file or target the inventory does not assign, a failure (a retry is a failure),
  a report from a leg no clause of its file names, a file or target with no passing case on a leg of one of its clauses
  (`no-cases`: nothing ran there, or every report was a failure or a skip), and a skip or ignore with no exact exception for that
  platform. A skip on Linux or macOS of a case that passed on another system in the same run needs none. A leg that only skipped a
  file still counts when every skip is such a one, or an exception whose `runs` replacement names a slot where that same case passed. A skipped suite has no exception form. Case names come from the runner at run time, so a computed, generated or
  macro-made name is fine; the Rust listings (`rust-lists-<os>`) only tell which targets exist per build variant and which
  ignored tests a profile leg runs.

  This does not prove a test body checks anything: a case that returns before its assertion, or a loop that registers nothing,
  passes as long as the file reported one case that ran. It proves that the leg ran the file and that nothing it reported failed
  or skipped unreviewed.
- **Exceptions.** `exceptions.json` holds exact tuples: case identity (as the runner reports it), platform, kind, reason code and
  text, owner, reason and replacement. Unknown fields are rejected. An exception on Linux does not excuse Windows. A tuple whose
  skip was not reported by any leg (a deleted file, crate or method, or a skip that became a pass) is stale and fails.
  For ignored Rust tests the `inventory` job says this in seconds, from the sources (`coverage/static-skips.mjs`, judged by
  reconcile's own functions); before a push: `node scripts/ci/coverage/cli.mjs skips --root .`, which `gate:local` and
  `gate:local:clean` run too. Only a run says it for a Node, Python or shell skip, a crate outside the workspace, a test
  under a `feature` or `target_arch` condition, a test a macro writes, a replacement on a leg outside the core's, and
  whether a replacement passes.
  The replacement is structured and enforced: `{kind: "runs", in: [leg#slot, ...]}` needs a pass of the same case in one of
  those slots, `{kind: "parent", parents: [identity, ...]}` a pass of every test that starts it in a leg that ran the
  child's build (a partition or a profile leg of the same archive: every partition reports an ignored child, and its starter runs in one); an ignored Rust test a profile leg runs is not credited by the listing: the same case must pass on that profile leg; `{kind: "none", reason}` states
  that nothing replaces it. A replacement in a join leg is checked by `cli.mjs join` in `release.yml` `prepared-runtime-join`
  against the gate's manifest of the same commit, before `publish`.
- **Windows-only tests.** A new one needs no entry anywhere. A Node test file whose text says `skip: process.platform !== 'win32'`
  (or `skip: !isWindows`, `!WINDOWS`), under `apps/desktop` or a fast one under `src` or `scripts`, is routed to the Windows leg
  by the `windowsOnly` routes of `plan.json`; `desktop-computer` runs what `windows-only.mjs` lists from them, a change of the
  file selects that job, and its skips elsewhere are accepted. On Windows a skip still needs its exception, so a case that runs on
  no system is refused.
- **Wiring.** `cli.mjs wiring` parses the workflows against closed lists, not by recognising commands: in every workflow that
  calls the gate each job is a sink in `plan.json` `sinks` (it must need the gate, and the join where the caller joins, and carry
  exactly the one reviewed `if`, or none) or a reviewed non-sink in `nonSinks` with a reason, and a job in neither is an error.
  A caller's `gate` and `joins` inputs must be literals (`release`, `true`), never expressions. No job tolerates its own failure,
  every job with legs uploads evidence after its last test step and unconditionally, or (a leg of several test steps, such as
  `core-pg-macos`) after any of them ran, whatever its tests ended. The verdict jobs (`inventory`, `complete`,
  `prepared-runtime-join`) are pinned whole: their `if`, the exact commands of their deciding steps, no condition,
  `continue-on-error` or other shell on those steps, and a digest of the job in `plan.json` `wiring.verdictJobs`, so an
  inserted, removed, reordered or edited step is a reviewed change. Every sink checks out the SHA its gate verified, and is verified
  against its own named gate job, not any ancestor. Every edge into another workflow is a listed disposition, so a new entry point
  calling a publishing workflow is an error until reviewed. Matrices are counted only in the two forms the gate uses (axes alone, an
  `include` list alone); any other form is an error. `latest-guard.yml` reports pointer drift only and writes no release.

`scripts/ci/coverage/coverage.slow.test.mjs` exercises the adversarial cases (a file whose leg ran no case, a skipped suite, an unreviewed
skip, an unlaunched child slot, a narrowed Rust filter, a removed matrix leg, a disabled job or removed `needs`, Python skip text
with both quote styles, stale exceptions), each failing closed, and the cases of the reviewed hardening: a child slot credited
from itself, a sibling or a top-level run, a case reported by the wrong leg, missing or foreign provenance, a dirty checkout, an
unenforced replacement, and each way of switching off the verdict or moving a release ref before or around the gate.

## Release rehearsal

A rehearsal is Deploy itself, dispatched with `rehearsal` on a branch:

```sh
gh workflow run deploy.yml --ref <branch> -f rehearsal=true            # the other inputs as for a release
gh run list --workflow deploy.yml --limit 1                            # its run is named "Release rehearsal on <branch>"
```

It is an operation on a branch the maintainers trust, dispatched by someone with write access. It runs the branch's own scripts
with tokens that can write (`deploy.yml` native-commit and prepare-app push candidate refs, `release.yml` prepare-github-release
makes the draft) and beside the signing credentials (the desktop packages, `mobile-android.yml`'s keystore). What follows is
proven of the workflows as checked in on that branch: a branch that rewrites the scripts those jobs run is outside it, and nothing
here claims that a rehearsal of any branch cannot publish.

It runs the same `deploy.yml`, `release.yml` and called workflows a release runs, so a defect of their wiring (a called workflow
asking for more access than its caller, a version bump that misses a lock file the gate checks) fails it the way it would fail a
release. What it runs: the plan (without the default-branch requirement), the native version commit and its full gate, the Linux
tools warm-up, the release commit, and in `release.yml` the identity and source checks, the full gate of the release commit and
its prepared-runtime join, mixdogd, the server bundles signed with the Developer ID, the npm package and its installs, the five
desktop packages (Windows signed through Artifact Signing, macOS signed and notarized) uploaded to a draft, the Linux
verification, `push-release-refs` up to its ancestry check, `publish` up to the verification of the complete draft and the release
notes, `npm publish --dry-run` after the registry lookup of the version (`publish-npm.mjs dry-run`), the relay staging, and the
signed Android APK. Signing keys reach the same GitHub-hosted runners a release uses.

What it cannot do, proven on every gate run by `scripts/ci/coverage/rehearsal.mjs` (part of `cli.mjs wiring`, plan.json
`rehearsal`): with the input true and every other value unknown, each condition is evaluated in three-valued logic by GitHub's
rules (two strings compared as strings without regard to case, ordered only where both are ASCII; a job output and an env value
as strings, so a "false" output is true and a value known only to be falsy is of unknown truth; a composite action's input default
evaluated as an expression; after a step that may run, the job's and the workflow's env values unknown, since a step may replace
them through `$GITHUB_ENV`; what it cannot evaluate exactly is unknown, and a job or step behind it may run), and every job or
step that pushes a ref outside `refs/mixdog-candidates/` (`git push` with any options before it, every refspec of the line counted)
or writes one through `gh api` to `git/refs`, makes a release public, publishes to npm, holds the npm token, the relay's SSH key or
the iOS distribution certificate (in its own, its job's or its workflow's environment, read by its name in any case, dotted or
indexed, or through any other access to `secrets`, and followed through a calling job's `secrets:` under any name), attaches the
APK to a release,
uploads to TestFlight or calls a native release worker (`build-runtime.yml`, `build-voice-runtime.yml`, `graph-release.yml`) must
come out "does not run". A new way of publishing is caught only once it is listed in plan.json `rehearsal.forbidden`; the check
does not read commands built from variables or `actions/github-script`. Every release sink a rehearsal runs is reviewed in
`rehearsal.runs`. Every draft write, a composite action's step included, names the rehearsal's own tag, `DRAFT_TAG` = `rehearsal-<run id>-vX.Y.Z`,
which each job and step of `release.yml` takes as the expression itself (the YAML alias `*draft-tag`), not as `env.DRAFT_TAG`,
whose value an earlier step could replace: no release has that tag, so a rehearsal's draft is not resumed by a release nor stops
one (`release-state.mjs` lists by exact tag), and `release-assets.mjs publish-desktop` refuses any tag that is
not `vX.Y.Z` (the runtime release, which publishes `runtime-vX.Y.Z` through the same `publishDraft`, is not affected).
`push-release-refs` checks out without a credential in a rehearsal; the Android build does in a release too, since it writes
through the API and reads its tag with an anonymous `git ls-remote`. Every concurrency group a rehearsal enters holds its run id: a
run queued in a group cancels the one queued before it, which could otherwise be a release's.

The limit of that proof: `rehearsal.mjs` verifies the workflows in this repository as they are written, and does not guarantee
every notation an expression or a workflow can use. Four forms are known that it reads otherwise than GitHub does, so a change
written in one of them can pass the check while a rehearsal runs or leaves what the check says it does not; a review of such a
change has to catch it:

- a step's own `env` applied as if it were set before the step's `if` is evaluated, which it is not;
- a job output of a job that is skipped, credited with the value its `outputs` expression would have had;
- an expression with `}}` inside a quoted string, read as ending at that `}}`;
- a draft writer's tag shaped `rehearsal-0-<run id>-…`, accepted as the rehearsal's own although the leftover cleanup reads the
  run id from the digits right after `rehearsal-`.

What it leaves: nothing a release reads. `remove-rehearsal-draft` deletes its draft and the draft's assets, and `candidate-cleanup`
its `refs/mixdog-candidates/<run>/` refs, both jobs of the same run that run however it ended once it gets that far: the first
needs every job that may write the draft and fails the run if a tag of the draft's name exists. A force-cancel, or a failure of
one of those jobs itself (its checkout, the API), leaves the draft, with its signed assets for as long as it stays, and the refs;
the next rehearsal's `remove-rehearsal-draft` removes them. What it deletes it chooses from a listing of the releases and one of
the candidate refs, taken when it runs: the releases that are drafts there under its own tag (by exact name), and those under a
`rehearsal-<run id>-` tag and the refs under `refs/mixdog-candidates/<run id>/` whose run the Actions API shows as a completed
`deploy.yml` run titled "Release rehearsal" other than its own (`release-state.mjs rehearsalLeftovers`); it deletes each draft by
its release id and each ref by its name, and deletes no tag. A release of such a tag that the listing shows public fails the job
before it deletes what that listing found. The choice holds for the listing: a draft made public after it would still be deleted
by its id, and nothing in the repository publishes a release under a rehearsal tag (`publish-desktop` refuses it). A Deploy titled
otherwise (a release) and a rehearsal still running are not touched. Until a rehearsal runs again they stay: a draft is visible to
the maintainers alone, the refs are listed with the repository's. Every artifact it uploads is kept one day, the least GitHub
allows, because a rehearsal signs and packages code no one merged and its run reads its artifacts only while it runs:
`retention-days` is 1 when `inputs.rehearsal` is true, or in a workflow without that input when `github.event.inputs.rehearsal`
is (a called workflow sees the dispatch of the Deploy that called it); a release keeps its retention. `rehearsal.mjs` requires it
of every upload a rehearsal may run, composite actions included. Its artifacts are scoped to its run, as every reader of an
artifact is (the reconciliation trusts only its own run). The timing report of a release takes the last successful release as its
baseline, however many rehearsals ran since: it pages through the unfiltered run list (a `status` filter would make it a search,
which ends at 1,000 runs). Its caches are keyed by content, as a release's are; the build folders the project's own machines keep
are shared with releases, and are made safe for that by the removal described under "Kept build folders". A rehearsal is re-run by
dispatching it again, not by re-running failed jobs: its refs and draft are gone by then.

What a rehearsal does not cover, and why:

- **The ref push.** Moving the default branch under its lease and creating the app tag is the first write of a release; the
  rehearsal runs the job without the push.
- **Publication.** Making the draft public (and with it the Latest pointer and the update feeds), the public download of the
  runtime archives, the npm publish and everything after it: the registry's delay before it serves an accepted version cannot
  happen without a publish. The npm token is never in a rehearsal, so its validity is not checked either.
- **The relay deploy** to production, and the post-release check, which reads what was published.
- **The Android release**: the APK is built, signed and verified; attaching it to `mobile-vX.Y.Z` and its download check are not run.
- **iOS** entirely: the signing step reconciles the App Store profiles (deletes and recreates a stale one) under the
  `mobile-ios-signing` lock a release holds; a rehearsal can neither take that lock nor reconcile beside a release.
- **The native release workers** (runtime, voice and graph runtimes): each creates a tag and publishes a release. The rehearsal
  goes on with the manifests already pinned; where the plan would release graph, the macOS and Windows packages carry the
  pinned graph and `validate` skips its pin check (`skipped_graph_release`), which a rehearsal fails by construction.
- **A release's serialisation**: a rehearsal runs in groups of its own, so it runs beside a release (and contends with it for the
  project's own runners) rather than after it.

The rehearsal's npm package names `DRAFT_TAG` where a release's names `vX.Y.Z`; the rest of what it builds is what a release of
the same commit builds.

## The project's own Linux machine

Its two runners share one user, and each test process that composes a core opens its own file watcher. Linux's default of 128 inotify
instances per user is too few for both (`Too many open files (os error 24)`): `/etc/sysctl.d/60-mixdog-ci.conf` sets
`fs.inotify.max_user_instances = 1024`.

## Kept build folders

The project's own machines keep the Rust build folder between runs (`release-gate.yml` core-build, `mixdogd-linux` and `mixdogd-windows`, `mixdogd-build.yml`), emptied
only when the compiler or the third-party packages change, so a version-only commit compiles the workspace's crates and none of
the 941 packages. cargo names an MSVC program of the workspace without the hash of its build (`deps/mixdog.exe`), while the
fingerprint that calls it fresh is kept per build: a build whose fingerprint survived takes whatever another build wrote over that
file since. Run 46204864593 (1.5.0) archived the `mixdog` its machine had built for 1.5.1 the day before (run 46198890570) beside
its own `mixdogd`. The collision is MSVC's: on Linux and macOS cargo names every program by its build's hash.

Still, the jobs that keep a folder outside a Linux-only build (`release-gate.yml` `core-build-linux`, `core-build-macos`, `core-tests-windows`, `mixdogd-linux` and `mixdogd-windows`,
`mixdogd-build.yml`'s Windows and macOS legs) run `scripts/ci/forget-kept-programs.mjs` after the folder's stamp and before they build: it removes the
workspace's programs (the bin and example targets of the members, the MSVC executables and the copies cargo places) from every
profile folder of the manifest's target folder, and each is built again by that build; the libraries, the test binaries and the
third-party packages stay. Every profile folder means each that holds cargo's fingerprints, `<target>/<profile>` and
`<target>/<triple>/<profile>`: which one a build writes is cargo's to decide (a target set by `build.target` or
`CARGO_BUILD_TARGET`, even the host's own, writes `<triple>/debug` where the archive names none), and a folder without
fingerprints holds nothing a build calls fresh. It reads nothing over the network, so it fails for no reason the build would not
meet first: `cargo metadata --no-deps --offline` for the members, and for the path packages outside the workspace (the lock's
entries without a source: vendored patches, excluded crates) `cargo pkgid --offline` and their own manifests. It fails the job
instead of leaving a program in place: a target folder other than the one beside the manifest that the later steps read, a
separate build directory, a dylib or cdylib of a member or a library of such a path package (cargo names those without the hash
on every platform, and none exists today), a target kind it does not know, a link where it looks for a profile folder (in the
target folder or a folder of it that is not a profile folder, such as a triple's; never followed), a link where a program is
written, or a file it cannot remove (on Windows the error names the processes running it). The cost is the programs' own compile and link
where nothing else of theirs changed (none on a version change, which rebuilds every workspace crate). `core-tests-windows`, whose
programs ship nowhere, passes `--keep-recorded` and pays it only where the file is not the recorded build's own: cargo writes a
program's fingerprint after the program, so a fingerprint older than the file belongs to another build and is removed, and a file
no fingerprint is left for goes as above. The removal also empties `<target>/tmp`, where the integration tests lay out their own
files: a test removes its folder when it ends, a killed run does not. After a build of every crate `sweep-kept-tests.mjs` removes
the hashed test programs that build's listing does not name (on Linux the listing its archive holds), from this checkout's own
target folder alone. A listing of another folder, of a selection of the crates, older than a program of the folder or naming one
that is not there is refused: nothing is removed, a warning says why, and the gate goes on. On macOS and Linux it keeps those of
the workspace's other programs that this build placed. The Linux release
container's kept `/tmp/target` (`mixdogd-build.yml`) and `linux-arm-push.yml`'s core keep their folders without it, safe because
the names there are hashed. A hosted runner never has the case: its checkout is new and the dependency cache holds no workspace
file (`prune-core-target.mjs`).

`release-gate-wiring.slow.test.mjs` reads every workflow: a job whose build folder outlives the run (a checkout that keeps ignored
files, or `CARGO_TARGET_DIR`) and whose steps start `cargo build`, `test`, `run`, `nextest run`, `nextest archive` or a `nextest list` that is not given a build must run the
removal after the stamp and before each build, naming the manifest each build reads (its `--manifest-path`, else the one cargo
finds from the step's working directory). It does not read a build's profile or target, which the removal does not depend on;
it refuses what would move a build's output from the target folder the removal reads: `--target-dir`, `--artifact-dir`,
`--config` or `-Z` on the build, and `CARGO_TARGET_DIR`, `CARGO_BUILD_TARGET_DIR`, `CARGO_BUILD_BUILD_DIR` or `CARGO_HOME` in the
build step's own env or written to `$GITHUB_ENV` between the removal and a build. A build started through a script or composite
action of the repository fails the test, since what it builds cannot be read there, and the two Linux-only builds above are named
as exempt. It reads commands as written: a build whose command comes from a variable is not seen.

What ships is checked as well. `mixdog` hands a line that names a helper subcommand to the `mixdogd` beside it only when that
one's `--version` is its own; the run is then that `mixdogd`'s, with `mixdog`'s streams and exit status, and anything else is
`mixdog`'s refusal (exit 1, a line on stderr, nothing on stdout). `scripts/ci/check-program-pair.mjs` runs `search-worker --help`,
which `mixdogd`'s argument parser answers on stdout with exit 0 before anything starts, on both programs, and passes the pair only
when `mixdog`'s exit status and stdout are those of the `mixdogd` beside it run directly: no wording of either program is part of
the check, and stderr is not read (a container under emulation adds lines there). A `mixdogd` of another version, or none,
leaves `mixdog`'s refusal and fails it. It runs on the built programs of every leg of `mixdogd-build.yml` (Windows, both macOS
architectures, both Linux ones; arm64 Linux in its emulated container) and, in `check-npm-packages.mjs`, on the installed npm
package of Linux x64 (`pack-npm`), Linux arm64, macOS arm64 and Windows x64 (`verify-npm-install`); macOS x64 has the build-side
check only, its package is listed but not installed and started. `mixdog-askpass` reports no version, so nothing tells which
build made it; the forced rebuild is what keeps it current.

## CI coverage

What each part of `release-gate.yml` runs, and when, and which run proves what:

| Run                                                                                                                                                      | Rust core                                                           | Other lanes     | Reconciliation |
| -------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------- | --------------- | -------------- |
| Pull request                                                                                                                                             | the crates the change can affect, built, linted and tested on Linux | by changed path | no             |
| Push to main                                                                                                                                             | as a pull request, and on macOS and Windows the crates whose system-specific code changed | by changed path | no             |
| Full gate: a push that changed a shared input, every `workflow_call` (the release unless its base is proved, the mirror, the runtime refresh), a manual run with `full_gate` | every crate on Linux, macOS and Windows                             | every lane      | yes            |

A push selects by everything that changed since the last commit of `main` proven green, not since the push before it
(`scripts/ci/last-green.mjs`): what was red, skipped behind a failure or cancelled since then runs again, so a green push means
that nothing on `main` is known broken or unchecked but for what the full gate alone runs. A commit is proven by a green push that
itself selected this way, by a passed full gate, or by being the latest release's, and the push must descend from it: after a
force push that took it off `main` the push is the full gate. Without such a commit, or without an answer
from GitHub, the push is the full gate; so is every push after a red full gate, until one is green.

Code that differs by system is a file named for one (`macos.rs`, `sys_windows.rs`), one of the process, terminal, path and
installer sources, or a source or manifest whose `cfg` asks for the system (`core-select.mjs` `systemCrates`). A push tests the
crate that owns it, without its dependents, on the systems the code is for: `core-tests-macos` and `core-tests-windows`, without
the listings, the PostgreSQL profiles and the hand-off.

Only the full gate proves every crate's tests on macOS and Windows, and only the full gate is a release: a call
is a full run whatever the selection says (`changes.outputs.full`, pinned by `wiring.mjs`), a full run requires every job of the
graph to have succeeded, and the reconciliation then requires the evidence of every leg of `plan.json` on its system, so a gate
that did not run the three systems cannot pass a release. A newer push cancels an older one's run: the older commit has no
verdict of its own, and the newer run selects what it left unchecked.

A deploy does not run the full gate twice. Its release commit is the pushed commit with the release stamp on it: the version
lines and the dated changelog headings. The release's call of the gate passes that pushed commit as `base`, and `changes`
proves two things with the base's copy of `scripts/ci/gate-proof.mjs`: the diff from `base` to the release commit is that stamp
and nothing else, and a push's or a manual run of the gate for `base` succeeded with the reconciliation passed. When both hold,
the call selects no lane and runs the release's own checks: the inventory the prepared-environment join reads, and the shipped
programs (`core-real` on the three systems, `relay-rust`). When either does not hold, or cannot be read, the call is the full
gate: a resumed deploy, a base whose run a newer push cancelled, a deploy that published a native asset (its manifest is
source the core compiles in), and a release commit carrying anything else but the stamp are all tested in full.

Two things start a manual full gate by themselves. `daily-gate.yml` does once a day when the newest commit of `main` has not passed
one (a release's commit has, in its own call): it waits while a Deploy, a push's or a manual gate or another publishing workflow
runs, and cancels its gate when one of them but a push's starts. When the gate fails, or a day has no room for it, its own run fails
and the issue "The daily full gate of main fails" opens, with the failed jobs; the next passed one closes it. `npm run
release:patch` (`scripts/release-dispatch.mjs`) does when the push's run of the commit is partial: it cancels that run, whose lanes
the full gate runs too, waits, and deploys on a pass alone; any other end is one line and no release.

A manual run with `full_gate` of a commit that already passed the full gate adds no check: `changes` finds that run with the same
script, names it in the summary and selects nothing. Beside a push that changed no shared input it is not a repeat: that push
tested Linux by path, and the manual run adds macOS, Windows, every other lane and the reconciliation a release needs. To run a
passed gate again, re-run all jobs of that run.

The core inputs are `scripts/ci/core-inputs.mjs` `CORE_INPUTS`: `native/core`, the native trees its workspace builds or reads, the
toolchain pin, this workflow, its actions and scripts (`scripts/ci`, `scripts/rust-core`), and every path outside `native/` a core
build script or test reads (the Node runtime and protocol packages its tests start, the manifests and shipped files it embeds, the
benchmark fixtures and the relay pages). They were found by a scan of the core's sources (`include_str!`/`include_bytes!`,
`#[path]`, the testkit's `fixture!` macros, the `..` joins and `ancestors()`/`parent()` climbs of `CARGO_MANIFEST_DIR`), and
`release-gate-wiring.slow.test.mjs` runs the scan: a core source that reads a path outside the set fails it, and a reach to the
repository root it cannot resolve fails it until `REVIEWED` says what that code reads. An input `INPUT_READERS` names selects the
crates listed for it instead of every crate (with their dependents where a build reads it); `input-readers.mjs` fails the same
test and the `checks` job when a crate reads such an input, directly or through a module's imports, and is not listed. A test
that starts a program of another package (`mixdogd` beside the test) is in `TEST_PROGRAMS` with that package, which every
selection of the test's crate then builds; the same script fails on such a test that is not listed.

A push that changes only `native/core` runs the desktop and root lanes only when it touches a core path they read:
`DESKTOP_CORE` and `RUNTIME_CORE` in the `changes` job of `release-gate.yml` list them, and the full gate runs every lane anyway.
`scripts/ci/lane-core-reads.mjs`, a step of `checks`, follows the imports of every desktop and root lane test, the desktop
sources and the build and test scripts the lanes run, and fails when one of them reads a `native/core` path neither list matches.
A test that starts reading a new core path adds that path to the list of its lane.

The `complete` job covers every other job: one whose own `if` selected it must have
succeeded, so a selected job that ends skipped fails the gate; a job that was not selected may be skipped. Each job's `if` is
repeated in `complete` and compared by `scripts/ci/release-gate-wiring.slow.test.mjs`, so a job added without its line fails that
test. A change to `rust-toolchain.toml`, to `release-gate.yml` or to the core's `Cargo.toml`/`Cargo.lock` selects every job that
consumes it (the test runs the selection over a table of paths).

- **Rust core.** `core-build-linux` and `core-build-macos` compile the tests once per system (Linux x64, macOS arm64) with
  `cargo nextest archive --timings`, upload the archive and the build's timeline (`core-timings-*`), and use every core of the
  runner; each first checks the checkout is clean (no Cargo test target git does not track), so no untracked test file is in
  the archive. The archive is one archive of the whole selection, never one per leg. Windows x64 builds and tests in one job,
  `core-tests-windows`, on the project's own PC (a hosted runner with the PC off): it builds once (`cargo nextest list
  --list-type binaries-only`, which writes the listing of the binaries it made, beside `cargo metadata`), and every later
  nextest command of the job is given those two files (`--binaries-metadata`, `--cargo-metadata`) and runs the programs where
  the build left them. No archive is packed, uploaded or unpacked there (12 and 10 minutes of the PC's 48 in run 46677447914),
  and the job holds the runner from its build to its last test, so another run's build cannot replace the programs between.
  Each system's archive is one build on one runner; the workspace crates compile with the parallel front end
  (`-Zthreads=4` through `scripts/ci/rustc-threads.rs`, the test archive only), and `core-lint` compiles the same selection on
  plain stable. A build of part of the workspace unifies the features of fewer crates, so on its own it would compile some
  crates otherwise than the whole: `mixdog-protocol`, `mixdog-app-protocol`, `mixdog-app-wire`, `mixdog-app-protocol-params`, and `mixdog-app-protocol-host` without `codegen`, `mixdog-imaging` without
  `test-support`, `mixdog-cli` with optional dependencies the whole leaves off. So `changes` resolves a push's or a pull
  request's selection once (`scripts/ci/core-align.mjs`), and the archive and `core-lint` both take that result: it compares
  `cargo tree` of the selection with `cargo tree --workspace`, each crate in each of its roles (built for the host, as a build
  dependency or proc macro, or for the target), selects with its features each workspace crate it resolves otherwise (no list:
  the rounds find them; such a crate is compiled without its tests being run) and repeats until the selection resolves as the
  whole does, failing when a round changes nothing, as a third-party difference does. A third-party difference is closed in the workspace hack (`cargo
  hakari generate`; `tracing-log`'s default features were the one). On hosted Windows the Rust homes
  (registry, toolchain) and the temporary folder the tests make their folders in are on `D:`, the runner's
  local disk where the checkout and its target folder already are; `windows-2022` cannot make a ReFS Dev Drive (`Format-Volume
  -DevDrive` needs build 22621). A crate links one integration-test binary, `tests/it/main.rs` (or its `tests/features/main.rs`), with
  `autotests = false`: each `tests/<suite>.rs` is a `#[path]` module of it, because every test binary is one more link of
  the whole dependency graph, and nextest runs each test in a process of its own whatever binary holds it. A test's name
  carries its suite (`app_screens::a_conversation_reads_top_down_and_the_caret_follows_the_last_line_of_the_draft`), and a test that starts its own executable on
  another test names that test with the path. A new suite file is a module of the root: the inventory fails a file no
  target reaches. `mixdog-workspace`'s `tests/no_polling.rs` (it counts every lane job of its process) stays a binary of its own, which
  needs a process of its own under a plain `cargo test` too. The development `mixdogd` (dev controls, with the `mixdog` terminal
  program and the ssh helper) is built by `mixdogd-linux` when a slow Node lane or the entry scenarios need it, and by
  `mixdogd-windows` for the app boot in `desktop-computer-boot`: runners of their own beside the archive builds, checking their
  checkout the same way, so `desktop-slow`, `runtime-slow` and `core-entry` start when the Linux daemon is done and
  `desktop-computer-boot` when the Windows one is, not when the slowest system's archive or the other system's daemon is (the two
  `desktop-computer` shards, the Windows Computer Use, Electron and Windows-only suites, wait for no daemon). The archive
  builds alone compile the workspace crates with rustc's parallel front end (`.github/actions/rustc-threads`,
  `scripts/ci/rustc-threads.rs`, the CI form of the local `rustc-slot` wrapper): `-Zthreads=4` with `RUSTC_BOOTSTRAP` for that
  compiler process alone, which would therefore accept a `#![feature]`; the dependencies and every build-script probe on the
  plain compiler; a compile again without the flag when the compiler crashes (exit 101), with a warning in the log and a line in
  the job summary. Nothing a release ships, nor the mixdogd `core-real` or the dev daemon jobs build, goes through it, and
  `core-lint` compiles the archive's selection, every target, on plain stable on each system the archive is built for
  (`release-gate-wiring.slow.test.mjs` pins both). `core-lint` runs on Linux for a pull request and on the three systems in
  the full gate; the format check (`rustfmt`) runs in `checks`, with the guards of the checkout, beside the lanes (selected by the
  files it formats and run in every full run), so its failure fails the run and hides no lane. The source inventory runs on
  every run; the reconciliation against it only in the full gate. A pull request selects against its base, both sides of a
  rename. Core-real builds the shipping profile in every full run.
  The legs of `core-tests-linux` and `core-tests-macos` each need their own system's archive alone: they
  download it (on Linux over eight connections, `scripts/ci/fetch-artifact.mjs`, unpacked while it arrives and beside the rest of
  the leg's setup, and checked against the sha256 GitHub recorded at the upload before a test starts) and run `--profile ci --partition slice:k/N` (N from `scripts/ci/core-select.mjs`: on Linux the six legs
  `plan.json` names when every crate runs, else one per 3,000 tests, at most six; on macOS one per 4,000 tests, at most three, whose five concurrent hosted macOS jobs per account the legs
  share with `core-pg-macos` and `core-lint` with no second queue wave); `core-tests-windows` runs every test of its build in
  one leg (`windows/core-tests/1of1`, slot `ci`). The listings of each build (the unfiltered list and one per profile that runs ignored tests, with their binding,
  and on Linux the lane-filter check) are produced by `core-list-linux` on Linux, `core-tests-windows` on Windows and
  `core-pg-macos` on macOS (list legs `<os>/core-list/1of1` in `plan.json` `listLegs`), beside the legs rather than on the first of
  them. The
  ignored interactive scenarios of `mixdog-entry` (`tests/node_free.rs`) drive the dev daemon (built with
  `--features dev-controls`, so its provider requests take the stand-in's pin), so `core-entry` (leg
  `linux/core-entry/1of1`, the Linux variant's `entry` profile) runs them from the Linux archive against the Linux daemon. Its
  hand-off scenarios (`tests/handoff.rs`, and the `exec_` scenarios of `tests/node_free.rs`, which a terminal program hands to
  the `mixdogd` beside it) need a built `mixdogd` beside `mixdog` and are every variant's `handoff` profile:
  `core-entry` runs them against the same daemon (slot `handoff`), `core-tests-windows` (slot `handoff` of
  `windows/core-tests/1of1`) and `core-pg-macos` (slot `handoff` of `macos/core-pg/1of1`) against the `mixdogd` of the full
  gate's own build. Every scenario's
  proxy variables name a loopback fence that closes what it takes, so a `mixdogd` that ignores the pin fails the scenario
  instead of reaching a provider, the ACP agents are off (`MIXDOG_FEATURE_ACP_AGENTS=0`), so a daemon runs no agent CLI
  of the host's, and the daemon has no memory runtime (`MIXDOG_DAEMON_SKIP_MEMORY=1`), so a turn downloads no PostgreSQL
  runtime. A pull
  request and a push archive the changed crates and their reverse dependencies (for a core input outside the crates, the
  crates `INPUT_READERS` lists or else the whole workspace); the full gate archives the whole workspace. Only a build of every crate on main writes the dependency cache. The
  doctests (`cargo test --doc` of `mixdog-core-api` and `mixdog-image-egress`, `run-doctest.mjs`) are `core-doctests`, leg
  `linux/core-doctests/1of1`, beside the build on its dependency cache. The development `mixdogd`, the release `mixdogd` of
  `core-real` and the relay of `relay-rust` are kept in a store (`actions/cache`) keyed by their inputs (`core-select.mjs`
  `STORES`, `store_key_*`: the mode, object and path of every tracked core input, without the files of the crates that build does
  not compile, a crate compiled being a normal or build dependency, optional ones included, or a crate a compiled crate's source
  reaches into by the reaches `core-inputs.mjs` `reachesOf` recognises: `include_str!`/`include_bytes!`/`include!`, `#[path]`,
  the fixture macros and the `CARGO_MANIFEST_DIR` climbs, a name in a comment or a string not being one) and built only when the store has no entry for the key; main writes the entries, a pull request reads
  them. For development daemons only, the key keeps the paths and modes of Rust test sources but not their contents,
  except for the session helpers linked by `test-support`. Before saving, `dev-store.mjs` checks Cargo's `.d` files for
  every program: if a compiled input was omitted, that build runs but is not cached. Shipping keys still include all those
  contents. The key leaves out the runner image: a program built by an older image's linker for the same inputs is taken. `core-pg` runs
  `services-pg` and `pg` from the Linux archive with the provisioned runtime, a leg per profile, when the archive holds the
  crate; `core-pg-macos` lists the macOS archive and runs both profiles, one after the other as the slots of leg `macos/core-pg/1of1`, in the full gate. `core-lint`
  checks the archive's selection once on plain stable: when the selection holds the daemon (`core_daemon`; every full run),
  `scripts/ci/clippy-dispatch.rs` (with `scripts/ci/clippy-graph.mjs`) dispatches the daemon (all targets) and its workspace
  dependency libraries/build scripts to plain-stable `clippy-driver` and every other target to plain `rustc`, without
  `RUSTC_BOOTSTRAP` or `-Z` flags, failing after the pass if any `clippy-driver` unit emitted a warning. The `rustfmt` step in `checks` checks the whole workspace (`cargo fmt --all -- --check` for `native/core` and for each
  standalone tool under `native/` that has a `Cargo.lock`, configured by `native/rustfmt.toml`; `native/core/vendor` and the
  generated tables marked `#[rustfmt::skip]` are left alone). `core-real` starts directly from `changes` (never waiting on `mixdogd-linux`), builds the process-tree helper and
  runs its suites and the harness suites, and on Linux and macOS in a full gate (manual `full_gate` or a gate call)
  also builds (or on a `release` call downloads from `release.yml` `mixdogd`) and boots the shipping `mixdogd` — the same binary
  the npm packages ship. Separately, `core-real-dev` waits only for `changes` and `mixdogd-linux`, builds the small
  process-tree helper from the same commit instead of waiting for the shipping builds, and smokes the development `mixdogd` on Linux for
  non-PR runs. `core-real` runs on a push or in the full gate whenever the core or `scripts/rust-core` and its neighbours changed (everything, in
  the full gate). On a pull request it runs only when `scripts/rust-core`, `benchmarks/token-lang`, the harness's Rust-core suites, the
  toolchain pin, the core's `Cargo.toml`/`Cargo.lock` or the workflow changed, and then it skips the release build and the boot.
- **Node.** `runtime` (the root default lane, sharded by `scripts/ci/node-shards.mjs`), `runtime-slow` and `runtime-macos`
  (the root default lane on macOS without `scripts/ci/**`, which run on Linux in `runtime` only)
  for the root tree; `desktop`, `desktop-tests` (four shards plus Windows) and `desktop-slow`; `relay`, `relay-rust`,
  `packages`, and the standalone native crates (`patch`, `graph`, `spawn`, `window`, `browser-import`,
  `secure-desktop`, `computer-backend`).
- **Guards.** See "What each layer guarantees" below. `--build` in the `core-build-*` jobs, `mixdogd` and `core-lint` fails a Rust build that has
  a Cargo test target (`tests/<name>.rs`, `tests/<name>/main.rs`) git does not track. `core-tests-*` installs only `pptxgenjs` and `jszip` (`scripts/ci/lock-subset.mjs`) because
  that is all the tracked Rust tests read from `node_modules`.

### What each layer guarantees

The aim: nothing in the tracked suite may depend on a file git does not hold. Three layers: two guarantee something, the
third only points.

1. **The clean checkout runs everything (guarantee).** The gate builds and runs every suite on a clean checkout. A test that reads an absent file and does not handle it fails there. This is the only layer that sees a
   path assembled at run time.
2. **Every invocation proves it ran, and skips are reviewed (guarantee, for what a runner reports as skipped or ignored).** A test
   that skips instead of failing passes without testing, and a command that never ran, ran nothing or is a leftover passes
   without testing anything. So every test invocation of the gate leaves a **receipt** (`scripts/ci/receipt.mjs`) and the job
   ends by naming its receipts to `scripts/ci/check-skips.mjs receipts <file>...`:
   - the runner creates the file _before_ it runs, with a fresh id and `complete: false`, and refuses to start when the file
     exists (one receipt per invocation, never reused); the reporter appends what each test was (ran, skipped, todo, with its
     message) and the runner closes it with the totals and the exit status. The check fails a receipt that is missing,
     unreadable, incomplete, from a run that failed, with **zero tests**, from another system, or whose id another receipt
     carries. Several commands in one step (the Windows Computer Use suites, `core-real`) have one receipt each.
   - Node lanes: `scripts/test.mjs` (`npm test`, `test:slow`, `test:electron`, the desktop and relay lanes), the direct runs
     through `scripts/ci/node-runner.mjs` (`core-real`, `packages/protocol-client`) and `apps/mobile/scripts/run-tests.mjs`
     (`npm test` and `test:e2e`), selected by `MIXDOG_RECEIPT=<file>`.
   - A runner a test starts for a suite whose result counts (today `web-push-electron-runtime.slow.test.mjs`, which runs
     `web-push.test.mjs` under Electron through `node-runner.mjs`) finds `MIXDOG_CHILD_RECEIPTS` and leaves a receipt in
     `<receipt>.children/`, which the check reads with its parent. Runners that tests start over throw-away fixtures
     (`scripts/test-runner*.slow.test.mjs`, `gate-local.test.mjs`, `node-runner.test.mjs`, `check-skips.test.mjs`) are deliberately
     synthetic: `scripts/test.mjs` drops the receipt variable from the tests' environment and only `node-runner.mjs` and the mobile
     runner look for the children folder, so a fixture's skips never reach a lane.
   - Standalone Rust (`native/mixdog-{computer,spawn,patch,graph,secure-desktop,window}`, the process-tree helper) runs through
     `scripts/ci/run-nextest.mjs`, whose receipt records nextest's own JUnit testcases and listing; the workspace partitions and
     profile legs do the same, and `run-doctest.mjs` records the doctests. The Python `unittest` suites (mobile scripts, the
     benchmark harness) run through `scripts/ci/run-receipt.mjs` and `py-runner.py`. `check-skips.mjs --strict` accepts no skip at
     all (the prepared-Windows-runtime step of `desktop-package.yml`: the suite skips without a runtime, which is the failure).

   A skipped or todo Node test, an ignored Rust test and a skipped Python test fails the job unless an exact tuple in
   `scripts/ci/coverage/exceptions.json` names it, or it is a Windows-only case skipped elsewhere (see "Release coverage" above).

   What this does not see: a test that **returns early without reporting a skip** (`if (!existsSync(p)) return;`) counts as a
   pass and no layer here can see it; the advisory scan `scripts/ci/scan-silent-returns.mjs` points at those shapes. Lanes the gate
   does not run (the live lane except `packaging-artifact.live.test.mjs`, the `*:integration` harnesses,
   `*.electron.test.mjs` off the Windows Computer Use leg) have no receipt. The Node `platforms` of an entry for Linux and macOS
   are only checked by the gate's own runs on those systems, and a child suite that never started is a missing slot of its declared leg in the release coverage gate.
3. **A static scan points at likely readers early (advice, not a proof; it never fails the job).**
   `check-clean-checkout.mjs --readers` in `changes` (`continue-on-error`, hits are warning annotations, like the silent-return
   scan) tokenizes the tracked JS and TS files and names one that imports, requires, spawns or names a file a clean checkout of
   the change does not have (a tracked file `.gitignore` also covers, of any extension), or a file that does, followed until
   nothing new is found. Imports are resolved as Node does; comments are removed without
   dropping the code beside them. It reads source text: a path joined from pieces, taken from a variable or the environment is
   invisible to it, a read it flags may be harmless, and a read guarded by `existsSync` that returns quietly passes it and passes
   layer 2. It is advice because layer 1 is the guarantee: the same tests run on a clean checkout and fail there, or skip and are
   reviewed. `check-clean-checkout.mjs --build` (`core-build-*`, `mixdogd`, `core-lint`) is a different check: it fails a Rust build that has
   an untracked Cargo test target, by looking at the files themselves.

- `rust-core-unix.yml` is a manual Linux and macOS run of the daemon's unit tests, the `pg` profile and clippy; `release.yml`
  re-runs the `k1-lanes` filters when a critical path changed.
- Built-artifact checks run after their build: `verify:packaging-artifact`
  (`packaging-artifact.live.test.mjs`) in the desktop build job. A local run
  needs the same handoff: before packaging, ensure the lane's unpacked output
  does not exist and record `Date.now()` as `MIXDOG_PACKAGED_BUILD_STARTED_AT`.
  Set `MIXDOG_PACKAGED_OUTPUT` to the exact Electron Builder output directory
  name under `apps/desktop/dist` (for example, `win-unpacked` on Windows x64).
  The smoke rejects a missing handoff or an output created before that build.
- `npm run typecheck:packages` type-checks `packages/protocol-client` and
  `packages/protocol` (it needs `npm ci --prefix packages/protocol-client`).
- `npm run test:bench-tools` runs the two terminal-bench harness suites for
  the Rust core (`benchmarks/terminal-bench-2.1/harness/anthropic_oauth_preflight_rust.test.mjs`
  and `prebake-rust.test.mjs`); the release gate core-real job runs the same two.
- The desktop live lane is `packaging-artifact.live.test.mjs`
  (`verify:packaging-artifact`); the `*:integration` desktop harnesses
  (`browser-host`, `browser-profile-import`, `remote-webrtc-sender`,
  `computer-host`) are manual with no CI owner.
- `suite-health.yml` runs every `test:*`/`smoke:*` script weekly through the
  opt-out enumeration in `scripts/suite-health.mjs` (stale exclusions fail
  closed, new scripts join) and opens a tracked issue on failure.
- It also holds the time of every finished Release Gate and Deploy run against
  `scripts/ci/timing-budgets.json`, the one place a budget is changed: the normal
  minutes of each critical-path job and its steps, for main and for pull requests.
  A job more than 25% and 2 minutes over is a warning in that Suite Health run's
  summary, with the step that grew and the time it queued. Weekly the medians of
  the last ten successful runs (three of Deploy, however old; never fewer than three) are compared the same way, and the issue "CI jobs
  over their time budget" is opened, updated or closed. Nothing fails. When a job
  is slower for a good reason, or faster for good, change its budget with it.
- `windows-deps-cache.yml` keeps the compiled packages of the Windows dev
  `mixdogd` in the cache pull requests restore; no gate waits for it.
  `linux-deps-cache.yml` does the same for the whole core on Linux.

## Deliberate exceptions

A test reads product source text only when the code has no surface a test can
run. Each such file carries a why-comment at its source read. A new one needs a
reason below, or a different test.

**An Electron main module a renderer test cannot import** (it pins ordering
invariants): `apps/desktop/src/main/packaging.test.mjs`.

**GitHub workflow YAML and release shell scripts** (run only on GitHub runners
or a release host):
`scripts/post-release-check.test.mjs`, `scripts/mobile-release.test.mjs`,
`scripts/release-guard.test.mjs` and `scripts/linux-verify-graph.test.mjs`.

**Native code a test cannot run** (needs a real desktop or the native
toolchain): `apps/desktop/src/shared/secure-desktop-grant.test.mjs`.

**Electron main, entry or build modules that cannot be imported** (`index.ts`,
`electron.vite.config.ts`, an injected script string):
`apps/desktop/src/main/remote-access-window.test.mjs`,
`apps/desktop/src/main/desktop-pet-window.test.mjs`,
`apps/desktop/src/renderer/monaco-setup.test.mjs` (the Vite config lines),
`apps/desktop/src/main/packaging-artifact.live.test.mjs` (the built `daemon.cjs`
is checked for an `electron` import before it is loaded).

**Built documents stamped at build time:**
`apps/desktop/src/main/remote-webrtc/sender-session.test.mjs` (the sender HTML
source carries the CSP placeholder the build stamps).

**Renderer surfaces that need Monaco, xterm or bundler-only modules:**
`apps/desktop/src/renderer/monaco-setup.test.mjs` (the `?worker` switch),
`apps/desktop/src/renderer/terminal-local-echo.test.mjs` and
`apps/desktop/src/renderer/remote-screen-helper.test.mjs` (a private copy table
inside a pane that needs the whole remote-screen stack to mount).

**Cross-stylesheet invariants and rules jsdom cannot cascade** (the sheets are
parsed, not rendered):
`apps/desktop/src/renderer/appearance/theme-file.test.mjs`,
`apps/desktop/src/renderer/skin-companion.slow.test.mjs`,
`apps/desktop/src/renderer/mobile-surface.test.mjs` (the phone pill height is a
custom property that jsdom leaves as an unresolved `var()`),
`apps/desktop/src/renderer/connect-copy.test.mjs` (one rule text shared by
three surfaces) and `apps/desktop/src/renderer/edge-swipe.test.mjs` (jsdom does
not expose `touch-action`, so the absence of a blanket rule is read from the
sheet).

## Published packages carry no tests

`package.json` `files` excludes `src/**/*.test.mjs`, `src/**/*.test.jsx` and
`scripts/*.test.mjs`.
