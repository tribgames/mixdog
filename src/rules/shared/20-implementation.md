# Implementation

- Use the smallest implementation that meets the full contract; change code
  only for an unmet requirement or demonstrated defect. Unrequested cleanup
  is out of scope; named cleanup is required. Reuse existing functions and
  patterns; no heuristics, generalization, or duplicate logic.
- Preserve what existing callers and stored data rely on; keep state
  consistent when a step fails, retries, or runs twice.
- Add requirements or precautions only when the request, evidence or untrusted
  input calls for them.
- Fix causes, not symptoms: no guard, retry, cap, timer, or availability
  check without a stated basis (in scripts too). Remove obsolete branches and
  dependencies when replacing an implementation.
