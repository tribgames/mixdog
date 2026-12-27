import assert from 'node:assert/strict';
import test from 'node:test';
import { TerminalImeGuard } from './terminal-ime-guard.ts';

// Event sequences captured from the installed Linux app (Ubuntu 24.04, GNOME
// Wayland, ibus-hangul, keys injected through uinput) while typing
// `gksrmf dkssudgktpdy⏎` (= 한글 안녕하세요⏎). Format: [ms, kind, ...args]
//   cs | cu data | ce data | in inputType data | kd key keyCode | ku key keyCode
// Both ibus-hangul commit shapes occur: compositionend{한} (A) and
// compositionend{''} followed by input insertText{글} (B).
const FAST = [
  [0, 'cs'],
  [0, 'cu', 'ㅎ'],
  [44, 'in', 'insertCompositionText', 'ㅎ'],
  [45, 'ku', 'g', 71],
  [75, 'cu', '하'],
  [99, 'in', 'insertCompositionText', '하'],
  [99, 'ku', 'k', 75],
  [109, 'cu', '한'],
  [129, 'in', 'insertCompositionText', '한'],
  [129, 'ku', 's', 83],
  [172, 'cu', '한'],
  [189, 'in', 'insertCompositionText', '한'],
  [189, 'ce', '한'],
  [195, 'cs'],
  [195, 'cu', 'ㄱ'],
  [221, 'in', 'insertCompositionText', 'ㄱ'],
  [223, 'ku', 'r', 82],
  [247, 'cu', '그'],
  [257, 'in', 'insertCompositionText', '그'],
  [289, 'ku', 'm', 77],
  [342, 'cu', '글'],
  [379, 'in', 'insertCompositionText', '글'],
  [392, 'ku', 'f', 70],
  [393, 'cu', '글'],
  [424, 'in', 'insertCompositionText', '글'],
  [425, 'ce', '글'],
  [429, 'kd', ' ', 32],
  [431, 'in', 'insertText', ' '],
  [432, 'ku', ' ', 32],
  [485, 'cs'],
  [485, 'cu', 'ㅇ'],
  [507, 'in', 'insertCompositionText', 'ㅇ'],
  [509, 'ku', 'd', 68],
  [577, 'cu', '아'],
  [593, 'in', 'insertCompositionText', '아'],
  [598, 'ku', 'k', 75],
  [671, 'cu', '안'],
  [707, 'in', 'insertCompositionText', '안'],
  [712, 'ku', 's', 83],
  [754, 'cu', '안'],
  [782, 'in', 'insertCompositionText', '안'],
  [782, 'ce', '안'],
  [783, 'cs'],
  [783, 'cu', 'ㄴ'],
  [803, 'in', 'insertCompositionText', 'ㄴ'],
  [813, 'ku', 's', 83],
  [814, 'cu', '녀'],
  [842, 'in', 'insertCompositionText', '녀'],
  [860, 'ku', 'u', 85],
  [863, 'cu', '녕'],
  [881, 'in', 'insertCompositionText', '녕'],
  [882, 'ku', 'd', 68],
  [946, 'cu', '녕'],
  [960, 'in', 'insertCompositionText', '녕'],
  [960, 'ce', '녕'],
  [966, 'cs'],
  [966, 'cu', 'ㅎ'],
  [991, 'in', 'insertCompositionText', 'ㅎ'],
  [992, 'ku', 'g', 71],
  [993, 'cu', '하'],
  [1002, 'in', 'insertCompositionText', '하'],
  [1015, 'ku', 'k', 75],
  [1059, 'cu', '핫'],
  [1088, 'in', 'insertCompositionText', '핫'],
  [1090, 'ku', 't', 84],
  [1164, 'cu', '하'],
  [1196, 'in', 'insertCompositionText', '하'],
  [1196, 'ce', '하'],
  [1207, 'cs'],
  [1207, 'cu', '세'],
  [1229, 'in', 'insertCompositionText', '세'],
  [1230, 'ku', 'p', 80],
  [1231, 'cu', '셍'],
  [1247, 'in', 'insertCompositionText', '셍'],
  [1248, 'ku', 'd', 68],
  [1263, 'cu', ''],
  [1290, 'in', 'deleteContentBackward', ''],
  [1290, 'ce', ''],
  [1293, 'in', 'insertText', '세'],
  [1296, 'cs'],
  [1296, 'cu', '요'],
  [1298, 'in', 'insertCompositionText', '요'],
  [1305, 'ku', 'y', 89],
  [1372, 'cu', '요'],
  [1388, 'in', 'insertCompositionText', '요'],
  [1388, 'ce', '요'],
  [1390, 'kd', 'Enter', 13],
  [1452, 'ku', 'Enter', 13],
];
const DIGITS = [
  [0, 'cs'],
  [0, 'cu', 'ㅎ'],
  [9, 'in', 'insertCompositionText', 'ㅎ'],
  [19, 'ku', 'g', 71],
  [60, 'cu', '하'],
  [68, 'in', 'insertCompositionText', '하'],
  [79, 'ku', 'k', 75],
  [121, 'cu', '한'],
  [127, 'in', 'insertCompositionText', '한'],
  [142, 'ku', 's', 83],
  [182, 'cu', '한'],
  [189, 'in', 'insertCompositionText', '한'],
  [189, 'ce', '한'],
  [190, 'cs'],
  [191, 'cu', 'ㄱ'],
  [199, 'in', 'insertCompositionText', 'ㄱ'],
  [205, 'ku', 'r', 82],
  [244, 'cu', '그'],
  [249, 'in', 'insertCompositionText', '그'],
  [263, 'ku', 'm', 77],
  [303, 'cu', '글'],
  [309, 'in', 'insertCompositionText', '글'],
  [324, 'ku', 'f', 70],
  [365, 'cu', ''],
  [371, 'in', 'deleteContentBackward', ''],
  [371, 'ce', ''],
  [374, 'in', 'insertText', '글'],
  [375, 'kd', '1', 49],
  [385, 'ku', '1', 49],
  [431, 'kd', '2', 50],
  [448, 'ku', '2', 50],
  [489, 'kd', '3', 51],
  [508, 'ku', '3', 51],
  [557, 'kd', 'Shift', 16],
  [558, 'kd', '!', 49],
  [572, 'ku', '!', 49],
  [573, 'ku', 'Shift', 16],
  [613, 'kd', 'Enter', 13],
  [633, 'ku', 'Enter', 13],
]; // gksrmf123!⏎ typed fast
const BACKSPACE = [
  [0, 'cs'],
  [0, 'cu', 'ㄱ'],
  [8, 'in', 'insertCompositionText', 'ㄱ'],
  [40, 'ku', 'r', 82],
  [122, 'cu', '가'],
  [130, 'in', 'insertCompositionText', '가'],
  [164, 'ku', 'k', 75],
  [246, 'cu', '각'],
  [254, 'in', 'insertCompositionText', '각'],
  [286, 'ku', 'r', 82],
  [370, 'cu', '가'],
  [377, 'in', 'insertCompositionText', '가'],
  [377, 'ce', '가'],
  [379, 'cs'],
  [380, 'cu', '고'],
  [387, 'in', 'insertCompositionText', '고'],
  [410, 'ku', 'h', 72],
  [492, 'cu', 'ㄱ'],
  [499, 'in', 'insertCompositionText', 'ㄱ'],
  [531, 'ku', 'Backspace', 8],
  [613, 'cu', 'ㄳ'],
  [621, 'in', 'insertCompositionText', 'ㄳ'],
  [653, 'ku', 't', 84],
  [733, 'cu', ''],
  [740, 'in', 'deleteContentBackward', ''],
  [741, 'ce', ''],
  [742, 'in', 'insertText', 'ㄱ'],
  [742, 'cs'],
  [742, 'cu', '수'],
  [745, 'in', 'insertCompositionText', '수'],
  [781, 'ku', 'n', 78],
  [856, 'cu', '수'],
  [863, 'in', 'insertCompositionText', '수'],
  [863, 'ce', '수'],
  [865, 'kd', 'Enter', 13],
  [905, 'ku', 'Enter', 13],
]; // rkrh⌫tn⏎ (가ㄱ수: backspace splits 고 into ㄱ)

