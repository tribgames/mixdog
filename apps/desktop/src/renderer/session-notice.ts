import { readSessionNotice, type SessionNotice, type SessionNoticeCode } from '../shared/session-notice';
import { t } from './i18n';

function localizedRouteReason(reason: string | undefined): string {
  switch (reason) {
    case 'quota_exhausted':
      return t('usage limit reached');
    case 'entitlement':
      return t('not included in the plan');
    case 'billing':
      return t('out of credits');
    case 'rate_limited':
      return t('rate-limited');
    case 'auth':
      return t('sign-in failed');
    case 'auth_required':
      return t('sign-in required');
    case 'permission':
      return t('access denied');
    case 'invalid_request':
      return t('model not available');
    case 'context_overflow':
      return t('context too long');
    default:
      return t('unavailable');
  }
}

function localizedNoticeReason(reason: string | undefined): string | null {
  switch (reason) {
    case 'timeout':
      return t('timed out');
    case 'aborted':
      return t('cancelled');
    case 'auth':
      return t('sign-in expired');
    case 'rate_limited':
      return t('rate-limited');
    case 'quota_exhausted':
      return t('usage limit reached');
    case 'billing':
      return t('out of credits');
    case 'entitlement':
      return t('not included in the plan');
    case 'permission':
      return t('access denied');
    case 'overloaded':
      return t('provider busy');
    case 'context_overflow':
      return t('context too long');
    case 'request_too_large':
      return t('request too large');
    case 'policy':
      return t('blocked by safety policy');
    case 'transient':
      return t('connection or server error');
    default:
      return null;
  }
}

const LEFT_OUT_PARAMS = new Set(['count', 'model', 'scope', 'kinds', 'reason', 'image', 'audio', 'video']);

/** What a request left out, as "images (2), audio (1)"; '' when a kind is not known here. */
function leftOutFiles(params: Record<string, string>): string {
  const names: Record<string, string> = { image: t('images'), audio: t('audio'), video: t('video') };
  const kinds = (params.kinds || '').split(',');
  if (!kinds.every((kind) => Object.hasOwn(names, kind))) return '';
  return kinds.map((kind) => (params[kind] ? `${names[kind]} (${params[kind]})` : names[kind])).join(', ');
}

/** Images, audio and video a request left out for its model; null for what is not known here: the notice's own text then
 *  says it. */
function leftOutText(params: Record<string, string>): string | null {
  if (Object.keys(params).some((name) => !LEFT_OUT_PARAMS.has(name))) return null;
  const model = params.model || '';
  // An older core names only the count and the model, of images in the message sent.
  const { scope = 'message', kinds = 'image', reason = 'unsupported' } = params;
  if (scope === 'message' && kinds === 'image' && reason === 'unsupported') {
    const count = params.count || '1';
    return count === '1'
      ? t('1 image in this message was not sent to {{model}} because it does not support images.', { model })
      : t('{{count}} images in this message were not sent to {{model}} because it does not support images.', {
          count,
          model,
        });
  }
  const files = scope === 'history' ? leftOutFiles(params) : '';
  if (files && reason === 'unsupported') {
    return t(
      'Files from earlier in this conversation are not sent to {{model}} because it does not support them: {{files}}.',
      { model, files }
    );
  }
  if (files && reason === 'limit') {
    return t(
      'Files from earlier in this conversation are not sent to {{model}} because the request would be too large: {{files}}.',
      { model, files }
    );
  }
  return null;
}

function unreadAttachmentText(file: string, reason: string | undefined): string | null {
  switch (reason) {
    case 'missing':
      return t('The model was not given the content of {{file}}: its stored copy is gone.', { file });
    case 'unreadable':
      return t('The model was not given the content of {{file}}: no text could be read from it.', { file });
    case 'timeout':
      return t('The model was not given the content of {{file}}: reading it took too long.', { file });
    case 'conversion':
      return t('The model was not given the content of {{file}}: it could not be converted.', { file });
    default:
      return null;
  }
}

