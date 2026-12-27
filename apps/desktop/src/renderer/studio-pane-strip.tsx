import { Zap } from 'lucide-react';
import { useCallback, useMemo, useRef, useState } from 'react';
import { openDreaminaSettings } from './connector-connect';
import { t } from './i18n';
import { usePhoneSurfaceMarked } from './mobile-surface';
import type { ScmContextMenuItem } from './ScmContextMenu';
import { type StudioCleanupRequest, studioCleanups } from './studio-cleanup';
import { type StudioStrip, useOfferStudioStrip } from './studio-strip-tools';
import { creditsLeftText } from './studio-support';

/** What the pane has on a phone's top strip: the pictures' size, select, and under ⋯ the credits left and the bulk
 *  deletions. */
export function useStudioPaneStrip({
  pane,
  balance,
  total,
  visibleCount,
  selecting,
  onSelecting,
  onCleanUp,
}: {
  /** The pane whose strip shows them; '' while something covers the gallery. */
  pane: string;
  balance: number | string | null;
  /** How many results "delete all" is about. */
  total: number;
  visibleCount: number;
  selecting: boolean;
  onSelecting(next: boolean): void;
  onCleanUp: StudioCleanupRequest;
}) {
  const phone = usePhoneSurfaceMarked();
  const [sizing, setSizing] = useState(false);
  const latest = useRef({ onSelecting, onCleanUp });
  latest.current = { onSelecting, onCleanUp };
  const selectable = visibleCount > 0;
  const strip = useMemo((): StudioStrip | null => {
    if (!phone) return null;
    const more: ScmContextMenuItem[] = [];
    const value = (text: string | number) => <span className="dock-scm-context-value">{text}</span>;
    if (balance !== null) {
      more.push({
        id: 'credits',
        label: t('Dreamina credits left'),
        icon: <Zap size={16} className="studio-credit-ic" aria-hidden="true" />,
        trailing: value(creditsLeftText(balance)),
        onSelect: openDreaminaSettings,
      });
    }
    if (selectable) {
      const cleanups = studioCleanups((...request) => latest.current.onCleanUp(...request));
      more.push(
        ...cleanups.map(({ id, icon: Icon, label, run }, index) => ({
          id,
          label,
          icon: <Icon size={16} aria-hidden="true" />,
          danger: true,
          separatorBefore: index === 0 && balance !== null,
          trailing: id === 'all' ? value(total) : undefined,
          onSelect: run,
        }))
      );
    }
    return {
      sizing,
      selecting,
      selectable,
      more: selecting ? [] : more,
      onSize: () => setSizing((open) => !open),
      onSelect: () => latest.current.onSelecting(!selecting),
    };
  }, [phone, balance, selectable, selecting, sizing, total]);
  useOfferStudioStrip(pane, strip);
  const endSizing = useCallback(() => setSizing(false), []);
  return { sizing: sizing && Boolean(pane), endSizing };
}
