import { useEffect, useRef } from 'react';
import type { DesktopApi } from '../shared/contract';
import { getDesktopThemePreference, setDesktopThemePreference, desktopThemeOptions } from './desktop-theme';
import {
  getUiLanguagePreference,
  setUiLanguagePreference,
  SUPPORTED_UI_LANGUAGES,
  type UiLanguagePreference,
} from './i18n';
import {
  getSidePanelMode,
  getSidePanelPosition,
  setSidePanelMode,
  setSidePanelPosition,
  type SidePanelMode,
  type SidePanelPosition,
} from './side-panel-preferences';
import { getLinkPreview, setLinkPreview } from './link-preview-preference';
import {
  applyPreset,
  getComposerLayout,
  PRESET_IDS,
  type PresetId,
  presetOf,
  setComposerLayout,
} from './composer-layout';
import { isMobileRemoteSurface } from './mobile-surface';
import { getQuestionConfirm, setQuestionConfirm } from './question-confirm-preference';
import { getTimeFormat, setTimeFormat, type TimeFormat } from './time-format-preference';
import { CHAT_TEXT_SCALES, getChatTextSize, setChatTextSize, type ChatTextSize } from './chat-text-size-preference';
import {
  CODE_SIZE_RANGE,
  getFontSettings,
  normalizeFontSettings,
  sanitizeFontFamily,
  setFontSettings,
  UI_SIZE_RANGE,
} from './appearance/font-settings';
import { getActiveUserThemeId, listColorThemes, setActiveUserTheme } from './appearance/user-theme';
import { BUILTIN_THEME_ID } from './appearance/theme-presets';
import {
  BUILTIN_SKINS,
  getCustomSkinImage,
  getSkinAccent,
  getSkinId,
  getSkinMainTransparency,
  getSkinOuterTransparency,
  getSkinPhoto,
  getSkinPlate,
  setSkin,
  setSkinAccent,
  setSkinMainTransparency,
  setSkinOuterTransparency,
  setSkinPhoto,
  setSkinPlate,
  setSkinTransparency,
  type SkinPlate,
} from './desktop-skin';
import { type ConversationWidth, getConversationWidth, setConversationWidth } from './conversation-width-preference';
import { getLinkOpenPlace, type LinkOpenPlace, setLinkOpenPlace } from './link-open-place-preference';
import { getPromptRail, setPromptRail } from './prompt-rail-preference';
import {
  setToolActivityExpansion,
  storedToolActivityExpansion,
  type ToolActivityExpansion,
} from './tool-activity-expansion';
import { isReplyStyle, type ReplyStyle } from '../shared/reply-style';
import { getNextMessageSuggestion, setNextMessageSuggestion } from './next-message-suggestion-preference';
import { getStartupView, setStartupView, type StartupView } from './startup-view-preference';
import { getSessionTabMode, setSessionTabMode, type SessionTabMode } from './session-tab-mode';
import {
  getTerminalScrollback,
  setTerminalScrollback,
  TERMINAL_SCROLLBACK_CHOICES,
} from './terminal-scrollback-preference';
import { executeSetupDesktopAction, hostMethod, type SetupPreferences } from './setup-desktop-actions';
import type { SetupLaneSource } from './app-shell-ui-open-request';

const MARKDOWN_DEFAULT_VIEWS = ['preview', 'rich', 'source'];
const TOOL_ACTIVITY_EXPANSIONS = ['collapsed', 'commands', 'all'];
const SIDE_PANEL_POSITIONS = ['right', 'bottom', 'auto'];
const TIME_FORMATS = ['system', '12h', '24h'];
const START_SCREENS = ['last', 'new-projectless'];
const SESSION_TABS = ['multiple', 'single'];
const CONVERSATION_WIDTHS = ['default', 'wide', 'full'];
const LINK_OPEN_PLACES = ['inside', 'default-app'];
const SKIN_PLATES = ['light', 'dark', 'tint'];
const DEVICE_SWITCHES = ['messageList', 'skinPhoto'] as const;
/** What `read` answers only as the choices of another field. */
const CHOICE_LISTS = ['themes', 'languages', 'colorThemes', 'skins'];

