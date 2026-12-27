# Which tests earn their place

Read before handing over added or changed tests, and when clearing old ones.
Judge a test by what it asserts, not by its title.

## Three questions

1. Break the behaviour in your mind (a wrong value, a skipped effect, one done
   twice). Does the test fail? If not, it proves nothing.
2. Rework the inside and keep every observable result. Does it still pass? If
   not, it guards the shape of the code.
3. Would another test already fail on the first edit? Then this one is
   dominated.

Fails, passes, no: keep it. Anything else is one of the kinds below.

## Kinds of junk

| Kind               | How it shows                                                                                                                            | Do                                                                                     |
| ------------------ | --------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------- |
| Cannot fail        | No assertion, a value compared with itself, "does not throw" where nothing throws, a check of what the test itself set up               | Remove                                                                                 |
| Copied expectation | The tested code supplies its own expected value; a constant, default, export list or manifest written out a second time                 | Remove, or take the value from the requirement                                         |
| Source or style    | Matches source text, a class name or a style value                                                                                      | Run the code instead; see the exception below                                          |
| Absence            | Says that something removed or renamed is no longer there                                                                               | Remove                                                                                 |
| Pinned inside      | Calls of the project's own helpers, private state, incidental wording                                                                   | Assert what the caller sees, or remove                                                 |
| Dominated          | A stronger test takes the same branch to the same result                                                                                | Move what is distinct into that test, remove the rest                                  |
| Same branch again  | More values that cross no new branch                                                                                                    | Keep the limit, its neighbour and one case per condition that alone changes the result |
| Theatre            | A mock performs the behaviour being asserted, or the checker and the thing checked would be wrong together                              | Mock only the system boundary, or remove                                               |
| Framework          | Would pass with the project's own code gone                                                                                             | Remove                                                                                 |
| Wrong reason       | A rejection that another guard raises; "never happens" without a case where it does; an early return or empty loop before the assertion | Repair: assert the specific outcome and that the case ran                              |
| Matches anything   | Any-value matchers, or only "was called", where the value sent is the behaviour                                                         | Repair: assert the real value                                                          |
| Keeps code alive   | An export, hook or wrapper that only tests use                                                                                          | Remove both, once a search shows no other user                                         |
| Unread snapshot    | A large snapshot that is regenerated whenever it fails                                                                                  | Assert the few facts that matter                                                       |

Source text may be matched where nothing can be run (generated scripts,
workflow files, prompt text), or for an order in code a test cannot import. The
test says why, and such files stay few and known.
