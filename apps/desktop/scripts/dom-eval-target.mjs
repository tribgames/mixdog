/** Whether `url` is the app's main window, served or from a build; its other windows and hidden helpers load other pages. */
export const isMainWindow = (url) =>
  /^(?:http:\/\/127\.0\.0\.1:\d+\/|file:\/\/.*\/renderer\/index\.html)(?:[?#].*)?$/.test(url);

/** The page to work on: the main window, or the one page whose address is or ends in `url` (`separate.html`: a window of
 *  its own, as Settings opens in). Never a guess between several. */
export function selectDomTarget(targets, url = '') {
  const pages = targets.filter((target) => target.type === 'page' && target.webSocketDebuggerUrl);
  const matching = pages.filter((target) => (url ? target.url.endsWith(url) : isMainWindow(target.url)));
  if (matching.length === 1) return matching[0];
  throw new Error(
    `${matching.length} pages match ${url ? `--url=${url}` : 'the main window'}; open: ${pages.map((target) => target.url).join(', ') || 'none'}`
  );
}
