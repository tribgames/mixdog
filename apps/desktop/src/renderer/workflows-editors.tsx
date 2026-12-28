// The Workflows panel's editors (WorkflowsView.tsx): the work-rules pack, agent
// and route editors, the loading dialog while a definition is read, and the
// saves, deletions and on/off switches they make.
import { useRef, useState } from 'react';
import { WORKFLOW_AGENT_KIND } from '../shared/core-src/runtime/shared/agent-route-config.mjs';
import { routeChain } from '../shared/core-src/runtime/shared/model-route-chain.mjs';
import type { DesktopApi, DesktopModelOption, DesktopModelSelection } from '../shared/contract';
import type { RecordValue } from './desktop-types';
import { modelRouteWrite } from '../shared/model-route-write';
import { leadRouteFrom } from './draft-pane-prefs-store';
import { forgetAgentAvatarImages } from './agent-avatar-image-cache';
import { t } from './i18n';
import { agentTierRouteInModels } from './model-catalog-cache';
import { showDesktopToast, showErrorToast } from './notifications';
import type { ScreenNotice } from './ErrorNotice';
import { record } from './record-utils';
import { announceSetupChange } from './setup-change-refresh';
import { acknowledgeLeadRoute } from './sidebar-reference-cache';
import { useSidebarPanelDismiss } from './sidebar-panel-surface';
import { routeWithEditedFallbacks } from './RouteChainEditor';
import { SidebarLoadingDialog } from './sidebar-dialog';
import { useEditorModelCatalog } from './use-editor-model-catalog';
import type { useSidebarCapabilityRunner } from './use-sidebar-capability-runner';
import {
  AgentEditorDialog,
  type InstructionEdit,
  RouteEditorDialog,
  type RouteEditorTarget,
  WorkflowEditorDialog,
} from './workflow-dialogs';
import { ownRoute } from './workflows-agent-rows';

type CapabilityRunner = ReturnType<typeof useSidebarCapabilityRunner>;
type EditorState = { pack: RecordValue | null; deletable: boolean; armDelete?: boolean };
type AgentEditorState = { agent: RecordValue | null; deletable: boolean; armDelete?: boolean };

