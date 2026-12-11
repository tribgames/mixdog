import { useEffect } from 'react';
import { preloadMarkdownBody } from '../markdown-body-loader';

/** Loads the Markdown body and its page parser once the app starts. No transcript waits for it: a reply drawn before it
 *  lands waits for its parse as any (the worker's, or the page's once loaded), and its row keeps the reader's anchor
 *  as the parse lands (TranscriptList.tsx). */
export function useTranscriptRendererPreload(): void {
  useEffect(() => {
    void preloadMarkdownBody().catch(() => undefined);
  }, []);
}
