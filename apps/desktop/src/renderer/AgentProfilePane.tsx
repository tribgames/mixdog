import { emptyStateHost } from './empty-state-host';
import { ChevronDown, ChevronRight, Power, RotateCcw, Star, Trash2 } from 'lucide-react';
import { type FormEvent, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  MIXY_AGENT_ID,
  agentIdOfHomeSession,
} from '../shared/core-src/runtime/agent/orchestrator/session/agent-home.mjs';
import {
  type AgentAvatarValue,
  agentAvatar,
  AGENT_AVATAR_STATES,
  type AgentAvatarState,
  MIXY_AVATAR,
  defaultAgentAvatar,
  mascotLook,
} from '../shared/core-src/runtime/shared/agent-avatar.mjs';
import type { DesktopApi, DesktopModelOption, DesktopModelSelection } from '../shared/contract';
import { effortAutoField } from './route-auto-effort';
import {
  AgentAvatar,
  MascotAvatar,
  type MascotAvatarValue,
  isSignatureDefault,
  useAgentAvatarImages,
} from './agent-avatar';
import type { AvatarStateUpload } from './agent-avatar-image';
import {
  AgentAvatarChooser,
  AgentAvatarSegments,
  type AvatarStatesDraft,
  AvatarDraftPreview,
  customAvatarDraft,
  customAvatarPayload,
} from './agent-face-editor';
import { useDeletedBotSession } from './agent-chat-mode';
import { ChangedElsewhere } from './changed-elsewhere';
import { AgentInstructionEditors } from './agent-instruction-editors';
import { ConnectorSwitchList, prefetchConnectorSwitches } from './connector-switches';
import { AlwaysAllowedList, prefetchAlwaysAllowed } from './agent-always-allowed';
import { HeartbeatSwitch } from './agent-heartbeat-switch';
import { createKeyedReadCache } from './keyed-read-cache';
import { type AgentActionsApi, deleteAgent, resetConversation, setAgentOn } from './agent-profile-actions';
import { subscribeAgentRouteChange } from './agent-chat-route';
import { usePublishDockPanelActions } from './dock-panel-actions';
import type { DockAction } from './pane-dock-chrome';
import { EMPTY_SNAPSHOT, type RecordValue } from './desktop-types';
import { draftModelSelectionFromSnapshot } from './draft-pane-prefs-store';
import { caughtNotice, ErrorNotice, errorMessageText, type ScreenNotice, screenNoticeProps } from './ErrorNotice';
import { t } from './i18n';
import { InitialSurface } from './InitialSurface';
import { RouteChainEditor, routeChainComplete, routeWithEditedFallbacks } from './RouteChainEditor';
import { customProviderDisplayNames, filterConfiguredModels } from './model-catalog';
import { normalizeModelOptions } from './provider-display';
import { record } from './record-utils';
import { defaultSessionLaneStore } from './session-lane-store';
import { announceSetupChange, subscribeSetupChanges } from './setup-change-refresh';
import {
  invalidateSidebarReferenceForMutation,
  loadSidebarReferences,
  useSidebarReferences,
} from './sidebar-reference-cache';
import { agentBodyFromBrief } from './workflow-dialogs';
import { MIXY_DEFAULT_NAME, publishMixyStatus } from './mixy-identity';
import { Field } from './ui/field';
import { TextField } from './ui/fields';
import { Button } from './ui/primitives';
import { useUnsentInput } from './use-unsent-input';

export type AgentProfileApi = AgentActionsApi & Partial<Pick<DesktopApi, 'invokeCapability' | 'setModelRoute'>>;

const MODEL_REFERENCE_KEYS = ['quickProviderModels', 'providerSetup'] as const;
const EMPTY_ROUTE: DesktopModelSelection = { provider: '', model: '' };
const MIXY_INSTRUCTION_ID = 'mixy';

/** The loaded profile the form starts from and compares against. */
export interface AgentProfile {
  name: string;
  description: string;
  avatar: AgentAvatarValue;
  route: DesktopModelSelection;
  persona: string;
  body: string;
  /** Mixy's shipped MIXY.md text; 기본값 puts it in the draft, and applying it drops the saved override. */
  bodyDefault?: string;
  disabled: boolean;
  /** The stored files' revision; a save sends it back (agents only). */
  revision: string;
}

