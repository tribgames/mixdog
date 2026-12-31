import { memo, useCallback, type ReactNode, type RefObject } from 'react';
import { ComposerRouteLabel, useRouteLabelParts } from './composer-route-label';
import type { ComposerStyle } from './composer-style-preference';
import { useStableCallback } from './use-stable-callback';
import type { ComposerProps } from './Composer';
import { ComposerAddMenu } from './ComposerAddMenu';
import type { RoomMemberLabel } from './agent-room-parts';
import { ComposerGoalDialog } from './ComposerGoalDialog';
import { ModelSelector } from './model-controls';
import { persistAgentChatRoute } from './agent-chat-route';
import { showLocalizedErrorToast } from './notifications';
import { DictationButton, DictationDiscard, SendButton } from './composer-surfaces';
import { ReadoutLayoutContext } from './composer-usage-readout';
import { useConnectionLink } from './connection-link-store';
import { t } from './i18n';
import type { useComposerDictation } from './use-composer-dictation';
import type { useComposerSkill } from './composer-skill';
import type { useComposerPalettes } from './use-composer-palettes';

type ModelProps = Pick<
  ComposerProps,
  | 'provider'
  | 'model'
  | 'effort'
  | 'turnEffort'
  | 'fast'
  | 'fastCapable'
  | 'effortAuto'
  | 'modelParameters'
  | 'contextPercent'
  | 'contextTokens'
  | 'sessionId'
  | 'invokeResult'
  | 'applySnapshot'
  | 'onOpenSettings'
  | 'onDraftModelSelection'
  | 'onRoutePreferenceApplied'
  | 'sessionChoices'
>;

export type ComposerModelControlProps = ModelProps & {
  modelAside: ComposerProps['modelAside'];
  agentMode?: boolean;
  transitioning: boolean;
  commandBusy: boolean;
  paneActive: boolean;
  /** The edge the model sheet lines up with: 'end' at the line's right end. */
  sheetAlign?: 'start' | 'end';
};

/** A server window whose models run with the server's own logins says so
 *  beside the model name: its sessions use none of this PC's accounts. */
export function ServerAccountBadge() {
  const link = useConnectionLink();
  if (link?.modelLogin !== 'server') return null;
  return <span className="composer-server-account">{t('Server account')}</span>;
}

/** In an agent chat every route change also lands on the agent itself
 *  (agent-chat-route.ts), so the chip and the agent's profile pane stay one
 *  setting: the route-applied callback a model picker of `sessionId` takes. */
export function useAgentChatRouteApplied(
  onRoutePreferenceApplied: ModelProps['onRoutePreferenceApplied'],
  sessionId: string | undefined,
  agentMode: boolean
): ModelProps['onRoutePreferenceApplied'] {
  const applyAgentRoute = useCallback<NonNullable<ModelProps['onRoutePreferenceApplied']>>(
    (selection, options) => {
      onRoutePreferenceApplied?.(selection, { ...options, agentChat: true });
      persistAgentChatRoute(String(sessionId || ''), selection).catch((reason) => showLocalizedErrorToast(reason));
    },
    [onRoutePreferenceApplied, sessionId]
  );
  return agentMode ? applyAgentRoute : onRoutePreferenceApplied;
}

/** The model picker with the conversation's own wiring. */
export function ComposerModelPicker({
  agentMode = false,
  transitioning,
  commandBusy,
  paneActive,
  onRoutePreferenceApplied,
  ...modelProps
}: Omit<ComposerModelControlProps, 'modelAside'>) {
  const routeApplied = useAgentChatRouteApplied(onRoutePreferenceApplied, modelProps.sessionId, agentMode);
  return (
    <ModelSelector
      {...modelProps}
      // Model writes are queued by the session API. A preceding write must
      // not disable the next selection while its acknowledgement travels.
      modelDisabled={transitioning}
      answersModelPickerRequests={paneActive}
      tuningDisabled={commandBusy || transitioning}
      onRoutePreferenceApplied={routeApplied}
    />
  );
}

