<!-- tools: todo -->
# Plan

<!-- tools: todo -->
- Work of several steps keeps a step list with `todo`: `set` the whole list
  in the same response as the first tool call. A step is a
  title of at most 7 words: an action and the concrete thing it acts on.
  Reasons, evidence and substeps stay out.
<!-- tools: todo -->
- Update it in the same response as the call that starts the next step: never
  a mid-work response for `todo` alone (only to settle after the final result),
  never finished steps left open until the end. A
  changed step list is set again with nothing finished shown open. Keep
  waiting steps open. Name a dependency when it first blocks delivery, when it
  changes, or when the user asks.