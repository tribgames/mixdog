import { Check, CircleArrowUp, CircleCheck, TriangleAlert } from 'lucide-react';
import { type ReactNode, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { flushSync } from 'react-dom';
import type { SurfaceApi } from './command-surface-cache';
import { type DoctorIssue, doctorOf, type DoctorRow } from './command-surface-doctor-run';
import { DOCTOR_BUTTONS, DOCTOR_TEXTS, issueWords, partName } from './command-surface-doctor-texts';
import { announceConnectorsChanged } from './connector-connect';
import { caughtNotice, type ScreenNotice, screenNoticeText } from './ErrorNotice';
import { extensionSectionForSettings } from './extension-sections';
import { requestOpenModelPicker } from './model-picker-event';
import { DesktopUpdateDialog } from './notifications';
import { ProgressSpinner } from './ProgressSpinner';
import { useRailUpdate } from './RailUpdateSlot';
import { invokeOrHeld } from './section-capabilities';
import { requestBuiltInFeature } from './settings/built-in-feature-request';
import { ListEmpty } from './settings/capability-controls';
import type { PanelContext } from './settings/capability-data';
import { useMcpOAuthLogin } from './settings/mcp-oauth-login';
import { useProviderOAuthLogin } from './settings/provider-oauth-login';
import { friendlyCapabilityError } from './settings/remote-capability-guard';
import { categoryForSettingsItem, type SettingsCategory } from './settings/settings-items';
import { useSettingsPages } from './settings/use-settings-pages';
import { invalidateSidebarReferenceForMutation } from './sidebar-reference-cache';
import { resolveDesktopSlashCommand, type SettingsSection } from './slash-commands';
import { Dialog } from './ui/dialog';
import { Fold, Group, Row } from './ui/group';
import { Button } from './ui/primitives';
import { supportsProviderAccounts } from './usage-account-pools';
import { useDesktopUpdater } from './use-desktop-updater';

export type DoctorPage = SettingsSection | SettingsCategory;
/** Skills, the extension sections and the composer's model picker are views of the app, not pages of Settings. */
type AppView = Extract<DoctorPage, 'model' | 'skills' | 'plugins' | 'voice' | 'memory' | 'git' | 'mcp'>;
export const isAppView = (section: DoctorPage): section is AppView =>
  section === 'model' || section === 'skills' || extensionSectionForSettings(section) !== null;

/** Parts of which the checks know only the switch or a version. */
const UNPROVEN = new Set(['node', 'office', 'tidy', 'logs', 'sessionLog']);

/** Whether opening `section` on this surface shows the page it names. */
function useFixPage(): (section: DoctorPage) => boolean {
  const { has, serverWindow } = useSettingsPages();
  return (section) => {
    if (isAppView(section)) return true;
    // The updater is this PC's: a server window's System page has no update entry.
    if (section === 'update' && serverWindow) return false;
    return has(categoryForSettingsItem(section));
  };
}

/** The page of an older core's check: its command names the terminal's. */
function commandPage({ target }: DoctorIssue): SettingsSection | null {
  return target.startsWith('/') ? (resolveDesktopSlashCommand(target.slice(1))?.settingsRow ?? null) : null;
}

function Sign({ kind, size = 16 }: { kind: 'warn' | 'busy' | 'done' | 'update'; size?: number }) {
  if (kind === 'busy') return <ProgressSpinner size={size} aria-hidden="true" />;
  const Icon = { warn: TriangleAlert, done: CircleCheck, update: CircleArrowUp }[kind];
  return <Icon className={`doctor-sign is-${kind}`} size={size} aria-hidden="true" />;
}

const SIGN_OF = { open: 'warn', failed: 'warn', busy: 'busy', solved: 'done' } as const;

interface RowButton {
  label: string;
  busy?: boolean;
  onClick(): void;
}

function ProblemRow({ row, button }: { row: DoctorRow; button?: RowButton }) {
  const { problem, solved, about } = issueWords(row.issue);
  const waits = row.state === 'open' || row.state === 'failed';
  return (
    <Row
      title={(row.state === 'solved' && solved) || problem}
      description={row.reason || about}
      leading={<Sign kind={SIGN_OF[row.state]} />}
      layout="auto"
    >
      {waits && button && (
        <Button aria-description={problem} busy={button.busy} onClick={button.onClick}>
          {button.label}
        </Button>
      )}
    </Row>
  );
}

interface SignInRowProps {
  row: DoctorRow;
  api: PanelContext['api'];
  run: PanelContext['run'];
  onSignedIn(): void;
}

/** The button turns until the sign-in has its dialog, or its reason for none. */
function useSignInButton(start: () => Promise<unknown>): RowButton {
  const [busy, setBusy] = useState(false);
  const press = async () => {
    setBusy(true);
    try {
      await start();
    } finally {
      setBusy(false);
    }
  };
  return { label: DOCTOR_BUTTONS.signIn(), busy, onClick: () => void press() };
}

function ProviderSignInRow({ row, api, run, onSignedIn }: SignInRowProps) {
  const providerId = row.issue.target;
  const { start, error, dialog } = useProviderOAuthLogin({
    api,
    providerId,
    disabled: false,
    run,
    onComplete: onSignedIn,
  });
  const button = useSignInButton(start);
  return (
    <>
      <ProblemRow row={error ? { ...row, reason: screenNoticeText(error) } : row} button={button} />
      {dialog}
    </>
  );
}

function McpSignInRow({ row, run, onSignedIn }: SignInRowProps) {
  const { connect, dialog } = useMcpOAuthLogin({
    run,
    refreshExtensions: async () => {
      announceConnectorsChanged();
      onSignedIn();
    },
  });
  const button = useSignInButton(() => connect(row.issue.target));
  return (
    <>
      <ProblemRow row={row} button={button} />
      {dialog}
    </>
  );
}

/** What the sign-ins call; each shows its own failures. */
function useSignInRun(api: SurfaceApi): PanelContext['run'] {
  return useMemo(
    () =>
      async <T,>(
        ...[capability, args, _key, _refresh, _silent, errorMode]: Parameters<PanelContext['run']>
      ): Promise<T | undefined> => {
        try {
          const answer = await invokeOrHeld<T>(api, { capability, args });
          invalidateSidebarReferenceForMutation(capability);
          return answer?.value;
        } catch (reason) {
          if (errorMode === 'throw') throw friendlyCapabilityError(reason);
          return undefined;
        }
      },
    [api]
  );
}

/** The app's own update, as the rail's button has it: of this PC, or of the phone app. */
function useUpdateRow(
  openSettings: (section: SettingsSection) => void,
  openUpdate?: () => void
): {
  row: ReactNode;
  dialog: ReactNode;
  error: ScreenNotice;
} {
  const [error, setError] = useState<ScreenNotice>('');
  const { state, dialogOpen, openDialog, closeDialog, install } = useDesktopUpdater(async (action) => {
    setError('');
    try {
      await action();
    } catch (reason) {
      setError(caughtNotice(reason));
    }
  }, false);
  const update = useRailUpdate(state, openUpdate ?? openDialog, openSettings);
  // One that is still loading is nothing to see to; one whose loading was started here keeps its row.
  const [stood, setStood] = useState(false);
  const loading = update?.kind === 'downloading';
  if (update && !loading && !stood) setStood(true);
  return {
    error,
    row: update && (stood || !loading) && (
      <Row title={DOCTOR_TEXTS.updateAvailable()} leading={<Sign kind="update" />} layout="auto">
        <Button
          aria-description={DOCTOR_TEXTS.updateAvailable()}
          busy={loading}
          disabled={update.disabled}
          onClick={update.press}
        >
          {DOCTOR_TEXTS.update()}
        </Button>
      </Row>
    ),
    dialog: dialogOpen && state.status === 'ready' && (
      <DesktopUpdateDialog
        version={state.version}
        busyTasks={state.busyTasks}
        onCancel={closeDialog}
        onConfirm={install}
      />
    ),
  };
}

/** What a row's end is read out as. */
function endWords({ issue, state, reason }: DoctorRow): string {
  const { problem, solved = '' } = issueWords(issue);
  if (state === 'solved') return solved;
  return state === 'failed' ? [problem, reason].filter(Boolean).join(': ') : '';
}

/** /doctor: what is wrong, one row each, and the press that sees to it. Mixdog repairs its rows one after another in
 *  place; the others lead to where the user does it. */
export function DoctorDialog({
  api,
  sessionId,
  inSettings = false,
  onOpenSettings,
  onOpenUpdate,
  onClose,
}: {
  api: SurfaceApi;
  /** The conversation the checks are about; none judges the default route. */
  sessionId: string;
  /** The card stands on Settings: the composer may be behind them or in another window, so `onOpenSettings` leads to its
   *  picker, and a provider is connected on their own page. */
  inSettings?: boolean;
  onOpenSettings?: (section: DoctorPage) => void;
  /** In a window of its own: opens the update's dialog in the main window. */
  onOpenUpdate?: () => void;
  onClose(): void;
}) {
  const doctor = doctorOf(api, sessionId);
  const state = useSyncExternalStore(doctor.subscribe, doctor.read);
  useEffect(() => doctor.attend(), [doctor]);
  const leadsThere = useFixPage();
  const run = useSignInRun(api);
  const update = useUpdateRow((section) => onOpenSettings?.(section), onOpenUpdate);

  const rows = state.rows.filter((row) => row.state !== 'solved' || issueWords(row.issue).solved);
  const repairable = rows.filter((row) => row.issue.fix === 'repair' && row.state === 'open');
  const problems = rows.filter((row) => row.state !== 'solved').length + (update.row ? 1 : 0);
  const looked = state.healthy !== null;
  const looking = state.checking || (!looked && !state.error);
  const healthy = (state.healthy ?? []).filter((part) => !UNPROVEN.has(part.id));
  let verdict: { text: string; sign: 'warn' | 'done' } | null = null;
  if (looked && problems) verdict = { text: DOCTOR_TEXTS.toFix(problems), sign: 'warn' };
  else if (state.confirmed) verdict = { text: DOCTOR_TEXTS.allHealthy(), sign: 'done' };
  // All is repaired, and the checks are still to say so.
  const sign = verdict?.sign ?? (rows.length > 0 && looking ? 'busy' : null);

  const ended = rows.find((row) => row.issue.id === state.ended);
  const said = [ended && endWords(ended), !state.repairing && verdict?.text].filter(Boolean).join('. ');

  const inside = useRef<HTMLParagraphElement>(null);
  // The button that had the focus goes, or waits: the card keeps it, and hands it to its main button once that takes one.
  useEffect(() => {
    const card = inside.current?.closest<HTMLElement>('.mx-dialog-card');
    const held = document.activeElement;
    if (!card || card.closest('[inert]')) return;
    if (held !== document.body && held !== card && !held?.matches(':disabled')) return;
    (card.querySelector<HTMLElement>('[data-first]:not(:disabled)') ?? card).focus();
  });

  const chooseModel = () => {
    // Closed first: the card gives the focus back as it goes, and the picker takes it then.
    flushSync(onClose);
    if (!requestOpenModelPicker()) onOpenSettings?.('model');
  };
  const leadTo = (page: DoctorPage | null, label: string) =>
    page && onOpenSettings && leadsThere(page) ? { label, onClick: () => onOpenSettings(page) } : undefined;
  const localModel = () => {
    const lead = leadTo('plugins', DOCTOR_BUTTONS.open());
    return (
      lead && {
        ...lead,
        onClick: () => {
          requestBuiltInFeature('localProvider');
          lead.onClick();
        },
      }
    );
  };
  const modelButton = ({ text, args }: DoctorIssue) => {
    const connects = text === 'Connect a provider';
    const label = connects ? DOCTOR_BUTTONS.connect() : args.model ? DOCTOR_BUTTONS.change() : DOCTOR_BUTTONS.choose();
    return inSettings ? leadTo(connects ? 'providers' : 'model', label) : { label, onClick: chooseModel };
  };
  const buttonOf = ({ issue, state: now }: DoctorRow) => {
    switch (issue.fix) {
      case 'repair':
        return now === 'failed'
          ? { label: DOCTOR_BUTTONS.retry(), onClick: () => void doctor.repair([issue.id]) }
          : undefined;
      case 'signIn':
        // No sign-in of its own: a key is typed on the providers' page.
        return leadTo('providers', DOCTOR_BUTTONS.signIn());
      case 'model':
        return issue.target ? localModel() : modelButton(issue);
      case 'storage':
        return leadTo('storage', issue.id === 'storage' ? DOCTOR_BUTTONS.cleanUp() : DOCTOR_BUTTONS.open());
      case 'page':
        return issue.id === 'localProvider' ? localModel() : leadTo(commandPage(issue), DOCTOR_BUTTONS.open());
      case 'none':
        return undefined;
    }
  };
  const rowOf = (row: DoctorRow) => {
    const { id, fix, target } = row.issue;
    const signIn = { row, api, run, onSignedIn: () => doctor.signedIn(id) };
    if (fix === 'signIn' && id.startsWith('mcp')) return <McpSignInRow key={id} {...signIn} />;
    if (fix === 'signIn' && supportsProviderAccounts(target)) return <ProviderSignInRow key={id} {...signIn} />;
    return <ProblemRow key={id} row={row} button={buttonOf(row)} />;
  };

  const fixes = state.repairing || repairable.length > 0;
  return (
    <>
      <Dialog
        size="question"
        data-surface="doctor"
        icon={sign ? <Sign kind={sign} size={18} /> : undefined}
        title={verdict?.text ?? DOCTOR_TEXTS.title()}
        onClose={onClose}
        cancel={false}
        // The repairs and the checks go on without the card.
        locked={false}
        error={state.error || update.error}
        main={
          fixes
            ? {
                label: DOCTOR_TEXTS.fixAll(),
                disabled: state.repairing,
                onClick: () => void doctor.repair(repairable.map((row) => row.issue.id)),
              }
            : {
                label: DOCTOR_TEXTS.checkAgain(),
                quiet: true,
                busy: looking,
                onClick: () => void doctor.check(),
              }
        }
      >
        <p ref={inside} className="sr-only" role="status">
          {said}
        </p>
        {!verdict && rows.length === 0 && looking && <ListEmpty text={DOCTOR_TEXTS.checking()} loading />}
        {looked && (rows.length > 0 || update.row) && (
          <Group>
            {rows.map(rowOf)}
            {update.row}
          </Group>
        )}
        {healthy.length > 0 && (
          <Fold
            title={
              rows.length > 0 || update.row
                ? DOCTOR_TEXTS.healthyParts(healthy.length)
                : DOCTOR_TEXTS.checkedParts(healthy.length)
            }
          >
            <ul className="doctor-parts">
              {healthy.map((part) => (
                <li key={part.id}>
                  <Check size={14} aria-hidden="true" />
                  {partName(part)}
                </li>
              ))}
            </ul>
          </Fold>
        )}
      </Dialog>
      {update.dialog}
    </>
  );
}
