import assert from 'node:assert/strict';
import test from 'node:test';

const { createTerminalOutputDecoder } = await import('./terminal-protocol.ts');

const b64 = (bytes) => Buffer.from(bytes).toString('base64');
const utf8 = (text) => [...Buffer.from(text, 'utf8')];

test('a multi-byte character split across frames decodes once complete, without leaking into another tab', () => {
  const output = createTerminalOutputDecoder();
  const [first, second, third] = utf8('한');
  assert.equal(output.text({ processHandle: 'a', bytesB64: b64([first, second]) }).data, '');
  assert.equal(output.text({ processHandle: 'b', bytesB64: b64(utf8('x')) }).data, 'x');
  assert.equal(output.text({ processHandle: 'a', bytesB64: b64([third, ...utf8('!')]) }).data, '한!');
  output.end('a');
  assert.equal(output.text({ processHandle: 'a', bytesB64: b64([first, second]) }).data, '');
});

test('a replay cut skips bytes it already holds and frames of another stream', () => {
  const output = createTerminalOutputDecoder();
  const cut = { stream: 's1', offset: 10 };
  const frame = (outputStream, outputOffset, text, extra = {}) =>
    output.text({ processHandle: 't', bytesB64: b64(utf8(text)), outputStream, outputOffset, ...extra }, cut).data;
  assert.equal(frame('s0', 20, 'other'), '');
  assert.equal(frame('s1', 0, 'abc'), '');
  assert.equal(frame('s1', 7, 'abcdef', { leadUnit: 0xde00 }), 'def');
  assert.equal(frame('s1', 13, 'ghi', { leadUnit: 0xde00 }), '\ude00ghi');
});
