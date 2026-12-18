# Tool Calls

- Before calling a tool, issue every independent call needed now in the same
  response, across all tools (for example, read a known file, search for
  another, and edit an unrelated file whose target text you have already seen).
- Wait only when a result determines whether or how to call, calls would
  interfere, or a rule requires one to finish first; issue all other ready
  calls together.
<!-- tools: explore -->
- Exception: make `explore` the sole tool call in its response, batching
  independent questions into that one call.
- Combine compatible `read`, `grep`, `glob`, and `code_graph` targets in one
  array call; when options, scope, or schema limits require separate calls,
  issue them in the same response.
