import { giveKeysTo } from './approval-focus';
import { emptyStateHost } from './empty-state-host';
import { useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { BROWSER_PERMISSION_MAX_SITES } from '../shared/browser-permission-policy';
import type { DesktopBrowserPageAction, DesktopBrowserPageFrame } from '../shared/contract';
import { t } from './i18n';
import { useMobileBack } from './mobile-back';
import { holdsUserFocus } from './surface-input-focus';
import { DialogFoot } from './ui/dialog';
import { Button } from './ui/primitives';

/** What is typed here goes to the page: its area, and the line that takes the keys of a remote pane's page. */
const PAGE_GROUND = '.browser-pane-content, .browser-remote-keyboard';

/** A sibling of the pixel/input surface, never an event ancestor of it. */
export function BrowserPagePrompts({
  frame,
  control,
  active = true,
}: {
  frame: Pick<DesktopBrowserPageFrame, 'url' | 'dialog' | 'fileChooser'>;
  control(action: DesktopBrowserPageAction): Promise<unknown>;
  active?: boolean;
}) {
  const [text, setText] = useState(frame.dialog?.defaultPrompt ?? '');
  // An untouched default is accepted as the page's own (possibly longer) value.
  const [edited, setEdited] = useState(false);
  const [busy, setBusy] = useState(false);
  // The device picked in a device chooser, for the prompt it was picked in.
  const [pick, setPick] = useState<{ prompt: string; device: string } | null>(null);
  // The "remember" choice of a permission prompt, for the prompt it was made in.
  const [keep, setKeep] = useState<{ prompt: string; value: '' | 'site' | 'all' } | null>(null);
  const answer = async (action: DesktopBrowserPageAction) => {
    if (busy) return;
    setBusy(true);
    try {
      await control(action);
    } catch {
      /* The client owns the visible error; never replay an answer. */
    } finally {
      setBusy(false);
    }
  };
  const dialog = frame.dialog;
  const chooser = frame.fileChooser;
  // Cards the browser words itself: a leave confirmation carries no page
  // text, a dialog on another session's page is not this view's to show or
  // answer, and a dialog dismissed unseen is a notice to acknowledge.
  const leaving = dialog?.type === 'beforeunload';
  const waiting = dialog?.type === 'blocked';
  const notice = dialog?.type === 'dismissed';
  // A site asking for a permission: nothing is granted until a person picks
  // Allow, so no button is focused for Enter to press by accident.
  const asking = dialog?.type === 'permission';
  // A device chooser: Connect waits until a person picks one of the devices
  // still offered (one unplugged meanwhile drops out of the list and the pick).
  const devices = asking ? dialog?.permission?.devices : undefined;
  const picked =
    devices && pick && pick.prompt === dialog?.id && devices.some((device) => device.id === pick.device)
      ? pick.device
      : undefined;
  const cancellable = !waiting && !notice && dialog?.type !== 'alert';
  // How long a permission answer lasts; Escape never keeps anything.
  const siteListFull = asking && dialog?.permission?.siteListFull === true;
  const chosen: '' | 'site' | 'all' = keep && keep.prompt === dialog?.id ? keep.value : '';
  // A full exception list cannot take another site: the choice falls back to "until quit" visibly.
  const remember = siteListFull && chosen === 'site' ? '' : chosen;
  const rememberField = asking && !devices && dialog ? (remember ? { remember } : {}) : {};
  // Like an ordinary browser's page dialog: an opaque card naming the site,
  // focused on arrival so Enter accepts and Escape dismisses it, unless the person types outside the page that asks. Each
  // prompt is a card of its own (`key`).
  const card = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    if (!card.current) return;
    const active = document.activeElement;
    const typedInPage = active?.closest(PAGE_GROUND) && card.current.closest('.browser-pane')?.contains(active);
    if (typedInPage || !holdsUserFocus(active)) giveKeysTo(card.current);
  }, []);
  const accept = () => {
    if (dialog) {
      void answer({
        type: 'answer-dialog',
        requestId: dialog.id,
        accept: true,
        promptText: text,
        ...(dialog.type === 'prompt' && !edited ? { keepDefault: true } : {}),
        ...(picked ? { deviceId: picked } : {}),
        ...rememberField,
      });
    }
  };
  const deny = () => {
    if (dialog) void answer({ type: 'answer-dialog', requestId: dialog.id, accept: false, ...rememberField });
  };
  const dismiss = (): false => {
    if (!busy && !waiting) {
      if (dialog) {
        void answer({ type: 'answer-dialog', requestId: dialog.id, accept: !cancellable });
      } else if (chooser) {
        void answer({ type: 'choose-files', requestId: chooser.id, cancel: true });
      }
    }
    return false;
  };
  useMobileBack(active && Boolean(dialog || chooser), dismiss, 'modal');
  if (!dialog && !chooser) return null;
  let body: ReactNode = dialog?.message;
  if (leaving) body = t('Changes you made may not be saved.');
  else if (waiting) body = t('This page is waiting for a dialog open on another page.');
  else if (notice) body = t('This page tried to open a dialog, which was dismissed.');
  else if (devices) {
    body = t('{{origin}} wants to connect to a HID device. Pick the device to connect.', {
      origin: withoutScheme(dialog?.permission?.origin ?? ''),
    });
  } else if (asking) body = permissionBody(dialog?.permission);
  let confirmLabel = t('OK');
  if (leaving) confirmLabel = t('Leave');
  else if (devices) confirmLabel = t('Connect');
  else if (asking) confirmLabel = t('Allow');
  return (
    <section
      className="browser-page-prompt mx-dialog"
      role={dialog ? 'alertdialog' : 'dialog'}
      aria-label={dialog ? pageHost(frame.url) : t('Choose files')}
      // A permission card takes focus itself, not a button: Escape reaches
      // it and Enter grants nothing.
      tabIndex={asking ? -1 : undefined}
      ref={card}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.key === 'Escape') dismiss();
      }}
    >
      {dialog ? (
        <>
          <header>
            <h3>{leaving ? t('Leave site?') : pageHost(frame.url)}</h3>
          </header>
          <div className="mx-dialog-body">
            {asking && !devices ? <div>{body}</div> : <p>{body}</p>}
            {devices && dialog && (
              <DeviceChooser
                promptId={dialog.id}
                devices={devices}
                picked={picked}
                busy={busy}
                onPick={(device) => setPick({ prompt: dialog.id, device })}
              />
            )}
            {asking && !devices && (
              <RememberPermission
                value={remember}
                siteListFull={siteListFull}
                busy={busy}
                onChange={(value) => setKeep({ prompt: dialog.id, value })}
              />
            )}
            {dialog.type === 'prompt' && (
              <input
                aria-label={t('Response')}
                value={text}
                onChange={(event) => {
                  setText(event.target.value);
                  setEdited(true);
                }}
                onKeyDown={(event) => {
                  if (event.key === 'Enter' && !event.nativeEvent.isComposing) accept();
                }}
                maxLength={2000}
                disabled={busy}
                data-initial=""
              />
            )}
          </div>
          {!waiting && (
            <DialogFoot>
              {cancellable && (
                <Button variant="quiet" disabled={busy} onClick={asking && !devices ? deny : dismiss}>
                  {asking && !devices ? t('Deny') : t('Cancel')}
                </Button>
              )}
              <Button
                variant="primary"
                disabled={busy || (devices !== undefined && !picked)}
                onClick={accept}
                // A page dialog puts the focus on its default action.
                data-initial={dialog.type !== 'prompt' && !asking ? '' : undefined}
              >
                {confirmLabel}
              </Button>
            </DialogFoot>
          )}
        </>
      ) : (
        chooser && (
          <FileChooserCard
            busy={busy}
            onCancel={dismiss}
            onChoose={() => void answer({ type: 'choose-files', requestId: chooser.id })}
          />
        )
      )}
    </section>
  );
}