/** A save refused because the stored agent changed since it was loaded. */
function isAgentDefinitionConflict(reason: unknown): boolean {
  const code = (reason as { code?: unknown } | null)?.code;
  return code === 'AGENT_DEFINITION_CONFLICT' || /AGENT_DEFINITION_CONFLICT/.test(errorMessageText(reason));
}

/** The editor-relevant fields of a stored route, with its fallback models. */
function routeSelection(value: unknown, leaf = false): DesktopModelSelection {
  const route = record(Array.isArray(value) ? value[0] : value);
  const provider = String(route.provider || '');
  const model = String(route.model || '');
  if (!provider || !model) return EMPTY_ROUTE;
  const fallbacks = !leaf && Array.isArray(route.fallbacks) ? route.fallbacks : [];
  return {
    ...(fallbacks.length ? { fallbacks: fallbacks.map((entry) => routeSelection(entry, true)) } : {}),
    provider,
    model,
    ...(typeof route.effort === 'string' && route.effort ? { effort: route.effort } : {}),
    ...(typeof route.fast === 'boolean' ? { fast: route.fast } : {}),
    ...effortAutoField(route.effortAuto, true),
    ...(typeof route.contextPercent === 'number' ? { contextPercent: route.contextPercent } : {}),
    ...(typeof route.contextTokens === 'number' ? { contextTokens: route.contextTokens } : {}),
    ...(route.modelParameters && typeof route.modelParameters === 'object'
      ? { modelParameters: route.modelParameters as Record<string, string> }
      : {}),
  };
}

const sameRoute = (left: DesktopModelSelection, right: DesktopModelSelection) =>
  JSON.stringify(routeSelection(left)) === JSON.stringify(routeSelection(right));

const profileCache = createKeyedReadCache<AgentProfile>();

/** Loads `sessionId`'s profile, its connector switches and always-allowed
 *  rows, and the shared model/routine data into the caches before the panel
 *  opens (the bot tab turning active calls this), so the panel paints complete
 *  in its first frame. */
export async function prefetchAgentProfile(api: AgentProfileApi | undefined, sessionId: string): Promise<void> {
  const agentId = agentIdOfHomeSession(sessionId);
  if (!agentId || !api?.invokeCapability) return;
  await Promise.all([
    profileCache.load(sessionId, () => loadProfile(api, agentId, sessionId)).catch(() => undefined),
    loadSidebarReferences(api, [...MODEL_REFERENCE_KEYS, 'channelSetup']),
    prefetchConnectorSwitches(api, 'agent', agentId).catch(() => undefined),
    prefetchAlwaysAllowed(api, agentId).catch(() => undefined),
  ]);
}

async function loadProfile(api: AgentProfileApi | undefined, agentId: string, sessionId: string) {
  if (agentId === MIXY_AGENT_ID) {
    const [persona, body, status, instruction] = await Promise.all([
      api?.invokeCapability?.<string>({ capability: 'getLeadPersona', args: [] }),
      api?.invokeCapability?.<string>({ capability: 'getLeadAgentBody', args: [] }),
      api?.invokeCapability?.<RecordValue>({ capability: 'getLeadStatus', args: [] }),
      api?.invokeCapability?.<RecordValue>({ capability: 'getInstructionFile', args: ['role', MIXY_INSTRUCTION_ID] }),
    ]);
    const lead = record(status?.value);
    const leadFallbacks = routeSelection(lead.route).fallbacks;
    const instructionFile = record(instruction?.value);
    return {
      name: String(lead.name || '') || MIXY_DEFAULT_NAME,
      description: t('Primary assistant'),
      avatar: agentAvatar(MIXY_AGENT_ID, lead.avatar ?? null),
      // What the Lead actually runs on: its thread's own route, with the
      // fallback models of Mixy's own route (bots/mixy).
      route: {
        ...(draftModelSelectionFromSnapshot(defaultSessionLaneStore.get(sessionId) ?? EMPTY_SNAPSHOT) ?? EMPTY_ROUTE),
        ...(leadFallbacks ? { fallbacks: leadFallbacks } : {}),
      },
      persona: String(persona?.value || ''),
      // Effective rules/bot-mode/MIXY.md text (user override over shipped default).
      body: typeof body?.value === 'string' ? body.value : String(instructionFile.body || ''),
      ...(typeof instructionFile.defaultBody === 'string' ? { bodyDefault: instructionFile.defaultBody } : {}),
      disabled: false,
      revision: '',
    } satisfies AgentProfile;
  }
  const result = await api?.invokeCapability?.<RecordValue>({ capability: 'getAgentDefinition', args: [agentId] });
  const value = record(result?.value);
  return {
    name: String(value.name || agentId),
    description: String(value.description || ''),
    avatar: agentAvatar(agentId, value.avatar),
    route: routeSelection(value.route),
    persona: String(value.persona || ''),
    body: String(value.body || ''),
    disabled: value.disabled === true,
    revision: String(value.revision || ''),
  } satisfies AgentProfile;
}

