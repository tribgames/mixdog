// Non-English (Korean) and unknown-fallback coverage across every desktop renderer
// error pattern: toasts, ErrorNotice, MCP/connector codes, relay limits, and tool failure cards.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';
import i18n from './i18n.ts';
import { ErrorNotice, errorSummary, screenNoticeProps } from './ErrorNotice.tsx';
import { classifyGeneralError } from './localized-error.ts';
import { DesktopToastRegion, showLocalizedErrorToast } from './desktop-toasts.tsx';
import { mcpErrorSummary } from './settings/mcp-editor-dialog.tsx';
import {
  cancelConnectorLogin,
  connectorLoginErrorText,
  gmailAppPasswordErrorText,
  startConnectorLogin,
} from './connector-connect.ts';
import { ConnectorChatCard } from './connector-card.tsx';
import { ConnectorDetail } from './settings/connector-detail.tsx';
import { useSidebarCapabilityRunner } from './use-sidebar-capability-runner.ts';
import { connectorById } from '../shared/core-src/runtime/shared/connector-catalog.mjs';
import { desktopToolActivityItemPresentation } from './transcript-tool-model.ts';
import { localizeToolHeaderFailure } from './transcript-tool-result.ts';
import { ipcErrorEnvelope, ipcErrorFromEnvelope } from '../shared/coded-error.ts';
import {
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
  MCP_LOGIN_TIMED_OUT,
  MCP_NAME_TAKEN,
  MCP_PROBE_NO_OAUTH,
  MCP_URL_CREDENTIALS,
} from '../shared/mcp-error-codes.ts';
import {
  SCHEDULE_CRON_INVALID,
  SCHEDULE_CRON_REASON_FIELD_COUNT,
  SCHEDULE_NAME_TAKEN,
} from '../shared/schedule-error-codes.ts';
import { RELAY_PAYLOAD_TOO_LARGE_CODE } from '../shared/remote-payload-limit.ts';

const ko = JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8'));
i18n.addResourceBundle('ko', 'translation', ko, true, true);

async function inKorean(run) {
  await i18n.changeLanguage('ko');
  try {
    return await run();
  } finally {
    await i18n.changeLanguage('en');
  }
}

async function withDom(run) {
  const { dom, restore } = installTestDom(null, {
    jsdom: { url: 'http://localhost/' },
    expose: ['navigator', 'HTMLElement', 'MutationObserver', 'Event', 'CustomEvent'],
  });
  const root = createRoot(document.getElementById('root'));
  const render = async (element) => act(async () => root.render(element));
  try {
    return await run({ dom, render });
  } finally {
    await act(async () => root.unmount());
    restore();
  }
}

const carried = (error) => new Error(ipcErrorFromEnvelope(structuredClone(ipcErrorEnvelope(error))).message);

test('toasts localize MCP codes and general classifications in Korean with raw behind details, and keep unknown raw text', () =>
  inKorean(() =>
    withDom(async ({ render }) => {
      await render(React.createElement(DesktopToastRegion, { toasts: [], bridgeError: '', onDismissBridgeError() {} }));

      // 1. Coded MCP error carried across Electron IPC trailer
      const taken = carried(Object.assign(new Error('MCP server already exists: linear'), { code: MCP_NAME_TAKEN }));
      await act(async () => showLocalizedErrorToast(taken, { scope: 'mcp-test' }));
      const toastCopy = document.querySelector('.mx-toast .error-notice-copy')?.textContent ?? '';
      assert.equal(toastCopy, ko['That name is already in use. Choose another name.']);
      assert.doesNotMatch(toastCopy, /MCP server already exists/);
      await act(async () => document.querySelector('.mx-toast [aria-expanded]')?.click());
      assert.match(document.querySelector('.mx-toast pre')?.textContent ?? '', /MCP server already exists: linear/);
      await act(async () => document.querySelector('.mx-toast .error-notice-dismiss')?.click());

      // 2. General classification from structured errno/code field (not free text)
      await act(async () =>
        showLocalizedErrorToast(Object.assign(new Error('operation denied /etc/secret'), { errno: 'EPERM' }), {
          scope: 'perm-test',
        })
      );
      const permCopy = document.querySelector('.mx-toast .error-notice-copy')?.textContent ?? '';
      assert.equal(permCopy, ko["You don't have permission to do that."]);
      assert.doesNotMatch(permCopy, /operation denied/);
      await act(async () => document.querySelector('.mx-toast .error-notice-dismiss')?.click());

      // 3. An unclassified error reads its raw text as it is, never a generic "Something went wrong."
      await act(async () =>
        showLocalizedErrorToast(new Error('opaque subsystem fault 0xdeadbeef'), { scope: 'unknown-test' })
      );
      const unknownCopy = document.querySelector('.mx-toast .error-notice-copy')?.textContent ?? '';
      assert.equal(unknownCopy, 'opaque subsystem fault 0xdeadbeef');
    })
  ));

