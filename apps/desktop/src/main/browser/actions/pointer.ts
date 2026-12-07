import type { WebContents } from 'electron';

import { READ_REF_NODE_IDENTITY_FN, inspectApprovalTargets } from '../approval-inspect';
import { OFFSCREEN_VIEWPORT } from '../host-types';
import { normalizeModifierMask, normalizeMouseButton } from '../input';
import { redactBrowserText } from '../redaction';
import {
  type BrowserScrollTextMatch,
  browserScrollTextApplyExpression,
  browserScrollTextMatchExpression,
} from '../scroll-text';
import { mutateRef } from './ref-mutation';
import { actionRef, dragRefs } from './target';
import { type BrowserActionContext, defineBrowserActions } from './types';

function pointerKind(command: BrowserActionContext['command'], action: string): 'mouse' | 'touch' {
  const pointer = String(command.pointer || 'mouse')
    .trim()
    .toLowerCase();
  if (pointer !== 'mouse' && pointer !== 'touch') {
    throw new Error(`${action} pointer must be mouse or touch`);
  }
  return pointer;
}

/** Resolve a ref (recovering a stale one once) or a coordinate target. */
async function targetPoint(
  { guest, command, signal, refRecovery, services }: BrowserActionContext,
  ref: string | undefined,
  x: unknown,
  y: unknown,
  label: string
): Promise<{ x: number; y: number }> {
  if (ref) {
    return services.reply.withRefRecovery(
      guest,
      refRecovery,
      ref,
      (recovered) => services.refPoints.resolveRefPoint(guest, recovered, signal, command),
      signal
    );
  }
  return services.refPoints.visualPoint(guest, command, x, y, label, signal);
}

async function finish(context: BrowserActionContext, semantic: boolean) {
  const result = await context.actionSnapshot();
  return semantic ? context.services.reply.decorateRecovery(result, context.refRecovery) : result;
}

