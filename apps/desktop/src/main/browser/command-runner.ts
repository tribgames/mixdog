import {
  type ApprovedSequenceStepBinding,
  enrichDomWithRefSnapshot,
  inspectTargetOfStep,
  PAYMENT_CHECK_FAILED,
  paymentTargetsOfCommand,
  stepIsImplicitSubmit,
  stepProbesPayment,
  type createBrowserActionApproval,
} from './action-approval';
import {
  approvalInspectRefFunction,
  inspectApprovalTargets,
  parseInspectedDomFacts,
  type StepDomFacts,
} from './approval-inspect';
import { captureBoundPageCardContext } from './approval-card-media';
import type { DesktopBrowserPageIdentity } from '../../shared/contract';
import { type PaymentEvidenceTarget, type PointFrameResolver, probePagePayment } from './payment-evidence';
import { type createBrowserAutoSignIn, SAVED_SIGN_IN_DONE, SAVED_SIGN_IN_NEEDS_USER } from './auto-sign-in';
import { browserActionHandler, type BrowserActionServices } from './actions';
import { adoptResolvedTargets } from './actions/target';
import {
  type BrowserCommand,
  type BrowserCommandResult,
  DIALOG_TOLERANT_ACTIONS,
  normalizeBrowserAction,
  POSTCONDITION_ACTIONS,
  TABLESS_ACTIONS,
} from './host-types';
import type { createBrowserDownloads } from './downloads';
import type { createBrowserGuestLifecycle } from './guest-lifecycle';
import { browserDocumentId, type BrowserGuestStateStore } from './host-state';
import type { createBrowserLinkedSignIns } from './linked-sign-in';
import { normalizeBrowserPostcondition, normalizeBrowserSettleMs } from './postcondition';
import { redactBrowserText } from './redaction';
import { RefRecoveryStopError } from './reply-ref-recovery';
import { browserSessionId, type BrowserSessionRegistry } from './session-registry';
import { throwIfBrowserCancelled } from './settle';
import type { createBrowserTabs } from './tabs';
import type { createBrowserTaskLifecycle } from './task-lifecycle';
import type { UserWait } from './user-wait';
import type { WebContents } from 'electron';
import { takeoverGate } from '../takeover-gate';

interface BrowserCommandRunnerHost {
  state: BrowserGuestStateStore;
  approvals: ReturnType<typeof createBrowserActionApproval>;
  browserSessions: BrowserSessionRegistry;
  lifecycle: ReturnType<typeof createBrowserGuestLifecycle>;
  tabs: ReturnType<typeof createBrowserTabs>;
  downloads: ReturnType<typeof createBrowserDownloads>;
  taskLifecycle: ReturnType<typeof createBrowserTaskLifecycle<WebContents>>;
  retainGuest: (guest: WebContents) => void;
  /** Runs a page unthrottled until the returned release is called. */
  drivePage: (guest: WebContents) => () => void;
  services: BrowserActionServices;
  /** Throws while the user has taken over (default: the window's takeover gate). */
  assertNoTakeover?: () => void;
  /** Saved-login sign-in after a command (auto-sign-in.ts). */
  autoSignIn?: ReturnType<typeof createBrowserAutoSignIn>;
  /** Linked sign-in memory (linked-sign-in.ts): the account a click or typing
   *  on a provider's page names, and the `Linked sign-in:` line of a reply. */
  linkedSignIn?: {
    beforeAction(
      guest: WebContents,
      action: string,
      command: BrowserCommand,
      signal?: AbortSignal
    ): Promise<void> | void;
    replyLine: ReturnType<typeof createBrowserLinkedSignIns>['replyLine'];
  };
  /** Page title & favicon cache (host-page-identity.ts), for approval cards. */
  pageIdentity?: { lookup(url: string): DesktopBrowserPageIdentity | null };
  /** Receives a sanitized diagnostic for a failure the reply carries on past. */
  onDiagnostic?: (event: string, data: Record<string, unknown>) => void;
}

/** Validate and normalize one command before any page work: the action and the
 *  session that owns it, whether screenshot options are allowed here, the
 *  postcondition, and where it runs (visible tab vs named background page). */
