import assert from 'node:assert/strict';
import test from 'node:test';

import { parseRemoteScreenInput } from '../shared/remote-webrtc.ts';
import { SEND_BAR_SENTINEL } from './remote-send-bar.ts';
import { SCREEN_SPECIAL_KEYS, createScreenTextController, screenSpecialKeyInputs } from './remote-screen-keys.ts';
import { screenInputAllowed } from './remote-screen-state.ts';

const VK = {
  backspace: 0x08,
  enter: 0x0d,
  tab: 0x09,
  escape: 0x1b,
  del: 0x2e,
  ctrl: 0xa2,
  alt: 0xa4,
  win: 0x5b,
  print: 0x2c,
};

function controller() {
  const sent = [];
  const field = { value: '', setSelectionRange() {} };
  const text = createScreenTextController({ emit: (inputs) => sent.push(...inputs) });
  return { sent, field, text };
}

/** The bar as the phone wires it: a field whose blur / focus run the bar's
 *  own handlers, and a Korean IME that commits its syllable into the field
 *  when focus leaves it. */
function bar() {
  const { sent, field, text } = controller();
  let focused = false;
  let imeSyllable = '';
  const element = Object.assign(field, {
    blur() {
      if (!focused) return;
      focused = false;
      if (text.composing) {
        // The IME commits the syllable into the field, then ends.
        element.value += imeSyllable;
        imeSyllable = '';
        text.compositionEnd(element);
      }
      text.blur(element);
    },
    focus() {
      if (focused) return;
      focused = true;
      text.focus(element);
    },
  });
  const type = (characters) => {
    element.value += characters;
    text.input(element, false);
  };
  const compose = (syllable) => {
    if (!text.composing) text.compositionStart();
    imeSyllable = syllable;
    text.input(element, true);
  };
  const endComposition = (syllable) => {
    element.value += syllable;
    imeSyllable = '';
    text.compositionEnd(element);
  };
  return { sent, element, text, type, compose, endComposition, isFocused: () => focused };
}

const bodyOf = (value) => value.split(SEND_BAR_SENTINEL).join('');

test('send delivers the exact full text once, clears the bar, keeps focus and presses no Enter', () => {
  const b = bar();
  b.element.focus();
  b.type('hi ');
  b.compose('하');
  b.endComposition('한');
  b.type('글');
  b.text.send(b.element);
  assert.deepEqual(b.sent, [{ type: 'screen-text', text: 'hi 한글' }]);
  assert.equal(bodyOf(b.element.value), '');
  assert.equal(b.isFocused(), true);
  assert.ok(parseRemoteScreenInput(b.sent[0]));
});

test('send mid-composition commits the running syllable into the text first', () => {
  const b = bar();
  b.element.focus();
  b.type('a');
  b.compose('한');
  // A running composition is already in the field's value.
  b.element.value += '한';
  b.text.send(b.element);
  assert.deepEqual(b.sent, [{ type: 'screen-text', text: 'a한' }]);
  assert.equal(bodyOf(b.element.value), '');
  assert.equal(b.isFocused(), true, 'focus is kept');
  assert.equal(b.text.composing, false);
  // The IME's late end of the same composition adds nothing.
  b.text.compositionEnd(b.element);
  assert.equal(b.sent.length, 1);
});

/** The three signals of one Android Enter, each as the bar receives it. */
const SIGNALS = {
  enter: (b) => b.text.keyDown({ key: 'Enter' }, b.element),
  break: (b) => b.text.beforeInput({ inputType: 'insertLineBreak' }, b.element),
  newline: (b) => {
    b.element.value += '\n';
    b.text.input(b.element, false);
  },
};
const ORDERINGS = [
  ['enter', 'break', 'newline'],
  ['enter', 'newline', 'break'],
  ['break', 'enter', 'newline'],
  ['break', 'newline', 'enter'],
  ['newline', 'enter', 'break'],
  ['newline', 'break', 'enter'],
];

