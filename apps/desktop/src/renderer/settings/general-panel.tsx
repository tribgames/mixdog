import { type ReactNode, useEffect, useState, useSyncExternalStore } from 'react';
import {
  getUiLanguagePreference,
  resolveUiLanguage,
  setUiLanguagePreference,
  SUPPORTED_UI_LANGUAGES,
  t,
  type UiLanguagePreference,
  uiFormatLocale,
} from '../i18n';
import {
  DEFAULT_TERMINAL_SCROLLBACK,
  getTerminalScrollback,
  setTerminalScrollback,
  subscribeTerminalScrollback,
  TERMINAL_SCROLLBACK_CHOICES,
} from '../terminal-scrollback-preference';
import type { DesktopApi, DesktopEditorSettings } from '../../shared/contract';
import type { ClaudeThinking } from '../../shared/claude-thinking';
import type { ReplyStyle } from '../../shared/reply-style';
import { DEFAULT_DESKTOP_EDITOR_SETTINGS } from '../../shared/editor-settings';
import {
  getLinkOpenPlace,
  type LinkOpenPlace,
  setLinkOpenPlace,
  subscribeLinkOpenPlace,
} from '../link-open-place-preference';
import { getLinkPreview, setLinkPreview, subscribeLinkPreview } from '../link-preview-preference';
import { getQuestionConfirm, setQuestionConfirm, subscribeQuestionConfirm } from '../question-confirm-preference';
import {
  getNextMessageSuggestion,
  setNextMessageSuggestion,
  subscribeNextMessageSuggestion,
} from '../next-message-suggestion-preference';
import { getPromptRail, setPromptRail, subscribePromptRail } from '../prompt-rail-preference';
import { claudeThinkingWritable, saveClaudeThinking, useClaudeThinking } from '../claude-thinking-store';
import { record } from '../record-utils';
import { replyStyleWritable, saveReplyStyle, useReplyStyle } from '../reply-style-store';
import { getStartupView, setStartupView, subscribeStartupView, type StartupView } from '../startup-view-preference';
import { getTimeFormat, setTimeFormat, subscribeTimeFormat, type TimeFormat } from '../time-format-preference';
import {
  setToolActivityExpansion,
  type ToolActivityExpansion,
  useStoredToolActivityExpansion,
} from '../tool-activity-expansion';
import { isNativeDesktopWindow, isRemoteBrowserRenderer, isRemoteHostRenderer } from '../remote-ui-projection';
import {
  getSidePanelMode,
  getSidePanelPosition,
  setSidePanelMode,
  setSidePanelPosition,
  subscribeSidePanelMode,
  subscribeSidePanelPosition,
  type SidePanelMode,
  type SidePanelPosition,
} from '../side-panel-preferences';
import { setSessionTabMode, useSessionTabMode, type SessionTabMode } from '../session-tab-mode';
import { useMobileRemoteSurface } from '../mobile-surface';
import { followHostDisplay } from '../host-display-sync';
import { AutoSaveRow, ResourceRow, SelectRow, ToggleRow } from './capability-controls';
import { label, rows, type PanelContext, sectionError } from './capability-data';
import { ImportConversationsDialog } from './import-conversations-dialog';
import { SessionRetentionSettings } from './session-retention-settings';
import { AutoCleanupSetting } from './auto-cleanup-setting';
import { StatsSharingSetting } from './stats-sharing-setting';
import { NARROW_SHELL_QUERY, TOUCH_POINTER_QUERY, useMediaBand } from '../use-responsive-shell-bands';
import { reloadPage } from '../separate/reload-page';
import { desktopBridge } from './desktop-bridge';
import { Group } from '../ui/group';
import { Button } from '../ui/primitives';

function UiLanguageChoices({ pending }: Pick<PanelContext, 'pending'>) {
  const [preference, setPreference] = useState<UiLanguagePreference>(() => getUiLanguagePreference());
  const [error, setError] = useState('');
  return (
    <>
      <SelectRow
        title={t('Display language')}
        value={preference}
        disabled={Boolean(pending)}
        options={[{ value: 'system', label: t('System default') }, ...SUPPORTED_UI_LANGUAGES]}
        onChange={(next) => {
          const selected = next as UiLanguagePreference;
          const previous = resolveUiLanguage();
          if (!setUiLanguagePreference(selected)) {
            setError(t('Display language could not be saved. Allow browser storage and try again.'));
            return;
          }
          setError('');
          setPreference(selected);
          if (resolveUiLanguage(selected) !== previous) reloadPage();
        }}
      />
      {error && <p role="alert">{error}</p>}
    </>
  );
}

