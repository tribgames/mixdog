// The states of a PC page on the phone and all it holds, in a real Chrome (docs/remote-web-page.md §5, §7).
import assert from 'node:assert/strict';
import test from 'node:test';

import { openPhone, phoneContext, serveRelay } from './test-support/web-page-phone.mjs';

const ADDRESS = 'http://localhost:5173';
const SWITCH = 'View in PC browser';
const NOTICE = /This page can't open on this phone/;
const REFUSED = /Could not open localhost:5173/;
const NOTHING = { frames: 0, locks: 0, listeners: 0, channels: 0 };

/** Back in the picture stream, with nothing of the page left. */
async function assertPicture(phone, { notice = false, refused = false, address, asked = 0 } = {}) {
  await phone.shows('picture');
  await phone.until((before) => window.phone.streams.filter(({ asks }) => asks).length > before, asked);
  await phone.until(async () => (await navigator.locks.query()).held.length === 0);
  assert.deepEqual(await phone.left(), NOTHING);
  assert.equal(await phone.strays(), 0, 'no picture was asked for beside the page');
  const text = await phone.text('.browser-remote-stage');
  if (notice) assert.match(text, NOTICE);
  else assert.doesNotMatch(text, NOTICE);
  if (refused) {
    assert.match(text, REFUSED);
    assert.deepEqual(await phone.run(() => window.phone.controls), [], 'the PC’s browser is told nothing');
    assert.deepEqual(await phone.page.$$eval('[role="tab"]', (tabs) => tabs.map((tab) => tab.textContent)), [
      'Example',
    ]);
    assert.equal(await phone.page.$eval('.browser-pane-address', (input) => input.value), 'https://example.com/');
  } else assert.doesNotMatch(text, REFUSED);
  if (address !== undefined) {
    const controls = await phone.run(() => window.phone.controls.filter(({ type }) => type === 'navigate'));
    assert.deepEqual(controls.at(-1)?.url, address);
  }
  assert.deepEqual(phone.errors, []);
}

async function openShown(t, options) {
  const phone = await openPhone(t, options);
  await phone.go(`${ADDRESS}/a?b#c`);
  await phone.shows('shown');
  return phone;
}

test('an address of the PC opens as a page; the switch goes to the picture at the page’s place and back', async (t) => {
  const phone = await openShown(t);
  const asked = await phone.pictures();
  assert.equal(phone.pageFrame().url(), `${phone.relay.pageOrigin}/a?b#c`);
  const frame = await phone.page.$eval('.remote-web-page-frame', (element) => ({
    sandbox: element.getAttribute('sandbox'),
    policy: element.referrerPolicy,
    allow: element.allow,
    title: element.title,
    listed: window.length,
  }));
  assert.deepEqual(frame, {
    sandbox: 'allow-scripts allow-same-origin allow-forms allow-modals allow-downloads',
    policy: 'no-referrer',
    allow: "autoplay; fullscreen; clipboard-write; focus-without-user-activation 'none'",
    title: 'Shop/a',
    listed: 1,
  });
  const [covered, page] = await phone.run(() =>
    ['.browser-remote-stage', '.remote-web-page-frame'].map((selector) => {
      const { top, bottom, width } = document.querySelector(selector).getBoundingClientRect();
      return { top, bottom, width };
    })
  );
  assert.deepEqual(page, covered, 'the page has the whole place of the picture');
  assert.deepEqual(phone.relay.prepares, [true]);
  assert.equal(await phone.page.$('.browser-remote-keyboard'), null, 'the typing bar is the picture’s');
  assert.equal(await phone.page.$eval('.browser-pane-address', (input) => input.value), `${ADDRESS}/a?b#c`);

  await phone.pageFrame().evaluate(() => location.assign('/next'));
  await phone.until(() => document.querySelector('.browser-pane-address').value.endsWith('/next'));
  assert.deepEqual(await phone.menu(), [[SWITCH, 'false']]);
  await phone.pick(SWITCH);
  await assertPicture(phone, { address: `${ADDRESS}/next`, asked });

  await phone.until((url) => document.querySelector('.browser-pane-address').value === url, `${ADDRESS}/next`);
  assert.deepEqual((await phone.menu())[0], [SWITCH, 'true']);
  await phone.pick(SWITCH);
  await phone.shows('shown');
  assert.deepEqual(phone.relay.prepares, [true, false], 'the same address keeps what the page stored');
});

test('the choice of the picture holds for its tab; a tab of an address of the PC opens as a page', async (t) => {
  const phone = await openShown(t);
  await phone.menu();
  await phone.pick(SWITCH);
  await phone.shows('picture');
  await phone.until((url) => document.querySelector('.browser-pane-address').value === url, `${ADDRESS}/a?b#c`);
  await phone.go(`${ADDRESS}/other`);
  await phone.until((url) => window.phone.browser.url === url, `${ADDRESS}/other`);
  assert.equal(await phone.view(), 'picture');

  await phone.run((address) => {
    const tab = { active: false, loading: false, kind: 'page' };
    window.phone.browser.tabs = [
      { ...tab, id: 'pc-1', title: 'Other', url: `${address}/other`, active: true },
      { ...tab, id: 'pc-2', title: 'Second', url: `${address}/second` },
      { ...tab, id: 'pc-3', title: 'Far', url: 'https://example.com/' },
    ];
    window.phone.sendFrame();
  }, ADDRESS);
  const pick = (index) => phone.run((at) => document.querySelectorAll('[role="tab"]')[at].click(), index);
  await phone.until(() => document.querySelectorAll('[role="tab"]').length === 3);
  await pick(1);
  await phone.shows('shown');
  assert.equal(new URL(phone.pageFrame().url()).pathname, '/second');
  await pick(2);
  await phone.shows('picture');
  await phone.until(() => window.phone.browser.url === 'https://example.com/');
  await pick(0);
  await phone.until(() => window.phone.browser.url.endsWith('/other'));
  assert.equal(await phone.view(), 'picture');
  assert.equal(await phone.strays(), 0);
});

