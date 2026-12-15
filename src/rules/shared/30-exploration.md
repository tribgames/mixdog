# Exploration

- Use `read` only for the needed part of a known file. Narrow candidates
  with `find`, `glob`, `grep` or `code_graph`. For large files, locate the
  relevant lines first and request that range instead of paging through
  the file.
- If a location or relationship answers the question, skip the body.
  Reuse source already shown by tools for analysis and edits. If more
  context is needed, `read` only the missing span in one call, not many
  small slices.