export function useWorkflowEditors({
  api,
  active,
  run,
  setError,
  setMainRoute,
  onDismiss,
}: {
  api: Partial<Pick<DesktopApi, 'invokeCapability' | 'setModelRoute'>> | undefined;
  active: boolean;
  run: CapabilityRunner['run'];
  setError(error: ScreenNotice): void;
  setMainRoute(route: RecordValue): void;
  /** The panel deactivated: anything else it shows over the lists closes too. */
  onDismiss(): void;
}) {
  const [editor, setEditor] = useState<EditorState | null>(null);
  const [agentEditor, setAgentEditor] = useState<AgentEditorState | null>(null);
  const [routeEditor, setRouteEditor] = useState<RouteEditorTarget | null>(null);
  const [loadingEditor, setLoadingEditor] = useState<{ kind: 'workflow' | 'agent'; title: string } | null>(null);
  const detailRequestRef = useRef(0);
  // Both editors portal to document.body, outside the sidebar's inert box:
  // deactivating the panel closes them and disarms pending deletions, while
  // the workflow/agent lists keep their state.
  useSidebarPanelDismiss(active, () => {
    detailRequestRef.current += 1;
    setLoadingEditor(null);
    setEditor(null);
    setAgentEditor(null);
    setRouteEditor(null);
    onDismiss();
  });

  /** Read one definition for its editor; a newer open or a dismissal drops
   *  the answer. */
  const loadDetail = async (
    kind: 'workflow' | 'agent',
    capability: 'getWorkflowPack' | 'getAgentDefinition',
    id: string,
    title: string,
    show: (value: RecordValue) => void
  ) => {
    if (!api?.invokeCapability) return;
    const requestId = ++detailRequestRef.current;
    setLoadingEditor({ kind, title });
    try {
      const result = await api.invokeCapability<RecordValue>({ capability, args: [id] });
      if (detailRequestRef.current !== requestId) return;
      setError('');
      show(record(result?.value));
    } catch (reason) {
      if (detailRequestRef.current !== requestId) return;
      showErrorToast(t("Couldn't open {{name}}.", { name: title }), reason, { scope: `${kind}:open:${id}` });
    } finally {
      if (detailRequestRef.current === requestId) setLoadingEditor(null);
    }
  };

  const saveWorkflow = async (payload: RecordValue) => {
    const result = await run(editor?.pack ? 'saveWorkflowPack' : 'createWorkflow', [payload]);
    if (result !== undefined) {
      setEditor(null);
      showDesktopToast(t('Saved "{{name}}".', { name: String(payload.name || payload.id) }), 'success');
    }
  };
  const deleteWorkflowPack = async (id: string) => {
    const result = await run('deleteWorkflow', [id]);
    if (result !== undefined) {
      setEditor(null);
      showDesktopToast(
        record(result).revertedToBuiltIn === true
          ? t('"{{id}}" reverted to the built-in pack.', { id })
          : t('Deleted "{{id}}".', { id }),
        'success'
      );
    }
  };
  const saveAgent = async (edited: RecordValue) => {
    const loadedRoute = record(agentEditor?.agent?.route);
    const payload = edited.route
      ? { ...edited, route: routeWithEditedFallbacks(record(edited.route), loadedRoute) }
      : edited;
    // Created here, it is a workflow agent for good: the marker is written
    // once, at creation (isContactAgentId reads it).
    const result = await run('saveAgentDefinition', [
      agentEditor?.agent ? payload : { ...payload, kind: WORKFLOW_AGENT_KIND },
    ]);
    if (result !== undefined) {
      setAgentEditor(null);
      showDesktopToast(t('Saved agent "{{name}}".', { name: String(payload.name || payload.id) }), 'success');
    }
  };
  const deleteAgent = async (id: string) => {
    const result = await run('deleteAgentDefinition', [id]);
    if (result !== undefined) {
      forgetAgentAvatarImages(id);
      setAgentEditor(null);
      showDesktopToast(t('Deleted agent "{{id}}".', { id }), 'success');
    }
  };
  /** Writes each changed file: an emptied one drops the user's copy, any other text is saved (the core drops
   *  the copy itself when the text equals the default). Each written file is adopted, so a retry after a later
   *  failure resends only what still differs. False when a write failed. */
  const saveInstructions = async (edits: InstructionEdit[]) => {
    for (const { body, loaded, adopt } of edits) {
      const text = body.trim();
      if (text === String(loaded.body ?? '').trim()) continue;
      const id = String(loaded.id || '');
      if (!text && loaded.userOverride !== true) continue;
      const result = text
        ? await run('saveInstructionFile', [{ group: 'role', id, body: text, expectedRevision: loaded.revision }])
        : await run('resetInstructionFile', ['role', id, loaded.revision]);
      if (result === undefined) return false;
      adopt(record(result));
    }
    return true;
  };
  const saveMainRoute = async (target: RouteEditorTarget, route: RecordValue) => {
    try {
      const submitted = routeWithEditedFallbacks(route, target.route);
      // Omitting parameters asks resolveRoute for the model's remembered tier.
      // An unchanged Fast primary in a chain edit already has a speed.
      const selection =
        submitted.fast === true && submitted.modelParameters == null && Array.isArray(submitted.fallbacks)
          ? { ...submitted, modelParameters: {} }
          : submitted;
      // setModelRoute discards route/set's value. Read the preset from the
      // write itself, including the chain retained when fallbacks were omitted.
      const result = await api!.invokeCapability!<RecordValue>({
        capability: 'setRoute',
        args: [modelRouteWrite(selection as unknown as DesktopModelSelection)],
      });
      const preset = record(result.value?.preset);
      const saved = leadRouteFrom(record(result.value), [preset]);
      if (preset.id === 'workflow-lead' && saved.provider && saved.model) {
        const confirmed = { ...saved, fallbacks: preset.fallbacks ?? [] };
        acknowledgeLeadRoute(api, confirmed);
        setMainRoute(confirmed);
      }
      announceSetupChange('set_route');
      setError('');
      return true;
    } catch (reason) {
      setError({ failed: t("Couldn't save the route."), error: reason });
      return false;
    }
  };
  const saveRoute = async (route: RecordValue, instructions: InstructionEdit[] = []) => {
    if (!routeEditor) return;
    const target = routeEditor;
    let saved: boolean;
    if (target.capability === 'setModelRoute') {
      saved = await saveMainRoute(target, route);
    } else {
      const args =
        target.capability === 'setWebSearchRoute'
          ? [route]
          : [target.id, routeWithEditedFallbacks(route, target.route)];
      saved = (await run(target.capability, args)) !== undefined;
    }
    if (!saved || !(await saveInstructions(instructions))) return;
    setRouteEditor(null);
    showDesktopToast(t('Saved "{{name}}" route.', { name: target.label }), 'success');
  };

  return {
    editor,
    agentEditor,
    routeEditor,
    loadingEditor,
    openEditor: (id: string, title: string, deletable: boolean, armDelete = false, overridesBuiltIn = false) =>
      loadDetail('workflow', 'getWorkflowPack', id, title, (pack) =>
        setEditor({ pack: { ...pack, overridesBuiltIn }, deletable, armDelete })
      ),
    openAgentEditor: (id: string, title: string, deletable: boolean, armDelete = false) =>
      loadDetail('agent', 'getAgentDefinition', id, title, (agent) =>
        setAgentEditor({ agent: { ...agent, route: ownRoute(agent) }, deletable, armDelete })
      ),
    newWorkflow() {
      setError('');
      setEditor({ pack: null, deletable: false });
    },
    newAgent() {
      setError('');
      setAgentEditor({ agent: null, deletable: false });
    },
    openRoute: setRouteEditor,
    cancelLoading() {
      detailRequestRef.current += 1;
      setLoadingEditor(null);
    },
    cancelEditor() {
      setError('');
      setEditor(null);
    },
    cancelAgentEditor() {
      setError('');
      setAgentEditor(null);
    },
    cancelRouteEditor() {
      setError('');
      setRouteEditor(null);
    },
    saveWorkflow,
    deleteWorkflowPack,
    saveAgent,
    deleteAgent,
    saveRoute,
    // Only the switch: the stored route (and its fallbacks) is never re-sent.
    setAgentEnabled(id: string, enabled: boolean) {
      void run('setAgentRoute', [id, { disabled: !enabled }]);
    },
  };
}