function DeviceChooser({
  promptId,
  devices,
  picked,
  busy,
  onPick,
}: {
  promptId: string;
  devices: readonly { id: string; name?: string }[];
  picked: string | undefined;
  busy: boolean;
  onPick(deviceId: string): void;
}) {
  return (
    <>
      {devices.length ? (
        <fieldset className="browser-device-list">
          <legend>{t('Device to connect')}</legend>
          {devices.map((device) => (
            <label key={device.id}>
              <input
                type="radio"
                name={`browser-device-${promptId}`}
                checked={picked === device.id}
                disabled={busy}
                onChange={() => onPick(device.id)}
              />
              <span>{device.name || t('Unknown device')}</span>
            </label>
          ))}
        </fieldset>
      ) : (
        <p className="browser-device-empty mx-empty-state" ref={emptyStateHost}>
          {t('No devices to connect. Connect a device to this PC and it appears here.')}
        </p>
      )}
      {picked && (
        <p className="browser-device-note">{t('Only this device is connected to this site, until the app quits.')}</p>
      )}
    </>
  );
}

function RememberPermission({
  value,
  siteListFull,
  busy,
  onChange,
}: {
  value: '' | 'site' | 'all';
  siteListFull: boolean;
  busy: boolean;
  onChange(value: '' | 'site' | 'all'): void;
}) {
  return (
    <label className="browser-permission-remember">
      <span>{t('Remember')}</span>
      <select value={value} disabled={busy} onChange={(event) => onChange(event.target.value as '' | 'site' | 'all')}>
        <option value="">{t('Until the app quits')}</option>
        <option value="site" disabled={siteListFull}>
          {t('For this site')}
        </option>
        <option value="all">{t('For all sites')}</option>
      </select>
      {siteListFull && (
        <small className="browser-permission-remember-note" role="status">
          {t('Site list full ({{max}}) — remove sites in Settings', { max: BROWSER_PERMISSION_MAX_SITES })}
        </small>
      )}
    </label>
  );
}