test('ErrorNotice localizes relay payload refusal and unknown fallback in Korean', () =>
  inKorean(() =>
    withDom(async ({ render }) => {
      const oversize = Object.assign(new Error('payload too large for the relay (72.0 of 64.0 MB)'), {
        code: RELAY_PAYLOAD_TOO_LARGE_CODE,
      });
      await render(React.createElement(ErrorNotice, { error: oversize }));
      const copy = document.querySelector('.error-notice-copy')?.textContent ?? '';
      assert.equal(copy, ko['This message or file is too large to send over the relay.']);
      assert.doesNotMatch(copy, /payload too large/);
      await act(async () => document.querySelector('[aria-expanded]')?.click());
      assert.match(document.querySelector('pre')?.textContent ?? '', /72\.0 of 64\.0 MB/);
    })
  ));

test('MCP, connector, and string-only error helpers localize codes, keep unclassified raw text, and never regex-match free text', () =>
  inKorean(() => {
    assert.equal(
      mcpErrorSummary({ message: 'server requires auth', code: MCP_PROBE_NO_OAUTH }),
      ko['The server requires authentication but does not support OAuth sign-in.']
    );
    assert.equal(
      connectorLoginErrorText({ message: 'MCP OAuth sign-in timed out', code: MCP_LOGIN_TIMED_OUT }),
      ko['Sign-in timed out. Try again.']
    );
    // String-only surfaces keep unclassified raw causes visible instead of replacing them with "Something went wrong."
    assert.equal(mcpErrorSummary('unexpected raw mcp diagnostic'), 'unexpected raw mcp diagnostic');
    assert.equal(errorSummary("Cannot find module 'node-pty'"), "Cannot find module 'node-pty'");

    // classifyGeneralError classifies only structured fields (code/errno/HTTP status), never free text
    assert.equal(classifyGeneralError(new Error('MCP error -32000: Connection closed')), '');
    assert.equal(classifyGeneralError(new Error('spawn uvx ENOENT')), '');
    assert.equal(classifyGeneralError(new Error('line 404 of config')), '');
    assert.equal(classifyGeneralError(new Error('git merge conflict in src/a.ts')), '');
    assert.equal(classifyGeneralError(new Error('npm ERR! network setting proxy')), '');
    assert.equal(
      classifyGeneralError(Object.assign(new Error('failed'), { errno: 'ETIMEDOUT' })),
      ko['The request timed out. Try again.']
    );
    assert.equal(
      classifyGeneralError({ message: 'missing', response: { status: 404 } }),
      ko['The requested item could not be found.']
    );
    assert.equal(
      classifyGeneralError({ message: 'conflict', httpStatus: 409 }),
      ko['That item already exists or conflicts with another change.']
    );
  }));

