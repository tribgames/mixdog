import { useEffect } from 'react';
import { preloadMarkdownBody } from '../markdown-body-loader';

/** Loads the Markdown body and its page parser as soon as a pane shows a conversation, whose replies are Markdown; a
 *  window that opens on no conversation loads them with the first reply it draws. No transcript waits for it: a reply
 *  drawn before it lands waits for its parse as any (the worker's, or the page's once loaded), and its row keeps the
 *  reader's anchor as the parse lands (TranscriptList.tsx). */
export function useTranscriptRendererPreload(conversationShown: boolean): void {
  useEffect(() => {
    if (conversationShown) void preloadMarkdownBody().catch(() => undefined);
  }, [conversationShown]);
}