function prepareBrowserCommand(command: BrowserCommand): {
  action: string;
  ownerSessionId: string;
  hasScreenshotOptions: boolean;
  expected: ReturnType<typeof normalizeBrowserPostcondition>;
  background: BrowserCommand['background'];
  tab: string;
} {
  const action = normalizeBrowserAction(command);
  if (!action) throw new Error('browser command requires action');
  const ownerSessionId = browserSessionId(command.session_id);
  const hasScreenshotOptions = ['fullPage', 'format', 'quality'].some((name) => Object.hasOwn(command, name));
  if (action !== 'snapshot' && hasScreenshotOptions && command.includeScreenshot !== true) {
    throw new Error(`${action} screenshot options require includeScreenshot=true`);
  }
  normalizeBrowserSettleMs(command.settleMs);
  const expected = normalizeBrowserPostcondition(command.expect);
  if (expected && !POSTCONDITION_ACTIONS.has(action)) {
    throw new Error(`expect is not supported for browser action "${action}"`);
  }
  // Foreground drives and reveals the visible tab; background drives a
  // hidden offscreen page on the same partition without taking the screen.
  const background = action === 'open' && command.background !== true ? false : command.background;
  return { action, ownerSessionId, hasScreenshotOptions, expected, background, tab: String(command.tab || '').trim() };
}