test('the panel opens on a tab of an address of the PC as a page, unless the picture was chosen for it', async (t) => {
  const phone = await openPhone(t);
  const reopen = async (url) => {
    await phone.run(() => window.phone.setOpen(false));
    await phone.run((to) => {
      window.phone.browser.url = to;
    }, url);
    await phone.run(() => window.phone.setOpen(true));
  };
  await reopen(`${ADDRESS}/a`);
  await phone.shows('shown');
  assert.equal(new URL(phone.pageFrame().url()).pathname, '/a');
  assert.equal((await phone.run(() => window.phone.controls)).length, 0, 'the PC’s tab stays where it is');
  assert.equal(await phone.strays(), 0);

  await phone.menu();
  await phone.pick(SWITCH);
  await phone.shows('picture');
  const pictures = await phone.pictures();
  await reopen(`${ADDRESS}/a`);
  await phone.until((before) => window.phone.streams.filter(({ asks }) => asks).length > before + 1, pictures);
  assert.equal(await phone.view(), 'picture', 'the choice holds');

  // While the panel is open the picture is what the person looks at, wherever the PC's tab goes.
  const other = await openPhone(t);
  await other.until((url) => document.querySelector('.browser-pane-address').value === url, 'https://example.com/');
  await other.run((url) => {
    window.phone.browser.url = url;
    window.phone.sendFrame();
  }, `${ADDRESS}/a`);
  await other.until((url) => document.querySelector('.browser-pane-address').value === url, `${ADDRESS}/a`);
  assert.equal(await other.view(), 'picture');
});

test('another address than the PC’s own, or no offer, is the picture as before, without a word', async (t) => {
  const relay = await serveRelay(t);
  relay.offered = false;
  const none = await openPhone(t, { relay });
  await none.go(`${ADDRESS}/`);
  await assertPicture(none, { address: `${ADDRESS}/` });
  assert.ok(!(await none.menu()).some(([label]) => label === SWITCH));

  relay.offered = true;
  const old = await openPhone(t, { relay });
  await old.run(() => {
    window.phone.end();
    window.phone.connect(false);
  });
  await old.go(`${ADDRESS}/`);
  await assertPicture(old, { address: `${ADDRESS}/` });
  assert.deepEqual(await old.run(() => window.phone.pc.sent), [], 'an older PC is sent nothing');
  await old.run(() => {
    window.phone.end();
    window.phone.connect();
  });
  await old.go('https://localhost:5173/');
  await assertPicture(old, { address: 'https://localhost:5173/' });
});

test('a start that takes long says so and has a way out; past its limit it ends itself, with the notice', async (t) => {
  const phone = await openPhone(t);
  await phone.run(() => {
    window.phone.pc.silent = true;
    window.hurry = { 5000: 50 };
  });
  await phone.go(`${ADDRESS}/a`);
  await phone.shows('starting');
  await phone.page.waitForSelector('.remote-web-page-loading button');
  assert.match(await phone.text('.remote-web-page-loading'), /localhost:5173.*Loading is taking longer than usual/);
  const asked = await phone.pictures();
  await phone.run(() => document.querySelector('.remote-web-page-loading button').click());
  await assertPicture(phone, { address: `${ADDRESS}/a`, asked });

  await phone.menu();
  await phone.run(() => {
    window.hurry = { 10000: 100 };
  });
  await phone.pick(SWITCH);
  await assertPicture(phone, { notice: true, address: `${ADDRESS}/a` });
});

test('a slow server is no failed start: the page host is ready, the page comes when it comes', async (t) => {
  const phone = await openPhone(t);
  await phone.run(() => {
    window.hurry = { 10000: 1500, 5000: 1600 };
  });
  await phone.go(`${ADDRESS}/quiet`);
  await phone.page.waitForSelector('.remote-web-page-loading button');
  assert.equal(await phone.view(), 'starting');
  await phone.pageFrame().evaluate(() => say('painted'));
  await phone.shows('shown');
  assert.deepEqual(phone.errors, []);
});

test('a start that fails goes on in the PC’s browser, with the notice; one the PC refuses as its own opens nowhere', async (t) => {
  for (const [name, set] of [
    [
      'no worker',
      (phone) => {
        phone.relay.prepared = { ok: false, why: 'no-worker' };
      },
    ],
    [
      'version',
      (phone) =>
        phone.run(() => {
          window.phone.pc.refuse = 'version';
        }),
    ],
    [
      'own',
      (phone) =>
        phone.run(() => {
          window.phone.pc.refuse = 'own';
        }),
    ],
    ['the first document goes elsewhere', null],
    [
      'the frame never meets the worker',
      async (phone) => {
        phone.relay.meets = false;
        await phone.run(() => {
          window.hurry = { 10000: 500 };
        });
      },
    ],
  ]) {
    const phone = await openPhone(t);
    await set?.(phone);
    const address = `${ADDRESS}/${set ? '' : 'quiet'}`;
    await phone.go(address);
    if (!set) {
      await phone.until(() => document.querySelector('.remote-web-page-frame'));
      while (!phone.pageFrame()) await new Promise((resolve) => setTimeout(resolve, 20));
      await phone.pageFrame().evaluate(() => say('outside', { url: 'https://example.com/' }));
    }
    await assertPicture(phone, name === 'own' ? { refused: true } : { notice: true, address });
    assert.ok(await phone.run(() => window.phone.outside.length === 0), name);
    if (name !== 'no worker') continue;
    phone.relay.prepared = { ok: true };
    await phone.go(`${ADDRESS}/again`);
    await phone.shows('shown');
    assert.deepEqual(phone.relay.prepares, [true, true], 'what was not emptied is emptied by the next start');
  }
});

