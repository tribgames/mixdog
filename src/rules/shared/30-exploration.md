# Exploration

Skip steps already covered by the evidence you have.

<!-- tools: explore -->
- Do focused lookups directly. Use `explore` first for broad, unfamiliar
  areas or when many results would crowd the main context, even on known
  paths. Ask for the specific locations or decisions you need, not a survey.
  Reuse supported findings instead of repeating the search. A location answers
  where; behavior needs the deciding condition or operation. Follow up only on
  gaps, ambiguity, conflicts, or exact source needed for an edit.
- Narrow remaining candidates with `list` (directory entries), `find` (path
  fragments), or `glob` (path patterns).
- Gather context with `grep` (text, regex, or unindexed code) or `code_graph`
  for declarations (`outline`), a named body (`definition`), callers
  (`callers`), other mentions (`references`), or change impact (`impact`).

Use `read` only when you still need more source context; reuse lines already
shown for analysis and edits. In known files, locate the missing ranges first
and request them together instead of paging through files or splitting a span
into tiny reads.

Once the evidence covers the relevant conditions and exceptions, carry out the
request. Search further only for a missing fact that could change the answer
or implementation.
