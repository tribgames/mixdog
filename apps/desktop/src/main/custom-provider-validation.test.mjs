import assert from 'node:assert/strict';
import test from 'node:test';
import { requiredCustomProviderInput } from './ipc-validation.ts';

// Every v2 modelOverrides / reasoning / discovery case the IPC validator accepts (`true`) or rejects.
const VALIDATION_CASES = [
  ['baseline', {}, true],
  ['empty override', { modelOverrides: { m: {} } }, true],
  ['ultra level', { modelOverrides: { m: { reasoning: { levels: ['ultra'] } } } }, true],
  ['ultra wire key', { modelOverrides: { m: { reasoning: { levels: ['max'], wireValues: { ultra: 'u' } } } } }, true],
  ['case/space-folded level', { modelOverrides: { m: { reasoning: { levels: [' High'] } } } }, true],
  ['empty levels', { modelOverrides: { m: { reasoning: { levels: [] } } } }, true],
  [
    'all levels',
    { modelOverrides: { m: { reasoning: { levels: ['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'] } } } },
    true,
  ],
  ['deepseek on chat', { modelOverrides: { m: { reasoning: { wireFormat: 'deepseek' } } } }, true],
  ['max safe integer', { modelOverrides: { m: { contextWindow: Number.MAX_SAFE_INTEGER } } }, true],
  ['discovery empty', { discovery: {} }, true],
  ['headers', { headers: { originator: 'codex_cli_rs' } }, true],
  ['headers empty', { headers: {} }, true],
  ['headers array', { headers: [] }, false],
  ['headers null', { headers: null }, false],
  ['headers non-string value', { headers: { a: 1 } }, false],
  ['ultra + max duplicate', { modelOverrides: { m: { reasoning: { levels: ['max', 'ultra'] } } } }, false],
  ['duplicate level', { modelOverrides: { m: { reasoning: { levels: ['low', 'low'] } } } }, false],
  ['unknown level', { modelOverrides: { m: { reasoning: { levels: ['turbo'] } } } }, false],
  ['non-string level', { modelOverrides: { m: { reasoning: { levels: [1] } } } }, false],
  ['levels not array', { modelOverrides: { m: { reasoning: { levels: 'low' } } } }, false],
  [
    'wire key not in levels',
    { modelOverrides: { m: { reasoning: { levels: ['low'], wireValues: { high: 'h' } } } } },
    false,
  ],
  [
    'duplicate wire key via alias',
    { modelOverrides: { m: { reasoning: { wireValues: { max: 'a', ultra: 'b' } } } } },
    false,
  ],
  ['blank wire value', { modelOverrides: { m: { reasoning: { wireValues: { low: '  ' } } } } }, false],
  ['control char wire value', { modelOverrides: { m: { reasoning: { wireValues: { low: 'a\u0001b' } } } } }, false],
  [
    'deepseek on responses',
    { protocol: 'openai-responses', modelOverrides: { m: { reasoning: { wireFormat: 'deepseek' } } } },
    false,
  ],
  ['unknown override key', { modelOverrides: { m: { extra: 1 } } }, false],
  ['unknown reasoning key', { modelOverrides: { m: { reasoning: { nope: 1 } } } }, false],
  ['unknown discovery key', { discovery: { x: 1 } }, false],
  ['null discovery', { discovery: null }, false],
  ['null modelOverrides', { modelOverrides: null }, false],
  ['numeric-string contextWindow', { modelOverrides: { m: { contextWindow: '4096' } } }, false],
  ['numeric-string maxOutputTokens', { modelOverrides: { m: { maxOutputTokens: '512' } } }, false],
  ['unsafe integer', { modelOverrides: { m: { contextWindow: 2 ** 60 } } }, false],
  ['zero', { modelOverrides: { m: { maxOutputTokens: 0 } } }, false],
  ['fraction', { modelOverrides: { m: { contextWindow: 1.5 } } }, false],
  ['null number', { modelOverrides: { m: { contextWindow: null } } }, false],
  ['blank name', { modelOverrides: { m: { name: '  ' } } }, false],
  ['control char name', { modelOverrides: { m: { name: 'a\u0007' } } }, false],
  ['model id with surrounding space', { modelOverrides: { ' m': {} } }, false],
  ['model id with control char', { modelOverrides: { 'm\u0000': {} } }, false],
  ['non-boolean hidden', { modelOverrides: { m: { hidden: 'no' } } }, false],
  ['non-boolean replay', { modelOverrides: { m: { reasoning: { replay: 1 } } } }, false],
  ['supportsVision true', { modelOverrides: { m: { supportsVision: true } } }, true],
  ['supportsVision false', { modelOverrides: { m: { supportsVision: false } } }, true],
  ['non-boolean supportsVision', { modelOverrides: { m: { supportsVision: 'auto' } } }, false],
  ['null supportsVision', { modelOverrides: { m: { supportsVision: null } } }, false],
  // Top level.
  ['auth omitted', {}, true],
  ['auth none', { auth: 'none' }, true],
  ['auth key', { auth: 'key' }, true],
  ['enabled false', { enabled: false }, true],
  ['type custom', { type: 'custom' }, true],
  ['every protocol', { protocol: 'anthropic' }, true],
  ['unknown top-level field', { extra: 1 }, false],
  ['enabled string', { enabled: 'false' }, false],
  ['enabled null', { enabled: null }, false],
  ['auth null', { auth: null }, false],
  ['auth wrong case', { auth: 'KEY' }, false],
  ['auth number', { auth: 1 }, false],
  ['protocol padded', { protocol: ' openai-chat' }, false],
  ['protocol number', { protocol: 1 }, false],
  ['protocol unknown', { protocol: 'grpc' }, false],
  ['name number', { name: 1 }, false],
  ['name blank', { name: ' ' }, false],
  ['name control char', { name: 'a\u0001' }, false],
  ['name too long', { name: 'n'.repeat(201) }, false],
  ['type other', { type: 'openai' }, false],
  ['v2 with legacy models', { models: [{ id: 'm' }] }, false],
  ['baseURL not string', { baseURL: 5 }, false],
  ['baseURL too long', { baseURL: `http://localhost:1234/${'a'.repeat(2048)}` }, false],
  ['schemaVersion string', { schemaVersion: '2' }, false],
  ['schemaVersion future', { schemaVersion: 3 }, false],
];

test('IPC validator accepts and rejects the v2 inputs of every case', () => {
  const base = { name: 'Local', protocol: 'openai-chat', baseURL: 'http://localhost:1234/v1', schemaVersion: 2 };
  for (const [label, patch, expected] of VALIDATION_CASES) {
    let accepted = true;
    try {
      requiredCustomProviderInput({ ...base, ...patch });
    } catch {
      accepted = false;
    }
    assert.equal(accepted, expected, `IPC: ${label}`);
  }
  // Transport fields ride along with the config.
  assert.doesNotThrow(() =>
    requiredCustomProviderInput({ ...base, id: 'custom-0d6f3d4e-8c55-4a43-9b3e-6a8f6c3f1b10', apiKey: 'k' })
  );
});
