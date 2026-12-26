import { codedErrorCode, displayErrorMessage, errorParams } from '../shared/coded-error';
import { LOCAL_PROVIDER_DISK_CRITICAL, MEDIA_DISK_CRITICAL } from '../shared/disk-error-codes';
import { PROJECT_UNAVAILABLE, SELECTED_FILE_GRANT_UNAVAILABLE } from '../shared/file-error-codes';
import {
  MCP_API_KEY_REQUIRED,
  MCP_COMMAND_OR_URL_REQUIRED,
  MCP_CREDENTIAL_STORE,
  MCP_DISABLED,
  MCP_GMAIL_ADDRESS_INVALID,
  MCP_GMAIL_APP_PASSWORD_UNAVAILABLE,
  MCP_GMAIL_AUTH_FAILED,
  MCP_GMAIL_NETWORK_ERROR,
  MCP_GMAIL_PASSWORD_INVALID,
  MCP_GMAIL_PASSWORD_MISSING,
  MCP_GMAIL_PASSWORD_REJECTED,
  MCP_INSECURE_URL,
  MCP_INSECURE_WEBSOCKET_URL,
  MCP_INVALID_CALLBACK,
  MCP_INVALID_CONFIG,
  MCP_INVALID_TIMEOUT,
  MCP_INVALID_URL,
  MCP_URL_CREDENTIALS,
  MCP_LOGIN_NOT_COMPLETED,
  MCP_LOGIN_NOT_FOUND,
  MCP_LOGIN_NOT_PENDING,
  MCP_LOGIN_TIMED_OUT,
  MCP_MULTIPLE_ACCOUNTS,
  MCP_NAME_REQUIRED,
  MCP_NAME_TAKEN,
  MCP_NO_OAUTH,
  MCP_NOT_CONFIGURED,
  MCP_NOT_SIGNED_IN,
  MCP_PLUGIN_MANAGED,
  MCP_PLUGIN_NO_SERVERS,
  MCP_PLUGIN_NOT_REGISTERED,
  MCP_PROBE_NO_OAUTH,
  MCP_PROBE_TIMEOUT,
  MCP_PROBE_UNREACHABLE,
  MCP_SCOPE_CLOSED,
  MCP_SCOPE_NOT_GRANTED,
  MCP_SESSION_UNAVAILABLE,
  MCP_UNKNOWN_CONNECTOR,
} from '../shared/mcp-error-codes';
import { JUDGE_ADDRESS_INSECURE, JUDGE_ADDRESS_INVALID } from '../shared/judge-error-codes';
import { isMediaCode, mediaErrorCode } from '../shared/media-error-codes';
import {
  MEMORY_RUNTIME_CREATING,
  MEMORY_RUNTIME_FAILED,
  MEMORY_RUNTIME_INSTALLING,
  MEMORY_RUNTIME_PREPARING,
  MEMORY_RUNTIME_RECOVERING,
  MEMORY_RUNTIME_STARTING,
  MEMORY_RUNTIME_UNSUPPORTED_PATH,
} from '../shared/memory-error-codes';
import { REMOTE_DESKTOP_ONLY } from '../shared/remote-error-codes';
import { CORE_TAKES_NO_REFERENCE_CODE } from '../shared/core-lanes/blob-ref-fields';
import { RELAY_PAYLOAD_TOO_LARGE_CODE } from '../shared/remote-payload-limit';
import { ROOM_MEMBER_SWITCHED_OFF } from '../shared/room-error-codes';
import {
  SCHEDULE_CRON_INVALID,
  SCHEDULE_CRON_REASON_FIELD_COUNT,
  SCHEDULE_NAME_TAKEN,
  SCHEDULE_RENAME_RELOAD_FAILED,
  SCHEDULE_RENAME_RUNNING,
  SCHEDULE_RENAME_UNCERTAIN,
} from '../shared/schedule-error-codes';
import {
  VOICE_CANCELLED,
  VOICE_CONVERSION_FAILED,
  VOICE_DISABLED,
  VOICE_RECORDING_TOO_LARGE,
  VOICE_RECORDING_TOO_LONG,
  VOICE_RUNTIME_NOT_INSTALLED,
  VOICE_TRANSCRIPTION_FAILED,
  VOICE_TRANSCRIPTION_TIMED_OUT,
} from '../shared/voice-error-codes';
import { t } from './i18n';
import { formatByteSize } from './text-format';

