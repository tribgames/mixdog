import { Star } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import type { DesktopModelOption, DesktopModelSelection } from '../shared/contract';
import type { AgentAvatarState } from '../shared/core-src/runtime/shared/agent-avatar.mjs';
import { BOT_AGENT_KIND } from '../shared/core-src/runtime/shared/agent-route-config.mjs';
import {
  type AvatarImages,
  MascotAvatar,
  type MascotAvatarValue,
  NEW_AGENT_AVATAR,
  isSignatureDefault,
} from './agent-avatar';
import { type AvatarStateUpload, prepareAgentAvatarImage } from './agent-avatar-image';
import {
  AgentAvatarChooser,
  AgentAvatarSegments,
  AvatarDraftPreview,
  type AvatarStatesDraft,
  customAvatarPayload,
} from './agent-face-editor';
import { greetNewAgent } from './agent-greeting';
import { MIXY_AGENT_ID, MIXY_AVATAR, MIXY_DEFAULT_NAME, createMixy, useMixyCreated } from './mixy-first';
import { ChangedElsewhere } from './changed-elsewhere';
import { mixyGreetingFacts } from './setup-facts';
import { AgentInstructionEditors } from './agent-instruction-editors';
import type { ScreenNotice } from './ErrorNotice';
import { t } from './i18n';
import { ModelRouteEditor } from './ModelRouteEditor';
import { customProviderDisplayNames, filterConfiguredModels } from './model-catalog';
import { showLocalizedErrorToast } from './notifications';
import { normalizeModelOptions } from './provider-display';
import { Dialog } from './ui/dialog';
import { TextField } from './ui/fields';
import { Group, Row } from './ui/group';
import { useSidebarReferences, WORKFLOW_REFERENCE_KEYS } from './sidebar-reference-cache';
import { useSidebarCapabilityRunner } from './use-sidebar-capability-runner';
import { agentBodyFromBrief } from './workflow-dialogs';
import type { RecordValue } from './desktop-types';

const NO_IMAGES: AvatarImages = {};

/** What a new bot is created from. Mixy starts prefilled with its effective
 *  MIXY.md rules and sends `body` only when the user edits that loaded text. */
function createPayload({
  representative,
  custom,
  draft,
  avatar,
  name,
  description,
  route,
  persona,
  body,
  initialBody,
}: {
  representative: boolean;
  custom: boolean;
  draft: AvatarStatesDraft;
  avatar: MascotAvatarValue;
  name: string;
  description: string;
  route: DesktopModelSelection | null;
  persona: string;
  body: string;
  initialBody?: string | null;
}): RecordValue {
  if (representative) {
    const trimmedBody = body.trim();
    const bodyChanged = typeof initialBody === 'string' ? trimmedBody !== initialBody.trim() : trimmedBody.length > 0;
    return {
      name: name.trim(),
      ...(custom ? { avatar: customAvatarPayload(draft) } : {}),
      ...(!custom && !isSignatureDefault(avatar) ? { avatar } : {}),
      description: description.trim(),
      ...(route ? { route } : {}),
      ...(persona.trim() ? { persona: persona.trim() } : {}),
      ...(initialBody !== null && bodyChanged ? { body: trimmedBody } : {}),
    };
  }
  return {
    name: name.trim(),
    description: description.trim(),
    avatar: custom ? customAvatarPayload(draft) : avatar,
    ...(route ? { route } : {}),
    ...(persona.trim() ? { persona: persona.trim() } : {}),
    body: body.trim() || agentBodyFromBrief(name, description),
  };
}