/** When each of these per-device choices reaches what is already open. */
const APPLIES_TO: Readonly<Record<string, string>> = {
  nextMessageSuggestion:
    'next message suggestion: on asks after the next finished reply; off clears a suggestion shown now',
  startScreen: 'start screen: the next app launch (a window reload keeps what it shows)',
  sessionTabs: 'session tabs: open panes at once; every open tab is kept',
  terminalScrollback: 'terminal scrollback: open terminals in every window at once, and new ones',
};

/** The conversation's layout on this device, named by the preset it is. */
const composerLayout = () => getComposerLayout('conversation', isMobileRemoteSurface());
const readComposerStyle = () => presetOf(composerLayout(), 'conversation', isMobileRemoteSurface()) ?? 'custom';
const writeComposerStyle = (style: PresetId): boolean => {
  const phone = isMobileRemoteSurface();
  return setComposerLayout(applyPreset(composerLayout(), style, 'conversation', phone), 'conversation', phone);
};

async function readDesktopAppearance(api: DesktopApi) {
  return {
    markdownDefaultView: (await api.readMarkdownDefaultView?.()) ?? null,
    linkPreview: getLinkPreview(),
    toolActivityExpansion: storedToolActivityExpansion(),
    replyStyle: (await api.readReplyStyle?.()) ?? null,
    composerStyle: readComposerStyle(),
    questionAnswerConfirm: getQuestionConfirm(),
    theme: getDesktopThemePreference(),
    themes: desktopThemeOptions(),
    displayLanguage: getUiLanguagePreference(),
    languages: [{ value: 'system', label: 'System' }, ...SUPPORTED_UI_LANGUAGES],
    sidePanels: getSidePanelMode(),
    sidePanelPosition: getSidePanelPosition(),
    timeFormat: getTimeFormat(),
    chatTextSize: getChatTextSize(),
    uiFont: getFontSettings().ui,
    codeFont: getFontSettings().mono,
    uiSize: getFontSettings().uiSize,
    codeSize: getFontSettings().codeSize,
    codeLigatures: getFontSettings().ligatures,
    skinOuterTransparency: getSkinOuterTransparency(),
    skinMainTransparency: getSkinMainTransparency(),
    colorTheme: getActiveUserThemeId() ?? BUILTIN_THEME_ID,
    colorThemes: [
      { value: BUILTIN_THEME_ID, label: 'Built-in' },
      ...listColorThemes().map((entry) => ({ value: entry.id, label: entry.name, preset: entry.preset })),
    ],
    nextMessageSuggestion: getNextMessageSuggestion(),
    startScreen: getStartupView(),
    sessionTabs: getSessionTabMode(),
    terminalScrollback: getTerminalScrollback(),
    conversationWidth: getConversationWidth(),
    linkOpenPlace: getLinkOpenPlace(),
    messageList: getPromptRail(),
    skin: getSkinId(),
    skins: [
      { value: 'none', label: 'None' },
      ...BUILTIN_SKINS.map((entry) => ({ value: entry.id, label: entry.label })),
      ...(getCustomSkinImage() ? [{ value: 'custom', label: 'My image' }] : []),
    ],
    skinPlate: getSkinPlate(),
    skinAccent: getSkinAccent() ?? '',
    skinPhoto: getSkinPhoto(),
  };
}

const FONT_FIELDS = { uiFont: 'ui', codeFont: 'mono' } as const;
const SKIN_TRANSPARENCY_FIELDS = ['skinTransparency', 'skinOuterTransparency', 'skinMainTransparency'] as const;