/** The model picker and the context gauge beside it in the card of a phone's own look. */
export const ComposerModelControls = memo(function ComposerModelControls({
  modelAside,
  ...pickerProps
}: ComposerModelControlProps) {
  return (
    <span className="composer-model-line-controls">
      <ServerAccountBadge />
      <ComposerModelPicker {...pickerProps} />
      {modelAside && <span className="composer-model-aside">{modelAside}</span>}
    </span>
  );
});

/** The slim line under the composer in a phone's own look: the usage readout alone, centred, or in the "detail" style the
 *  readout at the left and the route label at the right end; the "simple" style shows neither, so it has no line. A
 *  layout the user arranged has a zone there (ComposerZone). */
export const ComposerModelLine = memo(function ComposerModelLine({
  style,
  usageReadout,
  sessionChoices,
  room = false,
}: Pick<ComposerModelControlProps, 'sessionChoices'> & {
  style: ComposerStyle;
  usageReadout?: ReactNode;
  /** A group room: its line holds the readout and no route. */
  room?: boolean;
}) {
  const route = useRouteLabelParts(sessionChoices, style === 'detail');
  const lead = style === 'simple' ? null : usageReadout;
  if (room ? !lead : style === 'simple') return null;
  return (
    <div className="composer-model-line" data-card={room ? undefined : style}>
      <ReadoutLayoutContext.Provider value={`${style}:${route ? 1 : 0}:${room ? 1 : 0}`}>
        {lead}
      </ReadoutLayoutContext.Provider>
      {!room && route && <ComposerRouteLabel parts={route} choices={sessionChoices} />}
    </div>
  );
});

/** The composer card's bottom row: attach/skill/goal menu, dictation and the
 *  send/stop disc. */