/** Localized sentence for a structured MCP/connector error code, or '' when unrecognized. */
function localizeMcpErrorCode(code: string | undefined): string {
  switch (code) {
    case MCP_NAME_REQUIRED:
      return t('Enter a server name.');
    case MCP_COMMAND_OR_URL_REQUIRED:
      return t('Enter a server command or URL.');
    case MCP_INVALID_URL:
      return t('The server URL is not valid.');
    case MCP_URL_CREDENTIALS:
      return t('The server URL must not include a username or password.');
    case MCP_INSECURE_URL:
      return t('The server URL must use https:// (http:// is only allowed for localhost).');
    case MCP_INSECURE_WEBSOCKET_URL:
      return t('The WebSocket URL must use wss:// (ws:// is only allowed for localhost).');
    case MCP_INVALID_TIMEOUT:
      return t('Timeout values must be positive numbers.');
    case MCP_NOT_CONFIGURED:
      return t('This connector or server is not configured.');
    case MCP_NAME_TAKEN:
      return t('That name is already in use. Choose another name.');
    case MCP_PLUGIN_MANAGED:
      return t('This server is managed by a plugin and cannot be edited here.');
    case MCP_DISABLED:
      return t('This connector or server is turned off.');
    case MCP_NO_OAUTH:
      return t('This server does not use OAuth sign-in.');
    case MCP_NOT_SIGNED_IN:
      return t('This server is not signed in.');
    case MCP_MULTIPLE_ACCOUNTS:
      return t('Select the specific account to sign in.');
    case MCP_UNKNOWN_CONNECTOR:
      return t('This connector is not available.');
    case MCP_API_KEY_REQUIRED:
      return t('Enter an API key to connect.');
    case MCP_GMAIL_ADDRESS_INVALID:
      return t('Enter a Gmail address.');
    case MCP_GMAIL_PASSWORD_INVALID:
      return t('An app password has 16 characters.');
    case MCP_GMAIL_PASSWORD_REJECTED:
      return t('Google did not accept this address and app password. Check both and try again.');
    case MCP_GMAIL_APP_PASSWORD_UNAVAILABLE:
      return t(
        'App passwords are not available for this account. Turn on 2-Step Verification, or ask your Workspace admin whether app passwords and IMAP are allowed.'
      );
    case MCP_GMAIL_NETWORK_ERROR:
      return t("Couldn't reach Gmail. Check your network connection and try again.");
    case MCP_GMAIL_PASSWORD_MISSING:
      return t('The app password is not saved on this computer. Connect again.');
    case MCP_GMAIL_AUTH_FAILED:
      return t('Gmail refused the sign-in. Try again later.');
    case MCP_SCOPE_CLOSED:
      return t('The session closed while reconnecting. Try again.');
    case MCP_INVALID_CONFIG:
      return t('The server configuration is not valid.');
    case MCP_PLUGIN_NOT_REGISTERED:
      return t('The plugin is not registered.');
    case MCP_PLUGIN_NO_SERVERS:
      return t('This plugin does not provide any MCP servers.');
    case MCP_LOGIN_TIMED_OUT:
      return t('Sign-in timed out. Try again.');
    case MCP_LOGIN_NOT_PENDING:
      return t('Sign-in is no longer active. Start again.');
    case MCP_LOGIN_NOT_COMPLETED:
      return t('Sign-in was not completed.');
    case MCP_LOGIN_NOT_FOUND:
      return t('This sign-in request was not found. Start again.');
    case MCP_SCOPE_NOT_GRANTED:
      return t(
        "Google didn't grant the access Mixdog needs. Connect again and check the access box on the Google screen before Continue."
      );
    case MCP_CREDENTIAL_STORE:
      return t("Couldn't access the saved sign-ins on this computer. Try again.");
    case MCP_INVALID_CALLBACK:
      return t('Invalid sign-in address. Paste the full address you were redirected to after signing in.');
    case MCP_SESSION_UNAVAILABLE:
      return t('The session is no longer available.');
    case MCP_PROBE_TIMEOUT:
      return t('The server did not respond in time.');
    case MCP_PROBE_UNREACHABLE:
      return t('Could not reach the server. Check the address and try again.');
    case MCP_PROBE_NO_OAUTH:
      return t('The server requires authentication but does not support OAuth sign-in.');
    default:
      return '';
  }
}