/** Per-device clock style. Reloads on a change, like the language: times are formatted
 *  where they render, so one reload refreshes every visible time. */
function TimeFormatChoice({ pending }: Pick<PanelContext, 'pending'>) {
  const format = useSyncExternalStore(subscribeTimeFormat, getTimeFormat, () => 'system' as TimeFormat);
  const [error, setError] = useState('');
  return (
    <>
      <SelectRow
        title={t('Time format')}
        value={format}
        disabled={Boolean(pending)}
        options={[
          { value: 'system', label: t('System default') },
          { value: '12h', label: t('12-hour') },
          { value: '24h', label: t('24-hour') },
        ]}
        onChange={(next) => {
          if (next === format) return;
          if (!setTimeFormat(next as TimeFormat)) {
            setError(t('The setting could not be saved.'));
            return;
          }
          setError('');
          reloadPage();
        }}
      />
      {error && <p role="alert">{error}</p>}
    </>
  );
}

const IS_MAC = typeof navigator !== 'undefined' && /Mac/i.test(navigator.platform);

/** Per-device: the answer the first pressed link asks for; it reads "asks" until then. */
function LinkOpenPlaceChoice({ pending }: Pick<PanelContext, 'pending'>) {
  const place = useSyncExternalStore(subscribeLinkOpenPlace, getLinkOpenPlace, () => '' as const);
  const [error, setError] = useState('');
  const description = isRemoteHostRenderer()
    ? t('The default app downloads the file first. Folders, localhost, code and scripts always use Mixdog.')
    : t('Web links and mail always use the default app; code and scripts always Mixdog. {{click}} does the opposite.', {
        click: IS_MAC ? t('Cmd+click') : t('Ctrl+click'),
      });
  return (
    <>
      <SelectRow
        title={t('Open links and files with')}
        description={description}
        showDescription
        value={place}
        disabled={Boolean(pending)}
        options={[
          ...(place ? [] : [{ value: '', label: t('Ask only the first time') }]),
          { value: 'inside', label: t('Mixdog') },
          { value: 'default-app', label: t('Default app') },
        ]}
        onChange={(next) => {
          if (next) setError(setLinkOpenPlace(next as LinkOpenPlace) ? '' : t('The setting could not be saved.'));
        }}
      />
      {error && <p role="alert">{error}</p>}
    </>
  );
}

/** Renderer-only UI preference; applies to open panes without a restart. */
function LinkPreviewToggle({ pending }: Pick<PanelContext, 'pending'>) {
  const enabled = useSyncExternalStore(subscribeLinkPreview, getLinkPreview, () => true);
  return (
    <ToggleRow
      title={t('Link preview')}
      description={t('Open chat links in a preview tab that the next link replaces.')}
      checked={enabled}
      disabled={Boolean(pending)}
      onChange={setLinkPreview}
    />
  );
}

/** Per-device: a single-choice pick waits for Next/Send instead of answering. */
function QuestionConfirmToggle({ pending }: Pick<PanelContext, 'pending'>) {
  const enabled = useSyncExternalStore(subscribeQuestionConfirm, getQuestionConfirm, () => false);
  return (
    <ToggleRow
      title={t('Confirm question answers')}
      description={t('Require Send or Next after picking an option.')}
      showDescription
      checked={enabled}
      disabled={Boolean(pending)}
      onChange={setQuestionConfirm}
    />
  );
}

/** Per-device: after each reply the session's model is asked once more for the likely next message. */
function NextMessageSuggestionToggle({ pending }: Pick<PanelContext, 'pending'>) {
  const enabled = useSyncExternalStore(subscribeNextMessageSuggestion, getNextMessageSuggestion, () => false);
  return (
    <ToggleRow
      title={t('Suggest the next message')}
      description={t('Shows a guess in the empty message box after each reply. Calls the model once more per reply.')}
      showDescription
      checked={enabled}
      disabled={Boolean(pending)}
      onChange={setNextMessageSuggestion}
    />
  );
}

/** Per-device: the dots beside a conversation and their list; not offered where neither is ever drawn. */
function MessageListToggle({ pending }: Pick<PanelContext, 'pending'>) {
  const enabled = useSyncExternalStore(subscribePromptRail, getPromptRail, () => true);
  const touch = useMediaBand(TOUCH_POINTER_QUERY);
  if (touch) return null;
  return (
    <ToggleRow
      title={t('Message list')}
      description={t('Shows where your messages are as dots beside the chat.')}
      showDescription
      checked={enabled}
      disabled={Boolean(pending)}
      onChange={setPromptRail}
    />
  );
}