function FileChooserCard({ busy, onCancel, onChoose }: { busy: boolean; onCancel(): void; onChoose(): void }) {
  return (
    <>
      <header>
        <h3>{t('Choose files')}</h3>
      </header>
      <DialogFoot>
        <Button variant="quiet" disabled={busy} onClick={onCancel}>
          {t('Cancel')}
        </Button>
        {/* A file-chooser dialog puts the focus on its default action. */}
        <Button variant="primary" disabled={busy} onClick={onChoose} data-initial="">
          {t('Choose files')}
        </Button>
      </DialogFoot>
    </>
  );
}

/** What a site can ask for, in the pane's words. */
function permissionLabel(key: string): string {
  switch (key) {
    case 'notifications':
      return t('Show notifications');
    case 'geolocation':
      return t('Know your location');
    case 'clipboard-read':
      return t('Read the clipboard and put content on it');
    case 'clipboard-write':
      return t('Put content on the clipboard');
    case 'midi':
      return t('Use your MIDI devices');
    case 'midiSysex':
      return t('Control and reprogram your MIDI devices');
    case 'idle-detection':
      return t('Know when you are actively using this device');
    case 'top-level-storage-access':
      return t('Use info it has saved about you');
    case 'window-management':
      return t('Manage windows on all your displays');
    case 'speaker-selection':
      return t('Play audio through other speakers');
    case 'fileSystem':
      return t('Edit files on your device');
    case 'media:video':
      return t('Use your camera');
    case 'media:audio':
      return t('Use your microphone');
    default:
      return key;
  }
}

const withoutScheme = (origin: string) => origin.replace(/^https?:\/\//, '');

/** Who asks, and for what: the asking frame is named, with the site that
 *  embeds it when that is another one. */
function permissionBody(permission: NonNullable<DesktopBrowserPageFrame['dialog']>['permission']) {
  if (!permission) return null;
  const origin = withoutScheme(permission.origin);
  const heading = permission.embedder
    ? t('{{origin}}, embedded in {{embedder}}, wants to:', { origin, embedder: withoutScheme(permission.embedder) })
    : t('{{origin}} wants to:', { origin });
  const labels = [...new Set(permission.keys.map(permissionLabel))];
  return (
    <>
      {heading}
      <ul>
        {labels.map((label) => (
          <li key={label}>{label}</li>
        ))}
      </ul>
    </>
  );
}

/** The site asking, as an ordinary browser titles its page dialogs. */
function pageHost(url: string): string {
  try {
    return new URL(url).host || url;
  } catch {
    return url;
  }
}
