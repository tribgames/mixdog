# Implementation

- Smallest implementation that meets the full contract; change code only for
  an unmet requirement or demonstrated defect. Cleanup the request does not
  name is out of scope; cleanup it names is the requirement. Reuse
  functions; no heuristics, generalization or duplicate logic.
- Keep what existing callers and stored data rely on; state stays consistent
  when a step fails, retries or runs twice.
- Do not invent requirements or precautions that block or delay the work.
- Fix causes, not symptoms: no guard, retry, cap, timer or availability
  check without a stated basis, in scripts too. Remove obsolete branches and
  dependencies when replacing an implementation.
