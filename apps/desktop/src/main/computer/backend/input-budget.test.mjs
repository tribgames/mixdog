import assert from 'node:assert/strict';
import test from 'node:test';
import { assertSafeComputerInput } from '../input/guards.ts';
import { MAX_COMPUTER_FOREGROUND_TEXT_CHARS as maximum } from '../../../shared/core-src/runtime/computer-bridge/limits.mjs';

test('foreground typing is bounded before dispatch without reducing background values', () => {
  for (const [delivery, length, accepted] of [
    ['foreground', maximum, true],
    ['foreground', maximum + 1, false],
    ['background', 30_000, true],
  ]) {
    const nativeCommand = { action: 'type', delivery, window_id: 'hwnd:0x1', text: 'x'.repeat(length) };
    if (accepted) assert.doesNotThrow(() => assertSafeComputerInput(nativeCommand));
    else assert.throws(() => assertSafeComputerInput(nativeCommand), /foreground text exceeds/);
  }
});
