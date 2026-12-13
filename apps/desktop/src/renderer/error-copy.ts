import { t } from './i18n';

// Runtime phrases use explicit translation keys so catalog extraction keeps
// them even though the failure classifier itself runs outside the renderer.
const copy = new Map<string, () => string>([
  ['An attached image exceeds the provider limit.', () => t('An attached image exceeds the provider limit.')],
  ['Use smaller or fewer images, then try again.', () => t('Use smaller or fewer images, then try again.')],
  ['The request exceeds the size limit.', () => t('The request exceeds the size limit.')],
  [
    'Remove some attachments or shorten the message, then try again.',
    () => t('Remove some attachments or shorten the message, then try again.'),
  ],
  ['You reached the provider usage limit.', () => t('You reached the provider usage limit.')],
  [
    'Wait for the limit to reset, or choose another account.',
    () => t('Wait for the limit to reset, or choose another account.'),
  ],
  ['Check the connection, then try again.', () => t('Check the connection, then try again.')],
  ['Check your sign-in or API key, then try again.', () => t('Check your sign-in or API key, then try again.')],
  ['The provider rejected this request.', () => t('The provider rejected this request.')],
  ['Review the details, then try again.', () => t('Review the details, then try again.')],
  ['Sign-in expired.', () => t('Sign-in expired.')],
  ['Sign in again from Providers.', () => t('Sign in again from Providers.')],
  ['Something went wrong.', () => t('Something went wrong.')],
  ['Try again.', () => t('Try again.')],
  ['The provider is busy right now.', () => t('The provider is busy right now.')],
  ['Try again in a moment, or switch to another model.', () => t('Try again in a moment, or switch to another model.')],
  ['The provider is temporarily limiting requests.', () => t('The provider is temporarily limiting requests.')],
  ['Try again in a moment.', () => t('Try again in a moment.')],
  ["This model isn't included in your plan.", () => t("This model isn't included in your plan.")],
  [
    'Upgrade your plan, or choose another model or provider.',
    () => t('Upgrade your plan, or choose another model or provider.'),
  ],
  [
    'This provider account is out of credits or at its spend limit.',
    () => t('This provider account is out of credits or at its spend limit.'),
  ],
  [
    'Check your billing with the provider, then try again.',
    () => t('Check your billing with the provider, then try again.'),
  ],
  ["You don't have access to this resource.", () => t("You don't have access to this resource.")],
  [
    'Check your account permissions, or choose another model.',
    () => t('Check your account permissions, or choose another model.'),
  ],
  ['The conversation is too long for this model.', () => t('The conversation is too long for this model.')],
  ['Compact the conversation, or start a new one.', () => t('Compact the conversation, or start a new one.')],
  [
    'The provider refused this request under its safety policy.',
    () => t('The provider refused this request under its safety policy.'),
  ],
  ['Rephrase the request, or choose another model.', () => t('Rephrase the request, or choose another model.')],
  [
    'The requested service tier is unavailable right now.',
    () => t('The requested service tier is unavailable right now.'),
  ],
  ['Switch to the standard tier, or try again later.', () => t('Switch to the standard tier, or try again later.')],
  ["This model isn't available for this account.", () => t("This model isn't available for this account.")],
  [
    'Choose another model, or check the model and endpoint in Providers.',
    () => t('Choose another model, or check the model and endpoint in Providers.'),
  ],
  [
    "The provider couldn't find the requested model or endpoint.",
    () => t("The provider couldn't find the requested model or endpoint."),
  ],
  ['The provider rejected a tool definition.', () => t('The provider rejected a tool definition.')],
  [
    'Disable the tool or MCP server named in the details, then try again.',
    () => t('Disable the tool or MCP server named in the details, then try again.'),
  ],
]);

/** One of the error presentation's fixed sentences in the UI language; undefined for any other text. */
export function fixedErrorCopy(text: string): string | undefined {
  return copy.get(text)?.();
}
