# Dead code removal

Read this before removing any unused symbol, file, or package. A tool report is
a candidate list, never proof.

## Candidates

Collect from what already runs in the project; never install a scanner and
never route one through `tidy` (they are not tidy engines):

| Source                                                  | Gives                                                                                                                             | Notes                                                                                                |
| ------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------- |
| `tidy check` diagnostics                                | unused imports/variables from Biome, ruff (`F401`, `F841`), ESLint `no-unused-vars`                                               | exact file:line, safest tier                                                                         |
| Project's documented TypeScript check                   | unused locals, imports, parameters, private members when the project enables those diagnostics                                    | use its existing command and flags; do not silently add `--noUnusedLocals` or `--noUnusedParameters` |
| `knip` (`node_modules/.bin/knip`)                       | unused files, exports, types, dependencies; imports missing from the manifest (`unlisted`) or resolving to nothing (`unresolved`) | JS/TS; only when the project already depends on it                                                   |
| `vulture` (in the project's venv)                       | unused functions, classes, imports with confidence                                                                                | Python; only when present                                                                            |
| `deadcode` (Go, `golang.org/x/tools`) / `cargo machete` | unreachable functions / unused crates                                                                                             | only when on PATH                                                                                    |
| `code_graph mode:outline` per selected file             | private helpers with no callers (`callers`)                                                                                       | universal, no install                                                                                |

Do not add stricter compiler flags for a routine cleanup.

An import the project cannot resolve, or one whose package is absent from the
manifest, is not dead code but a phantom dependency: report it as a defect and
never settle it by installing the package.

## Verify every candidate

Trace each candidate towards a supported entry point. A trace that reaches one
keeps it; only a finished search that finds none is evidence that it is dead.

1. `code_graph mode:references symbols:[name]` — zero references outside the
   declaration is the first gate, not the last.
2. Search the symbol name and module path across the repository, string literals
   included, and where callers stand outside the imports: CI files (hidden
   folders) and their inline code, Makefiles, Dockerfiles, scripts, configs,
   templates, code generation, plugins, remote flags, files kept only as a
   compiled check. Classify hits against the actual declaration:
   - A resolved call, import, registry entry, or executable string/template
     lookup from live code is a consumer; keep the symbol.
   - A test or documentation may establish a supported contract; an example,
     historical comment, or unrelated same-spelled name is no consumer.
   - Only tests reach it: if the behavior is required, report the missing
     wiring; if separate evidence shows it is not, the tests go with it.
   - An unresolved dynamic lookup blocks deletion.

   Reading consumers outside the selected area does not authorize editing them.
3. Apply the never-dead list below.
4. Verify removal has no required side effects. Unread variables can have
   effectful initializers, and the last unused import binding can still load a
   module for registration or initialization. Preserve required initialization
   rather than deleting it with the binding.

## Never dead

- Entry points: `main`, `index`/barrel files, CLI commands, `bin` scripts,
  `package.json` `exports`/`main`/`bin` targets, framework-discovered files
  (routes, migrations, plugins, fixtures).
- Public API of a library package: any export from the package entry.
- `@public`/`@api` annotated symbols, registry or factory tables
  (`create…Tool`, `register…`), event names, wire strings, config keys.
- Feature-flag rollback paths that a comment or docs name as intentional;
  confirm with the user before removing.
- A required-by-signature unused parameter: rename to `_name`, never remove.

## Legacy and compatibility retirement

Age, a `legacy`/`deprecated` label, or lack of recent edits is not retirement
evidence. Apply this procedure before classifying an old path as dead:

1. Identify its obligations: supported versions and platforms, public callers,
   persisted old data/config formats, feature-flag rollback, and migrations.
   Name the current contract or owner evidence for each relevant obligation.
2. Establish that the obligation has ended or a completed transition makes the
   old path unreachable for supported inputs. An inactive flag, no recent
   traffic, or a newer implementation existing is not sufficient.
3. If removal changes supported behavior, formats, or error handling, report a
   separate RISKY migration requiring approval. A required data migration is
   not a cleanup task, and migration entry points remain protected above.
4. For a verified obsolete path, inventory its callers, flags/config, tests,
   docs, files, and dependencies. Remove only approved members in the order
   below; request scope expansion before editing related files outside it.
5. A still-required path is kept with its contract; an unknown obligation
   leaves the candidate blocked, not assumed obsolete.

## Remove in order

1. Unused imports and locals (SAFE only after usage and side-effect verification).
2. Unused private functions, methods, constants (SAFE once verified).
3. Unused exports (CAREFUL) — after the never-dead check.
4. Orphan files (CAREFUL) — first prove that the file has no runtime or build
   duty by searching for its path and name as in step 2 above; then delete it
   whole.
5. Packages (CAREFUL) — last, after the code that used them is gone. Manifests
   and lockfile are in scope here. Check aliases, binaries, peer packages,
   plugins, drivers, type packages, workspaces and CI; remove through the
   project's own package manager, look at the lockfile's difference, and verify
   the build.

For a large removal, a reader who removed nothing checks the consumers again.

Group edits by file so one batch never touches a file another batch edits.
Verification and rollback follow the skill body (section 5). Record usage and
side-effect evidence in the common report format (`cleanup-report.md`).