export function AgentProfileForm({
  agentId,
  profile,
  models,
  providerNames,
  busy,
  error,
  conflict = false,
  deleted = false,
  prepareImage,
  onReload,
  edited,
  onSave,
}: {
  agentId: string;
  profile: AgentProfile;
  models: DesktopModelOption[];
  /** Custom provider names from the provider setup, as the composer picker shows them. */
  providerNames?: Record<string, string>;
  busy: boolean;
  error: ScreenNotice;
  /** The stored agent changed elsewhere since this load. */
  conflict?: boolean;
  /** Deleted elsewhere: the edits stay to be read, with nothing to save them to. */
  deleted?: boolean;
  /** Turns a picked file into a state upload (tests stub it). */
  prepareImage?(file: File): Promise<AvatarStateUpload>;
  /** Discard these edits and load the stored profile again. */
  onReload?(): void;
  /** Told whether the form holds edits. */
  edited?: { current: boolean };
  /** `changes` carries only what differs from `profile`. */
  onSave(changes: RecordValue): void;
}) {
  const mixy = agentId === MIXY_AGENT_ID;
  const loadedMascot = profile.avatar.kind === 'mascot' ? profile.avatar : defaultAgentAvatar(agentId);
  const [name, setName] = useState(profile.name);
  const [description, setDescription] = useState(profile.description);
  const [route, setRoute] = useState(profile.route);
  const [persona, setPersona] = useState(profile.persona);
  const [body, setBody] = useState(profile.body);
  const loadedKind = profile.avatar.kind === 'mascot' ? 'mascot' : 'image';
  // 외형 is folded until opened; the pick stays in state either way.
  const [lookOpen, setLookOpen] = useState(false);
  const [avatarKind, setAvatarKind] = useState<'mascot' | 'image'>(loadedKind);
  const [mascot, setMascot] = useState<MascotAvatarValue>(loadedMascot);
  const saved = useMemo(() => customAvatarDraft(profile.avatar), [profile.avatar]);
  const [draft, setDraft] = useState<AvatarStatesDraft>(saved);
  const [previewState, setPreviewState] = useState<AgentAvatarState>('idle');
  const images = useAgentAvatarImages(agentId, profile.avatar);
  const custom = avatarKind === 'image';
  const draftChanged = AGENT_AVATAR_STATES.some((state) => draft[state] !== saved[state]);
  const avatarChanged = custom
    ? loadedKind === 'mascot' || draftChanged
    : loadedKind !== 'mascot' || mascotLook(mascot) !== mascotLook(loadedMascot) || mascot.color !== loadedMascot.color;
  // Mixy's own look (기본 Mixy 모습) is its default: saved as no avatar.
  let avatarChange: RecordValue | null = isSignatureDefault(mascot) ? null : { ...mascot };
  if (custom) avatarChange = customAvatarPayload(draft);
  const changes: RecordValue = {
    ...(name.trim() !== profile.name ? { name: name.trim() } : {}),
    ...(!mixy && description.trim() !== profile.description ? { description: description.trim() } : {}),
    ...(avatarChanged ? { avatar: avatarChange } : {}),
    ...(!sameRoute(route, profile.route) && routeChainComplete(route as unknown as RecordValue) ? { route } : {}),
    ...(persona.trim() !== profile.persona.trim() ? { persona: persona.trim() } : {}),
    ...(body.trim() !== profile.body.trim() ? { body: body.trim() } : {}),
  };
  const dirty = Object.keys(changes).length > 0;
  useUnsentInput(() => dirty);
  // 내 이미지 needs its idle image.
  const ready = dirty && Boolean(name.trim()) && !(custom && !draft.idle);
  useLayoutEffect(() => {
    if (!edited) return undefined;
    edited.current = dirty;
    return () => {
      edited.current = false;
    };
  }, [edited, dirty]);
  const reset = () => {
    if (conflict) onReload?.();
    setName(profile.name);
    setDescription(profile.description);
    setRoute(profile.route);
    setPersona(profile.persona);
    setBody(profile.body);
    setAvatarKind(loadedKind);
    setMascot(loadedMascot);
    setDraft(saved);
    setPreviewState('idle');
  };
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (ready && !busy && !deleted) onSave(changes);
  };
  let preview = <AgentAvatar agentId={agentId} avatar={profile.avatar} className="agent-profile-avatar" />;
  if (custom && draft.idle) {
    preview = (
      <AvatarDraftPreview draft={draft} images={images} state={previewState} className="agent-profile-avatar" />
    );
  } else if (!custom) preview = <MascotAvatar avatar={mascot} className="agent-profile-avatar" />;
  return (
    <form className="agent-profile-form" onSubmit={submit}>
      <div className="agent-profile-hero">
        <span className="agent-profile-face">
          {preview}
          {mixy && (
            <span className="agent-contact-badge" title={t('Representative bot')}>
              <Star size={10} fill="currentColor" strokeWidth={0} aria-hidden="true" />
            </span>
          )}
        </span>
        <b className="agent-profile-name">{profile.name}</b>
        {profile.description && <p className="agent-profile-description">{profile.description}</p>}
      </div>
      <section className="agent-create-section">
        <div>
          <Button
            variant="quiet"
            size="sm"
            icon={
              lookOpen ? <ChevronDown size={14} aria-hidden="true" /> : <ChevronRight size={14} aria-hidden="true" />
            }
            aria-expanded={lookOpen}
            onClick={() => setLookOpen((open) => !open)}
          >
            {t('Appearance')}
          </Button>
        </div>
        {lookOpen && (
          <div className="agent-profile-face-editor">
            <AgentAvatarSegments custom={custom} disabled={busy} onKind={setAvatarKind} />
            <AgentAvatarChooser
              custom={custom}
              avatar={mascot}
              signature={mixy ? MIXY_AVATAR : undefined}
              disabled={busy}
              prepare={prepareImage}
              draft={draft}
              saved={saved}
              images={images}
              previewState={previewState}
              onPreviewState={setPreviewState}
              onAvatar={setMascot}
              onDraft={setDraft}
              onKind={setAvatarKind}
            />
          </div>
        )}
      </section>
      <section className="agent-create-section">
        <Field label={t('Name')}>
          <TextField size="sm" name="agent-name" value={name} maxLength={64} disabled={busy} onChange={setName} />
        </Field>
        {/* The same model + fallback chain editor the agent and Lead dialogs use. */}
        <RouteChainEditor
          size="sm"
          label={t('Model')}
          models={models}
          providerNames={providerNames}
          route={route as unknown as RecordValue}
          disabled={busy}
          composerParity
          onChange={(next) => setRoute(next as unknown as DesktopModelSelection)}
        />
        {!mixy && (
          <Field label={t('What it does')}>
            <TextField
              size="sm"
              name="agent-description"
              value={description}
              placeholder={t('e.g. Sum up new issues and PRs every morning')}
              maxLength={160}
              disabled={busy}
              onChange={setDescription}
            />
          </Field>
        )}
      </section>
      <section className="agent-create-section">
        <AgentInstructionEditors
          size="sm"
          persona={persona}
          body={body}
          disabled={busy}
          mixy={mixy}
          onPersona={setPersona}
          onBody={setBody}
          onResetBody={
            mixy && profile.bodyDefault !== undefined && body.trim() !== profile.bodyDefault.trim()
              ? () => setBody(profile.bodyDefault ?? '')
              : undefined
          }
        />
      </section>
      {deleted ? (
        <p className="changed-elsewhere" role="alert">
          {t('This bot was deleted.')}
        </p>
      ) : (
        conflict && <ChangedElsewhere busy={busy} onReload={onReload} />
      )}
      {dirty && (
        <footer className="agent-profile-footer">
          {error && <ErrorNotice {...screenNoticeProps(error)} />}
          {/* The agent's threads rebuild their prompt for their next turn. */}
          <span className="agent-profile-footer-note">{t('Applies from the next message.')}</span>
          <Button variant="quiet" size="sm" disabled={busy} onClick={reset}>
            {t('Cancel')}
          </Button>
          <Button variant="primary" size="sm" type="submit" disabled={busy || deleted || !ready}>
            {t('Apply')}
          </Button>
        </footer>
      )}
    </form>
  );
}

