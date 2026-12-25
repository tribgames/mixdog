import { t } from './i18n';
import { getLinkOpenPlace, type LinkOpenPlace, setLinkOpenPlace } from './link-open-place-preference';
import type { ScmContextMenuItem } from './ScmContextMenu';

/** The openings a link, a file or an attachment has. */
export interface Openings {
  inside?(): void;
  defaultApp?(): void;
  /** A plain press goes where the user chose. */
  either: boolean;
  /** Why the default app cannot get the file now. */
  blocked?: string;
}

/** One entry per opening. The mark stands on the one a plain press uses (`pressed`): '' while the press would ask, null
 *  where the press does something else. */
export function openingItems(
  { inside, defaultApp, either, blocked }: Openings,
  pressed: LinkOpenPlace | '' | null = either ? getLinkOpenPlace() : inside ? 'inside' : 'default-app'
): ScmContextMenuItem[] {
  const item = (id: string, label: string, place: LinkOpenPlace, onSelect: () => void): ScmContextMenuItem => ({
    id,
    label,
    checked: pressed === null ? undefined : pressed === place,
    onSelect,
  });
  return [
    ...(inside ? [item('open-inside', t('Open in Mixdog'), 'inside', inside)] : []),
    ...(defaultApp
      ? [
          {
            ...item('open-default', t('Open in default app'), 'default-app', defaultApp),
            disabled: Boolean(blocked),
            title: blocked,
          },
        ]
      : []),
  ];
}

/** The last entry of a menu whose target opens either way: the user's choice for every link and file. */
export function openAppItem(): ScmContextMenuItem {
  const place = getLinkOpenPlace();
  const choice = (id: LinkOpenPlace, label: string) => ({
    id,
    label,
    checked: place === id,
    onSelect: () => void setLinkOpenPlace(id),
  });
  return {
    id: 'open-app',
    label: t('Open links and files with'),
    separatorBefore: true,
    children: [choice('inside', t('Mixdog')), choice('default-app', t('Default app'))],
  };
}