// What xterm 5.5.0 does with these events, transcribed from its CompositionHelper
// and Terminal._keyDown/_inputEvent. `timerMs` is how late its setTimeout(0)
// callbacks run (the real app ran them up to ~120 ms late).
class XtermModel {
  constructor(textarea, onData, timerMs) {
    this.ta = textarea;
    this.onData = onData;
    this.timerMs = timerMs;
    this.composing = false;
    this.sending = false;
    this.pos = { start: 0, end: 0 };
    this.sent = '';
    this.keyDownSeen = false;
    this.timers = [];
  }
  later(now, fn) {
    this.timers.push({ at: now + this.timerMs, fn });
  }
  runTimers(upTo) {
    for (;;) {
      this.timers.sort((a, b) => a.at - b.at);
      if (!this.timers.length || this.timers[0].at > upTo) return;
      this.timers.shift().fn();
    }
  }
  finalize(wait, now) {
    this.composing = false;
    if (wait) {
      const e = { start: this.pos.start, end: this.pos.end };
      this.sending = true;
      this.later(now, () => {
        if (!this.sending) return;
        this.sending = false;
        e.start += this.sent.length;
        const text = this.composing ? this.ta.value.substring(e.start, e.end) : this.ta.value.substring(e.start);
        if (text.length > 0) this.onData(text);
      });
    } else {
      this.sending = false;
      this.onData(this.ta.value.substring(this.pos.start, this.pos.end));
    }
  }
  handle(ev, now) {
    const [, kind, a, b] = ev;
    if (kind === 'cs') {
      this.composing = true;
      this.pos.start = this.ta.value.length;
      this.sent = '';
    } else if (kind === 'cu') {
      this.later(now, () => {
        this.pos.end = this.ta.value.length;
      });
    } else if (kind === 'ce') {
      this.finalize(true, now);
    } else if (kind === 'kd') {
      this.keyDownSeen = true;
      if ((this.composing || this.sending) && ![229, 16, 17, 18].includes(b)) this.finalize(false, now);
      if (a === 'Enter') this.onData('\r');
      else if (a.length === 1) this.onData(a);
    } else if (kind === 'ku') {
      this.keyDownSeen = false;
    } else if (kind === 'in' && a === 'insertText' && b && !this.keyDownSeen) {
      this.onData(b);
    }
  }
}

