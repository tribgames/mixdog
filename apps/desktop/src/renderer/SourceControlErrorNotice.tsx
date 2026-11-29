import { t } from './i18n';
import { ErrorNotice, safeErrorDetails } from './ErrorNotice';

type SourceControlErrorKind =
  | 'authentication'
  | 'conflict'
  | 'network'
  | 'non-fast-forward'
  | 'protected-branch'
  | 'generic';

type SourceControlErrorPresentation = {
  kind: SourceControlErrorKind;
  details: string;
};

const MAX_DETAILS_LENGTH = 12_000;
const IPC_ERROR_PREFIX = /^Error invoking remote method ['"][^'"]+['"]:\s*/i;

function errorText(reason: unknown): string {
  return reason instanceof Error ? reason.message : String(reason ?? '');
}

function cleanErrorDetails(reason: unknown): string {
  let details = safeErrorDetails(errorText(reason)).replace(/\r\n?/g, '\n').trim();
  for (let pass = 0; pass < 4; pass += 1) {
    const cleaned = details
      .replace(IPC_ERROR_PREFIX, '')
      .replace(/^Error:\s*/i, '')
      .trim();
    if (cleaned === details) break;
    details = cleaned;
  }
  details = details.replace(/\b((?:https?|ssh):\/\/)([^/\s:@]+):([^@\s/]+)@/gi, '$1[credentials]@');
  if (details.length > MAX_DETAILS_LENGTH) {
    return `${details.slice(0, MAX_DETAILS_LENGTH).trimEnd()}\n…`;
  }
  return details;
}

function classifyError(details: string): SourceControlErrorKind {
  if (
    /\bfetch first\b|\bnon-fast-forward\b|remote contains work that you do not have locally|updates were rejected because the remote contains work/i.test(
      details
    )
  )
    return 'non-fast-forward';
  if (
    /authentication failed|could not read username|terminal prompts disabled|permission denied \(publickey\)|not logged into any github hosts|gh auth login/i.test(
      details
    )
  )
    return 'authentication';
  if (/\bCONFLICT\b|automatic merge failed|resolve all conflicts manually|fix conflicts and then commit/i.test(details))
    return 'conflict';
  if (/protected branch|pre-receive hook declined|\bGH006\b|remote rejected/i.test(details)) return 'protected-branch';
  if (
    /could not resolve host|failed to connect|connection timed out|connection reset|network is unreachable|ssl certificate problem/i.test(
      details
    )
  )
    return 'network';
  return 'generic';
}

/** A Git failure: its class and Git's own output, which only the details show. */
export function describeSourceControlError(reason: unknown): SourceControlErrorPresentation {
  const details = cleanErrorDetails(reason);
  return { kind: classifyError(details), details };
}

function presentationCopy(presentation: SourceControlErrorPresentation): {
  title: string;
  message: string;
} {
  switch (presentation.kind) {
    case 'non-fast-forward':
      return {
        title: t('Push blocked'),
        message: t('The remote branch has newer commits. Pull or sync, resolve any conflicts, then push again.'),
      };
    case 'authentication':
      return {
        title: t('Sign-in required'),
        message: t('Sign in to Git or GitHub, then try the action again.'),
      };
    case 'conflict':
      return {
        title: t('Resolve conflicts first'),
        message: t('Finish resolving the current Git conflicts, then try again.'),
      };
    case 'protected-branch':
      return {
        title: t('Push rejected'),
        message: t(
          'The remote repository rules rejected this push. Review the details, then update the branch and try again.'
        ),
      };
    case 'network':
      return {
        title: t('Connection failed'),
        message: t('Check your network connection and the remote repository address, then try again.'),
      };
    default:
      return {
        title: t('Git action failed'),
        message: t('Review the details, then try again.'),
      };
  }
}

/** A Git failure as a toast: the classified line as its headline, the Git output as its details. */
export function sourceControlErrorToast(reason: unknown): { text: string; details: string } {
  const presentation = describeSourceControlError(reason);
  const copy = presentationCopy(presentation);
  const text = `${copy.title} — ${copy.message}`;
  return { text, details: presentation.details || text };
}

/** Git failures paint through the shared ErrorNotice; only the Git-specific
 *  headline and the sign-in help action are classified here. */
export function SourceControlErrorNotice({
  error,
  className = '',
  onAuthenticationHelp,
  authenticationHelpLabel,
}: {
  error: unknown;
  className?: string;
  onAuthenticationHelp?: () => void;
  authenticationHelpLabel?: string;
}) {
  const presentation = describeSourceControlError(error);
  const copy = presentationCopy(presentation);
  return (
    <ErrorNotice
      className={className}
      title={copy.title}
      summary={copy.message}
      error={presentation.details || copy.message}
      action={
        presentation.kind === 'authentication' && onAuthenticationHelp ? (
          <button type="button" onClick={onAuthenticationHelp}>
            {authenticationHelpLabel || t('Sign-in help')}
          </button>
        ) : undefined
      }
    />
  );
}
