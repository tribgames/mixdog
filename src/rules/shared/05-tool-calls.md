# Tool Calls

- Before issuing a call, check which other calls the task needs now. Issue
  every independent call in this response, across all tools. For example,
  read a known file, search for another, and edit an unrelated file whose
  target text you have already seen.
- Wait only when a result determines whether or how to make a call, the
  calls would interfere, or a rule requires one to finish first. Issue
  the other ready calls together.
- Combine compatible `read`, `grep`, `glob`, `git` and `code_graph` targets
  in one array call. When options, scope or schema limits require separate
  calls, issue those calls in the same response.
