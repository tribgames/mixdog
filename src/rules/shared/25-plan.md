<!-- tools: todo -->
# Plan

<!-- tools: todo -->
- Work of several steps keeps a step list with `todo`: `set` the whole list
  in the same response as the first non-`explore` tool call. Keep each step
  title to at most 7 words (action and concrete target; no reasons, evidence,
  or substeps).
<!-- tools: todo -->
- Update it alongside the first non-`explore` call starting the next step;
  never leave finished steps open until the end. If the plan changes, `set` it
  again with no finished step left open. Keep waiting steps open. Name a
  dependency when it first blocks delivery, when it changes, or when the user
  asks.
<!-- tools: todo -->
- Before stopping for approval or an answer in chat with open steps, set
  `waitForUser: true` on the last `todo` update (or `view`), then ask once.
  Use `todo` alone only for this wait or to settle after the final result.