/** A media lane's catalog failure by the code the core gave it (`catalogErrorCode`). */
function localizeMediaCatalogCode(error: unknown): string {
  const code = error && typeof error === 'object' ? (error as { code?: unknown }).code : undefined;
  switch (code) {
    case 'MEDIA_CATALOG_TIMEOUT':
    case 'MEDIA_PRICE_TIMEOUT':
      return t('The request timed out. Try again.');
    case 'MEDIA_CATALOG_UNAVAILABLE':
      return t("Couldn't load the model list. Try again.");
    case 'MEDIA_RATE_LIMITED':
      return t('Too many requests. Try again in a moment.');
    case 'MEDIA_AUTH_REJECTED':
      return t('Sign-in is required or has expired. Sign in again.');
    case 'MEDIA_ACCESS_DENIED':
      return t("You don't have permission to do that.");
    case 'MEDIA_BILLING_BLOCKED':
      return t('This provider account is out of credits or at its spend limit.');
    default:
      return '';
  }
}

/** Why the core did not send a message's files, by the code of its refusal; a media code not known here keeps
 *  the core's own `words`. '' for any other code. */
export function mediaRefusalText(code: unknown, words: string): string {
  switch (code) {
    case 'media-model':
      return t("This model can't take the attached audio or video.");
    case 'media-model-unknown':
      return t("This model isn't known to take audio or video.");
    case 'media-endpoint':
      return t("This model's connection can't carry the attached audio or video.");
    case 'media-format':
      return t("This model can't take the format of the attached audio or video.");
    case 'media-too-large':
      return t('An attached audio or video file is too large for this model.');
    case 'media-request-too-large':
      return t('The audio and video are too large together for this model.');
    case 'media-too-long':
      return t('An attached audio or video file is too long for this model.');
    case 'media-request-too-long':
      return t('The audio or video is too long in total for this model.');
    case 'media-file-access':
      return t("An attached file of this type can only be read from disk, and this session doesn't allow that.");
    case 'media-file-missing':
      return t('The stored copy of an attached file is gone. Attach the file again.');
    case 'media-pdf-size':
      return t('An attached PDF is larger than 20 MB.');
    case 'media-pdf-pages':
      return t('An attached PDF has more than 100 pages, the most this model takes.');
    case 'media-pdf-unreadable':
      return t('An attached PDF could not be opened. It may be damaged or locked with a password.');
    default:
      return isMediaCode(code) ? words : '';
  }
}

