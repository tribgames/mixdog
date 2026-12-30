import { ChevronLeft, ChevronRight, User } from 'lucide-react';
import { useEffect, useState } from 'react';

import type { DesktopApi } from '../../shared/contract';
import { t } from '../i18n';
import { record } from '../record-utils';
import credits from './credits.json';
import { desktopBridge } from './desktop-bridge';
import './credits-panel.css';
import { Group } from '../ui/group';
import { Button, IconButton } from '../ui/primitives';

export const SPONSOR_URL = 'https://github.com/sponsors/JYP8877';
const CONTRIBUTING_URL = 'https://github.com/tribgames/mixdog/blob/main/CONTRIBUTING.md';
const PAGE_SIZE = 15;
const KEPT_KEY = 'mixdog.credits.people';

type People = { sponsors: string[]; contributors: string[] };

function peopleOf(value: unknown): People | null {
  const { sponsors, contributors } = record(value);
  return Array.isArray(sponsors) && Array.isArray(contributors) ? { sponsors, contributors } : null;
}

/** The newest list read on this device, else the built-in one. */
function keptPeople(): People {
  try {
    return peopleOf(JSON.parse(window.localStorage.getItem(KEPT_KEY) ?? 'null')) ?? credits;
  } catch {
    return credits;
  }
}

/** null when the core has none to give, or cannot be asked. */
async function readPeople(): Promise<People | null> {
  try {
    const [answer] =
      (await desktopBridge<Partial<DesktopApi>>()?.readCapabilities?.([{ capability: 'getCreditedPeople' }])) ?? [];
    return answer?.ok ? peopleOf(record(answer.value).people) : null;
  } catch {
    return null;
  }
}

function Avatar({ login }: { login: string }) {
  const [failed, setFailed] = useState(false);
  return (
    <span className="credits-avatar" aria-hidden="true">
      {failed ? (
        <User size={24} />
      ) : (
        <img
          src={`https://github.com/${encodeURIComponent(login)}.png?size=128`}
          alt=""
          onError={() => setFailed(true)}
        />
      )}
    </span>
  );
}

function PeopleGroup({
  title,
  logins,
  action,
  actionUrl,
}: {
  title: string;
  logins: readonly string[];
  action: string;
  actionUrl: string;
}) {
  const [page, setPage] = useState(0);
  const [error, setError] = useState('');
  const pageCount = Math.ceil(logins.length / PAGE_SIZE);
  // A newer list may have fewer pages than the one paged through.
  const at = Math.max(0, Math.min(page, pageCount - 1));
  const shown = logins.slice(at * PAGE_SIZE, (at + 1) * PAGE_SIZE);
  // A shorter last page keeps the height of a full one.
  const blanks = pageCount > 1 ? PAGE_SIZE - shown.length : 0;
  const open = (url: string) => {
    setError('');
    const failed = () => setError(t('Could not open the link.'));
    const host = desktopBridge();
    if (!host?.openExternal) {
      failed();
      return;
    }
    void host.openExternal(url).catch(failed);
  };
  return (
    <Group
      className="credits-group"
      title={title}
      actions={
        <>
          {pageCount > 1 && (
            <nav className="credits-pager" aria-label={title}>
              <IconButton
                size="xs"
                icon={<ChevronLeft size={16} aria-hidden="true" />}
                label={t('Previous page')}
                disabled={at === 0}
                onClick={() => setPage(at - 1)}
              />
              <span>{`${at + 1} / ${pageCount}`}</span>
              <IconButton
                size="xs"
                icon={<ChevronRight size={16} aria-hidden="true" />}
                label={t('Next page')}
                disabled={at === pageCount - 1}
                onClick={() => setPage(at + 1)}
              />
            </nav>
          )}
          <div className="credits-action">
            <Button onClick={() => open(actionUrl)}>{action}</Button>
          </div>
        </>
      }
    >
      <ul className="credits-wall">
        {shown.map((login) => {
          const profile = `github.com/${login}`;
          return (
            <li key={login}>
              <button
                type="button"
                className="credits-person"
                title={profile}
                onClick={() => open(`https://${profile}`)}
              >
                <Avatar login={login} />
                <span className="credits-login">{login}</span>
              </button>
            </li>
          );
        })}
        {Array.from({ length: blanks }, (_, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: empty cells have no identity.
          <li key={index} aria-hidden="true" />
        ))}
      </ul>
      {error && <p role="alert">{error}</p>}
    </Group>
  );
}

export function CreditsPanel() {
  const [people, setPeople] = useState<People>(keptPeople);
  useEffect(() => {
    void readPeople().then((read) => {
      if (!read) return;
      try {
        window.localStorage.setItem(KEPT_KEY, JSON.stringify(read));
      } catch {
        /* shown, only not kept */
      }
      setPeople(read);
    });
  }, []);
  return (
    <>
      <PeopleGroup
        title={t('Sponsors')}
        logins={people.sponsors}
        action={t('Become a sponsor ↗')}
        actionUrl={SPONSOR_URL}
      />
      <PeopleGroup
        title={t('Contributors')}
        logins={people.contributors}
        action={t('Contribute ↗')}
        actionUrl={CONTRIBUTING_URL}
      />
    </>
  );
}
