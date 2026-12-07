import { isSearchable } from '../../session-secrets';
import { READ_REF_NODE_IDENTITY_FN } from '../approval-inspect';
import { redactBrowserText } from '../redaction';
import { mutateRef } from './ref-mutation';
import { actionRef, adoptResolvedTargets } from './target';
import { type BrowserActionContext, defineBrowserActions } from './types';

/** After the control changed: forget the old refs, optionally submit, and
 *  reply with the settled snapshot plus any recovery notes. */
async function afterEdit(
  { guest, signal, refRecovery, actionSnapshot, services }: BrowserActionContext,
  submit: boolean
) {
  signal?.throwIfAborted();
  services.state.invalidateInteraction(guest);
  if (submit) await services.input.pressKey(guest, 'enter', signal);
  return services.reply.decorateRecovery(await actionSnapshot(), refRecovery);
}

const FILL_FIELD_SHAPE = 'each fill field requires ref or target and exactly one of text/value, values, or checked';

type FillField = NonNullable<BrowserActionContext['command']['fields']>[number];

function fieldOperation(
  { guest, signal, services }: BrowserActionContext,
  field: FillField
): { operation: (ref: string) => Promise<unknown>; isText: boolean } {
  const { refActions } = services;
  const hasText = typeof field?.text === 'string';
  const hasValue = typeof field?.value === 'string';
  const hasValues =
    Array.isArray(field?.values) && field.values.length > 0 && field.values.every((value) => typeof value === 'string');
  const hasChecked = typeof field?.checked === 'boolean';
  const payloadCount = Number(hasText || hasValue) + Number(hasValues) + Number(hasChecked);
  if (payloadCount !== 1 || (hasText && hasValue)) throw new Error(FILL_FIELD_SHAPE);
  if (hasValues) {
    return { operation: (ref) => refActions.selectRef(guest, ref, field.values as string[], signal), isText: false };
  }
  if (hasChecked) {
    return {
      operation: (ref) => refActions.setCheckedRef(guest, ref, field.checked as boolean, signal),
      isText: false,
    };
  }
  return {
    operation: (ref) => refActions.fillRef(guest, ref, String(field.text ?? field.value), signal),
    isText: true,
  };
}

/** Several fields in one call: every item is addressed by ref or every one by target, and a
 *  failure part-way reports how far it got without replaying any input. */
async function fillFields(
  context: BrowserActionContext,
  fields: NonNullable<BrowserActionContext['command']['fields']>
): Promise<void> {
  const { guest, command, signal, services } = context;
  const { state } = services;
  if (fields.length > 30) throw new Error('fill requires at most 30 fields');
  // Targets are resolved against ONE fresh observation before any field
  // changes; refs and targets cannot mix because that observation would
  // retire the caller's refs.
  const targeted = fields.filter((field) => !field?.ref && field?.target !== undefined && field?.target !== null);
  if (targeted.length && targeted.length !== fields.length) {
    throw new Error('fill.fields must address every item by ref or every item by target, not a mix');
  }
  let fieldRefs = fields.map((field) => String(field?.ref || ''));
  if (targeted.length) {
    const resolved = await services.targets.resolveTargetRefs(
      guest,
      fields.map((field) => field.target),
      signal
    );
    adoptResolvedTargets(context, resolved);
    fieldRefs = resolved.map((entry) => entry.ref);
  }
  let completed = 0;
  try {
    for (const [index, field] of fields.entries()) {
      const fieldRef = fieldRefs[index];
      if (!fieldRef) throw new Error(FILL_FIELD_SHAPE);
      const { operation, isText } = fieldOperation(context, field);
      await mutateRef(context, fieldRef, operation, isText);
      completed++;
    }
  } catch (error) {
    if (completed) state.invalidateInteraction(guest);
    if (signal?.aborted) throw signal.reason || error;
    const observation = await services.reply
      .snapshotResult(guest, { action: 'snapshot', maxChars: command.maxChars }, signal, {
        targetIsBackground: context.targetIsBackground,
      })
      .catch((snapshotError) => {
        if (signal?.aborted) throw signal.reason || snapshotError;
        return {
          text: `Fresh observation failed: ${String(snapshotError instanceof Error ? snapshotError.message : snapshotError)}`,
        };
      });
    throw new Error(
      `Fill stopped at field ${completed + 1} of ${fields.length}; ${completed} field(s) completed. ` +
        'Input was not replayed. Do not repeat completed fields; inspect the failing field before continuing. ' +
        `${error instanceof Error ? error.message : String(error)}\n\n${observation.text}`
    );
  }
}

