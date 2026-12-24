// Composer notices (slash confirmations, mic errors, hints) ride the app's
// toast lane instead of a banner stacked above the input. A newer notice
// replaces this composer's previous one; an empty message just clears it.
import { useCallback, useEffect, useRef } from 'react';
import { dismissDesktopToast, showDesktopToast } from './desktop-toasts';

type ComposerNoticeTone = 'info' | 'error';

export function useComposerNotice() {
  const current = useRef<string | undefined>(undefined);
  /** `id`: only while that notice is the one shown. */
  const clearNotice = useCallback((id?: string) => {
    if (id !== undefined && id !== current.current) return;
    dismissDesktopToast(current.current);
    current.current = undefined;
  }, []);
  const showNotice = useCallback(
    /** `headline`: the message is the app's own sentence; any other error is worded by its classification.
     *  `details`: what waits behind "Show details". Answers the notice's id. */
    (message: string, tone: ComposerNoticeTone = 'info', options: { headline?: boolean; details?: string } = {}) => {
      clearNotice();
      if (message) current.current = showDesktopToast(message, tone, { scope: 'composer', ...options });
      return current.current;
    },
    [clearNotice]
  );
  useEffect(() => () => clearNotice(), [clearNotice]);
  return { showNotice, clearNotice };
}