test('nothing listening on the port: what to check, and a retry that is a whole start', async (t) => {
  const phone = await openPhone(t);
  await phone.run(() => {
    window.phone.pc.refuse = 'off';
  });
  await phone.go(`${ADDRESS}/a`);
  await phone.shows('off');
  const text = await phone.text('.remote-web-page');
  assert.match(text, /Failed to load page.*Check that the server at localhost:5173 is running on your PC\./);
  const retry = () =>
    phone.run(() => {
      [...document.querySelectorAll('.remote-web-page button')].find((one) => one.textContent === 'Retry').click();
    });
  await retry();
  await phone.until(() => window.phone.pc.sent.filter(({ op }) => op === 'open').length === 2);
  await phone.shows('off');
  await phone.run(() => {
    window.phone.pc.refuse = '';
  });
  await retry();
  await phone.shows('shown');

  // A document of the open page that finds nothing listening; a file does not.
  const ask = (dest) =>
    phone.boot().evaluate((what) => {
      const fields = { method: 'GET', path: '/', headers: [], mode: '', referer: '', cookie: '', length: 0, end: true };
      link.postMessage({ t: 'request', id: Math.floor(Math.random() * 1e9), dest: what, ...fields });
    }, dest);
  await phone.run(() => {
    window.phone.pc.silent = true;
  });
  await ask('script');
  await ask('iframe');
  await phone.until(() => window.phone.pc.sent.filter(({ op }) => op === 'request').length === 2);
  const [file, document] = await phone.sent('request');
  await phone.run((id) => window.phone.say({ op: 'error', id, word: 'off' }), file.id);
  assert.equal(await phone.view(), 'shown');
  await phone.run((id) => window.phone.say({ op: 'error', id, word: 'off' }), document.id);
  await phone.shows('off');
  await phone.menu();
  await phone.pick(SWITCH);
  await assertPicture(phone, { address: `${ADDRESS}/a` });
});

test('without the PC the page stays, and says so until the same session or a new one is there', async (t) => {
  const phone = await openShown(t);
  await phone.pageFrame().evaluate(() => {
    window.kept = true;
  });
  await phone.run(() => window.phone.keep());
  await phone.shows('lost');
  assert.match(await phone.text('.remote-web-page-line'), /Disconnected — reconnecting…/);
  assert.equal(
    await phone.page.$eval('.remote-web-page-slot', (slot) => slot.inert),
    false,
    'the page can still be read'
  );
  await phone.run(() => window.phone.resume());
  await phone.shows('shown');
  assert.equal((await phone.sent('open')).length, 1);

  await phone.run(() => {
    window.phone.end();
    window.phone.pc.silent = true;
    window.phone.connect();
  });
  assert.equal(await phone.view(), 'lost', 'not before the PC opened it');
  await phone.run(() => window.phone.say({ op: 'opened', page: window.phone.pc.sent.at(-1).page }));
  await phone.shows('shown');
  assert.equal(await phone.pageFrame().evaluate(() => window.kept), true, 'the page itself never went');
  assert.equal(await phone.strays(), 0);
});

test('every other way out of a lost page', async (t) => {
  for (const [name, leave, expected] of [
    [
      'off',
      () => {
        window.phone.pc.refuse = 'off';
        window.phone.end();
        window.phone.connect();
      },
      'off',
    ],
    [
      'own',
      () => {
        window.phone.pc.refuse = 'own';
        window.phone.end();
        window.phone.connect();
      },
      { refused: true },
    ],
    [
      'no offer',
      () => {
        window.phone.end();
        window.phone.connect(false);
      },
      { notice: true, address: `${ADDRESS}/a?b#c` },
    ],
    ['away', null, { address: `${ADDRESS}/a?b#c` }],
    ['menu', 'menu', { address: `${ADDRESS}/a?b#c` }],
    ['another address', 'go', 'starting'],
  ]) {
    const phone = await openShown(t);
    if (name === 'away')
      await phone.run(() => {
        window.hurry = { 600000: 50 };
      });
    await phone.run(() => window.phone.keep());
    if (name !== 'away') await phone.shows('lost');
    if (leave === 'menu') {
      await phone.menu();
      await phone.pick(SWITCH);
    } else if (leave === 'go') await phone.go(`${ADDRESS}/z`);
    else if (leave) await phone.run(leave);
    if (typeof expected === 'string') await phone.shows(expected);
    else await assertPicture(phone, expected);
    await phone.page.close();
  }
});

test('a page the PC closed is the picture, with the notice', async (t) => {
  const phone = await openShown(t);
  await phone.run(() => window.phone.say({ op: 'closed', page: window.phone.pc.sent[0].page, word: 'replaced' }));
  await assertPicture(phone, { notice: true, address: `${ADDRESS}/a?b#c` });
  await phone.run(() => document.querySelector('.remote-web-page-line button').click());
  await phone.until(() => !document.querySelector('.remote-web-page-line'));
});

