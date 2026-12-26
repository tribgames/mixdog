import { createContext } from 'react';

/** Parse mode of a mounted row's Markdown:
 *  - `false`: visible row (uses sync parse budget and immediate `'high'` worker priority).
 *  - `'entry'`: a row in view at the position a transcript's entry put its reader, while that entry is still hidden
 *    (TranscriptList.tsx `takeEntryRows`): parsed in its commit with no budget, or, long and with the parser worker free,
 *    before the entry is shown, so the entry's first painted frame has it at its own height. The rows in one viewport
 *    bound the work.
 *  - `'landing'`: a row in view where a scroll or a jump has just taken the reader: parsed in its commit whatever its
 *    length, for that commit is what the next frame paints.
 *  - `true`: non-blocking offscreen row (cache-only sync read, `'normal'` worker priority).
 *
 *  Its own module: the list that provides it must not pull the Markdown renderer into its bundle. */
export type MarkdownParseOffscreenMode = boolean | 'entry' | 'landing';

export const MarkdownParseOffscreenContext = createContext<MarkdownParseOffscreenMode>(false);