/** Which view a Markdown file opens in until the user picks one for it. */
function MarkdownDefaultViewChoice({ pending }: Pick<PanelContext, 'pending'>) {
  const api = desktopBridge<Partial<DesktopApi>>();
  const [view, setView] = useState<DesktopEditorSettings['markdownDefaultView']>(
    DEFAULT_DESKTOP_EDITOR_SETTINGS.markdownDefaultView
  );
  const [error, setError] = useState('');
  // api is the window bridge read each render, listed so the read follows a replaced bridge.
  useEffect(() => {
    let revision = 0;
    const refresh = () => {
      const current = ++revision;
      void api
        ?.readMarkdownDefaultView?.()
        .then((configured) => {
          if (current === revision) setView(configured);
        })
        .catch(() => undefined);
    };
    const unsubscribe = api?.subscribeSettingsChanged?.(({ scope }) => {
      if (scope === 'desktop') refresh();
    });
    refresh();
    return () => {
      ++revision;
      unsubscribe?.();
    };
  }, [api]);
  const choose = (next: DesktopEditorSettings['markdownDefaultView']) => {
    const writer = api?.writeMarkdownDefaultView;
    if (!writer) return;
    setError('');
    void writer(next)
      .then(setView)
      .catch(() => setError(t('Default view could not be saved to your user settings.')));
  };
  return (
    <>
      <SelectRow
        title={t('Markdown default view')}
        value={view}
        disabled={Boolean(pending) || !api?.writeMarkdownDefaultView}
        options={[
          { value: 'preview', label: t('Preview') },
          { value: 'rich', label: t('Rich') },
          { value: 'source', label: t('Source') },
        ]}
        onChange={(next) => choose(next as DesktopEditorSettings['markdownDefaultView'])}
      />
      {error && <p role="alert">{error}</p>}
    </>
  );
}

/** What a launch opens; applies the next time the app starts. */
function StartupViewChoice({ pending }: Pick<PanelContext, 'pending'>) {
  const view = useSyncExternalStore(subscribeStartupView, getStartupView, getStartupView);
  const [error, setError] = useState('');
  return (
    <>
      <SelectRow
        title={t('Start screen')}
        value={view}
        disabled={Boolean(pending)}
        options={[
          { value: 'last', label: t('Last working position') },
          { value: 'new-projectless', label: t('New session') },
        ]}
        onChange={(next) => setError(setStartupView(next as StartupView) ? '' : t('The setting could not be saved.'))}
      />
      {error && <p role="alert">{error}</p>}
    </>
  );
}

function SidePanelChoices({ pending }: Pick<PanelContext, 'pending'>) {
  const configuredMode = useSyncExternalStore(subscribeSidePanelMode, getSidePanelMode, () => 'close-both');
  const narrow = window.matchMedia?.(NARROW_SHELL_QUERY).matches === true;
  const mode = narrow ? 'close-both' : configuredMode;
  const position = useSyncExternalStore(subscribeSidePanelPosition, getSidePanelPosition, () => 'right');
  return (
    <>
      <SelectRow
        title={t('Side panels')}
        value={mode}
        disabled={Boolean(pending) || narrow}
        options={[
          { value: 'close-left', label: t('Left closed') },
          { value: 'close-right', label: t('Right closed') },
          { value: 'close-both', label: t('Both closed') },
          { value: 'keep-open', label: t('Keep open') },
        ]}
        onChange={(next) => setSidePanelMode(next as SidePanelMode)}
      />
      <SelectRow
        title={t('Utility panel position')}
        value={position}
        disabled={Boolean(pending)}
        options={[
          { value: 'right', label: t('Right') },
          { value: 'bottom', label: t('Bottom') },
          { value: 'auto', label: t('Auto') },
        ]}
        onChange={(next) => setSidePanelPosition(next as SidePanelPosition)}
      />
      <SessionTabModeChoice pending={pending} />
    </>
  );
}

/** Renderer-only; applies to open panes at once and keeps every tab they hold. */
function SessionTabModeChoice({ pending }: Pick<PanelContext, 'pending'>) {
  const mode = useSessionTabMode();
  const phone = useMobileRemoteSurface();
  if (phone) return null;
  return (
    <SelectRow
      title={t('Session tabs')}
      value={mode}
      disabled={Boolean(pending)}
      options={[
        { value: 'multiple', label: t('Multiple tabs') },
        { value: 'single', label: t('Single tab') },
      ]}
      onChange={(next) => setSessionTabMode(next as SessionTabMode)}
    />
  );
}

function toolActivityExpansionOptions(): ReadonlyArray<{ value: ToolActivityExpansion; label: string }> {
  return [
    { value: 'collapsed', label: t('Collapsed') },
    { value: 'commands', label: t('Commands and edits') },
    { value: 'all', label: t('Everything') },
  ];
}