test('a message from a wrong window or origin changes nothing', async (t) => {
  const phone = await openShown(t);
  // The phone page itself, a frame beside the page, and the boot frame in the page's place.
  await phone.run((origin) => {
    window.postMessage({ mx: 1, t: 'outside', url: 'https://evil.test/' }, '*');
    const own = document.createElement('iframe');
    own.src = `${origin}/aside`;
    own.id = 'aside';
    document.body.append(own);
  }, phone.relay.pageOrigin);
  while (!phone.frame('/aside')) await new Promise((resolve) => setTimeout(resolve, 20));
  const hostile = () => {
    const to = top.location ? MAIN : MAIN;
    for (const message of [
      { t: 'location', path: '/evil', title: 'evil' },
      { t: 'outside', url: 'https://evil.test/' },
      { t: 'other-port', port: 9 },
      { t: 'unserved', path: '/evil' },
      { t: 'gate', ticket: 'aaaaaaaaaaaaaaaaaaaa' },
    ])
      top.postMessage({ mx: 1, ...message }, to);
    top.postMessage({ mx: 1, t: 'socket', path: '/', protocols: [], cookie: '' }, to, [new MessageChannel().port2]);
  };
  await phone.frame('/aside').evaluate(hostile);
  await phone.boot().evaluate(hostile);
  await phone.run(() => new Promise((resolve) => setTimeout(resolve, 100)));
  assert.equal(await phone.view(), 'shown');
  assert.equal(await phone.page.$('.remote-web-page-line'), null);
  assert.equal(await phone.page.$eval('.browser-pane-address', (input) => input.value), `${ADDRESS}/a?b#c`);
  assert.deepEqual(await phone.sent('socket'), []);
  const allowed = () => phone.boot().evaluate(() => heard.filter(({ t: name }) => name === 'allow').length);
  assert.equal(await allowed(), 1, 'the start’s own');

  // A frame inside the page is below it; a ticket of another shape is none.
  await phone.pageFrame().evaluate(() => {
    const inner = document.createElement('iframe');
    inner.src = '/inner';
    document.body.append(inner);
  });
  while (!phone.frame('/inner')) await new Promise((resolve) => setTimeout(resolve, 20));
  const inner = phone.frame('/inner');
  await inner.waitForFunction(() => typeof say === 'function');
  await inner.evaluate(() => {
    say('gate', { ticket: 'short' });
    say('gate', { ticket: 'bbbbbbbbbbbbbbbbbbbb' });
    say('location', { path: '/inner-says', title: '' });
  });
  await inner.waitForFunction(() => heard.some(({ t: name }) => name === 'pass'));
  assert.equal(await allowed(), 2);
  assert.equal(await phone.page.$eval('.browser-pane-address', (input) => input.value), `${ADDRESS}/a?b#c`);
});

test('what the page says of other places: only to browsers’ schemes and by a tap, another port once', async (t) => {
  const phone = await openShown(t);
  const say = (name, more) => phone.pageFrame().evaluate((what, fields) => say(what, fields), name, more);
  for (const url of ['javascript:alert(1)', 'file:///c:/', 'intent://x', 7]) await say('outside', { url });
  for (const port of [0, 65536, '9', 5173, null]) await say('other-port', { port });
  for (const path of ['https://evil.test/', '//evil.test/', '/__mx/boot.html', '/%5f_mx/enter/x'])
    await say('unserved', { path });
  await phone.run(() => new Promise((resolve) => setTimeout(resolve, 100)));
  assert.equal(await phone.page.$('.remote-web-page-line'), null);
  assert.equal(await phone.view(), 'shown');
  assert.equal(phone.relay.boots, 1);

  // Every call of this test counts as a tap; the phone page is told that there was none.
  await phone.run(() =>
    Object.defineProperty(navigator, 'userActivation', { configurable: true, value: { isActive: false } })
  );
  await say('outside', { url: 'https://example.com/x' });
  await phone.page.waitForSelector('.remote-web-page-line');
  assert.match(await phone.text('.remote-web-page-line'), /https:\/\/example\.com\/x/);
  assert.deepEqual(await phone.run(() => window.phone.outside), []);
  await phone.run(() => document.querySelector('.remote-web-page-line .error-notice-actions button').click());
  await phone.until(() => window.phone.outside.length === 1);
  await phone.until(() => !document.querySelector('.remote-web-page-line'));
  await phone.run(() => delete navigator.userActivation);
  await say('outside', { url: 'https://example.com/y' });
  await phone.until(() => window.phone.outside.length === 2);

  await say('other-port', { port: 8000 });
  await phone.page.waitForSelector('.remote-web-page-line');
  assert.match(await phone.text('.remote-web-page-line'), /This page also uses localhost:8000/);
  await phone.run(() => document.querySelector('.remote-web-page-line .error-notice-dismiss').click());
  await phone.until(() => !document.querySelector('.remote-web-page-line'));
  await say('other-port', { port: 8000 });
  await phone.run(() => new Promise((resolve) => setTimeout(resolve, 100)));
  assert.equal(await phone.page.$('.remote-web-page-line'), null, 'once per port');

  // A tap is there: still no address of this phone or of the PC is opened, however it is written.
  for (const [url, port] of [
    ['http://localhost:9001/', 9001],
    ['https://app.localhost:9002/', 9002],
    ['http://0.0.0.0:9003/', 9003],
    ['http://localhost.:9004/', 9004],
    ['http://[::ffff:127.0.0.1]:9005/', 9005],
    ['http://[::]:9006/', 9006],
    ['https://127.9.9.9/', 443],
  ]) {
    await say('outside', { url });
    await phone.until(
      (text) => document.querySelector('.remote-web-page-line')?.textContent.includes(text),
      `localhost:${port}`
    );
  }
  assert.equal((await phone.run(() => window.phone.outside)).length, 2);
  assert.deepEqual(await phone.run(() => window.phone.controls), []);
});

