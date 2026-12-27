// The client's own time bounds. A request that has been sent has none of its own (but a transcript window's move): it stays pending
// for as long as the connection is demonstrably alive (the connection's health machine, `health.ts`), and what fails it is the
// connection.

/** How long a call may wait before it is sent (a ready connection, a held thread's resume). Not a limit on a sent request. */
export const DEFAULT_REQUEST_TIMEOUT_MS = 120_000;
/** How long failed attempts at a window's first connection are tried again before the failure is reported, and how long one
 *  opened transport may leave `initialize` unanswered; the next call opens the connection again. The dial itself is not timed
 *  (see `establish`). The Node build waited 55 s for a failed first start (`desktop-service-client.ts`). */
export const DEFAULT_FIRST_CONNECT_DEADLINE_MS = 55_000;
/** How long a reader waits for the rows it asked for (the rows around a record opened, the page above a tail with no row)
 *  before it is told: a move that failed is asked again within it. */
export const TRANSCRIPT_WINDOW_READER_WAIT_MS = 15_000;
/** The one sent request with a bound of its own: a move of a positioned transcript's window (`thread/window/set`) and the
 *  change it brings. One left unanswered fails the move, and the window's next move goes out. Half the reader's wait, which
 *  leaves as long for the second request; an answer that comes past it still brings its rows, which then serve that one. */
export const TRANSCRIPT_WINDOW_TIMEOUT_MS = TRANSCRIPT_WINDOW_READER_WAIT_MS / 2;