export function AgentCreateForm({
  models,
  providerNames,
  initialRoute = null,
  initialBody,
  bodyLoading = false,
  busy,
  error = '',
  prepareImage = prepareAgentAvatarImage,
  representative = false,
  createdElsewhere = false,
  onCancel,
  onSave,
}: {
  /** Turns a picked file into a state upload (tests stub it). */
  prepareImage?(file: File): Promise<AvatarStateUpload>;
  models: DesktopModelOption[];
  /** Setup-derived custom provider names (customProviderDisplayNames), keyed by provider id. */
  providerNames?: Record<string, string>;
  /** The composer's current model: the new agent starts on it. */
  initialRoute?: DesktopModelSelection | null;
  /** Prefilled Mixy rules; `null` when loading failed so saving keeps the defaults. */
  initialBody?: string | null;
  /** True while Mixy's effective rules are still loading. */
  bodyLoading?: boolean;
  /** 대표 에이전트 mode: creates Mixy, starting from its name and face. */
  representative?: boolean;
  /** Another client made Mixy meanwhile: saving changes that one. */
  createdElsewhere?: boolean;
  busy: boolean;
  error?: ScreenNotice;
  onCancel(): void;
  onSave(payload: RecordValue): void;
}) {
  const [avatar, setAvatar] = useState<MascotAvatarValue>(representative ? MIXY_AVATAR : NEW_AGENT_AVATAR);
  // The one literal "Mixy": the representative's default name.
  const [name, setName] = useState(representative ? MIXY_DEFAULT_NAME : '');
  const [route, setRoute] = useState<DesktopModelSelection>(() => initialRoute ?? { provider: '', model: '' });
  const [description, setDescription] = useState(() => (representative ? t('Primary assistant') : ''));
  const [body, setBody] = useState(typeof initialBody === 'string' ? initialBody : '');
  const bodyEdited = useRef(false);
  useEffect(() => {
    if (representative && !bodyEdited.current && typeof initialBody === 'string') {
      setBody(initialBody);
    }
  }, [representative, initialBody]);
  const [persona, setPersona] = useState('');
  // 마스코트 = a mascot; 내 이미지 = own images per motion state.
  const [avatarKind, setAvatarKind] = useState<'mascot' | 'image'>('mascot');
  const [draft, setDraft] = useState<AvatarStatesDraft>({});
  const [previewState, setPreviewState] = useState<AgentAvatarState>('idle');
  const custom = avatarKind === 'image';
  // A bot without a model could not take a turn (nothing is auto-picked): with
  // models to choose from, the dialog does not save without one.
  const modelChosen = Boolean(route.provider && route.model);
  const bodyDisabled = bodyLoading || (representative && initialBody === null);
  const ready = Boolean(name.trim() && (!custom || draft.idle) && (modelChosen || models.length === 0) && !bodyLoading);
  const submit = () => {
    onSave(
      createPayload({
        representative,
        custom,
        draft,
        avatar,
        name,
        description,
        route: modelChosen ? route : null,
        persona,
        body,
        initialBody,
      })
    );
  };
  return (
    <Dialog
      size="middle"
      title={representative ? t('Create representative bot') : t('New bot')}
      onClose={onCancel}
      onSubmit={submit}
      main={{ label: t('Create'), disabled: busy || !ready }}
      notice={createdElsewhere && <ChangedElsewhere />}
      error={error}
    >
      <div className="agent-create-look">
        <span className="mixy-create-face">
          {custom && draft.idle ? (
            <AvatarDraftPreview
              draft={draft}
              images={NO_IMAGES}
              state={previewState}
              className="agent-create-preview"
            />
          ) : (
            <MascotAvatar avatar={avatar} className="agent-create-preview" />
          )}
          {representative && (
            <span className="agent-contact-badge" title={t('Representative bot')}>
              <Star size={12} fill="currentColor" strokeWidth={0} aria-hidden="true" />
            </span>
          )}
        </span>
        <AgentAvatarSegments custom={custom} disabled={busy} onKind={setAvatarKind} />
        <AgentAvatarChooser
          custom={custom}
          avatar={avatar}
          signature={representative ? MIXY_AVATAR : undefined}
          disabled={busy}
          prepare={prepareImage}
          draft={draft}
          previewState={previewState}
          onPreviewState={setPreviewState}
          onAvatar={setAvatar}
          onDraft={setDraft}
          onKind={setAvatarKind}
        />
      </div>
      <Group>
        <Row title={t('Name')}>
          <TextField
            name="agent-name"
            value={name}
            placeholder={t('Enter a name')}
            maxLength={64}
            disabled={busy}
            onChange={setName}
          />
        </Row>
        <Row title={t('Model')} layout="wide">
          <ModelRouteEditor
            models={models}
            providerNames={providerNames}
            value={route}
            disabled={busy}
            composerParity
            onChange={setRoute}
          />
        </Row>
        <Row title={t('What it does')} layout="wide">
          <TextField
            name="agent-description"
            value={description}
            placeholder={t('e.g. Sum up new issues and PRs every morning')}
            maxLength={160}
            disabled={busy}
            onChange={setDescription}
          />
        </Row>
      </Group>
      <Group title={t('Instruction settings')}>
        <AgentInstructionEditors
          persona={persona}
          body={body}
          disabled={busy}
          bodyDisabled={bodyDisabled}
          mixy={representative}
          onPersona={setPersona}
          onBody={(next) => {
            if (bodyDisabled) return;
            bodyEdited.current = true;
            setBody(next);
          }}
        />
      </Group>
    </Dialog>
  );
}