export function sessionNoticeText(notice: SessionNotice): string | null {
  const { code, params } = notice;
  const agent = params.agent || '';
  switch (code) {
    case 'acp-images-not-sent': {
      const count = params.count || '1';
      const single = count === '1';
      if (params.reason === 'unsupported') {
        return single
          ? t('1 image in this message was not sent to {{agent}} because it does not support images.', { agent })
          : t('{{count}} images in this message were not sent to {{agent}} because it does not support images.', {
              count,
              agent,
            });
      }
      return single
        ? t('1 image in this message could not be read and was not sent to {{agent}}.', { agent })
        : t('{{count}} images in this message could not be read and were not sent to {{agent}}.', { count, agent });
    }
    case 'acp-files-not-sent':
      return t('Could not send attachment(s) to {{agent}} because they could not be read: {{files}}.', {
        agent,
        files: params.files || '',
      });
    case 'acp-mid-turn-summary-failed': {
      const reason = localizedNoticeReason(params.reason);
      return reason
        ? t(
            'Could not summarize the conversation mid-turn for {{agent}} ({{reason}}); continuing in the current session.',
            {
              agent,
              reason,
            }
          )
        : t('Could not summarize the conversation mid-turn for {{agent}}; continuing in the current session.', {
            agent,
          });
    }
    case 'acp-overflow-summary-failed': {
      const reason = localizedNoticeReason(params.reason);
      return reason
        ? t('Could not summarize the conversation after {{agent}} ran out of context ({{reason}}).', {
            agent,
            reason,
          })
        : t('Could not summarize the conversation after {{agent}} ran out of context.', { agent });
    }
    case 'acp-tools-unconnected':
      return t("{{agent}} did not connect to Mixdog's tool server, so it is working with its own tools only.", {
        agent,
      });
    case 'acp-session-reopened-summarized':
      return t(
        '{{agent}} could not reopen its earlier session, so the conversation above was summarized for the new one.',
        { agent }
      );
    case 'acp-call-refused':
      return t('{{agent}} was not allowed to run "{{call}}" in this session.', { agent, call: params.call || '' });
    case 'acp-call-no-approver':
      return t('{{agent}} was not allowed to run "{{call}}" because nobody in this session can approve it.', {
        agent,
        call: params.call || '',
      });
    case 'acp-tools-excluded': {
      const count = params.count || '1';
      const tools = params.tools || '';
      return count === '1'
        ? t('Excluded 1 incompatible tool from {{agent}}: {{tools}}.', { agent, tools })
        : t('Excluded {{count}} incompatible tools from {{agent}}: {{tools}}.', { agent, count, tools });
    }
    case 'acp-stopped-early':
      if (params.reason === 'max_tokens') {
        return t('{{agent}} stopped early because it reached its output token limit.', { agent });
      }
      if (params.reason === 'max_turn_requests') {
        return t('{{agent}} stopped early because it reached its model request limit for one turn.', { agent });
      }
      return t('{{agent}} stopped early.', { agent });
    case 'quota-turn-unresumable':
      return t('This turn cannot be resumed automatically. Send a new message to continue.');
    case 'compact-nothing-to-compact':
      return t('Nothing to compact.');
    case 'compact-already-scheduled':
      return t('Compaction is already scheduled for the end of this turn.');
    case 'compact-scheduled':
      return t('Compaction scheduled: it will run when the current turn finishes.');
    case 'compaction-limit-reached':
      if (params.reason !== 'no_progress') {
        return null;
      }
      return t(
        'Automatic compaction ran {{limit}} times in quick succession without an edit or reply and is off for the rest of this turn.',
        { limit: params.limit || params.count || '4' }
      );
    case 'goal-resume-failed': {
      const reason = localizedNoticeReason(params.reason);
      return reason ? t('Could not resume the goal ({{reason}}).', { reason }) : t('Could not resume the goal.');
    }
    case 'allow-not-saved':
      return t('Allowed this once. The setting could not be saved.');
    case 'safety-refusal':
      return t('The model refused to respond (safety refusal) — retry or rephrase your prompt.');
    case 'stop-hook-cannot-continue':
      return t('A stop hook asked to continue, but the turn cannot continue.');
    case 'stop-hook-limit-reached':
      return t('Stop hook continuation limit ({{limit}}) reached; ending turn.', { limit: params.limit || '1' });
    case 'stop-hook-no-reason':
      return t('A {{event}} hook blocked the stop without a reason and was ignored.', {
        event: params.event || 'Stop',
      });
    case 'stop-hook-unattended':
      return t('A {{event}} hook blocked the stop of an unattended session and was ignored.', {
        event: params.event || 'Stop',
      });
    case 'tool-schema-excluded':
      return t(
        'Tool "{{name}}" was excluded from this session\'s requests because its input schema is invalid at {{pointer}}. Fix the tool\'s schema or disable the tool.',
        { name: params.name || '', pointer: params.pointer || '/' }
      );
    case 'provider-model-substituted':
      return t('{{from}} is no longer offered — continuing on {{to}}.', {
        from: params.from || '',
        to: params.to || '',
      });
    case 'provider-model-redirected':
      return t('{{from}} is now served by Google as {{to}} (redirect effective {{date}}; billed at {{to}} rates).', {
        from: params.from || '',
        to: params.to || '',
        date: params.date || '',
      });
    case 'provider-images-not-sent':
      return leftOutText(params);
    case 'attachment-not-read':
      return unreadAttachmentText(params.file || '', params.reason);
    case 'route-switched':
      return t('{{from}} {{reason}} — switched to {{to}}.', {
        from: params.from || '',
        reason: localizedRouteReason(params.reason),
        to: params.to || '',
      });
    case 'route-recovered':
      return t('{{to}} is available again — switched back from {{from}}.', {
        from: params.from || '',
        to: params.to || '',
      });
    case 'mcp-sign-in-started':
      return t('MCP sign-in started for {{name}}.', { name: params.name || '' });
    case 'mcp-signed-out':
      return t('Signed out of MCP server {{name}}.', { name: params.name || '' });
    case 'acp-agent-off':
      return t('ACP agents are turned off in Settings.');
    case 'acp-agent-not-installed':
      return t('{{agent}} is not installed: "{{command}}" was not found. Install it in Settings.', {
        agent,
        command: params.command || '',
      });
    case 'acp-agent-version-too-old':
      return t('{{agent}} {{version}} is too old; {{minVersion}} or later is needed. Update it in Settings.', {
        agent,
        version: params.version || '',
        minVersion: params.minVersion || '',
      });
    case 'acp-agent-signed-out':
      return t('{{agent}} is signed out. Sign in to it in Settings.', { agent });
    case 'acp-agent-version-unknown':
      return t("{{agent}}'s version could not be read.", { agent });
    case 'acp-agent-unsupported':
      return t('{{agent}} ({{provider}}) does not run on this computer.', {
        agent,
        provider: params.provider || '',
      });
    case 'acp-agent-start-failed':
      return t('{{agent}} did not start.', { agent });
    case 'acp-agent-waiting':
      return t('{{agent}} is not ready yet.', { agent });
    case 'acp-agent-no-models':
      return t('{{agent}} is signed in, but it reported no models to run.', { agent });
    case 'acp-session-closed-starting':
      return t('The session was closed while {{agent}} was starting.', { agent });
    case 'acp-agent-checking':
      return t('{{agent}} is still being checked.', { agent });
    case 'acp-agent-fault':
      return t('{{agent}} encountered an error.', { agent });
    case 'acp-session-closed':
      return t('The {{agent}} session closed unexpectedly.', { agent });
    case 'acp-nothing-sendable':
      return t('Nothing in this message could be sent to {{agent}}.', { agent });
    case 'acp-summary-failed': {
      const reason = localizedNoticeReason(params.reason);
      return reason
        ? t('Could not summarize the conversation for {{agent}} ({{reason}}).', { agent, reason })
        : t('Could not summarize the conversation for {{agent}}.', { agent });
    }
    case 'acp-save-failed':
      if (params.subject === 'dispatch_intent') {
        if (params.cause === 'closed') {
          return t('The continuation prompt could not be saved because the session closed.');
        }
        if (params.cause === 'cancelled') {
          return t('The continuation prompt was cancelled before it could be saved.');
        }
        return t('The continuation prompt could not be saved.');
      }
      if (params.cause === 'closed') {
        return t('The reply could not be saved because the session closed.');
      }
      if (params.cause === 'cancelled') {
        return t('The reply was cancelled before it could be saved.');
      }
      return t('The reply could not be saved.');
    case 'acp-model-unsupported': {
      const provider = params.provider || '';
      const model = params.model || '';
      const runnerAgent = params.runnerAgent || '';
      const runnerProvider = params.runnerProvider || '';
      if (model && runnerAgent) {
        return t(
          '{{agent}} ({{provider}}) does not run "{{model}}". Choose it under {{runnerAgent}} ({{runnerProvider}}).',
          { agent, provider, model, runnerAgent, runnerProvider }
        );
      }
      if (model) {
        return t('{{agent}} ({{provider}}) does not run "{{model}}".', { agent, provider, model });
      }
      if (runnerAgent) {
        return t(
          '{{agent}} ({{provider}}) does not run its default model. Choose it under {{runnerAgent}} ({{runnerProvider}}).',
          { agent, provider, runnerAgent, runnerProvider }
        );
      }
      return t('{{agent}} ({{provider}}) does not run its default model.', { agent, provider });
    }
    case 'acp-no-working-folder':
      return t('The session has no working folder to start the agent in.');
    case 'acp-prompt-rebuild-failed':
      return t('Could not rebuild the session prompt after summarizing the conversation.');
    case 'heartbeat-breaker-tripped': {
      const failures = params.count || '';
      return params.kind === 'parse'
        ? t(
            'Heartbeat: the Maintainer model gave {{failures}} unusable replies in a row, so heartbeat checks no longer ask it until the app restarts or its model changes. Only failing routines wake Mixy meanwhile.',
            { failures }
          )
        : t(
            'Heartbeat: the Maintainer model gave {{failures}} failed calls in a row, so heartbeat checks no longer ask it until the app restarts or its model changes. Only failing routines wake Mixy meanwhile.',
            { failures }
          );
    }
    case 'disk-full-stopped':
      return t('The disk is full, so the turn stopped. Unsaved messages are saved once there is room.');
    case 'worktree-setup':
      if (params.status === 'cancelled') return t('Installing dependencies was cancelled.');
      return t('Some dependencies were not installed.');
  }
}

/** Localizes a transcript notice row or runtime toast carrying a known `code`, or null. */
export function localizeSessionNotice(
  value: unknown
): { code: SessionNoticeCode; text: string; detail?: string } | null {
  const notice = readSessionNotice(value);
  if (!notice) return null;
  const text = sessionNoticeText(notice);
  if (!text) return null;
  return notice.detail ? { code: notice.code, text, detail: notice.detail } : { code: notice.code, text };
}