export function createBrowserCommandRunner(host: BrowserCommandRunnerHost) {
  const { state, approvals, browserSessions, lifecycle, tabs, downloads, taskLifecycle, retainGuest, services } = host;
  const { cdp, reply, settle } = services;

  /** The page a command targets runs unthrottled for the command's duration.
   *  `userWait`: the command's clock, which stands still while the person is
   *  asked to approve a step (the queue's ceiling does not count that time). */
  async function runCommand(
    command: BrowserCommand,
    signal?: AbortSignal,
    userWait?: UserWait
  ): Promise<BrowserCommandResult> {
    // A pending takeover of this session hands its pages to the user
    // (takeover-gate.ts); one that starts meanwhile aborts this command and
    // waits for it. Other sessions' takeovers never stop it.
    host.assertNoTakeover?.();
    const operation = takeoverGate.beginOperation(browserSessionId(command.session_id));
    const releases: Array<() => void> = [operation.release];
    try {
      const runSignal = signal ? AbortSignal.any([signal, operation.signal]) : operation.signal;
      return await runResolvedCommand(command, runSignal, (guest) => releases.push(host.drivePage(guest)), userWait);
    } finally {
      for (const release of releases.reverse()) release();
    }
  }

  async function runResolvedCommand(
    command: BrowserCommand,
    signal: AbortSignal | undefined,
    drive: (guest: WebContents) => void,
    userWait?: UserWait
  ): Promise<BrowserCommandResult> {
    const { action, ownerSessionId, hasScreenshotOptions, expected, background, tab } = prepareBrowserCommand(command);
    // Tab-less bookkeeping actions never open or create a page.
    if (TABLESS_ACTIONS.has(action)) {
      await approvals.approve(command, () => ({ url: '', identity: ownerSessionId }), signal, undefined, userWait);
    }
    if (!['hide', 'downloads'].includes(action)) await lifecycle.restoreSession(ownerSessionId);
    if (action === 'list_tabs') return tabs.listTabs(ownerSessionId);
    if (action === 'downloads') return downloads.listDownloads(ownerSessionId, command, signal);
    if (action === 'close_tab') {
      return tabs.closeBackgroundTabs(ownerSessionId, { tab, tabs: command.tabs, all: command.all === true });
    }
    if (action === 'hide') {
      lifecycle.requestBrowserSurface(ownerSessionId, 'hide');
      return { text: 'Browser panel hide requested; tabs and page state are preserved.' };
    }
    const handler = browserActionHandler(action);
    if (!handler) throw new Error(`unknown browser action "${action}"`);
    const turnId = Number(command.turn_id) || 0;
    taskLifecycle.begin(ownerSessionId, turnId);
    const previousGuest = browserSessions.liveGuest(ownerSessionId);
    const knownPages = sessionPages(ownerSessionId);
    if (background) await lifecycle.ensurePartitionReady?.();
    const target = tabs.resolveTargetGuest(ownerSessionId, background, tab);
    const targetIsBackground = target?.background === true;
    if (!target && !previousGuest && action !== 'navigate' && action !== 'open') {
      throw new Error('No browser page is open; navigate or use background:true.');
    }
    const guest = target?.guest ?? (await lifecycle.ensureGuest(ownerSessionId, { reveal: false, adopt: false }));
    // A page this command made: a failure before it held a document closes it.
    const createdPage = !knownPages.has(guest);
    const opensForeground = action === 'open' && !targetIsBackground;
    if (opensForeground && createdPage) {
      lifecycle.discardCreatedPage(ownerSessionId, guest);
      const message = 'Could not show a page: no page is open in this conversation; navigate to one first.';
      lifecycle.reportOpenFailure(ownerSessionId, message);
      throw new Error(message);
    }
    drive(guest);
    const backgroundPage = browserSessions.backgroundPageForGuest(ownerSessionId, guest);
    // The pane follows the page the agent works in; a hidden helper page it
    // created with background:true is not one the user is meant to watch, but
    // one it revealed (`open`, background:false) is shown, so it is followed.
    if (backgroundPage?.kind !== 'agent' || !targetIsBackground) {
      browserSessions.setAgentPage(ownerSessionId, guest, turnId);
    }
    // A hidden helper never takes the selection from a page the person is
    // on; it only replaces the pane's untouched blank, which is no page.
    lifecycle.discardUntouchedBlank(ownerSessionId, guest);
    taskLifecycle.use(
      ownerSessionId,
      turnId,
      guest,
      backgroundPage ? backgroundPage.kind === 'agent' && !backgroundPage.keepAlive : !previousGuest
    );
    // Only `open` (and a takeover, openForTakeover) shows a page during a
    // turn; it keeps its page for the user.
    if (opensForeground) retainGuest(guest);
    await lifecycle.recoverCrashedGuest(guest, signal);
    throwIfBrowserCancelled(signal);
    // Explicit navigation and dialog handling can release a blocked execution.
    // Other commands, including non-CDP storage mutations, wait for cleanup.
    if (!['navigate', 'handle_dialog', 'status'].includes(action)) {
      await cdp.waitForIdle(guest, signal);
    }
    // A blocked page accepts no gesture: CDP would queue the input behind the
    // dialog and replay it after handle_dialog, which nobody asked for.
    if (!DIALOG_TOLERANT_ACTIONS.has(action)) {
      const blocked = reply.dialogResult(guest, false);
      if (blocked) return blocked;
    }
    const refRecovery = reply.refRecoveryFor(guest);
    const reportBaseline = state.peek(guest)?.refSet;
    // The latest observation of this page is what the gesture starts from; a
    // target resolution inside the handler moves it to the fresher one.
    const effectBaseline = { current: state.peek(guest)?.refSet };
    const preexistingPostcondition = Boolean(
      expected &&
        action !== 'navigate' &&
        !state.for(guest).pendingDialog &&
        (await settle.postconditionMatchesGuest(guest, expected, signal))
    );
    const actionSnapshot = () =>
      command.internalStep === true
        ? settle.stepSettleResult(guest, signal, targetIsBackground)
        : reply.snapshotResult(guest, command, signal, {
            expected,
            preexistingPostcondition,
            settleAction: true,
            targetIsBackground,
            baseline: effectBaseline.current,
            reportBaseline,
          });
    try {
      let approvedReceiver: string | undefined;
      let approvedElementKey: string | undefined;
      const evalInSession = (sessionId: string) => async (expression: string) => {
        const response = await cdp.call<{
          result?: { value?: unknown };
          exceptionDetails?: unknown;
        }>(guest, 'Runtime.evaluate', { expression, returnByValue: true }, signal, { sessionId });
        if (response.exceptionDetails) throw new Error('child frame eval failed');
        return response.result?.value;
      };
      const childEvaluators = () =>
        [...state.for(guest).cdpSessions]
          .filter(([, entry]) => entry.type === 'iframe')
          .map(([sessionId]) => evalInSession(sessionId));
      const quadBounds = (model?: { content?: number[]; border?: number[] }) => {
        const quad = model?.content || model?.border;
        if (!quad || quad.length < 8) return null;
        const xs = [quad[0], quad[2], quad[4], quad[6]];
        const ys = [quad[1], quad[3], quad[5], quad[7]];
        if (![...xs, ...ys].every((n) => Number.isFinite(n))) return null;
        return {
          minX: Math.min(...xs),
          minY: Math.min(...ys),
          maxX: Math.max(...xs),
          maxY: Math.max(...ys),
        };
      };
      const frameOriginOffset = async (sessionId: string): Promise<{ x: number; y: number } | null> => {
        const sessions = state.for(guest).cdpSessions;
        let current: string | undefined = sessionId;
        let ox = 0;
        let oy = 0;
        const seen = new Set<string>();
        while (current && !seen.has(current)) {
          seen.add(current);
          const entry = sessions.get(current);
          if (!entry?.frameId) return null;
          const parent = entry.parentSessionId ? { sessionId: entry.parentSessionId } : undefined;
          const owner = await cdp
            .call<{ backendNodeId?: number }>(guest, 'DOM.getFrameOwner', { frameId: entry.frameId }, signal, parent)
            .catch(() => null);
          if (!owner || !Number.isFinite(owner.backendNodeId)) return null;
          const box = await cdp
            .call<{ model?: { content?: number[]; border?: number[] } }>(
              guest,
              'DOM.getBoxModel',
              { backendNodeId: owner.backendNodeId },
              signal,
              parent
            )
            .catch(() => null);
          const bounds = quadBounds(box?.model);
          if (!bounds) return null;
          ox += bounds.minX;
          oy += bounds.minY;
          current = entry.parentSessionId;
        }
        return { x: ox, y: oy };
      };
      const resolvePointFrame: PointFrameResolver = async (pt) => {
        const sessions = state.for(guest).cdpSessions;
        const iframes = [...sessions.entries()].filter(([, entry]) => entry.type === 'iframe' && entry.frameId);
        if (!iframes.length || !Number.isFinite(pt.x) || !Number.isFinite(pt.y)) return null;
        const hit = await cdp
          .call<{ frameId?: string; backendNodeId?: number }>(
            guest,
            'DOM.getNodeForLocation',
            { x: Math.round(pt.x), y: Math.round(pt.y), includeUserAgentShadowDOM: true },
            signal
          )
          .catch(() => null);
        let matchedSessionId = hit?.frameId
          ? iframes.find(([, entry]) => entry.frameId === hit.frameId)?.[0]
          : undefined;
        if (!matchedSessionId && hit?.backendNodeId) {
          const desc = await cdp
            .call<{ node?: { frameId?: string; contentDocument?: { frameId?: string } } }>(
              guest,
              'DOM.describeNode',
              { backendNodeId: hit.backendNodeId },
              signal
            )
            .catch(() => null);
          const fid = desc?.node?.contentDocument?.frameId || desc?.node?.frameId;
          if (fid) matchedSessionId = iframes.find(([, entry]) => entry.frameId === fid)?.[0];
        }
        if (matchedSessionId) {
          const offset = await frameOriginOffset(matchedSessionId);
          if (offset) {
            return {
              evaluate: evalInSession(matchedSessionId),
              point: { x: pt.x - offset.x, y: pt.y - offset.y },
            };
          }
        }
        for (const [sessionId, entry] of iframes) {
          if (!entry.frameId) continue;
          const parent = entry.parentSessionId ? { sessionId: entry.parentSessionId } : undefined;
          const owner = await cdp
            .call<{ backendNodeId?: number }>(guest, 'DOM.getFrameOwner', { frameId: entry.frameId }, signal, parent)
            .catch(() => null);
          if (!owner || !Number.isFinite(owner.backendNodeId)) continue;
          const box = await cdp
            .call<{ model?: { content?: number[]; border?: number[] } }>(
              guest,
              'DOM.getBoxModel',
              { backendNodeId: owner.backendNodeId },
              signal,
              parent
            )
            .catch(() => null);
          const bounds = quadBounds(box?.model);
          if (!bounds) continue;
          if (
            hit?.backendNodeId === owner.backendNodeId ||
            (pt.x >= bounds.minX && pt.x <= bounds.maxX && pt.y >= bounds.minY && pt.y <= bounds.maxY)
          ) {
            const offset = await frameOriginOffset(sessionId);
            if (offset) {
              return {
                evaluate: evalInSession(sessionId),
                point: { x: pt.x - offset.x, y: pt.y - offset.y },
              };
            }
          }
        }
        return null;
      };
      const scalePoint = (pt: { x: number; y: number }) => {
        const g = state.peek(guest)?.visualGrounding;
        if (g && g.imageWidth > 0 && g.imageHeight > 0 && g.viewportWidth > 0 && g.viewportHeight > 0) {
          return {
            x: pt.x * (g.viewportWidth / g.imageWidth),
            y: pt.y * (g.viewportHeight / g.imageHeight),
          };
        }
        return pt;
      };
      const runRefCall = async (candidate: string, declaration: string): Promise<unknown> => {
        const value = await services.refActions.callRef<unknown>(guest, candidate, declaration, [], signal);
        if (value && typeof value === 'object' && (value as { stale?: unknown }).stale === true) {
          throw new Error(`ref ${candidate} is stale; element is detached`);
        }
        return value;
      };
      const callRefWithRecovery = async (
        sourceRef: string,
        declaration: string,
        allowRecovery: boolean
      ): Promise<unknown> => {
        if (allowRecovery && refRecovery.source?.refs?.has(sourceRef) && typeof reply.withRefRecovery === 'function') {
          try {
            return await reply.withRefRecovery(
              guest,
              refRecovery,
              sourceRef,
              (candidate) => runRefCall(candidate, declaration),
              signal
            );
          } catch (error) {
            if (error instanceof RefRecoveryStopError || signal?.aborted) throw error;
            return null;
          }
        }
        const effective = refRecovery.replacements?.get(sourceRef) || sourceRef;
        try {
          return await runRefCall(effective, declaration);
        } catch (error) {
          if (signal?.aborted) throw error;
          return null;
        }
      };
      const readPayment = (targets: PaymentEvidenceTarget[], options?: { recheck?: boolean }) =>
        probePagePayment(
          (expression) => cdp.evaluate(guest, expression, signal),
          targets.map((t) => ('point' in t ? { point: scalePoint(t.point) } : t)),
          childEvaluators(),
          (ref, declaration) => callRefWithRecovery(ref, declaration, options?.recheck !== true),
          resolvePointFrame
        );
      const inspectRefFn = approvalInspectRefFunction();
      const enrichWithRefSet = (spec: { ref?: string }, dom: StepDomFacts | null): StepDomFacts | null => {
        const refs = state.peek(guest)?.refSet;
        if (!refs || !spec.ref) return dom;
        const effectiveRef = refRecovery.replacements?.get(spec.ref) || spec.ref;
        const fp = refs.refs instanceof Map ? (refs.refs.get(effectiveRef) ?? refs.refs.get(spec.ref)) : undefined;
        if (!fp) return dom;
        return enrichDomWithRefSnapshot(fp, dom);
      };
      const inspectLiveTargets = async (
        targets: Parameters<typeof inspectApprovalTargets>[1],
        options?: { recheck?: boolean }
      ) => {
        // Rule 4: ref-addressed targets are inspected directly in their exact frame/realm via callRef
        // (the same node dispatch acts on); activeElement targets inspect live focus across frames.
        const out: Array<StepDomFacts | null> = new Array(targets.length).fill(null);
        const evalSpecs: Parameters<typeof inspectApprovalTargets>[1] = [];
        const evalIndices: number[] = [];
        for (let idx = 0; idx < targets.length; idx++) {
          const spec = targets[idx];
          if (spec.ref && typeof services.refActions?.callRef === 'function') {
            const raw = await callRefWithRecovery(spec.ref, inspectRefFn, options?.recheck !== true);
            const parsed = raw === null ? { resolved: false, unresolved: true } : parseInspectedDomFacts(raw);
            out[idx] = enrichWithRefSet(spec, parsed);
          } else if (spec.useActive || spec.point || spec.selector) {
            let nextSpec = spec;
            const g = spec.point ? state.peek(guest)?.visualGrounding : undefined;
            if (
              spec.point &&
              g &&
              g.imageWidth > 0 &&
              g.imageHeight > 0 &&
              g.viewportWidth > 0 &&
              g.viewportHeight > 0
            ) {
              nextSpec = {
                ...spec,
                point: {
                  x: spec.point.x * (g.viewportWidth / g.imageWidth),
                  y: spec.point.y * (g.viewportHeight / g.imageHeight),
                },
              };
            }
            evalSpecs.push(nextSpec);
            evalIndices.push(idx);
          } else {
            // Target could not be resolved by the dispatcher's own resolver -> mark unresolved so approval asks.
            out[idx] = { resolved: false, unresolved: true };
          }
        }
        if (evalSpecs.length) {
          const inspected = await inspectApprovalTargets(
            (expression) => cdp.evaluate(guest, expression, signal),
            evalSpecs,
            childEvaluators(),
            resolvePointFrame
          );
          for (let i = 0; i < evalIndices.length; i++) {
            out[evalIndices[i]] = inspected[i];
          }
        }
        return out;
      };
      const preResolveApprovalTargets = async () => {
        if (!services.targets?.resolveTargetRefs) return;
        const shouldPreResolve = (step: { action?: unknown; submit?: unknown }) => {
          const act = String(step.action ?? '')
            .trim()
            .toLowerCase();
          return (
            step.submit === true ||
            act === 'click' ||
            act === 'upload' ||
            act === 'fill' ||
            act === 'type' ||
            act === 'select' ||
            act === 'press'
          );
        };
        if (action === 'sequence' && Array.isArray(command.steps) && command.steps.length) {
          const hasExplicitRef = command.steps.some((step) => Boolean(step?.ref));
          const targetSteps = command.steps
            .map((step, idx) => ({ step, idx }))
            .filter(({ step }) => !step?.ref && step?.target !== undefined && step?.target !== null);
          if (!hasExplicitRef && targetSteps.length > 0 && command.steps.some((step) => shouldPreResolve(step))) {
            try {
              const resolved = await services.targets.resolveTargetRefs(
                guest,
                targetSteps.map(({ step }) => step.target),
                signal
              );
              adoptResolvedTargets({ guest, services, refRecovery, effectBaseline }, resolved);
              for (let i = 0; i < targetSteps.length; i++) {
                targetSteps[i].step.ref = resolved[i].ref;
              }
            } catch {
              // Unresolved target leaves ref empty so approval probes mark it unresolved and ask.
            }
          }
          return;
        }
        if (action === 'fill' && Array.isArray(command.fields) && command.fields.length) {
          const hasExplicitRef = command.fields.some((field) => Boolean(field?.ref));
          const targetFields = command.fields.filter(
            (field) => !field?.ref && field?.target !== undefined && field?.target !== null
          );
          if (!hasExplicitRef && targetFields.length === command.fields.length && command.submit === true) {
            const resolved = await services.targets.resolveTargetRefs(
              guest,
              targetFields.map((field) => field.target),
              signal
            );
            adoptResolvedTargets({ guest, services, refRecovery, effectBaseline }, resolved);
            for (let i = 0; i < targetFields.length; i++) {
              targetFields[i].ref = resolved[i].ref;
            }
          }
          return;
        }
        if (
          action !== 'upload' &&
          !command.ref &&
          command.target !== undefined &&
          command.target !== null &&
          shouldPreResolve(command)
        ) {
          const resolved = await services.targets.resolveTargetRefs(guest, [command.target], signal);
          adoptResolvedTargets({ guest, services, refRecovery, effectBaseline }, resolved);
          command.ref = resolved[0].ref;
        }
      };
      const internalCmd = command as BrowserCommand & {
        _approvedStepBinding?: ApprovedSequenceStepBinding;
        _approvedStepKey?: string;
        _approvedSequenceSteps?: Array<ApprovedSequenceStepBinding | null>;
      };
      const rawBinding = internalCmd._approvedStepBinding;
      const approvedStepBinding: ApprovedSequenceStepBinding | undefined =
        rawBinding && typeof rawBinding === 'object' ? rawBinding : undefined;
      const approvedStepKey =
        typeof internalCmd._approvedStepKey === 'string' ? String(internalCmd._approvedStepKey) : undefined;
      delete internalCmd._approvedStepBinding;
      delete internalCmd._approvedStepKey;
      if (command.internalStep === true && (approvedStepBinding !== undefined || approvedStepKey !== undefined)) {
        // A step whose target was not resolved when the person was asked (an empty
        // key) binds no node: it was shown by what the command names.
        const expectedKey = approvedStepBinding ? approvedStepBinding.key : approvedStepKey || '';
        let liveDom: StepDomFacts | null = null;
        if (!approvedStepBinding?.focusBound && expectedKey) {
          const spec = inspectTargetOfStep(command);
          if (!spec) throw new Error('Browser Use approval target changed; nothing was dispatched');
          const [dom] = await inspectLiveTargets([spec], { recheck: true });
          if (!dom?.resolved || (dom.elementKey || '') !== expectedKey) {
            throw new Error('Browser Use approval target changed; nothing was dispatched');
          }
          liveDom = dom;
        } else if (!approvedStepBinding?.focusBound) {
          // A control an earlier step brought up had no node to check for
          // payment when the person was asked: it is resolved and read now.
          await preResolveApprovalTargets();
          const spec = command.ref ? inspectTargetOfStep(command) : null;
          if (spec) liveDom = (await inspectLiveTargets([spec], { recheck: true }))[0] ?? null;
        }
        // Rule 5: re-evaluate payment before dispatching an approved sequence step.
        const stepWithDom = { ...command, dom: liveDom };
        if (approvedStepBinding && !approvedStepBinding.payment && stepProbesPayment(stepWithDom)) {
          const targets: PaymentEvidenceTarget[] = approvedStepBinding.focusBound
            ? [
                stepIsImplicitSubmit(command)
                  ? { focused: true as const }
                  : { focused: true as const, implicitSubmit: false },
              ]
            : paymentTargetsOfCommand(stepWithDom);
          const probe = targets.length
            ? await readPayment(targets, { recheck: true })
            : { payment: false, failed: true };
          if (probe.payment) {
            throw new Error('Browser Use approval target changed; nothing was dispatched');
          }
          if (probe.failed) {
            throw new Error(PAYMENT_CHECK_FAILED);
          }
        }
        approvedElementKey = expectedKey || undefined;
      } else {
        await preResolveApprovalTargets();
        // An upload resolves its real target before the person is asked: a
        // `target` spec becomes the ref the handler will then use, and the
        // frame document that ref (or the open chooser) belongs to is bound.
        const uploadReceiver = async () => {
          if (!command.ref && command.target !== undefined && command.target !== null) {
            const resolved = await services.targets.resolveTargetRefs(guest, [command.target], signal);
            adoptResolvedTargets({ guest, services, refRecovery, effectBaseline }, resolved);
            command.ref = resolved[0].ref;
          }
          return services.refActions.uploadReceiver(guest, command.ref ? String(command.ref) : undefined, signal);
        };
        const initialDocumentId = browserDocumentId(state, guest);
        const approved = await approvals.approve(
          command,
          () => ({
            url: guest.getURL(),
            identity: browserDocumentId(state, guest),
          }),
          signal,
          action === 'upload' ? uploadReceiver : undefined,
          userWait,
          readPayment,
          inspectLiveTargets,
          (targetBox, isPayment) =>
            captureBoundPageCardContext({
              guest,
              background: targetIsBackground,
              expectedDocumentId: initialDocumentId,
              currentDocumentId: () => browserDocumentId(state, guest),
              pageIdentity: host.pageIdentity,
              captureScreenshot: services.screenshots.capture,
              evaluateFrames: (expression, evalSignal) =>
                typeof services.documents?.collect === 'function'
                  ? services.documents.collect(guest, expression, evalSignal)
                  : Promise.all([
                      cdp.evaluate(guest, expression, evalSignal),
                      ...childEvaluators().map((run) => run(expression)),
                    ]),
              payment: isPayment,
              targetRect: targetBox?.rect,
              viewport: targetBox?.viewport,
              signal,
            })
        );
        approvedReceiver = approved?.receiver;
        approvedElementKey = approved?.elementKey;
        if (approved?.approvedSequenceSteps) {
          internalCmd._approvedSequenceSteps = approved.approvedSequenceSteps;
        }
        if (action === 'sequence' && Array.isArray(command.steps) && refRecovery.replacements?.size) {
          command.steps = command.steps.map((step) => {
            if (!step || typeof step !== 'object') return step;
            const nextStep = { ...step };
            if (typeof nextStep.ref === 'string') {
              const replaced = refRecovery.replacements.get(nextStep.ref);
              if (replaced) nextStep.ref = replaced;
            }
            return nextStep;
          });
        }
      }
      await host.linkedSignIn?.beforeAction(guest, action, command, signal);
      const result = await handler({
        guest,
        command,
        action,
        signal,
        ownerSessionId,
        targetIsBackground,
        expected,
        preexistingPostcondition,
        hasScreenshotOptions,
        refRecovery,
        effectBaseline,
        actionSnapshot,
        services,
        approvedReceiver,
        approvedElementKey,
      });
      // A page that asks for a sign-in the profile has a saved login for.
      // On `open` it runs first, so the reveal shows the page as it ends up.
      const signedIn =
        command.internalStep === true || typeof command.savedAccount === 'string'
          ? null
          : await host.autoSignIn?.afterCommand({
              guest,
              sessionId: ownerSessionId,
              turnId,
              signal,
              observe: () =>
                reply.snapshotResult(guest, { action: 'snapshot', maxChars: command.maxChars }, signal, {
                  targetIsBackground,
                }),
            });
      const linked = command.internalStep === true ? '' : await linkedReplyLine(guest, ownerSessionId, turnId);
      // An open always answers with its placement (the transcript's "보기"
      // line reads it); a sign-in made on the way rides along as its note.
      if (opensForeground) {
        const placement = await revealOpenedPage(ownerSessionId, guest, signal);
        const note = signedIn ? savedSignInNote(signedIn.text) : '';
        return { text: state.redactText(guest, [placement, note, linked].filter(Boolean).join('\n\n')) };
      }
      const final = signedIn ?? result;
      return { ...final, text: state.redactText(guest, linked ? `${linked}\n\n${final.text}` : final.text) };
    } catch (error) {
      const message = state.redactText(guest, (error as Error).message || String(error));
      // A failed open (not a cancelled one) tells the shell why.
      if (opensForeground && !signal?.aborted) {
        lifecycle.reportOpenFailure(ownerSessionId, message, guest.isDestroyed() ? undefined : state.pageId(guest));
      }
      if (createdPage && lifecycle.discardCreatedPage(ownerSessionId, guest)) {
        throw new Error(`${message.replace(/\.?$/, '.')} The blank tab this command opened was closed.`);
      }
      throw new Error(message);
    }
  }

  async function linkedReplyLine(guest: WebContents, sessionId: string, turnId: number): Promise<string> {
    if (!host.linkedSignIn) return '';
    try {
      return await host.linkedSignIn.replyLine({ guest, sessionId, turnId });
    } catch (error) {
      if (!guest.isDestroyed()) {
        host.onDiagnostic?.('browser-linked-sign-in-reply-failed', {
          error: redactBrowserText(error instanceof Error ? error.message : String(error)),
        });
      }
      return '';
    }
  }

  /** The saved-login line an auto sign-in put ahead of its snapshot. */
  function savedSignInNote(text: string): string {
    const note = text.split('\n\n')[0];
    return note.startsWith(SAVED_SIGN_IN_DONE) || note.startsWith(SAVED_SIGN_IN_NEEDS_USER) ? note : '';
  }

  /** Every page the session holds now, visible or named. */
  function sessionPages(sessionId: string): Set<WebContents> {
    return new Set([
      ...browserSessions.visibleGuests(sessionId),
      ...[...browserSessions.backgroundPages(sessionId).values()].map((page) => page.guest),
    ]);
  }

  /** What the agent may tell the user about an `open`: exactly one of shown,
   *  pending (the conversation is not on screen) or failed (thrown). The
   *  transcript's "브라우저 · 보기" line reads the page id from the first two
   *  forms (renderer/browser-peek-line.tsx). */
  async function revealOpenedPage(sessionId: string, guest: WebContents, signal?: AbortSignal): Promise<string> {
    let placement: 'shown' | 'pending';
    let page: string;
    try {
      placement = await lifecycle.revealPage(sessionId, guest, signal);
      page = `page ${state.pageId(guest)} — ${guest.getTitle() || '(untitled)'} (${guest.getURL() || 'about:blank'})`;
    } catch (error) {
      // Cancellation stays cancellation, not a placement failure.
      throwIfBrowserCancelled(signal);
      throw new Error(`Could not show the page in the browser panel: ${(error as Error).message || String(error)}`);
    }
    if (placement === 'shown') return `Shown in the browser panel: ${page}.`;
    return (
      `Not on screen yet: ${page} is kept in this conversation's browser panel, which is not visible now; ` +
      'it appears when the user opens that panel. Do not tell the user it is on screen.'
    );
  }

  return runCommand;
}