/** Localized sentence for any structured coded error (MCP, schedule, room, file, remote, memory, voice, media catalog). */
export function localizeCodedError(error: unknown): string {
  if (error && typeof error === 'object' && (error as { code?: unknown }).code === RELAY_PAYLOAD_TOO_LARGE_CODE) {
    return t('This message or file is too large to send over the relay.');
  }
  if ((error as { code?: unknown } | null | undefined)?.code === CORE_TAKES_NO_REFERENCE_CODE) {
    return t(
      "The connected Mixdog is an older version that can't take a file this large. Update it, or use a smaller file."
    );
  }
  const media = localizeMediaCatalogCode(error);
  if (media) return media;
  const code = codedErrorCode(error);
  if (!code) return '';
  const mcp = localizeMcpErrorCode(code);
  if (mcp) return mcp;
  if (mediaErrorCode(error)) return mediaRefusalText(code, displayErrorMessage(error));
  const params = errorParams(error);
  const name = params?.name;
  switch (code) {
    case ROOM_MEMBER_SWITCHED_OFF:
      return name ? t('"{{name}}" is switched off.', { name }) : t('This member is switched off.');
    case SCHEDULE_NAME_TAKEN:
      return name
        ? t('A schedule named "{{name}}" already exists.', { name })
        : t('A schedule with that name already exists.');
    case SCHEDULE_RENAME_RUNNING:
      return name
        ? t('Schedule "{{name}}" is running. Rename it after the run finishes.', { name })
        : t('This schedule is running. Rename it after the run finishes.');
    case SCHEDULE_RENAME_RELOAD_FAILED:
      return name
        ? t('Renamed to "{{name}}", but the scheduler could not reload. It is armed on the next reload.', { name })
        : t('Renamed, but the scheduler could not reload. It is armed on the next reload.');
    case SCHEDULE_RENAME_UNCERTAIN:
      return t('The rename may or may not have applied because the scheduler did not answer. Check the schedule list.');
    case SCHEDULE_CRON_INVALID:
      return params?.reason === SCHEDULE_CRON_REASON_FIELD_COUNT
        ? t('Invalid cron expression. Use 5 or 6 fields.')
        : t('Invalid cron expression.');
    case SELECTED_FILE_GRANT_UNAVAILABLE:
      return t('File access is no longer available. Select the file again.');
    case PROJECT_UNAVAILABLE:
      return t('This project is no longer available.');
    case 'ENOENT':
    case 'ENOTDIR':
      return t('The requested file or folder could not be found.');
    case 'EACCES':
    case 'EPERM':
      return t("You don't have permission to access this file.");
    case 'EISDIR':
      return t('Expected a file, but found a folder.');
    case 'ELOOP':
    case 'ENAMETOOLONG':
      return t('The file path is not valid.');
    case 'EBUSY':
      return t('The file is currently busy. Try again.');
    case 'EIO':
      return t('Could not read or write the file.');
    case 'EMFILE':
      return t('Too many files are open right now. Try again.');
    case REMOTE_DESKTOP_ONLY:
      return t('This action can only be changed on the host PC.');
    case MEMORY_RUNTIME_INSTALLING:
    case MEMORY_RUNTIME_CREATING:
    case MEMORY_RUNTIME_STARTING:
    case MEMORY_RUNTIME_RECOVERING:
    case MEMORY_RUNTIME_PREPARING:
      return t('Memory is still starting up. Try again in a moment.');
    case MEMORY_RUNTIME_FAILED:
      return t('Memory could not be started.');
    case MEMORY_RUNTIME_UNSUPPORTED_PATH:
      return t('Memory cannot use its configured folder. Check the folder location.');
    case VOICE_TRANSCRIPTION_TIMED_OUT:
      return t('Voice transcription timed out. Try again.');
    case VOICE_RECORDING_TOO_LONG:
      return t('The recording is too long to transcribe.');
    case VOICE_RECORDING_TOO_LARGE:
      return t('The recording is too large to transcribe.');
    case VOICE_CONVERSION_FAILED:
      return t('Could not convert the audio recording.');
    case VOICE_RUNTIME_NOT_INSTALLED:
      return t('Voice transcription is not installed yet.');
    case VOICE_DISABLED:
      return t('Voice transcription is turned off.');
    case VOICE_CANCELLED:
      return t('Voice transcription was cancelled.');
    case VOICE_TRANSCRIPTION_FAILED:
      return t('Voice transcription failed. Try again.');
    case JUDGE_ADDRESS_INVALID:
      return t('The address must start with http:// or https:// and have no user name, query or fragment.');
    case JUDGE_ADDRESS_INSECURE:
      return t('The address must use https unless it is that of the computer Mixdog runs on.');
    case MEDIA_DISK_CRITICAL:
    case LOCAL_PROVIDER_DISK_CRITICAL:
      return params?.freeBytes === undefined
        ? ''
        : t('The disk is almost full ({{free}} free). Free up space, then try again.', {
            free: formatByteSize(params.freeBytes) || '0 B',
          });
    default:
      return '';
  }
}