// Replays a capture through a minimal textarea, the guard (capture phase, ahead
// of xterm) and the xterm model; returns what would be written to the pty.
function replay(events, { guard: useGuard = true, timerMs = 0 } = {}) {
  const ta = { value: '' };
  const sent = [];
  let now = 0;
  const guard = new TerminalImeGuard(
    (d) => sent.push(d),
    ta,
    () => now
  );
  const xterm = new XtermModel(
    ta,
    (d) => {
      const out = useGuard ? guard.filter(d) : d;
      if (out !== '') sent.push(out);
    },
    timerMs
  );
  let compStart = 0;
  for (const ev of events) {
    now = ev[0];
    xterm.runTimers(now);
    const [, kind, a, b] = ev;
    if (kind === 'x') continue; // recorded xterm output; the model produces its own
    let stopped = false;
    // browser-side effect on the textarea
    if (kind === 'cs') compStart = ta.value.length;
    if (kind === 'in') {
      if (a === 'insertCompositionText') ta.value = ta.value.slice(0, compStart) + b;
      else if (a === 'deleteContentBackward') ta.value = ta.value.slice(0, compStart);
      else if (a === 'insertText') ta.value += b;
    }
    // ancestor capture listener: the guard
    if (useGuard) {
      if (kind === 'cs') guard.compositionStart();
      else if (kind === 'ce') guard.compositionEnd(a);
      else if (kind === 'in') stopped = guard.input(a, b);
    }
    if (!stopped) xterm.handle(ev, now);
  }
  xterm.runTimers(Infinity);
  return sent.join('');
}

const timers = [0, 5, 60, 120, 400];

test('captured fast run: 한글 안녕하세요⏎ is sent exactly once per syllable', () => {
  for (const timerMs of timers) assert.equal(replay(FAST, { timerMs }), '한글 안녕하세요\r', `timer ${timerMs}ms`);
});

test('digits and punctuation after Korean are neither doubled nor dropped', () => {
  for (const timerMs of timers) assert.equal(replay(DIGITS, { timerMs }), '한글123!\r', `timer ${timerMs}ms`);
});

test('backspace splitting a syllable leaves the jamo, next syllable follows', () => {
  for (const timerMs of timers) assert.equal(replay(BACKSPACE, { timerMs }), '가ㄱ수\r', `timer ${timerMs}ms`);
});

// --- unit rules ---

function guardWith() {
  const sent = [];
  let now = 0;
  const ta = { value: '' };
  const guard = new TerminalImeGuard(
    (d) => sent.push(d),
    ta,
    () => now
  );
  return { guard, sent, ta, at: (t) => (now = t) };
}

test('empty compositionend: the following insertText is the commit, sent once and consumed', () => {
  const { guard, sent, ta } = guardWith();
  guard.compositionStart();
  guard.compositionEnd('');
  ta.value = '글';
  assert.equal(guard.input('insertText', '글'), true);
  assert.deepEqual(sent, ['글']);
  assert.equal(ta.value, '');
  // a second insertText of the same text is not part of this commit
  assert.equal(guard.input('insertText', '글'), false);
});