/** The models a route editor offers. Explore's tool loop runs inside Mixdog, so an external agent, which runs its own, is none of them. */
export function routeEditorModels(
  target: Pick<RouteEditorTarget, 'id' | 'modelKind'>,
  models: DesktopModelOption[],
  webSearchModels: DesktopModelOption[]
): DesktopModelOption[] {
  if (target.modelKind === 'webSearch') return webSearchModels;
  return target.id === 'explore' ? models.filter((option) => option.runner !== 'acp') : models;
}

/** The listed models plus those the saved route names: the editor resolves its selection from this list alone. */
function withRouteModels(
  models: DesktopModelOption[],
  listed: DesktopModelOption[],
  route: RecordValue
): DesktopModelOption[] {
  const offered = new Set(listed);
  for (const entry of routeChain(route)) {
    const provider = String(entry.provider || '');
    const model = String(entry.model || '');
    const named =
      models.find((option) => option.provider === provider && option.model === model) ??
      agentTierRouteInModels(models, provider, model)?.row;
    if (named) offered.add(named);
  }
  return models.filter((option) => offered.has(option));
}

/** The open editor dialogs (only while the panel is active). */
export function WorkflowEditorDialogs({
  api,
  editors,
  catalog: panelCatalog,
  providerSetup,
  webSearchModels,
  providerNames: panelProviderNames,
  busy,
  error,
}: {
  api?: Parameters<typeof useEditorModelCatalog>[0];
  editors: ReturnType<typeof useWorkflowEditors>;
  /** The panel's cached catalog, unfiltered. */
  catalog: DesktopModelOption[];
  providerSetup?: unknown;
  providerNames?: Record<string, string>;
  webSearchModels: DesktopModelOption[];
  busy: boolean;
  error: ScreenNotice;
}) {
  const { editor, agentEditor, routeEditor, loadingEditor } = editors;
  // Opening a model editor reads the current catalog, as Settings does.
  const { models, listed, providerNames } = useEditorModelCatalog(
    api,
    Boolean(agentEditor || routeEditor),
    panelCatalog,
    providerSetup,
    panelProviderNames
  );
  return (
    <>
      {loadingEditor && (
        <SidebarLoadingDialog
          title={loadingEditor.title}
          onClose={editors.cancelLoading}
          dataAttributes={{ 'data-sidebar-loading': loadingEditor.kind }}
        />
      )}
      {editor && (
        <WorkflowEditorDialog
          key={String(record(editor.pack).id || '(new)')}
          pack={editor.pack}
          deletable={editor.deletable}
          busy={busy}
          error={error}
          onCancel={editors.cancelEditor}
          onSave={(payload) => void editors.saveWorkflow(payload)}
          onDelete={() => void editors.deleteWorkflowPack(String(record(editor.pack).id || ''))}
          armDelete={editor.armDelete}
        />
      )}
      {agentEditor && (
        <AgentEditorDialog
          key={String(record(agentEditor.agent).id || '(new-agent)')}
          agent={agentEditor.agent}
          deletable={agentEditor.deletable}
          models={withRouteModels(models, listed, record(agentEditor.agent?.route))}
          providerNames={providerNames}
          busy={busy}
          error={error}
          onCancel={editors.cancelAgentEditor}
          onSave={(payload) => void editors.saveAgent(payload)}
          onToggle={(enabled) => editors.setAgentEnabled(String(record(agentEditor.agent).id || ''), enabled)}
          onDelete={() => void editors.deleteAgent(String(record(agentEditor.agent).id || ''))}
          armDelete={agentEditor.armDelete}
        />
      )}
      {routeEditor && (
        <RouteEditorDialog
          key={`${routeEditor.capability}:${routeEditor.id}`}
          target={routeEditor}
          api={api}
          models={routeEditorModels(routeEditor, withRouteModels(models, listed, routeEditor.route), webSearchModels)}
          providerNames={providerNames}
          busy={busy}
          error={error}
          onCancel={editors.cancelRouteEditor}
          onToggle={(enabled) => editors.setAgentEnabled(routeEditor.id, enabled)}
          onSave={(route, instructions) => void editors.saveRoute(route, instructions)}
        />
      )}
    </>
  );
}