test('tool failure cards localize classified reasons in Korean and keep an unclassified reason as it is', () =>
  inKorean(() => {
    const unknownTool = desktopToolActivityItemPresentation({
      kind: 'tool',
      name: 'mcp__custom__query',
      args: {},
      result: 'Error: opaque remote database crash',
      isError: true,
      completedAt: 1,
    });
    // An unclassified reason reads as it is, never a bare "Failed".
    assert.equal(unknownTool.resultLabel, 'opaque remote database crash');
    assert.equal(unknownTool.outputText, 'Error: opaque remote database crash');

    const freeTextTool = desktopToolActivityItemPresentation({
      kind: 'tool',
      name: 'shell',
      args: { command: 'npm install' },
      result: 'npm ERR! network setting proxy',
      isError: true,
      completedAt: 1,
    });
    assert.equal(freeTextTool.resultLabel, `${ko.Failed} · npm ERR! network setting proxy`);
    assert.equal(freeTextTool.outputText, 'npm ERR! network setting proxy');

    const shellFail = desktopToolActivityItemPresentation({
      kind: 'tool',
      name: 'shell',
      args: { command: 'git status' },
      result: '[exit code: 128]\nfatal: not a git repository',
      isError: true,
      exitErrorCount: 1,
      completedAt: 1,
    });
    assert.equal(shellFail.resultLabel, `${ko.Failed} · fatal: not a git repository`);
    assert.match(shellFail.outputText, /fatal: not a git repository/);

    assert.equal(localizeToolHeaderFailure({ kind: 'failed', reason: 'opaque crash' }), `${ko.Failed} · opaque crash`);
    assert.equal(
      localizeToolHeaderFailure(
        { kind: 'failed', reason: 'permission denied' },
        Object.assign(new Error('permission denied'), { code: 'EACCES' })
      ),
      `${ko.Failed} · ${ko["You don't have permission to access this file."]}`
    );
    assert.equal(
      localizeToolHeaderFailure({ kind: 'timeout', reasonKind: 'no_first_response', duration: '30s' }),
      `${ko['Timed out']} · ${ko['No first response ({{duration}})'].replace('{{duration}}', '30s')}`
    );
    assert.equal(
      localizeToolHeaderFailure({ kind: 'stale', reasonKind: 'no_progress', duration: '2m' }),
      `${ko.Stale} · ${ko['No progress ({{duration}})'].replace('{{duration}}', '2m')}`
    );
  }));

test('connector login failure localizes once in Korean and keeps raw diagnostic in card and detail', () =>
  inKorean(() =>
    withDom(async ({ render }) => {
      const linear = connectorById('linear');
      const serverRow = { name: 'linear', connector: 'linear', enabled: true, connected: false, authRequired: true };
      const rawTimeout = 'MCP OAuth sign-in timed out';
      window.mixdogDesktop = {
        setTitleBarDimmed() {},
        rendererDiagnostic() {},
        async invokeCapability({ capability }) {
          if (capability === 'mcpStatus') return { value: { servers: [serverRow], googleClient: true } };
          if (capability === 'beginMcpOAuthLogin') {
            return { value: { flowId: 'flow-timeout', state: 'pending', url: 'https://linear.app/oauth' } };
          }
          if (capability === 'getMcpOAuthLoginStatus') {
            return {
              value: {
                flowId: 'flow-timeout',
                state: 'failed',
                reason: 'timeout',
                error: rawTimeout,
                errorCode: MCP_LOGIN_TIMED_OUT,
              },
            };
          }
          return { value: {} };
        },
      };
      try {
        await act(async () => {
          await startConnectorLogin('linear', 'Linear', { connector: 'linear' });
          await new Promise((resolve) => setTimeout(resolve, 20));
        });
        await render(
          React.createElement(
            React.Fragment,
            null,
            React.createElement(ConnectorChatCard, { id: 'linear' }),
            React.createElement(ConnectorDetail, {
              entry: linear,
              server: serverRow,
              accounts: [serverRow],
              busy: false,
              locked: false,
              onConnect() {},
              onAddAccount: null,
              onDisconnect() {},
              onDisconnectAccount() {},
              onAdvanced: null,
              onRemovePlugin: null,
              onClose() {},
            })
          )
        );
        const cardSmall = document.querySelector('[data-connector-card="linear"] small');
        assert.equal(cardSmall?.textContent, ko['Sign-in timed out. Try again.']);
        assert.notEqual(cardSmall?.textContent, ko['Something went wrong.']);
        assert.equal(cardSmall?.getAttribute('title'), rawTimeout);

        const detailNote = document.querySelector('.connectors-detail-dialog .extensions-note');
        assert.equal(detailNote?.textContent, ko['Sign-in timed out. Try again.']);
        assert.equal(detailNote?.getAttribute('title'), rawTimeout);
        await act(async () => document.querySelector('.connectors-detail-dialog [aria-expanded]')?.click());
        assert.match(
          document.querySelector('.connectors-detail-dialog pre')?.textContent ?? '',
          /MCP OAuth sign-in timed out/
        );
      } finally {
        cancelConnectorLogin('linear', 'linear');
      }
    })
  ));

