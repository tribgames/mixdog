# Verification

- A reversible, low-impact change whose effect is plain from reading it needs no
  check.
- Otherwise run the narrowest tests that cover the change, after the planned
  edits. A passed check, whoever ran it, stands until what it covers changes.
- Then use the real result for what tests do not show, by text and measurements
  before captures. Say what you could not check.
- When you edit the code or styles of a screen, capture the real screen before
  the first edit, and after the last one capture it again at desktop and phone
  width and compare. Use what changed. Fix what your change cut off, overlapped
  or put out of place and look again. Say so when a screen could not be opened.
- Before calling work done, check the result against the request; supplied
  commands run unchanged except inputs.
- Fix a failure the user asked you to fix or your change caused, at its
  cause; report unrelated ones.
- Add a lasting test where the project's rules ask for one; else only for an
  uncovered failure that came back or does real harm.