function assertAppearanceInput(
  input: Record<string, unknown>,
  before: Awaited<ReturnType<typeof readDesktopAppearance>>,
  api: DesktopApi
): void {
  const unknown = Object.keys(input).filter(
    (key) => key !== 'skinTransparency' && (!Object.hasOwn(before, key) || CHOICE_LISTS.includes(key))
  );
  if (unknown.length) throw new Error(`This Desktop does not support appearance.${unknown.join(', appearance.')}`);
  if (input.markdownDefaultView !== undefined) {
    if (!MARKDOWN_DEFAULT_VIEWS.includes(String(input.markdownDefaultView)))
      throw new Error('markdownDefaultView must be preview, rich or source');
    hostMethod(api, 'writeMarkdownDefaultView');
  }
  if (input.linkPreview !== undefined && typeof input.linkPreview !== 'boolean')
    throw new Error('linkPreview must be true or false');
  if (
    input.toolActivityExpansion !== undefined &&
    !TOOL_ACTIVITY_EXPANSIONS.includes(String(input.toolActivityExpansion))
  )
    throw new Error('toolActivityExpansion must be collapsed, commands or all');
  if (input.replyStyle !== undefined) {
    if (!isReplyStyle(input.replyStyle)) throw new Error('replyStyle must be concise or full');
    hostMethod(api, 'writeReplyStyle');
  }
  if (input.composerStyle !== undefined && !PRESET_IDS.includes(String(input.composerStyle) as PresetId))
    throw new Error(`composerStyle must be ${PRESET_IDS.join(', ')}`);
  if (input.questionAnswerConfirm !== undefined && typeof input.questionAnswerConfirm !== 'boolean')
    throw new Error('questionAnswerConfirm must be true or false');
  if (input.theme !== undefined && !before.themes.some((entry) => entry.value === input.theme))
    throw new Error('Unknown Desktop theme');
  for (const field of Object.keys(FONT_FIELDS) as (keyof typeof FONT_FIELDS)[]) {
    const value = input[field];
    if (value !== undefined && (typeof value !== 'string' || (value.trim() && !sanitizeFontFamily(value))))
      throw new Error(
        `${field} must be an installed font family name (letters, numbers, spaces and - _ . & + only, not a generic family) or "" for the built-in font`
      );
  }
  for (const field of SKIN_TRANSPARENCY_FIELDS) {
    const value = input[field];
    if (value !== undefined && !(Number.isInteger(value) && (value as number) >= 0 && (value as number) <= 100))
      throw new Error(`${field} must be a whole number from 0 to 100`);
  }
  if (input.colorTheme !== undefined && !before.colorThemes.some((entry) => entry.value === input.colorTheme))
    throw new Error('Unknown color theme; read status appearance colorThemes');
  if (input.displayLanguage !== undefined && !before.languages.some((entry) => entry.value === input.displayLanguage))
    throw new Error('Unknown Desktop display language');
  if (
    input.sidePanels !== undefined &&
    !['close-left', 'close-right', 'close-both', 'keep-open'].includes(String(input.sidePanels))
  )
    throw new Error('Unknown side-panel mode');
  if (input.sidePanelPosition !== undefined && !SIDE_PANEL_POSITIONS.includes(String(input.sidePanelPosition)))
    throw new Error('sidePanelPosition must be right, bottom or auto');
  if (input.timeFormat !== undefined && !TIME_FORMATS.includes(String(input.timeFormat)))
    throw new Error('timeFormat must be system, 12h or 24h');
  if (input.chatTextSize !== undefined && !Object.hasOwn(CHAT_TEXT_SCALES, String(input.chatTextSize)))
    throw new Error(`chatTextSize must be one of ${Object.keys(CHAT_TEXT_SCALES).join(', ')}`);
  if (input.uiSize !== undefined && normalizeFontSettings({ uiSize: input.uiSize }).uiSize !== input.uiSize)
    throw new Error(
      `uiSize must be a multiple of ${UI_SIZE_RANGE.step} px from ${UI_SIZE_RANGE.min} to ${UI_SIZE_RANGE.max}`
    );
  if (input.codeSize !== undefined && normalizeFontSettings({ codeSize: input.codeSize }).codeSize !== input.codeSize)
    throw new Error(`codeSize must be a whole number from ${CODE_SIZE_RANGE.min} to ${CODE_SIZE_RANGE.max}`);
  if (input.codeLigatures !== undefined && typeof input.codeLigatures !== 'boolean')
    throw new Error('codeLigatures must be true or false');
  if (input.nextMessageSuggestion !== undefined && typeof input.nextMessageSuggestion !== 'boolean')
    throw new Error('nextMessageSuggestion must be true or false');
  if (input.startScreen !== undefined && !START_SCREENS.includes(String(input.startScreen)))
    throw new Error('startScreen must be last (last working position) or new-projectless (a new session)');
  if (input.sessionTabs !== undefined && !SESSION_TABS.includes(String(input.sessionTabs)))
    throw new Error('sessionTabs must be multiple or single');
  if (
    input.terminalScrollback !== undefined &&
    !(TERMINAL_SCROLLBACK_CHOICES as readonly unknown[]).includes(input.terminalScrollback)
  )
    throw new Error(`terminalScrollback must be one of ${TERMINAL_SCROLLBACK_CHOICES.join(', ')} lines`);
  if (input.conversationWidth !== undefined && !CONVERSATION_WIDTHS.includes(String(input.conversationWidth)))
    throw new Error('conversationWidth must be default, wide or full');
  if (input.linkOpenPlace !== undefined && !LINK_OPEN_PLACES.includes(String(input.linkOpenPlace)))
    throw new Error('linkOpenPlace must be inside or default-app');
  if (input.skin !== undefined && !before.skins.some((entry) => entry.value === input.skin))
    throw new Error('Unknown skin; read status appearance skins');
  if (input.skinPlate !== undefined && !SKIN_PLATES.includes(String(input.skinPlate)))
    throw new Error('skinPlate must be light, dark or tint');
  if (input.skinAccent !== undefined && !/^(#[0-9a-f]{6})?$/i.test(String(input.skinAccent)))
    throw new Error('skinAccent must be #rrggbb, or "" for the picture\'s own');
  for (const field of DEVICE_SWITCHES) {
    if (input[field] !== undefined && typeof input[field] !== 'boolean')
      throw new Error(`${field} must be true or false`);
  }
}

export function desktopSetupPreferences(
  api: DesktopApi,
  assertActive: () => Promise<void> = async () => {}
): SetupPreferences {
  const read = () => readDesktopAppearance(api);
  return {
    read,
    async write(input) {
      const before = await read();
      assertAppearanceInput(input, before, api);
      await assertActive();
      if (input.markdownDefaultView !== undefined) {
        const saved = await hostMethod(
          api,
          'writeMarkdownDefaultView'
        )(input.markdownDefaultView as 'preview' | 'rich' | 'source');
        if (saved !== input.markdownDefaultView) throw new Error('Markdown default view was not persisted');
      }
      if (input.linkPreview !== undefined) {
        setLinkPreview(input.linkPreview as boolean);
        if (getLinkPreview() !== input.linkPreview) throw new Error('Link preview was not persisted');
      }
      if (input.toolActivityExpansion !== undefined) {
        setToolActivityExpansion(input.toolActivityExpansion as ToolActivityExpansion);
        if (storedToolActivityExpansion() !== input.toolActivityExpansion)
          throw new Error('Tool activity expansion was not persisted');
      }
      if (input.replyStyle !== undefined) {
        const saved = await hostMethod(api, 'writeReplyStyle')(input.replyStyle as ReplyStyle);
        if (saved !== input.replyStyle) throw new Error('Reply style was not persisted');
      }
      if (input.composerStyle !== undefined) {
        if (!writeComposerStyle(String(input.composerStyle) as PresetId) || readComposerStyle() !== input.composerStyle)
          throw new Error('Composer style was not persisted');
      }
      if (input.questionAnswerConfirm !== undefined) {
        if (
          !setQuestionConfirm(input.questionAnswerConfirm as boolean) ||
          getQuestionConfirm() !== input.questionAnswerConfirm
        )
          throw new Error('Question answer confirmation was not persisted');
      }
      if (input.theme !== undefined) {
        setDesktopThemePreference(String(input.theme));
        if (getDesktopThemePreference() !== input.theme) throw new Error('Desktop theme was not persisted');
      }
      for (const [field, key] of Object.entries(FONT_FIELDS)) {
        if (input[field] === undefined) continue;
        const family = sanitizeFontFamily(input[field]);
        setFontSettings({ [key]: family });
        if (getFontSettings()[key] !== family) throw new Error('Desktop font was not persisted');
      }
      const fontPatch: Partial<ReturnType<typeof getFontSettings>> = {};
      if (input.uiSize !== undefined) fontPatch.uiSize = input.uiSize as number;
      if (input.codeSize !== undefined) fontPatch.codeSize = input.codeSize as number;
      if (input.codeLigatures !== undefined) fontPatch.ligatures = input.codeLigatures as boolean;
      if (Object.keys(fontPatch).length) {
        setFontSettings(fontPatch);
        const fonts = getFontSettings();
        if (Object.entries(fontPatch).some(([key, value]) => fonts[key as keyof typeof fonts] !== value))
          throw new Error('Desktop font size or ligature setting was not persisted');
      }
      if (input.timeFormat !== undefined) {
        if (!setTimeFormat(input.timeFormat as TimeFormat) || getTimeFormat() !== input.timeFormat)
          throw new Error('Time format was not persisted');
      }
      if (input.chatTextSize !== undefined) {
        if (!setChatTextSize(input.chatTextSize as ChatTextSize) || getChatTextSize() !== input.chatTextSize)
          throw new Error('Chat text size was not persisted');
      }
      if (input.sidePanelPosition !== undefined) {
        if (
          !setSidePanelPosition(input.sidePanelPosition as SidePanelPosition) ||
          getSidePanelPosition() !== input.sidePanelPosition
        )
          throw new Error('Side-panel position was not persisted');
      }
      // skinTransparency sets both sliders; a per-slider field then overrides its own.
      if (input.skinTransparency !== undefined) setSkinTransparency(input.skinTransparency as number);
      if (input.skinOuterTransparency !== undefined) setSkinOuterTransparency(input.skinOuterTransparency as number);
      if (input.skinMainTransparency !== undefined) setSkinMainTransparency(input.skinMainTransparency as number);
      const outer = input.skinOuterTransparency ?? input.skinTransparency;
      const main = input.skinMainTransparency ?? input.skinTransparency;
      if (
        (outer !== undefined && getSkinOuterTransparency() !== outer) ||
        (main !== undefined && getSkinMainTransparency() !== main)
      )
        throw new Error('Skin transparency was not persisted');
      if (input.colorTheme !== undefined) {
        const id = input.colorTheme === BUILTIN_THEME_ID ? null : String(input.colorTheme);
        setActiveUserTheme(id);
        if (getActiveUserThemeId() !== id) throw new Error('Color theme was not persisted');
      }
      if (
        input.displayLanguage !== undefined &&
        !setUiLanguagePreference(input.displayLanguage as UiLanguagePreference)
      ) {
        throw new Error('Desktop display language was not persisted');
      }
      if (input.sidePanels !== undefined && !setSidePanelMode(input.sidePanels as SidePanelMode)) {
        throw new Error('Side-panel preference was not persisted');
      }
      if (input.nextMessageSuggestion !== undefined) {
        if (
          !setNextMessageSuggestion(input.nextMessageSuggestion as boolean) ||
          getNextMessageSuggestion() !== input.nextMessageSuggestion
        )
          throw new Error('Next message suggestion was not persisted');
      }
      if (input.startScreen !== undefined) {
        if (!setStartupView(input.startScreen as StartupView) || getStartupView() !== input.startScreen)
          throw new Error('Start screen was not persisted');
      }
      if (input.sessionTabs !== undefined) {
        if (!setSessionTabMode(input.sessionTabs as SessionTabMode) || getSessionTabMode() !== input.sessionTabs)
          throw new Error('Session tabs were not persisted');
      }
      if (input.terminalScrollback !== undefined) {
        if (
          !setTerminalScrollback(input.terminalScrollback as number) ||
          getTerminalScrollback() !== input.terminalScrollback
        )
          throw new Error('Terminal scrollback was not persisted');
      }
      if (input.conversationWidth !== undefined) {
        setConversationWidth(input.conversationWidth as ConversationWidth);
        if (getConversationWidth() !== input.conversationWidth) throw new Error('Conversation width was not persisted');
      }
      if (input.linkOpenPlace !== undefined) {
        if (!setLinkOpenPlace(input.linkOpenPlace as LinkOpenPlace) || getLinkOpenPlace() !== input.linkOpenPlace)
          throw new Error('Link open place was not persisted');
      }
      if (input.messageList !== undefined) {
        if (!setPromptRail(input.messageList as boolean) || getPromptRail() !== input.messageList)
          throw new Error('Message list was not persisted');
      }
      // A skin brings its own plate: it is chosen before a named plate.
      if (input.skin !== undefined) {
        setSkin(String(input.skin));
        if (getSkinId() !== input.skin) throw new Error('Skin was not persisted');
      }
      if (input.skinPlate !== undefined) {
        setSkinPlate(input.skinPlate as SkinPlate);
        if (getSkinPlate() !== input.skinPlate) throw new Error('Skin panel color was not persisted');
      }
      if (input.skinAccent !== undefined) {
        const accent = String(input.skinAccent).toLowerCase();
        setSkinAccent(accent || null);
        if ((getSkinAccent() ?? '') !== accent) throw new Error('Skin accent was not persisted');
      }
      if (input.skinPhoto !== undefined) {
        setSkinPhoto(input.skinPhoto as boolean);
        if (getSkinPhoto() !== input.skinPhoto) throw new Error('Skin photo was not persisted');
      }
      // Times are formatted where they render: a reload is reported, never performed.
      const timeFormatChanged = input.timeFormat !== undefined && input.timeFormat !== before.timeFormat;
      const named = Object.keys(input).filter((field) => APPLIES_TO[field]);
      return {
        ...(await read()),
        previous: Object.fromEntries(
          Object.keys(input).map((field) => [
            field,
            field === 'skinTransparency'
              ? {
                  skinOuterTransparency: before.skinOuterTransparency,
                  skinMainTransparency: before.skinMainTransparency,
                }
              : ((before as Record<string, unknown>)[field] ?? null),
          ])
        ),
        saved: true,
        requiresReload:
          timeFormatChanged ||
          (input.displayLanguage !== undefined && input.displayLanguage !== before.displayLanguage),
        appliesTo: [
          'Desktop host now; a changed display language applies on the next window reload, and already-shown times update with a changed time format after the window reloads. No reload was performed.',
          ...named.map((field) => `${APPLIES_TO[field]}.`),
        ].join(' '),
      };
    },
  };
}

type SetupUiRequest = { id: string; at: number } | null | undefined;

export function useSetupDesktopRequest(
  request: SetupUiRequest,
  sessionId: string | null | undefined,
  api: DesktopApi,
  /** Split-pane sessions publish on their own lane, not the App snapshot. */
  subscribeSessionLanes?: SetupLaneSource
) {
  const owner = useRef<string | null>(null);
  const seen = useRef(new Set<string>());
  const claim = useRef<(requestId: string, sessionId: string | undefined) => void>(() => {});
  claim.current = (requestId, sessionId) => {
    // This method exists only on the local Desktop API, never the web shim.
    if (!api.getRemoteAccessInfo) return;
    owner.current ||= crypto.randomUUID();
    const ownerId = owner.current;
    void (async () => {
      const claimed = await api.invokeCapability<{ args: Record<string, unknown> } | null>({
        capability: 'claimSetupRequest',
        args: [requestId, ownerId],
        sessionId,
      });
      if (!claimed.value) return;
      const assertActive = async () => {
        const active = await api.invokeCapability<boolean>({
          capability: 'isSetupRequestActive',
          args: [requestId, ownerId],
          sessionId,
        });
        if (!active.value) throw new Error('Setup request was cancelled or expired; no further changes will be made.');
      };
      let receipt: { result?: unknown; error?: string };
      try {
        const result = await executeSetupDesktopAction(
          claimed.value.args,
          api,
          desktopSetupPreferences(api, assertActive),
          sessionId,
          assertActive
        );
        window.dispatchEvent(new Event('mixdog:built-in-features-changed'));
        window.dispatchEvent(new Event('mixdog:voice-runtime-changed'));
        receipt = { result };
      } catch (error) {
        receipt = { error: error instanceof Error ? error.message : String(error) };
      }
      await api.invokeCapability({
        capability: 'completeSetupRequest',
        args: [requestId, ownerId, receipt],
        sessionId,
      });
    })().catch((error) => console.error('Desktop setup receipt failed', error));
  };
  const handle = useRef<(request: SetupUiRequest, sessionId: string | null | undefined) => void>(() => {});
  handle.current = (request, sessionId) => {
    // A conversation's request stays in each frame of it until settled: it is claimed once.
    if (!request?.id || !sessionId || seen.current.has(request.id)) return;
    seen.current.add(request.id);
    if (seen.current.size > 128) {
      const [oldest] = seen.current;
      seen.current.delete(oldest);
    }
    claim.current(request.id, sessionId);
  };
  // biome-ignore lint/correctness/useExhaustiveDependencies: api is a re-run trigger (a new host connection re-handles the request); handle reads it through the ref
  useEffect(() => handle.current(request, sessionId), [api, request, sessionId]);
  useEffect(
    () =>
      subscribeSessionLanes?.(({ sessionId: laneSessionId, snapshot }) =>
        handle.current((snapshot as { setupUiRequest?: SetupUiRequest } | null)?.setupUiRequest, laneSessionId)
      ),
    [subscribeSessionLanes]
  );
  // A status read of the host's own state is told to every window, whatever conversation it shows. Each telling is an offer:
  // the core offers a read again when the window that claimed it closed.
  useEffect(() => api.subscribeSetupHostRequests?.((requestId) => claim.current(requestId, undefined)), [api]);
}