test('a worker that lost its port asks through the boot frame, and goes on with a fresh one', async (t) => {
  const phone = await openShown(t);
  const ask = (id) =>
    phone.boot().evaluate((number) => {
      const fields = { method: 'GET', path: '/', headers: [], mode: '', referer: '', cookie: '', length: 0, end: true };
      link.postMessage({ t: 'request', id: number, dest: 'script', ...fields });
    }, id);
  await phone.run(() => {
    window.phone.pc.silent = true;
  });
  await ask(1);
  await phone.until(() => window.phone.pc.sent.some(({ op }) => op === 'request'));
  const [lost] = await phone.sent('request');
  // The page, and the frame of another, are not the ones to ask.
  await phone.pageFrame().evaluate(() => say('need'));
  await phone.boot().evaluate(() => {
    window.old = link;
    say('need');
  });
  await phone.boot().waitForFunction(() => link !== old);
  await phone.until(() => window.phone.pc.sent.some(({ op }) => op === 'cancel'));
  assert.deepEqual(
    (await phone.sent('cancel')).map(({ id }) => id),
    [lost.id]
  );
  await phone.run(() => {
    window.phone.pc.silent = false;
  });
  await ask(2);
  await phone.boot().waitForFunction(() => heard.some(({ t: name, id }) => name === 'head' && id === 2));
  assert.equal(await phone.view(), 'shown');
  assert.equal((await phone.sent('open')).length, 1, 'the page itself is the same');
});

test('a page host without its worker is started again at that place, and not twice at once', async (t) => {
  const phone = await openShown(t);
  await phone.pageFrame().evaluate(() => say('unserved', { path: '/deep?x' }));
  await phone.until(() => document.querySelector('.browser-pane-address').value.endsWith('/deep?x'));
  await phone.shows('shown');
  assert.equal(phone.relay.boots, 2);
  assert.equal(new URL(phone.pageFrame().url()).pathname, '/deep');
  phone.relay.unserved = true;
  await phone.pageFrame().evaluate(() => say('unserved', { path: '/deep?x' }));
  await assertPicture(phone, { notice: true, address: `${ADDRESS}/deep?x` });
});

test('closing in each state leaves no frame, stream, lock or listener, and the panel reopens the page', async (t) => {
  for (const [state, reach] of [
    [
      'starting',
      () => {
        window.phone.pc.silent = true;
      },
    ],
    ['shown', null],
    ['lost', () => window.phone.keep()],
    [
      'off',
      () => {
        window.phone.pc.refuse = 'off';
      },
    ],
  ]) {
    const phone = await openPhone(t);
    if (state !== 'lost' && reach) await phone.run(reach);
    await phone.go(`${ADDRESS}/`);
    if (state === 'lost') {
      await phone.shows('shown');
      await phone.run(reach);
    }
    await phone.shows(state);
    if (state === 'starting') await phone.until(() => window.phone.pc.sent.length === 1);
    if (state === 'shown')
      await phone.pageFrame().evaluate(() => {
        window.port = new MessageChannel();
        say('events', { path: '/sse', lastEventId: '', cookie: '' }, [port.port2]);
      });
    await phone.run(() => window.phone.setOpen(false));
    await phone.until(async () => (await navigator.locks.query()).held.length === 0);
    assert.deepEqual(await phone.left(), NOTHING, state);
    if (state === 'starting' || state === 'shown') assert.equal((await phone.sent('close')).length, 1, state);
    assert.equal(await phone.run(() => window.phone.streams.at(-1).asks), false, `${state}: no picture behind it`);
    if (state === 'shown') {
      const pictures = await phone.pictures();
      await phone.run(() => window.phone.setOpen(true));
      await phone.shows('shown');
      assert.equal(await phone.pictures(), pictures, 'no picture before the page is there again');
      await phone.run(() => window.phone.setThere(false));
      await phone.until(async () => (await navigator.locks.query()).held.length === 0);
      assert.deepEqual(await phone.left(), NOTHING, 'gone with its conversation');
    }
    assert.equal(await phone.strays(), 0);
    assert.deepEqual(phone.errors, []);
    await phone.page.close();
  }
});

test('closing the page’s tab closes the panel; the PC keeps its own tab', async (t) => {
  const phone = await openShown(t);
  await phone.run(() => document.querySelector('.browser-tab-close').click());
  await phone.until(async () => (await navigator.locks.query()).held.length === 0);
  assert.deepEqual(await phone.left(), NOTHING);
  assert.equal(await phone.strays(), 0);
});

test('an unpaired phone empties the page host at once, and one paired anew before its next page', async (t) => {
  const phone = await openShown(t);
  await phone.run(() => window.phone.unpair());
  await phone.shows('picture');
  assert.deepEqual(phone.relay.prepares, [true, true]);
  assert.equal(await phone.run(() => localStorage.getItem('mixdog.web-page-address')), null);
  await phone.until(async () => (await navigator.locks.query()).held.length === 0);
  assert.deepEqual(await phone.left(), NOTHING);

  await phone.go(`${ADDRESS}/`);
  await phone.shows('shown');
  await phone.run(() => window.phone.pair());
  await phone.shows('picture');
  await phone.go(`${ADDRESS}/`);
  await phone.shows('shown');
  assert.deepEqual(phone.relay.prepares, [true, true, true, true]);
  await phone.go('http://localhost:5174/');
  await phone.until(() => document.querySelector('.browser-pane-address').value === 'http://localhost:5174/');
  await phone.shows('shown');
  assert.deepEqual(phone.relay.prepares.length, 5);
  assert.equal(phone.relay.prepares.at(-1), true, 'another address is another page');

  // Its panel was closed over the page; what it opens with is of the PC paired now.
  await phone.run(() => window.phone.setOpen(false));
  await phone.run(() => window.phone.pair());
  await phone.run(() => window.phone.setOpen(true));
  await phone.until(() => document.querySelector('.browser-pane-address').value === 'https://example.com/');
  assert.equal(await phone.view(), 'picture');
  assert.deepEqual(await phone.page.$$eval('[role="tab"]', (tabs) => tabs.map((tab) => tab.textContent)), ['Example']);
  assert.deepEqual(phone.relay.prepares.length, 5);
});

