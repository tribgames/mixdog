/** Width ladder of the side file's footer. Narrowing hides the language
 *  first, then the cursor. Problems counts always stay. */
const SIDE_STATUS_PADDING = 12;
/** The footer shows no path, so it reserves no width for one. */
const SIDE_STATUS_PATH_MIN_WIDTH = 0;
const SIDE_STATUS_PROBLEMS_WIDTH = 68;
const SIDE_STATUS_CURSOR_WIDTH = 52;
const SIDE_STATUS_LANGUAGE_WIDTH = 88;

export function sideStatusLayout(width: number): { cursor: boolean; language: boolean } {
  // Unmeasured row: show everything.
  if (width <= 0) return { cursor: true, language: true };
  const base = SIDE_STATUS_PADDING + SIDE_STATUS_PATH_MIN_WIDTH + SIDE_STATUS_PROBLEMS_WIDTH;
  const cursor = width >= base + SIDE_STATUS_CURSOR_WIDTH;
  // Language needs more room than the cursor, so it goes first.
  return { cursor, language: cursor && width >= base + SIDE_STATUS_CURSOR_WIDTH + SIDE_STATUS_LANGUAGE_WIDTH };
}