function ReplyStyleChoice({ pending }: Pick<PanelContext, 'pending'>) {
  const value = useReplyStyle();
  const [error, setError] = useState('');
  return (
    <>
      <SelectRow
        title={t('Reply style')}
        value={value}
        disabled={Boolean(pending) || !replyStyleWritable()}
        options={[
          { value: 'concise', label: t('Concise') },
          { value: 'full', label: t('Full') },
        ]}
        onChange={(next) => {
          setError('');
          void saveReplyStyle(next as ReplyStyle).catch(() => setError(t('The setting could not be saved.')));
        }}
      />
      {error && <p role="alert">{error}</p>}
    </>
  );
}

function ClaudeThinkingChoice({ pending }: Pick<PanelContext, 'pending'>) {
  const value = useClaudeThinking();
  const [error, setError] = useState('');
  return (
    <>
      <SelectRow
        title={t('Claude thinking')}
        description={t(
          'Applies to Opus and Sonnet 5.5 and later. Progress notes show how the work goes in place of the thinking.'
        )}
        showDescription
        value={value}
        disabled={Boolean(pending) || !claudeThinkingWritable()}
        options={[
          { value: 'summary', label: t('Thinking summary') },
          { value: 'notes', label: t('Progress notes') },
        ]}
        onChange={(next) => {
          setError('');
          void saveClaudeThinking(next as ClaudeThinking).catch(() => setError(t('The setting could not be saved.')));
        }}
      />
      {error && <p role="alert">{error}</p>}
    </>
  );
}

function ToolActivityExpansionChoice({ pending }: Pick<PanelContext, 'pending'>) {
  const value = useStoredToolActivityExpansion();
  return (
    <SelectRow
      title={t('Expand tool activity')}
      value={value}
      disabled={Boolean(pending)}
      options={toolActivityExpansionOptions()}
      onChange={(next) => setToolActivityExpansion(next as ToolActivityExpansion)}
    />
  );
}

function ConversationGroup({ pending, children }: Pick<PanelContext, 'pending'> & { children?: ReactNode }) {
  return (
    <Group title={t('Conversation')}>
      {children}
      <ToolActivityExpansionChoice pending={pending} />
      <QuestionConfirmToggle pending={pending} />
      <NextMessageSuggestionToggle pending={pending} />
      <MessageListToggle pending={pending} />
    </Group>
  );
}

export function DisplayPanel({ pending }: PanelContext) {
  const remoteSurface = isRemoteHostRenderer();
  const hostApi = desktopBridge<Partial<DesktopApi>>();
  const followable = isRemoteBrowserRenderer() && Boolean(hostApi?.readHostDisplayPreferences);
  return (
    <>
      {followable && (
        <Group title={t('Host computer')}>
          <ResourceRow
            title={t('Use host computer settings')}
            meta={t('Use the connected PC’s theme and language.')}
            actions={
              <Button disabled={Boolean(pending)} onClick={() => void followHostDisplay(hostApi ?? {})}>
                {t('Use host settings')}
              </Button>
            }
          />
        </Group>
      )}
      <Group title={t('Language and time')}>
        <UiLanguageChoices pending={pending} />
        <TimeFormatChoice pending={pending} />
      </Group>
      <Group title={t('Windows and panels')}>
        {isNativeDesktopWindow() && <StartupViewChoice pending={pending} />}
        <SidePanelChoices pending={pending} />
        <LinkOpenPlaceChoice pending={pending} />
        <LinkPreviewToggle pending={pending} />
        {!remoteSurface && <MarkdownDefaultViewChoice pending={pending} />}
      </Group>
      {/* Over remote access General is the PC's page; these stay with this device's settings. */}
      {remoteSurface && <ConversationGroup pending={pending} />}
    </>
  );
}

/** Per-device; applies to open terminals at once. A failed save keeps the previous value. */
export function TerminalScrollbackGroup({ pending }: Pick<PanelContext, 'pending'>) {
  const lines = useSyncExternalStore(subscribeTerminalScrollback, getTerminalScrollback, getTerminalScrollback);
  const [error, setError] = useState('');
  const locale = uiFormatLocale();
  return (
    <Group title={t('Terminal')}>
      <SelectRow
        title={t('Scrollback')}
        description={t('Lines of output each tab keeps to scroll back through')}
        showDescription
        value={String(lines)}
        disabled={Boolean(pending)}
        options={TERMINAL_SCROLLBACK_CHOICES.map((choice) => {
          const text = t('{{count}} lines', { count: choice.toLocaleString(locale) });
          return {
            value: String(choice),
            label: choice === DEFAULT_TERMINAL_SCROLLBACK ? `${text} ${t('(default)')}` : text,
          };
        })}
        onChange={(next) => {
          if (Number(next) === lines) return;
          setError(setTerminalScrollback(Number(next)) ? '' : t('The setting could not be saved.'));
        }}
      />
      {error && <p role="alert">{error}</p>}
    </Group>
  );
}