test('a late word of the page before does not reach the next one', async (t) => {
  const phone = await openShown(t);
  const [{ page }] = await phone.sent('open');
  const { promise, resolve } = Promise.withResolvers();
  phone.relay.hold.prepare = promise;
  await phone.go(`${ADDRESS}/next`);
  await phone.shows('starting');
  assert.deepEqual(
    (await phone.sent('close')).map((one) => one.page),
    [page]
  );
  await phone.run((id) => window.phone.say({ op: 'closed', page: id, word: 'own' }), page);
  await phone.run((id) => window.phone.say({ op: 'closed', page: id, word: 'protocol' }), page);
  assert.equal(await phone.view(), 'starting');
  resolve();
  await phone.shows('shown');
  assert.equal(new URL(phone.pageFrame().url()).pathname, '/next');
});

test('picking a tab of an address of the PC leaves the PC at its own; the picture then goes to that tab', async (t) => {
  const phone = await openPhone(t);
  await phone.run((address) => {
    const tab = { loading: false, kind: 'page' };
    window.phone.browser.tabs = [
      { ...tab, id: 'pc-1', title: 'Far', url: 'https://example.com/', active: true },
      { ...tab, id: 'pc-2', title: 'Shop', url: `${address}/second`, active: false },
    ];
    window.phone.sendFrame();
  }, ADDRESS);
  await phone.until(() => document.querySelectorAll('[role="tab"]').length === 2);
  assert.deepEqual(phone.relay.asked, [], 'no localhost address is shown: nothing is asked of the relay');
  await phone.run(() => document.querySelectorAll('[role="tab"]')[1].click());
  await phone.shows('shown');
  assert.deepEqual(phone.relay.asked, ['pc-one']);
  assert.deepEqual(await phone.run(() => window.phone.controls), []);
  await phone.menu();
  await phone.pick(SWITCH);
  await phone.shows('picture');
  await phone.until(() => window.phone.controls.length === 2);
  assert.deepEqual(
    await phone.run(() => window.phone.controls.map(({ type, tabId, url }) => tabId ?? `${type} ${url}`)),
    ['pc-2', `navigate ${ADDRESS}/second`]
  );
  assert.deepEqual(await phone.run(() => window.phone.browser.tabs.map(({ url }) => url)), [
    'https://example.com/',
    `${ADDRESS}/second`,
  ]);
});

test('closing while another tab is asked for the page host lets go at once', async (t) => {
  const relay = await serveRelay(t);
  const context = await phoneContext(t);
  const deaf = await context.newPage();
  await deaf.goto(`${relay.origin}/web-page`);
  await deaf.evaluate(() => {
    void navigator.locks.request('mixdog-web-page', () => new Promise(() => {}));
  });
  const phone = await openPhone(t, { relay, context });
  await phone.go(`${ADDRESS}/a`);
  await phone.until(async () => (await navigator.locks.query()).pending.length === 1);
  await phone.run(() => window.phone.setOpen(false));
  await phone.until(async () => (await navigator.locks.query()).pending.length === 0);
  assert.deepEqual(await phone.left(), { ...NOTHING, locks: 1 }, 'the lock is the other’s');
});

test('a page finds no session storage nor cookies of another address, whichever tab opened it last', async (t) => {
  const relay = await serveRelay(t);
  const context = await phoneContext(t);
  const other = 'http://localhost:5174';
  const first = await openPhone(t, { relay, context });
  await first.go(`${ADDRESS}/a`);
  await first.shows('shown');
  await first.pageFrame().evaluate(() => {
    sessionStorage.kept = 'a';
  });
  await first.run(() => {
    window.phone.pc.silent = true;
  });
  await first.boot().evaluate(() => {
    const fields = { method: 'GET', path: '/', headers: [], mode: '', referer: '', cookie: '', length: 0, end: true };
    link.postMessage({ t: 'request', id: 1, dest: 'script', ...fields });
  });
  await first.until(() => window.phone.pc.sent.some(({ op }) => op === 'request'));
  await first.run(() => {
    const { id } = window.phone.pc.sent.find(({ op }) => op === 'request');
    const cookie = { value: '1', expires: null, sameSite: 'lax' };
    const cookies = [
      { ...cookie, name: 'plain', path: '/' },
      { ...cookie, name: 'placed', path: '/admin' },
      { ...cookie, name: 'gone', path: '/admin' },
      { ...cookie, name: 'gone', path: '/admin', expires: 0 },
    ];
    window.phone.say({ op: 'head', id, status: 200, statusText: 'OK', headers: [], cookies, end: true });
    window.phone.pc.silent = false;
  });

  const second = await openPhone(t, { relay, context });
  await second.go(`${other}/b`);
  await second.shows('shown');
  await first.page.bringToFront();
  await first.shows('picture');
  await first.go(`${other}/b`);
  await first.shows('shown');
  const kept = () => first.pageFrame().evaluate(() => sessionStorage.kept ?? null);
  assert.equal(await kept(), null);
  assert.deepEqual(relay.prepares, [true, true, false], 'the rest is of that address already');
  assert.deepEqual(relay.cookies, [[], [{ name: 'placed', path: '/admin' }], null]);

  await first.pageFrame().evaluate(() => {
    sessionStorage.kept = 'b';
  });
  await first.go(`${other}/again`);
  await first.until(() => document.querySelector('.browser-pane-address').value.endsWith('/again'));
  await first.shows('shown');
  assert.equal(await kept(), 'b', 'the same address keeps it');
});

