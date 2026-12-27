# Which tests earn their place

Read before writing or handing over a test, and when clearing old ones. Judge a
test by what it asserts, not by its title.

## The bar

Is what the test prevents worth preventing? At least one yes, asked in this
order:

1. **Is the harm large or hard to undo?** However rare: lost or wrong data or
   work and its stored formats, money, permissions (also a denial shown as
   allowed, a microphone left on), secrets, failed recovery (also a damaged file
   reported without its place), runaway work, protocols between versions,
   results that are silently wrong.
2. **Would we drop our work to fix it?** Ordinary users meet it and cannot go
   on: no start, a crash, a hang, a main function that does not work.
3. **Did the same fault come back?** The git log, not the test, shows at
   least two fixes of it, the one at hand included; look there when 1 and 2
   leave doubt. Harmless looks do not count.

Three times no: no permanent test, even if it is correct, fast and the only one
of its kind. When you hesitate between looks and use, take question 2
literally. Usually below the bar: harmless looks, wording, order, focus and
hover; remembered view settings and their fallbacks; labels and side counts;
empty and loading states; rare input or races with a harmless end; passed-on
props and callbacks; what types or a schema guarantee; plain getters, defaults,
thresholds and conversions; refusals of input nobody can send; comfort of
development scripts; tests of test helpers. Never on that list: trust
boundaries (paths, input from a model, web page, other device or server),
defaults that fail closed, damaged files the user or the product relies on.

## Does it prove anything

Break the behaviour in your mind: the test must fail, and no other test already
does. Rework the inside and keep every observable result: it must still pass.
A test cannot prove wiring it supplies. Would it fail if the product never
registered the callback, kept the handle or installed the dependency?

## Kinds of junk

| Kind               | How it shows                                                                                                                            | Do                                                                                                                 |
| ------------------ | --------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| Below the bar      | Three times no above, whatever else speaks for it                                                                                       | Remove; a one-off check is the proof                                                                               |
| Cannot fail        | No assertion, a value compared with itself, "does not throw" where nothing throws, a check of what the test itself set up               | Remove                                                                                                             |
| Copied expectation | The tested code supplies its own expected value; a constant, default, export list or manifest written out a second time                 | Remove, or take the value from the requirement                                                                     |
| Source or style    | Matches source text, a class name or a style value                                                                                      | Run the code instead; see the exception below                                                                      |
| Absence            | Says that something removed or renamed is no longer there                                                                               | Remove                                                                                                             |
| Pinned inside      | Calls of the project's own helpers, private state, incidental wording                                                                   | Assert what the caller sees, or remove                                                                             |
| Dominated          | A stronger test takes the same branch to the same result                                                                                | Move what is distinct into that test, remove the rest                                                              |
| Same branch again  | More values that cross no new branch                                                                                                    | Keep the limit, its neighbour and one case per condition that alone changes the result                             |
| Theatre            | A mock performs the behaviour being asserted, or the checker and the thing checked would be wrong together                              | Mock only the system boundary, or remove                                                                           |
| Framework          | Would pass with the project's own code gone                                                                                             | Remove                                                                                                             |
| Wrong reason       | A rejection that another guard raises; "never happens" without a case where it does; an early return or empty loop before the assertion | Repair: assert the specific outcome and that the case ran                                                          |
| Matches anything   | Any-value matchers, or only "was called", where the value sent is the behaviour                                                         | Repair: assert the real value                                                                                      |
| Keeps code alive   | An export, hook or wrapper that only tests use                                                                                          | Remove both once nothing else uses it, CI and scripts included; report missing wiring if the behaviour is required |
| Unread snapshot    | A large snapshot that is regenerated whenever it fails                                                                                  | Assert the few facts that matter                                                                                   |

Source text may be matched where nothing can be run (generated scripts,
workflow files, prompt text), or for an order in code a test cannot import. The
test says why, and such files stay few and known.