export function ComposerFooter({
  fileInput,
  onFilesChosen,
  textarea,
  paletteAnchor,
  recoveryScope,
  projectScope,
  goalDialogOpen,
  setGoalDialogOpen,
  addMenuRequest,
  roomMembers = null,
  onAskMember,
  goalDisabled,
  executeSlash,
  startGoal,
  transitioning,
  locked,
  paneActive,
  hasConversation,
  submitting,
  skillSelection,
  mention,
  dictation,
  stopOnly,
  voiceSend,
  sendable,
  laterOffered = false,
  menuOffered = true,
  onSendLater,
  onStop,
  agentMode = false,
  sessionId,
  onOpenSettings,
  modelControls = null,
}: Pick<ModelProps, 'sessionId' | 'onOpenSettings'> & {
  /** A turn runs and the draft can go after it: the disc's menu (a long press, right-click or the menu key) offers
   *  both ways, and Ctrl+Enter sends this one message after the turn. */
  laterOffered?: boolean;
  /** The draft can be held (not a slash command): the disc offers its menu. */
  menuOffered?: boolean;
  onSendLater?(): void;
  /** What the card's bottom row carries right after the +: the model picker
   *  and gauge of a phone's own look, or what the layout puts inside the field. */
  modelControls?: ReactNode;
  /** Agent mode: no model or effort controls (the agent's profile sets them);
   *  the + menu keeps attachments and, in a room, "Call an agent". */
  agentMode?: boolean;
  fileInput: RefObject<HTMLInputElement | null>;
  onFilesChosen: (files: FileList) => void;
  textarea: RefObject<HTMLTextAreaElement | null>;
  paletteAnchor: RefObject<HTMLFormElement | null>;
  recoveryScope: string;
  /** A new-task draft's selected Project: its skills are read for it. */
  projectScope: string;
  goalDialogOpen: boolean;
  setGoalDialogOpen: (open: boolean) => void;
  /** Bumped by /skills to open the add menu. */
  addMenuRequest: number;
  /** A group room's members: the add menu offers "Call an agent". */
  roomMembers?: RoomMemberLabel[] | null;
  onAskMember?: (agentId: string) => void;
  goalDisabled: boolean;
  executeSlash: (command: string) => Promise<boolean>;
  /** The goal dialog's Start: the `/goal` command, run once the session's lane has landed. */
  startGoal: (command: string) => Promise<boolean>;
  transitioning: boolean;
  /** The draft takes nothing: neither the + menu nor the mic opens. */
  locked: boolean;
  paneActive: boolean;
  hasConversation: boolean;
  submitting: boolean;
  skillSelection: ReturnType<typeof useComposerSkill>;
  mention: ReturnType<typeof useComposerPalettes>['mention'];
  dictation: ReturnType<typeof useComposerDictation>;
  stopOnly: boolean;
  voiceSend: boolean;
  /** The draft or attachments hold something to send, or visualize pins or
   *  picks are queued. The footer takes this derived flag, never the draft,
   *  so typing does not re-render the controls it carries. */
  sendable: boolean;
  onStop: () => void;
}) {
  // The memoized controls below get fixed callback identities that run the
  // latest props, so a keystroke's re-render of this row skips them.
  const attach = useStableCallback(() => fileInput.current?.click());
  const pickSkill = useStableCallback((name: string) => {
    skillSelection.select(name);
    mention.setDismissed(mention.signature);
    queueMicrotask(() => textarea.current?.focus());
  });
  const askMember = useStableCallback((agentId: string) => onAskMember?.(agentId));
  const runSlash = useStableCallback((command: string) => executeSlash(command));
  const openSkillSettings = useStableCallback(() => onOpenSettings('skills'));
  const stop = useStableCallback(() => onStop());
  const stopDictationAndSend = useStableCallback(() => void dictation.stopDictationAndSend());
  const discardDictation = useStableCallback(() => dictation.cancelDictation());
  const sendLater = useStableCallback(() => onSendLater?.());
  const sendButton = (
    <SendButton
      stopOnly={stopOnly}
      voiceSend={voiceSend}
      laterOffered={laterOffered && Boolean(onSendLater)}
      menuOffered={menuOffered}
      onSendLater={sendLater}
      field={textarea}
      submitting={submitting}
      transitioning={transitioning}
      hasConversation={hasConversation}
      dictationState={dictation.dictationState}
      sendable={sendable}
      onStop={stop}
      onStopDictationAndSend={stopDictationAndSend}
      levelRef={dictation.dictationLevelRef}
    />
  );
  return (
    <div className="composer-footer">
      <input
        ref={fileInput}
        type="file"
        hidden
        multiple
        onChange={(event) => {
          if (event.currentTarget.files) onFilesChosen(event.currentTarget.files);
          event.currentTarget.value = '';
        }}
      />
      {goalDialogOpen && (
        <ComposerGoalDialog
          anchor={textarea}
          disabled={goalDisabled}
          onStart={startGoal}
          onClose={() => setGoalDialogOpen(false)}
          returnFocus={() => textarea.current?.focus()}
        />
      )}
      <ComposerAddMenu
        key={recoveryScope}
        anchor={paletteAnchor}
        sessionId={sessionId}
        projectPath={projectScope}
        disabled={transitioning || locked || !paneActive}
        goalDisabled={goalDisabled}
        openRequest={addMenuRequest}
        roomMembers={roomMembers}
        onAskMember={onAskMember && askMember}
        onAttach={attach}
        onSkill={pickSkill}
        onGoal={runSlash}
        onMore={openSkillSettings}
        simple={agentMode}
      />
      {modelControls}
      {dictation.dictationAvailable && dictation.dictationState !== 'idle' && (
        <DictationDiscard onDiscard={discardDictation} />
      )}
      <span className="composer-primary-actions">
        {dictation.dictationAvailable && (
          <DictationButton
            state={dictation.dictationState}
            error={dictation.dictationError}
            disabled={transitioning || locked || dictation.dictationState === 'transcribing'}
            onToggle={() => void dictation.toggleDictation()}
            onTouchDown={dictation.touchDictation}
            onTouchCancel={dictation.releaseTouch}
          />
        )}
        {sendButton}
      </span>
    </div>
  );
}