/** Mixy's profile is split across her own capabilities: route, persona, instructions, identity. */
async function saveMixyProfile(api: AgentProfileApi | undefined, sessionId: string, changes: RecordValue) {
  const route = changes.route as DesktopModelSelection | undefined;
  if (route) {
    // Mixy's own route (never the Lead's), then this thread from its next turn.
    await api?.invokeCapability?.({ capability: 'setAgentRoute', args: [MIXY_AGENT_ID, route] });
    await api?.setModelRoute?.(route, sessionId);
  }
  if (typeof changes.persona === 'string')
    await api?.invokeCapability?.({ capability: 'saveLeadPersona', args: [changes.persona] });
  if (typeof changes.body === 'string') {
    await api?.invokeCapability?.({ capability: 'saveLeadAgentBody', args: [changes.body] });
    announceSetupChange('settings_changed');
  }
  if ('name' in changes || 'avatar' in changes) {
    const identity = await api?.invokeCapability?.({
      capability: 'saveLeadIdentity',
      args: [
        {
          ...('name' in changes ? { name: changes.name } : {}),
          ...('avatar' in changes ? { avatar: changes.avatar } : {}),
        },
      ],
    });
    // Every surface naming or drawing Mixy follows (mixy-identity.ts).
    publishMixyStatus(identity?.value);
  }
}