test('one tab at a time has the page host: another takes it over, from a frozen one too, never without its word', async (t) => {
  const relay = await serveRelay(t);
  const context = await phoneContext(t);
  const first = await openPhone(t, { relay, context });
  await first.go(`${ADDRESS}/first`);
  await first.shows('shown');
  const second = await openPhone(t, { relay, context });
  await second.go(`${ADDRESS}/second`);
  await second.shows('shown');
  await first.page.bringToFront();
  await first.shows('picture');
  assert.deepEqual(await first.left(), { ...NOTHING, locks: 1 }, 'the lock is the other’s');

  // Chrome gives a frozen tab the word to let go.
  const cdp = await second.page.createCDPSession();
  await cdp.send('Page.setWebLifecycleState', { state: 'frozen' });
  await first.menu();
  await first.pick(SWITCH);
  await first.shows('shown');
  await cdp.send('Page.setWebLifecycleState', { state: 'active' });
  await second.page.bringToFront();
  await second.shows('picture');
  await first.page.bringToFront();
  await first.menu();
  await first.pick(SWITCH);
  await first.shows('picture');

  // One that does not answer keeps the lock.
  const deaf = await context.newPage();
  await deaf.goto(`${relay.origin}/web-page`);
  await deaf.evaluate(() => void navigator.locks.request('mixdog-web-page', () => new Promise(() => {})));
  await first.page.bringToFront();
  await first.run(() => {
    window.hurry = { 2000: 100 };
  });
  await first.menu();
  await first.pick(SWITCH);
  await first.until(() => document.querySelector('.remote-web-page-line'));
  assert.match(await first.text('.browser-remote-stage'), NOTICE);
  assert.equal(await first.run(async () => (await navigator.locks.query()).held.length), 1);
  assert.equal(relay.prepares.length, 3, 'the page host is not touched');
});

/** The real press of the link, or of the page card's button, by what the person sees. */
const TAPS = { link: '.chat-link a', card: '.transcript-browser-page-open' };
/** Shown at once: no question, no picture asked for, nothing done to the PC's tabs. */
async function assertOnlyPage(phone, path) {
  await phone.shows('shown');
  await phone.until((end) => document.querySelector('.browser-pane-address').value.endsWith(end), path);
  assert.equal(new URL(phone.pageFrame().url()).pathname, path);
  assert.equal(await phone.page.$('[role="menu"]'), null);
  assert.equal(await phone.pictures(), 0, 'no picture before it');
  assert.deepEqual(await phone.run(() => window.phone.controls), [], 'the PC’s tabs are as they were');
  assert.deepEqual(phone.errors, []);
}

for (const [name, target] of Object.entries(TAPS))
  test(`a tapped address of the PC (${name}) opens the closed panel with the page, its code loaded only then`, async (t) => {
    const phone = await openPhone(t, { chat: `${ADDRESS}/a` });
    const { promise, resolve } = Promise.withResolvers();
    phone.relay.hold.scripts = promise;
    const before = phone.relay.scripts.length;
    await phone.tap(target);
    await phone.until(() => document.querySelector('.phone-sheet').style.display === 'flex');
    while (phone.relay.scripts.length === before) await new Promise((next) => setTimeout(next, 20));
    assert.equal(await phone.page.$('.browser-pane'), null);
    resolve();
    await assertOnlyPage(phone, '/a');

    // The panel is closed, and the page named again, with the code there.
    await phone.run(() => window.phone.show(''));
    await phone.until(async () => (await navigator.locks.query()).held.length === 0);
    await phone.run((href) => window.phone.setHref(href), `${ADDRESS}/b`);
    await phone.page.waitForSelector(target);
    await phone.run(() => {
      window.drawn = window.phone.watch();
    });
    await phone.tap(target);
    await assertOnlyPage(phone, '/b');
    assert.ok(!(await phone.run(() => window.drawn)).includes('picture'), 'no frame shows the picture');
  });

const press = (phone, target = TAPS.link) => phone.run((selector) => document.querySelector(selector).click(), target);
const link = (phone, href) =>
  phone.run(async (to) => {
    window.phone.setHref(to);
    while (document.querySelector('.chat-link a').getAttribute('href') !== to) await new Promise(requestAnimationFrame);
  }, href);

test('a tapped address of the PC while the panel shows something else, another path and the same address', async (t) => {
  const phone = await openPhone(t, { chat: `${ADDRESS}/a` });
  await phone.run(() => window.phone.show('files'));
  await press(phone);
  await assertOnlyPage(phone, '/a');
  await link(phone, `${ADDRESS}/b`);
  await press(phone, TAPS.card);
  await assertOnlyPage(phone, '/b');
  assert.equal((await phone.page.$$('[role="tab"]')).length, 1, 'the page has one tab');

  // From the picture of a tab of the PC, which stays beside the page.
  const other = await openPhone(t, { chat: `${ADDRESS}/a` });
  await other.run(() => window.phone.show('browser'));
  await other.until(() => document.querySelector('.browser-pane-address')?.value === 'https://example.com/');
  const pictures = await other.pictures();
  await press(other);
  await other.shows('shown');
  assert.equal(await other.pictures(), pictures);
  assert.deepEqual(await other.run(() => window.phone.controls), []);
  assert.deepEqual(
    await other.page.$$eval('[role="tab"]', (tabs) => tabs.map((tab) => tab.getAttribute('aria-selected'))),
    ['false', 'true']
  );

  // The switch leaves that tab alone too, and the choice is for the page's own; a later tap still opens a page.
  await other.menu();
  await other.pick(SWITCH);
  await other.shows('picture');
  await other.until((url) => window.phone.browser.url === url, `${ADDRESS}/a`);
  assert.deepEqual(await other.run(() => window.phone.browser.tabs.map(({ url }) => url)), [
    'https://example.com/',
    `${ADDRESS}/a`,
  ]);
  await other.until((url) => document.querySelector('.browser-pane-address').value === url, `${ADDRESS}/a`);
  await other.run(() => window.phone.show(''));
  const asked = await other.pictures();
  await other.run(() => window.phone.show('browser'));
  await other.until((before) => window.phone.streams.filter(({ asks }) => asks).length > before, asked);
  await other.run(() => new Promise((resolve) => setTimeout(resolve, 100)));
  assert.equal(await other.view(), 'picture', 'the choice holds');
  await link(other, `${ADDRESS}/c`);
  await press(other);
  await other.shows('shown');
  assert.equal(new URL(other.pageFrame().url()).pathname, '/c');
});

