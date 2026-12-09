import { createContext } from 'react';

/** Offscreen parse mode for mounted overscan rows:
 *  - `false`: visible row (uses sync parse budget and immediate `'high'` worker priority).
 *  - `'blocking'`: mounted above the viewport while entering (skips sync parse budget so
 *    visible rows keep it, then queues at `'high'` after one microtask so reveal-blocking
 *    work is never starved behind other panes while still running behind same-flush visible rows).
 *  - `true`: non-blocking offscreen row (cache-only sync read, `'normal'` worker priority).
 *
 *  Its own module: the list that provides it must not pull the Markdown renderer into its bundle. */
export type MarkdownParseOffscreenMode = boolean | 'blocking';

export const MarkdownParseOffscreenContext = createContext<MarkdownParseOffscreenMode>(false);
