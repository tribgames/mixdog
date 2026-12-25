import { ChevronLeft, ChevronRight, User } from 'lucide-react';
import { useState } from 'react';

import { t } from '../i18n';
import { ActionButton, Group } from './capability-controls';
import credits from './credits.json';
import { desktopBridge } from './desktop-bridge';
import './credits-panel.css';

export const SPONSOR_URL = 'https://github.com/sponsors/JYP8877';
const CONTRIBUTING_URL = 'https://github.com/tribgames/mixdog/blob/main/CONTRIBUTING.md';
const PAGE_SIZE = 15;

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
  const shown = logins.slice(page * PAGE_SIZE, (page + 1) * PAGE_SIZE);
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
              <button
                type="button"
                className="mx-icon-button is-sm"
                aria-label={t('Previous page')}
                title={t('Previous page')}
                disabled={page === 0}
                onClick={() => setPage(page - 1)}
              >
                <ChevronLeft size={16} aria-hidden="true" />
              </button>
              <span>{`${page + 1} / ${pageCount}`}</span>
              <button
                type="button"
                className="mx-icon-button is-sm"
                aria-label={t('Next page')}
                title={t('Next page')}
                disabled={page === pageCount - 1}
                onClick={() => setPage(page + 1)}
              >
                <ChevronRight size={16} aria-hidden="true" />
              </button>
            </nav>
          )}
          <div className="credits-action">
            <ActionButton onClick={() => open(actionUrl)}>{action}</ActionButton>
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

export function CreditsPanel({ people = credits }: { people?: typeof credits }) {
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