/** An agent's saved definition, refused when it changed elsewhere since `profile` was loaded. */
async function saveAgentProfile(
  api: AgentProfileApi | undefined,
  agentId: string,
  sessionId: string,
  profile: AgentProfile,
  changes: RecordValue
) {
  const name = String(changes.name ?? profile.name);
  const description = String(changes.description ?? profile.description);
  const { route, body, ...rest } = changes;
  const keptOff = profile.disabled ? { disabled: true } : {};
  await api?.invokeCapability?.({
    capability: 'saveAgentDefinition',
    args: [
      {
        id: agentId,
        // Refused if the agent changed elsewhere since this load.
        expectedRevision: profile.revision,
        name,
        description,
        ...rest,
        // A model change on an agent that is off keeps it off.
        ...(route ? { route: { ...(route as RecordValue), ...keptOff } } : {}),
        body: String(body ?? profile.body).trim() || agentBodyFromBrief(name, description),
      },
    ],
  });
  invalidateSidebarReferenceForMutation('saveAgentDefinition');
  // This thread from its next turn, as for Mixy: the chat's model chip shows it.
  if (route) await api?.setModelRoute?.(route as DesktopModelSelection, sessionId);
}

export function AgentProfilePane({
  sessionId,
  active,
  api = window.mixdogDesktop,
  confirm,
  models: givenModels,
  leafId,
  shown = true,
}: {
  sessionId: string;
  active: boolean;
  /** False while the panel's other tab is in front: the data stays loaded
   *  and the form mounted, only the dock header actions are withheld. */
  shown?: boolean;
  /** The pane whose dock header carries this panel's ⋯ actions. */
  leafId?: string;
  api?: AgentProfileApi;
  confirm?(message: string): boolean;
  /** The model catalog; read from the shared reference cache when absent. */
  models?: DesktopModelOption[];
}) {
  const agentId = agentIdOfHomeSession(sessionId);
  const mixy = agentId === MIXY_AGENT_ID;
  const { values } = useSidebarReferences(api, MODEL_REFERENCE_KEYS, active && !givenModels);
  const cachedModels = useMemo(
    () => filterConfiguredModels(normalizeModelOptions(values.quickProviderModels), values.providerSetup),
    [values.quickProviderModels, values.providerSetup]
  );
  const models = givenModels ?? cachedModels;
  const providerNames = useMemo(() => customProviderDisplayNames(values.providerSetup), [values.providerSetup]);
  // `profile` with the session it belongs to and the count of loads that
  // produced it: the form restarts from each newly loaded profile, never from
  // a stale one mid-reload.
  const [loaded, setLoaded] = useState<{ sessionId: string; profile: AgentProfile; count: number } | null>(() => {
    const cached = profileCache.peek(sessionId);
    return cached ? { sessionId, profile: cached, count: 1 } : null;
  });
  const [reloads, setReloads] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ScreenNotice>('');
  // A save refused because the agent changed elsewhere: the edits stay.
  const [conflict, setConflict] = useState(false);
  const [deletedHere, setDeleted] = useState(false);
  const restartForm = useRef(false);
  const changedElsewhere = useRef(false);
  const edited = useRef(false);
  // The panel moved to another bot: it stays mounted (no blank frame, no lost
  // scroll). A cached profile shows in this same render; without one the
  // previous bot's page stays, inert, until the new one is read.
  const [shownSession, setShownSession] = useState(sessionId);
  if (shownSession !== sessionId) {
    setShownSession(sessionId);
    const cached = profileCache.peek(sessionId);
    if (cached) setLoaded((current) => ({ sessionId, profile: cached, count: (current?.count ?? 0) + 1 }));
    setBusy(false);
    setError('');
    setConflict(false);
    setDeleted(false);
    restartForm.current = false;
  }
  // A save or an action ending after a switch belongs to the bot it began for.
  const currentSession = useRef(sessionId);
  useLayoutEffect(() => {
    currentSession.current = sessionId;
  }, [sessionId]);
  const profileCurrent = useRef(loaded);
  useLayoutEffect(() => {
    profileCurrent.current = loaded;
  }, [loaded]);
  const stale = loaded !== null && loaded.sessionId !== sessionId;
  const profile = loaded && !stale ? loaded.profile : null;
  // Deleted here, or anywhere else (the host marks its chat): never a load error.
  const deleted = useDeletedBotSession(sessionId) || deletedHere;
  const reload = useCallback(() => {
    restartForm.current = true;
    setConflict(false);
    setError('');
    setReloads((value) => value + 1);
  }, []);
  // After a change: this bot's page restarts; a bot switched away from has its
  // cached page read again, so returning to it shows the change at once.
  const changed = useCallback(
    (started: string) => {
      if (currentSession.current === started) reload();
      else
        void profileCache
          .refresh(started, () => loadProfile(api, agentIdOfHomeSession(started), started))
          .catch(() => undefined);
    },
    [api, reload]
  );
  // The chat's model chip changed this agent's route: show it here too.
  useEffect(
    () =>
      subscribeAgentRouteChange((changed) => {
        if (changed === agentId) reload();
      }),
    [agentId, reload]
  );
  // Another client may have changed this bot; one heard while busy here is read once that ends.
  useEffect(() => {
    if (!active) return undefined;
    return subscribeSetupChanges(() => {
      changedElsewhere.current = true;
      if (!busy) setReloads((value) => value + 1);
    });
  }, [active, busy]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `reloads` re-reads after a save or an action
  useEffect(() => {
    // Loads on mount even while the panel is closed, so opening it is warm.
    if (!agentId || deleted) return undefined;
    let live = true;
    // An activation shares a read in flight (the bot tab's warm-up); an
    // asked-for reload (after a save or an action) reads anew after it.
    const reader = () => loadProfile(api, agentId, sessionId);
    const anew = restartForm.current || changedElsewhere.current;
    changedElsewhere.current = false;
    (anew ? profileCache.refresh(sessionId, reader) : profileCache.load(sessionId, reader))
      .then((next) => {
        if (!live) return;
        // An unchanged silent revalidation keeps the form (and any edits in
        // it); so does one that changed elsewhere, told as a conflict; an
        // asked-for reload (reload()) always restarts it.
        const restart = restartForm.current;
        restartForm.current = false;
        const current = profileCurrent.current;
        const same = current?.sessionId === sessionId;
        const unchanged = same && JSON.stringify(current.profile) === JSON.stringify(next);
        const conflicts = !restart && same && !unchanged && edited.current;
        setConflict(conflicts);
        if (conflicts || (unchanged && !restart)) return;
        setLoaded((last) => ({ sessionId, profile: next, count: (last?.count ?? 0) + 1 }));
      })
      .catch((reason) => {
        if (live) setError(caughtNotice(reason, t("Couldn't load this profile.")));
      });
    return () => {
      live = false;
    };
  }, [active, agentId, api, sessionId, reloads, deleted]);
  // After the effect above: this client's own save has read the change already.
  useEffect(() => {
    if (active && !busy && changedElsewhere.current) setReloads((value) => value + 1);
  }, [active, busy]);
  const save = async (edited: RecordValue) => {
    if (!profile) return;
    const changes = edited.route
      ? {
          ...edited,
          route: routeWithEditedFallbacks(
            edited.route as unknown as RecordValue,
            profile.route as unknown as RecordValue
          ),
        }
      : edited;
    const started = sessionId;
    setBusy(true);
    setError('');
    setConflict(false);
    try {
      if (mixy) await saveMixyProfile(api, sessionId, changes);
      else await saveAgentProfile(api, agentId, sessionId, profile, changes);
      changed(started);
    } catch (reason) {
      if (currentSession.current !== started) return;
      if (isAgentDefinitionConflict(reason)) setConflict(true);
      else setError(caughtNotice(reason, t("Couldn't save this profile.")));
    } finally {
      if (currentSession.current === started) setBusy(false);
    }
  };
  // 대화 초기화, 끄기/켜기, then 삭제 — in the dock header's ⋯ menu; Mixy has
  // only 대화 초기화.
  const hasProfile = profile !== null;
  const profileName = profile?.name ?? '';
  const profileDisabled = profile?.disabled ?? false;
  const headerActions = useMemo<DockAction[]>(() => {
    if (!hasProfile || deleted) return [];
    const deps = { api, confirm };
    const run = async (action: () => Promise<boolean>) => {
      setBusy(true);
      try {
        if (await action()) changed(sessionId);
      } finally {
        if (currentSession.current === sessionId) setBusy(false);
      }
    };
    // 대화 초기화: this chat starts over on the current rules; Mixy has it too.
    const resetChat: DockAction = {
      id: 'agent-reset',
      label: t('Reset conversation'),
      icon: RotateCcw,
      disabled: busy || !api?.resetAgentHome,
      onSelect: () =>
        void run(async () => {
          await resetConversation(deps, {
            scope: `agent:reset:${agentId}`,
            running: Boolean(defaultSessionLaneStore.get(sessionId)?.busy),
            reset: async () => api?.resetAgentHome?.(agentId),
          });
          return false;
        }),
    };
    if (mixy) return [resetChat];
    return [
      resetChat,
      {
        id: 'agent-toggle',
        label: profileDisabled ? t('Turn on') : t('Turn off'),
        icon: Power,
        disabled: busy,
        onSelect: () => void run(() => setAgentOn(deps, agentId, profileDisabled)),
      },
      {
        id: 'agent-delete',
        label: t('Delete'),
        icon: Trash2,
        danger: true,
        separatorBefore: true,
        disabled: busy,
        onSelect: () =>
          void run(async () => {
            if ((await deleteAgent(deps, agentId, profileName)) && currentSession.current === sessionId)
              setDeleted(true);
            return false;
          }),
      },
    ];
  }, [hasProfile, mixy, deleted, api, confirm, agentId, sessionId, profileName, profileDisabled, busy, changed]);
  usePublishDockPanelActions(leafId, active && shown, headerActions);
  if (!agentId) return null;
  // The form with its edits is still up when the bot goes elsewhere.
  const editsLeft = deleted && !deletedHere && !stale && edited.current;
  if (deleted && !editsLeft)
    return (
      <p className="utility-dock-empty mx-empty-state" ref={emptyStateHost}>
        {t('This bot was deleted.')}
      </p>
    );
  const page = loaded && (!stale || !error) ? loaded : null;
  if (!page) return error ? <ErrorNotice {...screenNoticeProps(error)} alone /> : <InitialSurface />;
  // Every part shows the same bot: the previous one, held, until the new one is read.
  const pageAgent = agentIdOfHomeSession(page.sessionId);
  return (
    <div className="agent-profile" inert={stale || undefined} aria-busy={stale || undefined}>
      <AgentProfileForm
        // Each newly loaded profile (after a save, or a reload) restarts the form.
        key={page.count}
        agentId={pageAgent}
        profile={page.profile}
        models={models}
        providerNames={providerNames}
        busy={busy}
        error={error}
        conflict={conflict}
        deleted={deleted}
        onReload={reload}
        edited={edited}
        onSave={(changes) => void save(changes)}
      />
      {!deleted && (
        <>
          <HeartbeatSwitch api={api} agentId={pageAgent} active={active} />
          <section className="agent-create-section agent-profile-connectors">
            <h3>{t('Connectors')}</h3>
            <ConnectorSwitchList api={api} kind="agent" target={pageAgent} active={active} />
          </section>
          <AlwaysAllowedList api={api} agentId={pageAgent} active={active} />
        </>
      )}
    </div>
  );
}