export const pointerActions = defineBrowserActions({
  async click(context) {
    const { guest, command, signal, services } = context;
    const pointer = pointerKind(command, 'click');
    const ref = await actionRef(context);
    const semantic = Boolean(ref);
    const point = await targetPoint(context, ref, command.x, command.y, 'click');
    const button = normalizeMouseButton(command.button);
    const modifiers = normalizeModifierMask(command.modifiers);
    const effectiveRef = ref && (context.refRecovery.replacements.get(ref) || ref);
    const finishGuard = effectiveRef ? await services.refPoints.guardRef(guest, effectiveRef, signal) : undefined;
    services.state.invalidateInteraction(guest);
    try {
      if (context.approvedElementKey && effectiveRef) {
        const liveKey = await services.refActions.callRef<string>(
          guest,
          effectiveRef,
          READ_REF_NODE_IDENTITY_FN,
          [],
          signal
        );
        if (!liveKey || liveKey !== context.approvedElementKey) {
          throw new Error('Browser Use approval target changed; nothing was dispatched');
        }
      }
      if (pointer === 'touch') {
        if (command.doubleClick || command.button !== undefined || command.modifiers !== undefined) {
          throw new Error('click pointer=touch does not accept button, modifiers, or doubleClick');
        }
        await services.input.tapAt(guest, point, signal);
      } else {
        await services.input.clickAt(guest, point.x, point.y, command.doubleClick ? 2 : 1, button, modifiers, signal);
      }
    } finally {
      await finishGuard?.();
    }
    return finish(context, semantic);
  },

  async hover(context) {
    const { guest, command, signal, services } = context;
    const ref = await actionRef(context);
    const semantic = Boolean(ref);
    const point = await targetPoint(context, ref, command.x, command.y, 'hover');
    services.state.invalidateInteraction(guest);
    await services.input.hoverAt(guest, point.x, point.y, signal);
    return finish(context, semantic);
  },

  async drag(context) {
    const { guest, command, signal, services } = context;
    const pointer = pointerKind(command, 'drag');
    // Both ends take a snapshot-free target, as every other pointer action
    // does. A draggable element with no accessible name carries no ref, so
    // requiring one meant grounding coordinates just to move it.
    const { source: sourceRef, destination: destinationRef } = await dragRefs(context);
    const semantic = Boolean(sourceRef);
    const source = await targetPoint(context, sourceRef, command.x, command.y, 'drag');
    const destination = semantic
      ? await services.reply.withRefRecovery(
          guest,
          context.refRecovery,
          destinationRef as string,
          (ref) => services.refPoints.resolveRefPoint(guest, ref, signal, command),
          signal
        )
      : await targetPoint(context, undefined, command.targetX, command.targetY, 'drag target');
    services.state.invalidateInteraction(guest);
    if (pointer === 'touch') {
      await services.input.swipeAt(guest, source, destination, signal);
    } else {
      await services.input.dragAt(guest, source, destination, signal);
    }
    return finish(context, semantic);
  },

  async press({ guest, command, signal, actionSnapshot, services, approvedElementKey }) {
    if (approvedElementKey) {
      const childEvaluators = [...services.state.for(guest).cdpSessions]
        .filter(([, entry]) => entry.type === 'iframe')
        .map(([sessionId]) => async (expression: string) => {
          const response = await services.cdp.call<{
            result?: { value?: unknown };
            exceptionDetails?: unknown;
          }>(guest, 'Runtime.evaluate', { expression, returnByValue: true }, signal, { sessionId });
          if (response.exceptionDetails) throw new Error('child frame eval failed');
          return response.result?.value;
        });
      const [dom] = await inspectApprovalTargets(
        (expression) => services.cdp.evaluate(guest, expression, signal),
        [{ useActive: true }],
        childEvaluators
      );
      if (!dom?.resolved || !dom.elementKey || dom.elementKey !== approvedElementKey) {
        throw new Error('Browser Use approval target changed; nothing was dispatched');
      }
    }
    services.state.invalidateInteraction(guest);
    await services.input.pressKey(guest, command.key || '', signal);
    return actionSnapshot();
  },

  async scroll(context) {
    const { guest, command, signal, refRecovery, actionSnapshot, services } = context;
    const { cdp, state, reply, snapshots, refPoints, input } = services;
    const dx = Number.isFinite(command.dx) ? Math.trunc(command.dx as number) : 0;
    const dy = Number.isFinite(command.dy) ? Math.trunc(command.dy as number) : null;
    const effectiveDy = dy === null && command.dx !== undefined ? 0 : dy;
    const semantic = Boolean(command.ref) || (command.target !== undefined && command.target !== null);
    const coordinate = command.snapshotId !== undefined || command.x !== undefined || command.y !== undefined;
    const wantedText = String(command.text || '').trim();
    if ([semantic, coordinate, Boolean(wantedText)].filter(Boolean).length > 1) {
      throw new Error('scroll accepts only one target form');
    }
    if (wantedText) return scrollToText(context, wantedText);
    if (coordinate && (!command.snapshotId || !Number.isFinite(command.x) || !Number.isFinite(command.y))) {
      throw new Error('scroll coordinate target requires snapshotId, x, and y');
    }
    if (semantic) {
      const moved = await mutateRef(
        context,
        (await actionRef(context)) as string,
        (ref) =>
          snapshots.evaluateRefScript(guest, ref, scrollWithinRefScript(dx, effectiveDy), signal, 5_000) as Promise<{
            changed: boolean;
          }>
      );
      if (moved.changed) services.documents.recordScroll(guest);
      state.invalidateInteraction(guest);
      return reply.decorateRecovery(await actionSnapshot(), refRecovery);
    }
    if (coordinate) {
      const point = await refPoints.visualPoint(guest, command, command.x, command.y, 'scroll', signal);
      state.invalidateInteraction(guest);
      await input.scrollAt(
        guest,
        point,
        dx,
        effectiveDy === null ? Math.round(OFFSCREEN_VIEWPORT.height * 0.8) : effectiveDy,
        signal
      );
      return actionSnapshot();
    }
    state.invalidateInteraction(guest);
    await cdp.evaluate<{ scrollY: number; scrollHeight: number; viewportHeight: number }>(
      guest,
      windowScrollScript(dx, effectiveDy),
      signal
    );
    return actionSnapshot();
  },
});