/** Opens the dialog that copies Codex / Claude Code / Cowork conversations into new sessions. */
function ImportConversationsRow({ pending }: Pick<PanelContext, 'pending'>) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <div className="mixdog-settings__row">
        <div className="mixdog-settings__copy">
          <span className="mixdog-settings__row-title">{t('Import conversations from other apps')}</span>
          <span className="mixdog-settings__row-desc">{t('Continue Codex, Claude Code, or Cowork chats here.')}</span>
        </div>
        <div className="settings-row-control">
          <Button disabled={Boolean(pending)} onClick={() => setOpen(true)}>
            {t('Import…')}
          </Button>
        </div>
      </div>
      {open && <ImportConversationsDialog onClose={() => setOpen(false)} />}
    </>
  );
}

export function GeneralPanel({ data, pending, run }: PanelContext) {
  const remoteSurface = isRemoteHostRenderer();
  const profile = record(data.profile);
  const experienceLevelOptions = rows(profile.experienceLevels).map((entry) => ({
    value: String(entry.id || entry.value || ''),
    label: t(label(entry)),
  }));
  const busy = Boolean(pending);
  return (
    <>
      <Group title={t('Profile')}>
        <AutoSaveRow
          title={t('Profile: Title')}
          name="title"
          value={String(profile.title || '')}
          placeholder={t('Your name or role')}
          disabled={busy}
          onSave={(title) => void run('setProfile', [{ title }])}
        />
        <SelectRow
          title={t('Experience level')}
          value={String(profile.experienceLevel || '')}
          disabled={busy}
          options={experienceLevelOptions}
          onChange={(experienceLevel) => void run('setProfile', [{ experienceLevel }])}
        />
      </Group>
      {remoteSurface ? (
        <Group title={t('Conversation')}>
          <ReplyStyleChoice pending={pending} />
          <ClaudeThinkingChoice pending={pending} />
        </Group>
      ) : (
        <ConversationGroup pending={pending}>
          <ReplyStyleChoice pending={pending} />
          <ClaudeThinkingChoice pending={pending} />
        </ConversationGroup>
      )}
      {!remoteSurface && (
        <Group>
          <ImportConversationsRow pending={pending} />
        </Group>
      )}
      {/* Over remote access the Markdown view is the PC's setting, not this device's. */}
      {remoteSurface && (
        <Group title={t('Markdown files')}>
          <MarkdownDefaultViewChoice pending={pending} />
        </Group>
      )}
      <TerminalScrollbackGroup pending={pending} />
      <SessionRetentionSettings pending={pending} />
      <AutoCleanupSetting pending={pending} />
      <StatsSharingSetting pending={pending} />
    </>
  );
}

/** Settings → Work style: how sessions work (tools, instruction files);
 *  worktrees have their own page (worktrees-panel.tsx). */
export function WorkPanel({ data, pending, run, save }: PanelContext) {
  const webSearchModule = record(record(data.toolModules).webSearch);
  const rawInstructionFiles = sectionError(data, 'toolModules') ? '' : record(data.toolModules).instructionFiles;
  const instructionFilesMode = ['all', 'agents', 'claude', 'off'].includes(String(rawInstructionFiles))
    ? String(rawInstructionFiles)
    : 'off';
  const busy = Boolean(pending);
  return (
    <Group title={t('Tools and instructions')}>
      <ToggleRow
        title={t('Web search')}
        checked={webSearchModule.enabled !== false}
        disabled={busy}
        onChange={(enabled) => save('setWebSearchEnabled', [enabled])}
      />
      <SelectRow
        title={t('Load instruction files')}
        description={t(
          'Automatically include AGENTS.md / CLAUDE.md rules from your home folder and the project folder in new sessions. Enabled files are trusted as instructions, so only enable this for repositories you trust.'
        )}
        value={instructionFilesMode}
        disabled={busy}
        options={[
          { value: 'all', label: t('All') },
          { value: 'agents', label: 'AGENTS.md' },
          { value: 'claude', label: 'CLAUDE.md' },
          { value: 'off', label: t('Off') },
        ]}
        onChange={(mode) => void run('setInstructionFiles', [mode])}
      />
    </Group>
  );
}