for (const order of ORDERINGS) {
  test(`one Enter signalled as ${order.join(' → ')} sends the text once and no Enter key`, () => {
    const b = bar();
    b.element.focus();
    b.type('abc');
    for (const signal of order) SIGNALS[signal](b);
    assert.deepEqual(b.sent, [{ type: 'screen-text', text: 'abc' }]);
    assert.equal(bodyOf(b.element.value), '');
  });

}

const press = (b, key, extra = {}) => b.text.keyDown({ key, code: key, keyCode: 0, ...extra }, b.element);

test('special keys and chords go to the PC at once while the bar is empty', () => {
  const b = bar();
  b.element.focus();
  const cases = [
    ['Escape', {}, [VK.escape]],
    ['Tab', {}, [VK.tab]],
    ['ArrowLeft', {}, [0x25]],
    ['Home', {}, [0x24]],
    ['PageDown', {}, [0x22]],
    ['Delete', {}, [VK.del]],
    ['F5', {}, [0x74]],
    ['c', { code: 'KeyC', ctrlKey: true }, [VK.ctrl, 0x43]],
    ['Tab', { altKey: true }, [VK.alt, VK.tab]],
    ['r', { code: 'KeyR', metaKey: true }, [VK.win, 0x52]],
  ];
  for (const [key, extra, vks] of cases) {
    b.sent.length = 0;
    assert.equal(press(b, key, extra), true, key);
    assert.deepEqual(
      b.sent.filter((input) => input.action === 'down').map((input) => input.vk),
      vks,
      key
    );
    assert.equal(b.sent.filter((input) => input.action === 'up').length, vks.length);
  }
});

test('disabled (control not granted): neither text nor keys pass the gate', () => {
  const b = bar();
  b.element.focus();
  const viewOnly = { kind: 'live', control: false };
  b.type('hi');
  b.text.send(b.element);
  b.text.send(b.element);
  assert.equal(b.sent.length, 3, 'text, then the empty bar’s Enter down and up');
  // Only a release (a key-up) may pass without control; nothing is typed or pressed.
  const passed = b.sent.filter((input) => screenInputAllowed(input, viewOnly));
  assert.deepEqual(
    passed.map((input) => [input.type, input.action]),
    [['screen-key', 'up']]
  );
  assert.deepEqual(
    b.sent.filter((input) => screenInputAllowed(input, { kind: 'live', control: true })),
    b.sent
  );
});

test('each special key is one atomic screen-keys combo, in press order', () => {
  assert.deepEqual(
    SCREEN_SPECIAL_KEYS.map((special) => special.id),
    ['ctrl-alt-del', 'print-screen', 'escape', 'tab', 'win', 'alt-tab']
  );
  const vks = (id) => {
    const inputs = screenSpecialKeyInputs(id);
    assert.equal(inputs.length, 1, `${id} is one message`);
    assert.equal(inputs[0].type, 'screen-keys');
    return inputs[0].keys.map((key) => key.vk);
  };
  assert.deepEqual(vks('ctrl-alt-del'), [VK.ctrl, VK.alt, VK.del]);
  assert.deepEqual(vks('alt-tab'), [VK.alt, VK.tab]);
  assert.deepEqual(vks('win'), [VK.win]);
  assert.deepEqual(vks('print-screen'), [VK.print]);
  assert.deepEqual(vks('escape'), [VK.escape]);
  assert.deepEqual(vks('tab'), [VK.tab]);
  // Keys carry vk, scan and extended (Delete is an E0 key).
  assert.deepEqual(screenSpecialKeyInputs('ctrl-alt-del')[0].keys[2], { vk: VK.del, scan: 0x53, extended: true });
  assert.equal(SCREEN_SPECIAL_KEYS.find((special) => special.id === 'ctrl-alt-del').needsHelper, true);
  // Every chord is accepted by the contract's own parser.
  for (const special of SCREEN_SPECIAL_KEYS) {
    for (const input of screenSpecialKeyInputs(special.id)) assert.deepEqual(parseRemoteScreenInput(input), input);
  }
});
