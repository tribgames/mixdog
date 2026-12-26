import { createContext } from 'react';

/** Parse mode of a mounted row's Markdown:
 *  - `false`: visible row (uses sync parse budget and immediate `'high'` worker priority).
 *  - `'entry'`: a row in view at the position a transcript's entry put its reader, while that entry is still hidden
 *    (TranscriptList.tsx `takeEntryRows`): parsed in its commit with no budget, or, long and with the parser worker free,
 *    before the entry is shown, so the entry's first painted frame has it at its own height. The rows in one viewport
 *    bound the work.
 *  - `true`: non-blocking offscreen row (cache-only sync read, `'normal'` worker priority).
 *
 *  Its own module: the list that provides it must not pull the Markdown renderer into its bundle. */
export type MarkdownParseOffscreenMode = boolean | 'entry';

export const MarkdownParseOffscreenContext = createContext<MarkdownParseOffscreenMode>(false);
