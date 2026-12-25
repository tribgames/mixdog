import { ExternalLink, PanelRight } from 'lucide-react';
import { type ReactNode, useState } from 'react';
import { t } from './i18n';
import { getLinkOpenPlace, type LinkOpenPlace, setLinkOpenPlace } from './link-open-place-preference';
import { isMobileDeviceSurface } from './mobile-surface';
import { ScmContextMenu, type ScmContextMenuState } from './ScmContextMenu';

/** The two openings of a link that has both. */
export interface LinkOpenWays {
  inside(): void;
  defaultApp(): void;
}

const GAP_PX = 6;

/** Under the last line of the link, or above it when there is no room. */
function questionPoint(anchor: Element): Pick<ScmContextMenuState, 'x' | 'y' | 'flipY'> {
  const box = [...anchor.getClientRects()].at(-1) ?? anchor.getBoundingClientRect();
  return { x: box.left, y: box.bottom + GAP_PX, flipY: box.top - GAP_PX };
}

/** A press on a link that opens in Mixdog and in the default app alike: the first one asks where and keeps the answer,
 *  later ones go there. `other` (Ctrl/Cmd) goes to the other place and never asks. */
export function useLinkOpenPress(): {
  question: ReactNode;
  press(ways: LinkOpenWays, anchor: Element, other?: boolean): void;
} {
  const [menu, setMenu] = useState<ScmContextMenuState | null>(null);
  const press = (ways: LinkOpenWays, anchor: Element, other = false) => {
    const open = (place: LinkOpenPlace) => (place === 'inside' ? ways.inside() : ways.defaultApp());
    const place = getLinkOpenPlace();
    if (other) {
      open(place === 'default-app' ? 'inside' : 'default-app');
      return;
    }
    if (place) {
      open(place);
      return;
    }
    const answer = (chosen: LinkOpenPlace) => () => {
      setLinkOpenPlace(chosen);
      open(chosen);
    };
    setMenu({
      label: t('Open links and files with'),
      heading: t('Open links and files with'),
      note: isMobileDeviceSurface()
        ? t('Asked only once. Press and hold to change it.')
        : t('Asked only once. Change it in the right-click menu.'),
      ...questionPoint(anchor),
      items: [
        { id: 'inside', label: t('Mixdog'), icon: <PanelRight />, onSelect: answer('inside') },
        { id: 'default-app', label: t('Default app'), icon: <ExternalLink />, onSelect: answer('default-app') },
      ],
    });
  };
  return { question: menu && <ScmContextMenu state={menu} onClose={() => setMenu(null)} />, press };
}