function windowScrollScript(dx: number, effectiveDy: number | null): string {
  return `(() => {
    window.scrollBy({
      left: ${String(dx)},
      top: ${effectiveDy === null ? 'Math.round(window.innerHeight * 0.8)' : String(effectiveDy)},
      behavior: 'instant'
    });
    return {
      scrollY: Math.round(window.scrollY),
      scrollHeight: Math.round(document.documentElement.scrollHeight),
      viewportHeight: Math.round(window.innerHeight),
    };
  })()`;
}

async function scrollToText(context: BrowserActionContext, wantedText: string) {
  const { guest, signal, refRecovery, actionSnapshot, services } = context;
  const found = await scrollTextIntoView(services.documents, guest, wantedText, signal);
  if (found === null) {
    throw new Error(`scroll text ${JSON.stringify(wantedText)} was not found on this page; nothing was scrolled`);
  }
  services.state.invalidateInteraction(guest);
  const result = services.reply.decorateRecovery(await actionSnapshot(), refRecovery);
  const reached = found ? `Scrolled to ${JSON.stringify(redactBrowserText(found))}.\n\n` : '';
  return { ...result, text: `${reached}${result.text}` };
}

/** Two passes over every frame: each one reports whether it holds the phrase,
 * then only the frame the host picked scrolls. One phrase on two frames must
 * not make both of them jump. */
async function scrollTextIntoView(
  documents: BrowserActionContext['services']['documents'],
  guest: WebContents,
  wantedText: string,
  signal?: AbortSignal
): Promise<string | null> {
  const matches = await documents.collect<BrowserScrollTextMatch>(
    guest,
    browserScrollTextMatchExpression(wantedText),
    signal
  );
  const match = matches.find((entry) => entry.found);
  if (!match) return null;
  const applied = await documents.collect<{ scrolled: boolean }>(
    guest,
    browserScrollTextApplyExpression(match.token),
    signal
  );
  // The matched line, or '' when the frame did not say which line it was.
  return applied.some((entry) => entry.scrolled) ? match.text || '' : null;
}

/** Scroll the nearest scrollable ancestor of the ref'd element. */
function scrollWithinRefScript(dx: number, effectiveDy: number | null): string {
  return `(() => {
    const wantsX = ${String(dx !== 0)};
    const wantsY = ${String(effectiveDy === null || effectiveDy !== 0)};
    let scroller = element;
    while (scroller) {
      const style = getComputedStyle(scroller);
      const canX = /(auto|scroll|overlay)/.test(style.overflowX)
        && scroller.scrollWidth > scroller.clientWidth;
      const canY = /(auto|scroll|overlay)/.test(style.overflowY)
        && scroller.scrollHeight > scroller.clientHeight;
      if ((wantsX && canX) || (wantsY && canY)) break;
      scroller = scroller.parentElement;
    }
    scroller ||= document.scrollingElement || document.documentElement;
    const before = [scroller.scrollLeft, scroller.scrollTop];
    scroller.scrollBy({
      left: ${String(dx)},
      top: ${effectiveDy === null ? 'Math.round(scroller.clientHeight * 0.8)' : String(effectiveDy)},
      behavior: 'instant'
    });
    return {
      changed: scroller.scrollLeft !== before[0] || scroller.scrollTop !== before[1],
      scrollLeft: Math.round(scroller.scrollLeft),
      scrollTop: Math.round(scroller.scrollTop),
    };
  })()`;
}