const MAX_CAUSE_DEPTH = 8;

const TIMEOUT_CODES = new Set([
  'ETIMEDOUT',
  'ESOCKETTIMEDOUT',
  'ERR_SOCKET_CONNECTION_TIMEOUT',
  'UND_ERR_CONNECT_TIMEOUT',
  'UND_ERR_HEADERS_TIMEOUT',
  'UND_ERR_BODY_TIMEOUT',
  'AbortError',
  'ABORT_ERR',
]);

const NETWORK_CODES = new Set([
  'ECONNREFUSED',
  'ENOTFOUND',
  'ENETUNREACH',
  'ECONNRESET',
  'EHOSTUNREACH',
  'EPIPE',
  'EAI_AGAIN',
  'ECONNABORTED',
  'ENETRESET',
  'ERR_CONNECTION_REFUSED',
  'ERR_CONNECTION_RESET',
  'ERR_NETWORK',
  'UND_ERR_CONNECT',
  'UND_ERR_SOCKET',
]);

const PERMISSION_CODES = new Set(['EACCES', 'EPERM']);
const NOT_FOUND_CODES = new Set(['ENOENT', 'ENOTDIR']);
const CONFLICT_CODES = new Set(['EEXIST']);

function structuredFields(error: unknown): { code: string; status: number } {
  const seen = new Set<unknown>();
  let cursor = error;
  let code = '';
  let status = 0;
  for (let depth = 0; depth < MAX_CAUSE_DEPTH && cursor && typeof cursor === 'object' && !seen.has(cursor); depth++) {
    seen.add(cursor);
    const obj = cursor as Record<string, unknown>;
    if (!code) {
      if (typeof obj.code === 'string' && obj.code.trim()) code = obj.code.trim();
      else if (typeof obj.errno === 'string' && obj.errno.trim()) code = obj.errno.trim();
      else if (obj.name === 'AbortError') code = 'AbortError';
    }
    if (!status) {
      const response =
        obj.response && typeof obj.response === 'object' ? (obj.response as Record<string, unknown>) : null;
      const raw = obj.httpStatus ?? obj.status ?? obj.statusCode ?? response?.status;
      const parsed =
        typeof raw === 'number' ? raw : typeof raw === 'string' && /^\d{3}$/.test(raw.trim()) ? Number(raw.trim()) : 0;
      if (Number.isInteger(parsed) && parsed >= 400 && parsed <= 599) status = parsed;
    }
    if (code && status) break;
    cursor = obj.cause;
  }
  return { code, status };
}

/** Classifies a failure only from structured fields (code, errno, HTTP status),
 *  never from words in free text. Returns '' when unclassified so callers keep
 *  the raw diagnostic visible or under a neutral headline. */
export function classifyGeneralError(error: unknown): string {
  const { code, status } = structuredFields(error);
  if (code) {
    if (TIMEOUT_CODES.has(code)) return t('The request timed out. Try again.');
    if (NETWORK_CODES.has(code)) return t('Connection failed. Check your network and try again.');
    if (PERMISSION_CODES.has(code)) return t("You don't have permission to do that.");
    if (NOT_FOUND_CODES.has(code)) return t('The requested item could not be found.');
    if (CONFLICT_CODES.has(code)) return t('That item already exists or conflicts with another change.');
  }
  if (status) {
    if (status === 408 || status === 504) return t('The request timed out. Try again.');
    if (status === 429) return t('Too many requests. Try again in a moment.');
    if (status === 401) return t('Sign-in is required or has expired. Sign in again.');
    if (status === 403) return t("You don't have permission to do that.");
    if (status === 404) return t('The requested item could not be found.');
    if (status === 409) return t('That item already exists or conflicts with another change.');
    if (status >= 500 && status <= 599) return t('Connection failed. Check your network and try again.');
  }
  return '';
}