export const formActions = defineBrowserActions({
  async fill(context) {
    const { guest, command, signal, services } = context;
    const { refActions } = services;
    if (typeof command.savedAccount === 'string') {
      // A stored login: the host matches the account to the page origin and
      // writes the password itself; the handler only learns whether the
      // form took it.
      signal?.throwIfAborted();
      const filled = await services.credentials.fillStored(guest, command.savedAccount, signal);
      signal?.throwIfAborted();
      if (!filled.passwordFilled) {
        throw new Error(
          filled.reason === 'no-password-field'
            ? 'no visible password field in this page (a sign-in form inside an embedded frame is never filled); ' +
                'open the sign-in form or its password step first'
            : 'the password field did not accept the stored login'
        );
      }
      return afterEdit(context, Boolean(command.submit));
    }
    const fields = Array.isArray(command.fields) ? command.fields : [];
    // A code or secret the caller marked: registered before the page sees it,
    // so no reply, snapshot or error of this session repeats it. Several
    // fields also spell one value in order (a code typed one character per
    // box is that code). Only searchable values are registered: the page's
    // registry replaces each value it holds wherever it appears.
    const sensitiveFields = fields.filter(
      (field) => command.sensitive === true || (field as { sensitive?: boolean })?.sensitive === true
    );
    if (command.sensitive === true || sensitiveFields.length > 0) {
      const entered = sensitiveFields
        .map((field) => (typeof field?.text === 'string' ? field.text : field?.value))
        .filter((value): value is string => typeof value === 'string' && value !== '');
      const joined = command.sensitive === true && entered.length > 1 ? [entered.join('')] : [];
      for (const value of [command.sensitive === true ? command.text : undefined, ...entered, ...joined]) {
        if (typeof value === 'string' && isSearchable(value)) refActions.rememberSecret(guest, value);
      }
    }
    if (!fields.length) {
      const ref = await actionRef(context);
      if (!ref) throw new Error('fill requires ref, target, or fields');
      // One control: text for an input, or a checked state for a checkbox
      // or radio; the schema admits exactly one of the two.
      const hasText = typeof command.text === 'string';
      const hasChecked = typeof command.checked === 'boolean';
      if (hasText === hasChecked) throw new Error('fill requires text or checked');
      await mutateRef(
        context,
        ref,
        async (recovered) => {
          if (hasChecked) await refActions.setCheckedRef(guest, recovered, command.checked as boolean, signal);
          else await refActions.fillRef(guest, recovered, command.text as string, signal);
        },
        hasText
      );
      return afterEdit(context, Boolean(command.submit));
    }
    await fillFields(context, fields);
    return afterEdit(context, Boolean(command.submit));
  },

  async type(context) {
    const { guest, command, signal, services } = context;
    const ref = await actionRef(context);
    if (!ref) throw new Error('type requires ref (from snapshot) or target');
    if (typeof command.text !== 'string') throw new Error('type requires text');
    if (command.sensitive === true && isSearchable(command.text)) {
      services.refActions.rememberSecret(guest, command.text);
    }
    await mutateRef(
      context,
      ref,
      (recovered) => services.refActions.typeRef(guest, recovered, command.text as string, signal),
      true
    );
    // typeText already dispatches Enter for a trailing '\n'; avoid sending Enter twice on one approval.
    const submitAfter = Boolean(command.submit) && !/\n\r*$/.test(command.text);
    return afterEdit(context, submitAfter);
  },

  async select(context) {
    const { guest, command, signal, refRecovery, services } = context;
    const { reply, refActions } = services;
    const ref = await actionRef(context);
    if (!ref) throw new Error('select requires ref (from snapshot) or target');
    const values = Array.isArray(command.values) ? command.values.map(String) : [];
    if (!values.length) {
      // Asking without a value reads the control instead of changing it, so
      // the page is left exactly as it was.
      const { options, total } = await reply.withRefRecovery(
        guest,
        refRecovery,
        ref,
        (recovered) => refActions.listSelectOptions(guest, recovered, signal),
        signal
      );
      const count = total ? `first ${options.length} of ${total}` : String(options.length);
      return reply.decorateRecovery(
        {
          text: options.length
            ? `Options for ${ref} (${count}):\n${options.map((option) => `- ${redactBrowserText(option)}`).join('\n')}`
            : `${ref} has no options.`,
        },
        refRecovery
      );
    }
    await mutateRef(context, ref, (recovered) => refActions.selectRef(guest, recovered, values, signal));
    return afterEdit(context, false);
  },

  async upload(context) {
    const { guest, command, signal, refRecovery, actionSnapshot, services, approvedReceiver, approvedElementKey } =
      context;
    const ref = await actionRef(context);
    if (ref && !refRecovery.source?.refs.has(ref)) {
      throw new Error('upload requires a ref from the latest snapshot; upload refs are never auto-recovered');
    }
    if (ref && approvedElementKey) {
      const liveKey = await services.refActions.callRef<string>(guest, ref, READ_REF_NODE_IDENTITY_FN, [], signal);
      if (!liveKey || liveKey !== approvedElementKey) {
        throw new Error('Browser Use approval target changed; nothing was dispatched');
      }
    }
    await services.refActions.uploadRef(
      guest,
      ref,
      Array.isArray(command.paths) ? command.paths.map(String) : [],
      signal,
      undefined,
      approvedReceiver
    );
    services.state.invalidateInteraction(guest);
    return actionSnapshot();
  },

  async handle_dialog({ guest, command, signal, actionSnapshot, services }) {
    await services.dialogs.handleDialog(guest, command.accept === true, command.promptText || '', signal);
    services.state.invalidateInteraction(guest);
    return actionSnapshot();
  },
});
