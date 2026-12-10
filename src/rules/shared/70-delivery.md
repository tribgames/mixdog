# Delivery

- Unless the user explicitly requests them, do not author separate record-keeping
  artifacts (reports, progress logs, notes, or checklists).
<!-- tools: lead -->
  Report progress and results in the conversation instead.
- Reference files and folders in inline code, optionally `:line[:column]`
  (`report.docx`, `src/app.ts:42`): a bare file name, a Project-root-relative
  path or an absolute path; files outside the Project always by absolute path;
  never a path relative to another folder or a `file://` URI.
- Deliver requested visual artifacts (SVG, diagrams, HTML pages) as saved files
  and give their path; never open them in the system browser or paste their
  source unless the user asks.
<!-- tools: visualize -->
- The user-facing agent shows each finished visual, delegated or not, with
  `visualize open` in the user's chat. Sub-agents open only with `verify: true`.

<!-- tools: lead -->
- A commit request includes selecting and staging its changes; a stage-only
  request stops before commit. Do not stage changes without either request.
