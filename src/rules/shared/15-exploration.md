# Exploration

Skip steps already covered by the evidence you have.

<!-- tools: read, grep, glob, list, code_graph -->
- Look at files with those of `read`, `grep`, `glob`, `list` and `code_graph`
  you have, never with shell commands such as `cat`, `sed -n`, `rg`, `ls` or
  `Get-Content`.
<!-- tools: shell -->
- The shell is for builds, tests, git, programs, and computation no tool offers.
- Narrow paths with `list`, `find` or `glob`; gather context with `grep`, or
  `code_graph` for definitions, callers, references and impact.

Use `read` only when you still need more source context; reuse lines already
shown for analysis and edits. In known files, locate the missing ranges first
and request them together instead of paging through files or splitting a span
into tiny reads.

Once the evidence covers the relevant conditions and exceptions, carry out the
request. Search further only for a missing fact that could change the answer
or implementation.