export function AgentCreateDialog({
  onClose,
  onCreated,
  initialRoute = null,
  representative = false,
}: {
  onClose(): void;
  /** The new agent's home thread, opened with its greeting turn running. */
  onCreated?(sessionId: string, name: string): void;
  initialRoute?: DesktopModelSelection | null;
  /** 대표 에이전트 mode (mixy-first.tsx): creates Mixy. */
  representative?: boolean;
}) {
  const api = window.mixdogDesktop;
  const { values, completeMutation } = useSidebarReferences(api, WORKFLOW_REFERENCE_KEYS, true);
  const models = useMemo(
    () => filterConfiguredModels(normalizeModelOptions(values.quickProviderModels), values.providerSetup),
    [values.quickProviderModels, values.providerSetup]
  );
  const providerNames = useMemo(() => customProviderDisplayNames(values.providerSetup), [values.providerSetup]);
  const { pending, error, setError, run } = useSidebarCapabilityRunner({
    api,
    completeMutation,
    toastScope: 'workflow',
  });
  const mixyCreated = useMixyCreated(api, representative);
  const canReadBody = representative && Boolean(api?.invokeCapability);
  const [initialBody, setInitialBody] = useState<string | null | undefined>(() => (canReadBody ? undefined : ''));
  const [bodyError, setBodyError] = useState<ScreenNotice>('');
  useEffect(() => {
    if (!canReadBody || !api?.invokeCapability) {
      setInitialBody('');
      setBodyError('');
      return;
    }
    let live = true;
    setInitialBody(undefined);
    setBodyError('');
    Promise.resolve(api.invokeCapability?.<string>({ capability: 'getLeadAgentBody', args: [] }))
      .then((result) => {
        if (live) setInitialBody(typeof result?.value === 'string' ? result.value : '');
      })
      .catch((reason: unknown) => {
        if (live) {
          setInitialBody(null);
          setBodyError({ error: reason });
        }
      });
    return () => {
      live = false;
    };
  }, [canReadBody]);
  const save = async (payload: RecordValue) => {
    const name = String(payload.name || '');
    const description = String(payload.description || '');
    let id = '';
    if (representative) {
      if (!(await createMixy(run, payload))) return;
      id = MIXY_AGENT_ID;
    } else {
      // A bot for good: the marker is written once, at creation (isContactAgentId).
      const saved = await run('saveAgentDefinition', [{ ...payload, kind: BOT_AGENT_KIND }]);
      if (saved === undefined) return;
      id = String((saved as RecordValue | null)?.id || '');
    }
    onClose();
    // The new agent greets the user in its home thread.
    if (!id || !api) return;
    try {
      // The representative's greeting is the welcome guide: it gets the setup facts.
      const facts = representative ? await mixyGreetingFacts(api) : undefined;
      // Without a model the greeting turn would only fail: the thread opens
      // quiet and the user chooses a model in it.
      const sessionId = await greetNewAgent(api, {
        id,
        name,
        description,
        mixy: representative,
        facts,
        greet: Boolean(payload.route),
      });
      if (sessionId) onCreated?.(sessionId, name);
    } catch (reason) {
      showLocalizedErrorToast(reason);
    }
  };
  return (
    <AgentCreateForm
      models={models}
      providerNames={providerNames}
      initialRoute={initialRoute}
      initialBody={initialBody}
      bodyLoading={canReadBody && initialBody === undefined}
      representative={representative}
      createdElsewhere={representative && mixyCreated === true && !pending}
      busy={Boolean(pending)}
      error={error || bodyError}
      onCancel={() => {
        setError('');
        setBodyError('');
        onClose();
      }}
      onSave={(payload) => void save(payload)}
    />
  );
}