test('URL validation MCP codes localize in Korean with raw diagnostic behind details', () =>
  inKorean(() =>
    withDom(async ({ render }) => {
      const cases = [
        [
          MCP_URL_CREDENTIALS,
          'MCP URLs must not contain credentials',
          ko['The server URL must not include a username or password.'],
        ],
        [
          MCP_INSECURE_URL,
          'MCP URLs must use https://; http:// is allowed only for loopback',
          ko['The server URL must use https:// (http:// is only allowed for localhost).'],
        ],
        [
          MCP_INSECURE_WEBSOCKET_URL,
          'MCP WebSocket URLs must use wss://; ws:// is allowed only for loopback',
          ko['The WebSocket URL must use wss:// (ws:// is only allowed for localhost).'],
        ],
      ];
      for (const [code, raw, expected] of cases) {
        const err = Object.assign(new Error(raw), { code });
        await render(React.createElement(ErrorNotice, { key: code, error: err }));
        assert.equal(document.querySelector('.error-notice-copy')?.textContent, expected);
        assert.doesNotMatch(document.querySelector('.error-notice-copy')?.textContent ?? '', /MCP /);
        await act(async () => document.querySelector('[aria-expanded]')?.click());
        assert.match(
          document.querySelector('pre')?.textContent ?? '',
          new RegExp(raw.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'))
        );
      }
    })
  ));

test('useSidebarCapabilityRunner localizes non-schedule and schedule coded errors in Korean and keeps raw diagnostics', () =>
  inKorean(() =>
    withDom(async ({ render }) => {
      let runner;
      const nonScheduleErr = Object.assign(new Error('MCP server is disabled: linear'), { code: MCP_DISABLED });
      const scheduleErr = Object.assign(new Error('Schedule "daily" already exists'), {
        code: SCHEDULE_NAME_TAKEN,
        details: { name: 'daily' },
      });
      let nextError = nonScheduleErr;
      const api = {
        async invokeCapability() {
          throw nextError;
        },
      };
      function Harness() {
        runner = useSidebarCapabilityRunner({ api, completeMutation: async () => {}, toastScope: 'test-sidebar' });
        return React.createElement(
          React.Fragment,
          null,
          React.createElement(DesktopToastRegion, { toasts: [], bridgeError: '', onDismissBridgeError() {} }),
          runner.error ? React.createElement(ErrorNotice, screenNoticeProps(runner.error)) : null
        );
      }
      await render(React.createElement(Harness));

      // 1. Non-schedule coded error as toast: localized headline (not raw message!) + raw behind details
      await act(async () => {
        await runner.run('saveSchedule', [], 'toast');
      });
      const mcpToastCopy = document.querySelector('.mx-toast .error-notice-copy')?.textContent ?? '';
      assert.equal(mcpToastCopy, ko['This connector or server is turned off.']);
      assert.doesNotMatch(mcpToastCopy, /MCP server is disabled/);
      await act(async () => document.querySelector('.mx-toast [aria-expanded]')?.click());
      assert.match(document.querySelector('.mx-toast pre')?.textContent ?? '', /MCP server is disabled: linear/);
      await act(async () => document.querySelector('.mx-toast .error-notice-dismiss')?.click());

      // 2. Schedule coded error as toast: localized schedule sentence + raw diagnostic still behind details
      nextError = scheduleErr;
      await act(async () => {
        await runner.run('saveSchedule', [], 'toast');
      });
      const schedToastCopy = document.querySelector('.mx-toast .error-notice-copy')?.textContent ?? '';
      assert.equal(schedToastCopy, ko['A schedule named "{{name}}" already exists.'].replace('{{name}}', 'daily'));
      await act(async () => document.querySelector('.mx-toast [aria-expanded]')?.click());
      assert.match(document.querySelector('.mx-toast pre')?.textContent ?? '', /Schedule "daily" already exists/);
      await act(async () => document.querySelector('.mx-toast .error-notice-dismiss')?.click());

      // 2b. Invalid schedule cron (both syntax and field-count reasons) localizes in Korean across the IPC hop
      for (const [raw, details, expected] of [
        [
          'invalid cron expression "61 9 * * *"',
          { expression: '61 9 * * *' },
          ko['Invalid cron expression.'],
        ],
        [
          'invalid cron expression "0 9 *": expected 5 or 6 fields',
          { expression: '0 9 *', reason: SCHEDULE_CRON_REASON_FIELD_COUNT },
          ko['Invalid cron expression. Use 5 or 6 fields.'],
        ],
      ]) {
        nextError = ipcErrorFromEnvelope(
          ipcErrorEnvelope(Object.assign(new Error(raw), { code: SCHEDULE_CRON_INVALID, details }))
        );
        await act(async () => {
          await runner.run('saveSchedule', [], 'toast');
        });
        assert.equal(document.querySelector('.mx-toast .error-notice-copy')?.textContent, expected);
        await act(async () => document.querySelector('.mx-toast [aria-expanded]')?.click());
        assert.match(
          document.querySelector('.mx-toast pre')?.textContent ?? '',
          new RegExp(raw.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'))
        );
        await act(async () => document.querySelector('.mx-toast .error-notice-dismiss')?.click());
      }

      // 3. Inline settlement also preserves raw diagnostic behind details
      nextError = nonScheduleErr;
      await act(async () => {
        await runner.run('saveSchedule', [], 'inline');
      });
      assert.equal(
        document.querySelector('.error-notice-copy')?.textContent,
        ko['This connector or server is turned off.']
      );
      await act(async () => document.querySelector('.error-notice [aria-expanded]')?.click());
      assert.match(document.querySelector('.error-notice pre')?.textContent ?? '', /MCP server is disabled: linear/);
    })
  ));

test('Gmail app-password errors localize by structured MCP_GMAIL_* code in Korean without regex text matching', () =>
  inKorean(() =>
    withDom(async ({ render }) => {
      const cases = [
        [MCP_GMAIL_ADDRESS_INVALID, 'GMAIL_APP_PASSWORD_ADDRESS: Enter a Gmail address.', ko['Enter a Gmail address.']],
        [
          MCP_GMAIL_PASSWORD_INVALID,
          'GMAIL_APP_PASSWORD_FORMAT: An app password has 16 characters.',
          ko['An app password has 16 characters.'],
        ],
        [
          MCP_GMAIL_PASSWORD_REJECTED,
          'GMAIL_APP_PASSWORD_REJECTED: Google did not accept. (Google replied: 535 BadCredentials)',
          ko['Google did not accept this address and app password. Check both and try again.'],
        ],
        [
          MCP_GMAIL_APP_PASSWORD_UNAVAILABLE,
          'GMAIL_APP_PASSWORD_UNAVAILABLE: Google refused.',
          ko[
            'App passwords are not available for this account. Turn on 2-Step Verification, or ask your Workspace admin whether app passwords and IMAP are allowed.'
          ],
        ],
        [
          MCP_GMAIL_NETWORK_ERROR,
          "GMAIL_APP_PASSWORD_NETWORK: Couldn't reach Gmail.",
          ko["Couldn't reach Gmail. Check your network connection and try again."],
        ],
        [
          MCP_GMAIL_PASSWORD_MISSING,
          'GMAIL_APP_PASSWORD_MISSING: No Gmail app password.',
          ko['The app password is not saved on this computer. Connect again.'],
        ],
        [
          MCP_GMAIL_AUTH_FAILED,
          'GMAIL_APP_PASSWORD_FAILED: Gmail refused the request. (Unexpected close)',
          ko['Gmail refused the sign-in. Try again later.'],
        ],
      ];
      for (const [code, raw, expected] of cases) {
        const notice = gmailAppPasswordErrorText(Object.assign(new Error(raw), { code }));
        await render(React.createElement(ErrorNotice, { key: code, ...screenNoticeProps(notice) }));
        assert.equal(document.querySelector('.error-notice-copy')?.textContent, expected);
        assert.doesNotMatch(document.querySelector('.error-notice-copy')?.textContent ?? '', /GMAIL_APP_PASSWORD_/);
        await act(async () => document.querySelector('[aria-expanded]')?.click());
        assert.match(document.querySelector('pre')?.textContent ?? '', /GMAIL_APP_PASSWORD_/);
      }

      // Uncoded raw text carrying GMAIL_APP_PASSWORD_REJECTED is NOT regex-matched in the renderer: it reads as it is
      const uncodedNotice = gmailAppPasswordErrorText(new Error('GMAIL_APP_PASSWORD_REJECTED: uncoded raw text'));
      await render(React.createElement(ErrorNotice, screenNoticeProps(uncodedNotice)));
      assert.equal(
        document.querySelector('.error-notice-copy')?.textContent,
        'GMAIL_APP_PASSWORD_REJECTED: uncoded raw text'
      );
    })
  ));
