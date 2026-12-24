import { useEffect, useState, type ComponentType } from 'react';
import { t } from '../i18n';
import { ActionButton, Group, ResourceRow } from './capability-controls';
import { FeedbackDialog } from './feedback-dialog';
import { rememberGithubStarred } from './github-star-storage';
import { desktopBridge } from './desktop-bridge';

const MIXDOG_REPO_URL = 'https://github.com/tribgames/mixdog';
const MIXDOG_ISSUES_URL = 'https://github.com/tribgames/mixdog/issues';
const MIXDOG_SPONSOR_URL = 'https://github.com/sponsors/JYP8877';
// The sentence Hancom's published format asks of a product built from it (NOTICE.md), in its own words.
const HANCOM_FORMAT_NOTICE = '본 제품은 한글과컴퓨터의 한글 문서 파일(.hwp) 공개 문서를 참고하여 개발하였습니다.';
type ChangelogDialogComponent = ComponentType<{ onClose(): void }>;

export function AboutPanel({ active = true }: { active?: boolean } = {}) {
  const host = desktopBridge();
  const [ghReady, setGhReady] = useState(false);
  const [starred, setStarred] = useState(false);
  const [busy, setBusy] = useState(false);
  const [actionError, setActionError] = useState('');
  const [feedbackOpen, setFeedbackOpen] = useState(false);
  // The dialog loads the changelog and the Markdown renderer: load it on
  // demand and mount it only once its first release is rendered-ready.
  const [ChangelogDialog, setChangelogDialog] = useState<ChangelogDialogComponent | null>(null);
  const openChangelog = () => {
    setActionError('');
    void import('./changelog-dialog')
      .then(async (module) => {
        await module.prepareChangelog();
        setChangelogDialog(() => module.default);
      })
      .catch(() => setActionError(t('Could not open the changelog.')));
  };
  // host is the window bridge read per render; it is kept as the re-query trigger.
  useEffect(() => {
    if (!active) return;
    setGhReady(false);
    setStarred(false);
    let live = true;
    void host
      ?.githubStarStatus?.()
      ?.then((status) => {
        if (!live || !status) return;
        setGhReady(status.available === true);
        setStarred(rememberGithubStarred(status.starred === true));
      })
      .catch(() => {
        /* retain the plain repository link */
      });
    return () => {
      live = false;
    };
  }, [active, host]);
  const open = (url: string) => {
    setActionError('');
    const failed = () => setActionError(t('Could not open the link.'));
    if (!host?.openExternal) {
      failed();
      return;
    }
    void host.openExternal(url).catch(failed);
  };
  const star = () => {
    if (starred || !ghReady || !host?.starGithub) {
      open(MIXDOG_REPO_URL);
      return;
    }
    setActionError('');
    setBusy(true);
    void host
      .starGithub()
      .then((result) => setStarred(rememberGithubStarred(result?.starred === true)))
      .catch(() => open(MIXDOG_REPO_URL))
      .finally(() => setBusy(false));
  };
  let starLabel = t('Star on GitHub ↗');
  if (starred) starLabel = t('Starred ★');
  else if (busy) starLabel = t('Starring…');
  else if (ghReady) starLabel = t('Star ☆');
  return (
    <Group title={t('Community')}>
      <ResourceRow
        title={t('GitHub')}
        className="settings-about-row"
        description={t('Source, releases, and discussions — a star helps Mixdog grow.')}
        actions={
          <>
            <ActionButton disabled={busy || starred} onClick={star}>
              {starLabel}
            </ActionButton>
            <ActionButton disabled={busy} onClick={() => open(MIXDOG_REPO_URL)}>
              {t('Open ↗')}
            </ActionButton>
          </>
        }
      />
      <ResourceRow
        title={t('Sponsor')}
        className="settings-about-row"
        description={t('Help make Mixdog better.')}
        actions={<ActionButton onClick={() => open(MIXDOG_SPONSOR_URL)}>{`${t('Sponsor')} ↗`}</ActionButton>}
      />
      <ResourceRow
        title={t('Report an issue')}
        className="settings-about-row"
        description={t('Bug reports and feature requests.')}
        actions={
          <ActionButton disabled={busy} onClick={() => open(MIXDOG_ISSUES_URL)}>
            {t('Issues ↗')}
          </ActionButton>
        }
      />
      <ResourceRow
        title={t('Feedback')}
        className="settings-about-row"
        description={t('Send a bug report or suggestion to the Mixdog team.')}
        actions={
          <ActionButton disabled={busy} onClick={() => setFeedbackOpen(true)}>
            {t('Give feedback')}
          </ActionButton>
        }
      />
      <ResourceRow
        title={t('Changelog')}
        className="settings-about-row"
        description={t('See what changed in each version.')}
        actions={
          <ActionButton disabled={busy} onClick={openChangelog}>
            {t('View changelog')}
          </ActionButton>
        }
      />
      <p className="settings-connection-note" lang="ko">
        {HANCOM_FORMAT_NOTICE}
      </p>
      {actionError && <p role="alert">{actionError}</p>}
      {ChangelogDialog && <ChangelogDialog onClose={() => setChangelogDialog(null)} />}
      {feedbackOpen && (
        <FeedbackDialog
          submit={host?.submitFeedback ? (input) => host.submitFeedback!(input) : undefined}
          onClose={() => setFeedbackOpen(false)}
        />
      )}
    </Group>
  );
}
