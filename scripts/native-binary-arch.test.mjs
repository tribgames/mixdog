import assert from 'node:assert/strict';
import test from 'node:test';

import { nativeBinaryRunsOn } from './native-binary-arch.mjs';

function machO({ cpu, littleEndian = true, wide = true }) {
  const buffer = Buffer.alloc(32);
  const magic = wide ? 0xfeedfacf : 0xfeedface;
  if (littleEndian) {
    buffer.writeUInt32BE(wide ? 0xcffaedfe : 0xcefaedfe, 0);
    buffer.writeUInt32LE(cpu, 4);
  } else {
    buffer.writeUInt32BE(magic, 0);
    buffer.writeUInt32BE(cpu, 4);
  }
  return buffer;
}

function elf(machine, { eiClass = 2 } = {}) {
  const buffer = Buffer.alloc(eiClass === 1 ? 52 : 64);
  buffer.writeUInt32BE(0x7f454c46, 0);
  buffer[4] = eiClass;
  buffer[5] = 1;
  buffer.writeUInt16LE(machine, 18);
  return buffer;
}

test('a foreign architecture is rejected for the target', () => {
  assert.equal(nativeBinaryRunsOn(machO({ cpu: 0x0100000c }), 'x64'), false);
  assert.equal(nativeBinaryRunsOn(elf(0x3e), 'arm64'), false);
});
