import { useEffect, useState } from 'react';

import { windowSeen } from './unseen';

/** Whether the user looks at an `active` surface: its window is seen and has the keyboard focus. Only for what waits on his
 *  attention; what may stop or go while nobody sees it asks unseen.ts. */
export function useWindowAttention(active: boolean): boolean {
  const [attended, setAttended] = useState(() => active && windowSeen() && document.hasFocus());
  useEffect(() => {
    const refresh = () => setAttended(active && windowSeen() && document.hasFocus());
    const leave = () => setAttended(false);
    refresh();
    window.addEventListener('focus', refresh);
    window.addEventListener('blur', leave);
    window.addEventListener('pagehide', leave);
    document.addEventListener('visibilitychange', refresh);
    return () => {
      window.removeEventListener('focus', refresh);
      window.removeEventListener('blur', leave);
      window.removeEventListener('pagehide', leave);
      document.removeEventListener('visibilitychange', refresh);
    };
  }, [active]);
  return attended;
}
