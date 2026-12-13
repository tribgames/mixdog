/** Every action kind, in the order the profile's permission table lists them. */
export const ACTION_KINDS = Object.freeze([
  'comment',
  'review',
  'message',
  'email',
  'publish',
  'form',
  'payment',
  'delete',
  'trash',
  'browser_submit',
  'browser_post',
  'browser_upload',
]);
const UNREMEMBERED_ACTIONS = new Set(['payment', 'delete']);

const TOOL_ACTION_PATTERN = /^tool:[A-Za-z0-9_.:-]{1,120}$/;
const TOOL_ACTION_PREFIX = 'tool:';
const BROWSER_SITE_PREFIX = 'browser_site:';
const BROWSER_SITE_PATTERN = /^browser_site:https?:\/\/[^\s/?#]{1,180}$/;
const BROWSER_UPLOAD_SITE_PREFIX = 'browser_upload_site:';
const BROWSER_UPLOAD_SITE_PATTERN = /^browser_upload_site:https?:\/\/[^\s/?#]{1,180}$/;
/** Tools whose approvals change what agents may do or are the user prompt
 *  itself: always answered once, whatever asked. */
const UNREMEMBERED_TOOLS = new Set(['setup', 'ask_user', 'handoff_user']);

/** Whether `value` is a per-tool grant key (`tool:<name>`) that may be remembered. */
export function isToolAction(value) {
  return (
    typeof value === 'string' &&
    TOOL_ACTION_PATTERN.test(value) &&
    !UNREMEMBERED_TOOLS.has(value.slice(TOOL_ACTION_PREFIX.length))
  );
}

/** Whether `value` is a per-site Browser Use grant key (`browser_site:<origin>`
 *  for submits/posts or `browser_upload_site:<origin>` for file uploads). */
export function isBrowserSiteAction(value) {
  return (
    typeof value === 'string' &&
    ((value.startsWith(BROWSER_SITE_PREFIX) && BROWSER_SITE_PATTERN.test(value)) ||
      (value.startsWith(BROWSER_UPLOAD_SITE_PREFIX) && BROWSER_UPLOAD_SITE_PATTERN.test(value)))
  );
}

/** The grant key of a tool's hook ask, or '' when that tool is never remembered. */
export function toolActionOf(name) {
  const key = `${TOOL_ACTION_PREFIX}${name}`;
  return isToolAction(key) ? key : '';
}

/** Whether "don't ask again" (an `allow` grant) may exist for `kind`: an action
 *  kind other than a payment or permanent delete, a per-tool key, or an existing
 *  browser site key. */
export function isRememberableAction(kind) {
  return (
    (ACTION_KINDS.includes(kind) && !UNREMEMBERED_ACTIONS.has(kind)) || isToolAction(kind) || isBrowserSiteAction(kind)
  );
}

/** Whether `kind` is a payment or permanent delete: it asks every time,
 *  whatever else is allowed (also by the "Allow all actions" developer option). */
export function isAlwaysAskAction(kind) {
  return UNREMEMBERED_ACTIONS.has(kind);
}
