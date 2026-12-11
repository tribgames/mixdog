# Tool Calls

- Issue every call you already know you need in one response: different
  tools and separate batches go together. Compatible `read`, `grep`, `glob`,
  `git` and `code_graph` targets go in one array call; differing options,
  scope or schema limits split the call, never the response. Sequence only
  when a later call depends on an earlier result.