test('a panel closed over a page and opened for something else shows that at once', async (t) => {
  for (const what of ['an address', 'a page of the agent']) {
    const phone = await openPhone(t, { chat: `${ADDRESS}/a` });
    await phone.tap(TAPS.link);
    await phone.shows('shown');
    await phone.run(() => window.phone.show(''));
    await phone.until(async () => (await navigator.locks.query()).held.length === 0);
    const { boots } = phone.relay;
    if (what === 'an address') {
      await link(phone, 'https://github.com/');
      await phone.tap(TAPS.card);
    } else {
      await phone.run(() => {
        const tab = { loading: false, kind: 'page' };
        window.phone.browser.tabs = [
          { ...tab, id: 'p1', title: 'Far', url: 'https://example.com/', active: true },
          { ...tab, id: 'p2', title: 'GitHub', url: 'https://github.com/', active: false },
        ];
        return window.phone.viewAgentPage('p2');
      });
    }
    await phone.until(() => document.querySelector('.browser-pane-address').value === 'https://github.com/');
    assert.equal(await phone.view(), 'picture', what);
    assert.equal(phone.relay.boots, boots, `${what}: the page before is not started`);
    assert.deepEqual(phone.errors, []);

    // The same with the panel open over the page.
    if (what === 'an address') continue;
    await phone.page.$$eval('[role="tab"]', (tabs) => tabs.at(-1).click());
    await phone.shows('shown');
    await phone.run(() => window.phone.viewAgentPage('p1'));
    await phone.shows('picture');
    await phone.until(() => document.querySelector('.browser-pane-address').value === 'https://example.com/');
  }
});

test('a tap before the offers are known waits for them in the loading line; a missing one is the picture', async (t) => {
  for (const [relayOffers, pcOffers] of [
    [true, true],
    [false, true],
    [true, false],
  ]) {
    const relay = await serveRelay(t);
    const { promise, resolve } = Promise.withResolvers();
    relay.hold.offer = promise;
    relay.offered = relayOffers;
    const phone = await openPhone(t, { relay, chat: `${ADDRESS}/a`, search: '&away' });
    await phone.run(() => {
      window.hurry = { 10000: 3000 };
    });
    await phone.tap(TAPS.link);
    await phone.shows('starting');
    resolve();
    if (relayOffers) {
      await phone.until(() => document.querySelector('.remote-web-page-loading'));
      // The way to the PC may take longer than a start may.
      await phone.run(() => new Promise((next) => setTimeout(next, 3500)));
      assert.equal(await phone.view(), 'starting');
      assert.equal(await phone.pictures(), 0);
      await phone.run((offer) => window.phone.connect(offer), pcOffers);
    }
    if (relayOffers && pcOffers) await assertOnlyPage(phone, '/a');
    else {
      await assertPicture(phone, { address: `${ADDRESS}/a` });
      await phone.run(() => window.phone.show(''));
      if (!relayOffers) await phone.run(() => window.phone.connect());
      const asked = await phone.pictures();
      await link(phone, `${ADDRESS}/b`);
      await phone.tap(TAPS.link);
      await phone.until((url) => window.phone.browser.url === url, `${ADDRESS}/b`);
      await phone.until((before) => window.phone.streams.filter(({ asks }) => asks).length > before, asked);
      assert.equal(await phone.view(), 'picture', 'known to be missing now');
    }
    assert.deepEqual(phone.errors, []);
    await phone.page.close();
  }
});

// The focus is in the page's frame, where the phone page's own close watcher hears nothing.
const back = (phone) => phone.run(() => history.back());
for (const [mode, search] of [
  ['with CloseWatcher', ''],
  ['without', '?sentinel'],
])
  test(`the phone's Back goes back in the page first, then closes the panel (a browser ${mode})`, async (t) => {
    const phone = await openPhone(t, { search });
    await phone.page.touchscreen.tap(195, 500);
    await phone.go(`${ADDRESS}/a`);
    await phone.shows('shown');
    const at = (path) =>
      phone.until((end) => document.querySelector('.browser-pane-address').value.endsWith(end), path);
    for (const path of ['/b', '/c']) {
      await phone.page.touchscreen.tap(195, 500);
      await phone.pageFrame().evaluate((to) => location.assign(to), path);
      await at(path);
    }
    const open = () => phone.run(() => document.querySelector('.phone-sheet').dataset.open);
    const entries = await phone.run(() => history.length);
    assert.equal(await phone.run(() => document.activeElement.className), 'remote-web-page-frame');
    await back(phone);
    await at('/b');
    assert.equal(await open(), 'true');
    await back(phone);
    await at('/a');
    assert.equal(await open(), 'true');
    assert.equal(await phone.run(() => history.length), entries, 'no entry of the phone page’s own came to it');
    await back(phone);
    await phone.until(() => document.querySelector('.phone-sheet').dataset.open === 'false');
    await phone.until(async () => (await navigator.locks.query()).held.length === 0);
    assert.deepEqual(await phone.left(), NOTHING);
    assert.deepEqual(phone.errors, []);
  });

test('after closing, nothing of the frame’s history is in the way of Back', async (t) => {
  const phone = await openPhone(t);
  await phone.page.touchscreen.tap(195, 500);
  await phone.go(`${ADDRESS}/a`);
  await phone.shows('shown');
  await phone.pageFrame().evaluate(() => location.assign('/b'));
  await phone.until(() => document.querySelector('.browser-pane-address').value.endsWith('/b'));
  await phone.menu();
  await phone.pick(SWITCH);
  await phone.shows('picture');
  // The picture's layer is the panel's again: one Back closes it.
  await back(phone);
  await phone.until(() => document.querySelector('.phone-sheet').dataset.open === 'false');
});
