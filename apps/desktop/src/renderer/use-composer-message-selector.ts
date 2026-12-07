// Esc-Esc message selector: pick a previous prompt and ask to undo to it. The undo's own preview dialog takes it from
// there; the draft is never touched here.
import { useCallback, useEffect, useRef, useState } from 'react';
import { t } from './i18n';
import { useMobileBack } from './mobile-back';
import { scrollSelectedOptionIntoView } from './use-composer-palettes';

/** The selector lists at most this many prompts (TUI parity). */
const REWIND_TARGETS = 20;

/** The prompts the session can be rewound to, oldest → newest, read from its stored history (`thread/rewindTargets/list`):
 *  every prompt counts, wherever the window of rows held is. Undefined when the host cannot list them. */
async function storedRewindTargets(sessionId: string): Promise<Array<{ id: string; text: string }> | undefined> {
  const list = window.mixdogDesktop?.listRewindTargets;
  if (!sessionId || !list) return undefined;
  const { data } = await list(sessionId, { limit: REWIND_TARGETS });
  return data
    .filter((target) => target.text.trim())
    .map((target) => ({ id: target.position, text: target.text.trim() }))
    .reverse();
}

export function useComposerMessageSelector({
  sessionId = '',
  userMessages,
  showNotice,
  onPick,
}: {
  /** The session whose stored prompts are listed; the held rows' prompts (`userMessages`) stand in where none can be. */
  sessionId?: string;
  userMessages?: Array<{ id: string; text: string }>;
  showNotice: (message: string, tone?: 'info' | 'error') => void;
  /** The picked prompt: its position in the stored history and its text. */
  onPick: (position: string, text: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [index, setIndex] = useState(0);
  const palette = useRef<HTMLDivElement>(null);
  // What the selector was opened with, read from the stored history when it opened.
  const [stored, setStored] = useState<{ sessionId: string; rows: Array<{ id: string; text: string }> } | null>(null);
  const opening = useRef(0);
  // Rewindable prompts, oldest → newest (the newest row is preselected).
  const listed = Array.isArray(userMessages) ? userMessages : [];
  const messages = stored && stored.sessionId === sessionId ? stored.rows : listed;
  // Esc-Esc decides at once between the picker and clearing the draft. The rows held show a prompt, or the stored
  // history is asked whether it holds one the rows do not (again whenever the held rows lose their last prompt).
  const listedNone = listed.length === 0;
  useEffect(() => {
    if (!sessionId || !listedNone || !window.mixdogDesktop?.listRewindTargets) return;
    let live = true;
    void storedRewindTargets(sessionId)
      .catch(() => undefined)
      .then((rows) => {
        if (live && rows) setStored({ sessionId, rows });
      });
    return () => {
      live = false;
    };
  }, [sessionId, listedNone]);
  const hasTargets = !listedNone || Boolean(stored && stored.sessionId === sessionId && stored.rows.length > 0);
  // With nothing to clear, Esc-Esc may still ask the stored history.
  const canList = Boolean(sessionId && window.mixdogDesktop?.listRewindTargets);
  useMobileBack(open, () => setOpen(false));
  // biome-ignore lint/correctness/useExhaustiveDependencies: index is the trigger that re-scrolls the selected option into view
  useEffect(() => {
    if (open) scrollSelectedOptionIntoView(palette);
  }, [index, open]);
  const show = (rows: Array<{ id: string; text: string }>) => {
    if (rows.length === 0) {
      showNotice(t('No message to jump back to.'));
      return;
    }
    setIndex(rows.length - 1);
    setOpen(true);
  };
  const openSelector = () => {
    const asked = ++opening.current;
    const fallback = Array.isArray(userMessages) ? userMessages : [];
    if (!sessionId || !window.mixdogDesktop?.listRewindTargets) {
      show(fallback);
      return;
    }
    void storedRewindTargets(sessionId)
      .catch(() => undefined)
      .then((rows) => {
        if (asked !== opening.current) return;
        if (rows) setStored({ sessionId, rows });
        show(rows ?? fallback);
      });
  };
  const pickMessage = (messageId: string) => {
    const message = messages.find((entry) => entry.id === messageId);
    if (!message) return;
    setOpen(false);
    onPick(message.id, message.text);
  };
  const reset = useCallback(() => {
    setOpen(false);
    setIndex(0);
  }, []);
  return { open, setOpen, index, setIndex, messages, hasTargets, canList, palette, openSelector, pickMessage, reset };
}
