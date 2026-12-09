# Tool Calls

- Issue every call you already know you need in one response, compatible
  `read`, `grep`, `glob`, `git` and `code_graph` targets as one array call.
  Sequence or split only when a later call depends on an earlier result, or
  options, scope or schema limits differ.
- Order on files: enumerate only when the scope is unknown, locate every
  site (known locations skip straight to `read`), read the located sites
  together, apply planned edits together, then verify. Search again only for
  missing facts the task still needs.
