// The page host's own files (native/core/crates/mixdog-relay/assets/web-page) in a browser, served by the built relay, with a parent
// page that stands in for phone and PC (docs/remote-web-page.md §7). Each case runs in that page: it sees only what it is handed.
// MIXDOG_WEB_PAGE_DRIVER names a module that starts another browser than Chrome.
import assert from 'node:assert/strict';
import { createHash, X509Certificate } from 'node:crypto';
import { after, before, test } from 'node:test';
import { pathToFileURL } from 'node:url';
import { startRig } from './test-support/web-page-rig.mjs';

const chrome = async ({ cert }) => {
  const { default: puppeteer } = await import('puppeteer-core');
  const key = new X509Certificate(cert).publicKey.export({ type: 'spki', format: 'der' });
  const browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
    // Chrome's first start on a CI runner reads every font: longer than the 30 s it would get.
    timeout: 0,
    args: [
      '--mute-audio',
      '--host-resolver-rules=MAP *.test 127.0.0.1',
      `--ignore-certificate-errors-spki-list=${createHash('sha256').update(key).digest('base64')}`,
    ],
  });
  const page = await browser.newPage();
  const session = await page.createCDPSession();
  await session.send('ServiceWorker.enable');
  let other;
  return {
    open: (url) => page.goto(url),
    stopWorkers: () => session.send('ServiceWorker.stopAllWorkers'),
    beside: async (url) => {
      other = await browser.newPage();
      await other.goto(url);
    },
    alone: () => other.close(),
    close: () => browser.close(),
  };
};
const driver = process.env.MIXDOG_WEB_PAGE_DRIVER
  ? await import(pathToFileURL(process.env.MIXDOG_WEB_PAGE_DRIVER).href)
  : { launch: chrome };
let rig;
before(async () => {
  rig = await startRig(driver.options);
  rig.browser = await driver.launch(rig);
});
after(async () => {
  await rig?.browser?.close();
  await rig?.close();
});
/** Nothing of a page reached the relay: only the page host's own files. */
const unseen = () => {
  assert.deepEqual(
    [...new Set(rig.reached)].filter((line) => !['worker', 'GET /__mx/boot.html'].includes(line)),
    []
  );
  assert.doesNotMatch(rig.lines.join('\n'), /__mx|page\?/u);
};

test('a page opens, tells where it is, and goes back, forward and round again', async () => {
  const seen = await rig.run(async ({ ADDRESS, open, told, until, click, title, go, inPage, app }) => {
    await open('/page?1#part');
    await until('the first paint', () => told.painted);
    const first = told.locations.at(-1);
    await click({ href: '/page?2' });
    await title('page ?2');
    const back = told.locations.at(-1).canGoBack;
    go('back');
    await title('page ?1');
    const forward = told.locations.at(-1).canGoForward;
    go('forward');
    await title('page ?2');
    const asked = app.seen.length;
    go('reload');
    await until('the page again', () => app.seen.length > asked && told.loading.at(-1) === false);
    await inPage((own) => history.pushState(null, '', `${own}/page?pushed`), ADDRESS);
    return { first, back, forward, path: told.locations.at(-1).path, gates: told.gates.length };
  });
  assert.deepEqual(seen, {
    first: { mx: 1, t: 'location', path: '/page?1#part', title: 'page ?1', canGoBack: false, canGoForward: false },
    back: true,
    forward: true,
    path: '/page?pushed',
    // The way back to the first page, which came with a ticket and so names no page before it.
    gates: 1,
  });
  unseen();
});

test('requests reach the server as the page meant them, its own address included', async () => {
  const seen = await rig.run(async ({ ADDRESS, PAGE, open, inPage, click, title, until, app }) => {
    await open();
    const answers = await inPage(async (own) => {
      const json = async (answer) => (await answer).json();
      const { text } = await json(fetch(new Request(`${own}/echo`, { method: 'PUT', body: 'put' })));
      const xhr = await new Promise((resolve) => {
        const x = new XMLHttpRequest();
        x.open('POST', `${own}/echo`);
        x.onloadend = () => resolve(x.responseText && JSON.parse(x.responseText).text);
        x.send('xhr');
      });
      navigator.sendBeacon('/echo?beacon', 'x');
      return {
        text,
        xhr,
        own: (await json(fetch(`${own}/echo`, { headers: { 'x-own': 'yes' } }))).own,
        redirected: (await fetch('/to?at=/echo')).url,
        head: (await fetch('/zipped', { method: 'HEAD' })).status,
      };
    }, ADDRESS);
    await until('the beacon', () => app.seen.some(({ path }) => path === '/echo?beacon'));
    for (const [href, end] of [
      [`/to?at=${encodeURIComponent(`${ADDRESS}/page?absolute`)}`, '?absolute'],
      [`${ADDRESS}/page?link`, '?link'],
    ]) {
      await click({ href });
      await title(`page ${end}`);
    }
    await inPage((own) => void setTimeout(() => location.assign(`${own}/page?script`), 20), ADDRESS);
    await title('page ?script');
    const { referer } = app.seen.find(({ path }) => path === '/page?script');
    return { ...answers, redirected: answers.redirected.replace(PAGE, ''), referer };
  });
  assert.deepEqual(seen, {
    text: 'put',
    xhr: 'xhr',
    own: 'yes',
    redirected: '/echo',
    head: 200,
    referer: '/page?link',
  });
  unseen();
});

test("storage and cookies are the page's, kept for its address and emptied when asked", async () => {
  const seen = await rig.run(async ({ open, title, inPage }) => {
    const left = async () => [
      localStorage.kept ?? null,
      sessionStorage.kept ?? null,
      document.cookie.split('; ').sort().join(),
      (await caches.keys()).length,
      (await indexedDB.databases()).length,
    ];
    await open('/page?1', true);
    const cookie = await inPage(async () => {
      await fetch('/cookies');
      document.cookie = `script=2; domain=${location.hostname}`;
      document.cookie = 'deep=3; path=/echo';
      localStorage.kept = sessionStorage.kept = 1;
      await caches.open('kept');
      await new Promise((resolve) => {
        indexedDB.open('kept').onsuccess = resolve;
      });
      return (await (await fetch('/echo/in')).json()).cookie.split('; ').sort().join();
    });
    await open('/page?2');
    const kept = await inPage(left);
    await open('/page?tab', false, { session: true });
    const tab = await inPage(left);
    await open('/page?3', true, { cookies: [{ name: 'placed', path: '/echo' }] });
    await title('page ?3');
    const deep = await inPage(async () => (await (await fetch('/echo/in')).json()).cookie);
    return { cookie, kept, tab, cleared: await inPage(left), deep };
  });
  assert.deepEqual(seen, {
    cookie: 'deep=3,placed=1,plain=1,script=2',
    kept: ['1', '1', 'plain=1,script=2', 1, 1],
    tab: ['1', null, 'plain=1,script=2', 1, 1],
    cleared: [null, null, '', 0, 0],
    deep: 'deep=3',
  });
});

test('sockets carry whole messages both ways, and an event stream comes back by itself', async () => {
  const seen = await rig.run(async ({ ADDRESS, open, inPage, until, app }) => {
    await open();
    const answers = await inPage(
      async (own) => {
        const next = (ws, name) => new Promise((resolve) => ws.addEventListener(name, resolve, { once: true }));
        const refused = [[''], ['a b'], ['a', 'a']].map((protocols) => {
          try {
            return new WebSocket(`${own}/echo`, protocols).url;
          } catch ({ name }) {
            return name;
          }
        });
        const echo = new WebSocket(`${own}/echo`, ['one', 'x-2']);
        await next(echo, 'open');
        echo.send('한글');
        const text = (await next(echo, 'message')).data;
        echo.binaryType = 'arraybuffer';
        echo.send(new Blob([new Uint8Array([1, 2, 3])]));
        const bytes = [...new Uint8Array((await next(echo, 'message')).data)];
        echo.send(new Uint8Array(3e6).map((_, i) => i * 7 + (i >> 8)));
        const waits = echo.bufferedAmount;
        const up = (await next(echo, 'message')).data;
        echo.send(new Uint8Array(4_194_305));
        const over = (await next(echo, 'close')).code;
        const large = new WebSocket(`${own}/large`);
        const down = (await next(large, 'message')).data.size;
        large.close(3001, 'enough');
        const { code, reason, wasClean } = await next(large, 'close');
        window.heard = [];
        window.stream = new EventSource('/events');
        stream.onmessage = ({ data }) => heard.push(data);
        return {
          text,
          bytes,
          waits,
          up,
          over,
          down,
          closed: [code, reason, wasClean],
          refused,
          shared: typeof SharedWorker,
          bye: (await next(new WebSocket(`ws://${location.host}/close`), 'close')).code,
        };
      },
      ADDRESS.replace('http', 'ws')
    );
    const events = (count) => until(`${count} events`, () => inPage((n) => heard.length === n && heard, count));
    await events(1);
    app.streams[0].postMessage({ t: 'end' });
    return { ...answers, events: await events(2) };
  });
  assert.deepEqual(seen, {
    text: '한글',
    bytes: [1, 2, 3],
    waits: 3e6 - 262_144,
    up: 'whole',
    over: 1009,
    down: 4_194_304,
    closed: [3001, 'enough', true],
    refused: ['SyntaxError', 'SyntaxError', 'SyntaxError'],
    shared: 'undefined',
    bye: 4001,
    events: ['after none', 'after 1'],
  });
});

test('a strict policy keeps its strength and lets the page work', async () => {
  await rig.run(async ({ open, title, enter }) => {
    await open();
    for (const mode of ['self', 'nonce']) {
      await enter(`/strict?mode=${mode}`);
      await title(`${mode} open undefined`);
    }
  });
});

test('a request that shows no origin asks the parent first; its body survives, and no document leaves the page', async () => {
  const seen = await rig.run(async ({ open, inPage, title, told, app, until, click }) => {
    await open('/quiet');
    await inPage(() => {
      const form = Object.assign(document.createElement('form'), {
        method: 'post',
        action: '/submit',
        enctype: 'multipart/form-data',
      });
      const input = Object.assign(document.createElement('input'), { type: 'file', name: 'file' });
      const data = new DataTransfer();
      data.items.add(new File([new Uint8Array(3e6).map((_, i) => i * 7 + (i >> 8))], 'x.bin'));
      input.files = data.files;
      form.append(input);
      document.body.append(form);
      setTimeout(() => form.submit(), 20);
    });
    await title('posted whole');
    const gates = told.gates.length;
    await open('/quiet');
    told.locations.length = 0;
    await inPage(() => void setTimeout(() => location.assign('/nothing?gate'), 20));
    await title('quiet');

    await open('/page?stays');
    await inPage(() => {
      window.here = 1;
    });
    for (const link of [
      { href: '/nothing', rel: 'noreferrer' },
      { href: '/file' },
      { href: '/file?saved', download: 'x.txt' },
    ]) {
      await click(link);
      await until(link.href, () => app.seen.some(({ path }) => path === link.href));
    }
    await until('loading to end', () => told.loading.at(-1) === false);
    return {
      gates,
      asked: app.seen.some(({ path }) => path === '/nothing?gate'),
      here: await inPage(() => window.here),
    };
  });
  assert.deepEqual(seen, { gates: 1, asked: true, here: 1 });
  unseen();
});

test('what lies elsewhere goes to the parent and never to the network', async () => {
  const seen = await rig.run(async ({ open, inPage, click, told, until, title }) => {
    await open();
    await inPage(async () => {
      window.here = 1;
      await fetch('http://localhost:4000/api').catch(() => undefined);
    });
    const to = (at) => `/to?at=${encodeURIComponent(at)}`;
    for (const href of [
      'http://localhost:4001/',
      'https://example.com/a',
      to('https://example.com/b'),
      to('http://localhost:4002/'),
    ]) {
      const before = told.outside.length + told.ports.length;
      await click({ href });
      await until(href, () => told.outside.length + told.ports.length > before);
    }
    await inPage(() => void setTimeout(() => location.assign('https://example.com/c'), 20));
    await until('all of them', () => told.outside.length === 3);
    const here = await inPage(() => window.here);
    await inPage(() => void setTimeout(() => window.open('/page?window'), 20));
    await title('page ?window');
    return { here, outside: told.outside, ports: [...new Set(told.ports)] };
  });
  assert.deepEqual(seen, {
    here: 1,
    outside: ['https://example.com/a', 'https://example.com/b', 'https://example.com/c'],
    ports: [4000, 4001, 4002],
  });
});

test('a request goes to the address it was made for or nowhere', async () => {
  const seen = await rig.run(async ({ ADDRESS, open, relink, inPage, app, until, sleep }) => {
    const OTHER = 'http://localhost:5174';
    const asked = (path) => app.seen.filter((one) => one.path === path).map(({ address }) => address);
    await open();
    await inPage(() => {
      window.ends = {};
      window.ask = (path, init) =>
        void fetch(path, init).then(
          ({ status }) => (ends[path] = status),
          ({ name }) => (ends[path] = name)
        );
      ask('/never?lost');
    });
    await until('the first', () => asked('/never?lost').length === 1);
    await relink(ADDRESS);
    await until('the repeat', () => asked('/never?lost').length === 2);
    // With every place taken the last one waits, its body unread.
    await inPage(() => {
      for (let i = 1; i < 100; i += 1) ask(`/never?${i}`);
    });
    await until(
      'all places',
      () => new Set(app.seen.map(({ path }) => path).filter((path) => path.startsWith('/never'))).size === 100
    );
    await inPage(() => ask('/echo?waits', { method: 'POST', body: 'secret' }));
    await sleep(200);
    await relink(OTHER);
    const ends = await until('the ends', () => inPage(() => ends['/never?lost'] && ends['/echo?waits'] && ends));
    return {
      lost: ends['/never?lost'],
      waits: ends['/echo?waits'],
      other: app.seen.filter(({ address }) => address === OTHER).length,
      repeats: asked('/never?lost').length,
      waited: asked('/echo?waits').length,
    };
  });
  assert.deepEqual(seen, { lost: 'TypeError', waits: 'TypeError', other: 0, repeats: 2, waited: 0 });
});

test('what a page sends as it goes, or later, never reaches the address opened after it', async () => {
  const seen = await rig.run(async ({ open, boot, enter, title, inPage, app, until, sleep }) => {
    const OTHER = 'http://localhost:5174';
    const asked = (path) => app.seen.filter((one) => one.path === path).map(({ address }) => address);
    /** Leaves a beacon for the moment the page goes. */
    const leaving = (path) =>
      inPage((to) => {
        addEventListener('pagehide', () => navigator.sendBeacon(to, 'secret'));
      }, path);
    const ask = (path) =>
      inPage(
        (to) =>
          fetch(to, { method: 'POST', body: 'secret' }).then(
            ({ status }) => status,
            ({ name }) => name
          ),
        path
      );

    // One that goes on while the next address is linked.
    await open();
    await boot(false, undefined, OTHER);
    const late = await ask('/echo?late');
    await leaving('/echo?late-beacon');
    await enter('/page?other');
    await title('page ?other');
    const present = await ask('/echo?present');

    // Within an address its beacon arrives, though its client is gone by then.
    await open('/page?2');
    await leaving('/echo?kept');
    await enter('/page?3');
    await title('page ?3');
    await until('the beacon', () => asked('/echo?kept').length);

    await sleep(300);
    const other = app.seen.filter(({ address, path }) => address === OTHER && path.startsWith('/echo'));
    return { late, present, other: other.map(({ path }) => path) };
  });
  assert.deepEqual(seen, { late: 'TypeError', present: 200, other: ['/echo?present'] });
});

test('a stopped worker still tells the page there is from the one before it', {
  skip: driver.canStop === false && 'this browser stops no worker on demand',
}, async () => {
  const seen = await rig.run(async ({ open, boot, inPage, app, front }) => {
    await open();
    await inPage(async () => {
      const frame = Object.assign(document.createElement('iframe'), { srcdoc: '<p>inner' });
      await new Promise((resolve) => {
        frame.onload = resolve;
        document.body.append(frame);
      });
      const code =
        'onmessage = ({ data }) => fetch(data).then(({ status }) => postMessage(status), ({ name }) => postMessage(name));';
      window.inner = frame.contentWindow;
      window.worker = new Worker(URL.createObjectURL(new Blob([code])));
      await new Promise((resolve) => {
        worker.onmessage = resolve;
        worker.postMessage(`${location.origin}/echo?started`);
      });
    });
    const made = () =>
      inPage(async () => [
        (await inner.fetch(`${location.origin}/echo?frame`)).status,
        await new Promise((resolve) => {
          worker.onmessage = ({ data }) => resolve(data);
          worker.postMessage(`${location.origin}/echo?worker`);
        }),
      ]);
    const before = await made();
    await front('stop');
    const after = await made();
    // The worker is started by the page before, and gets the link of the address opened since.
    await boot(false, undefined, 'http://localhost:5174');
    await front('stop');
    const late = await inPage(() =>
      fetch('/echo?late', { method: 'POST', body: 'secret' }).then(
        ({ status }) => status,
        ({ name }) => name
      )
    );
    return { made: [...before, ...after], late, came: app.seen.some(({ path }) => path === '/echo?late') };
  });
  assert.deepEqual(seen, { made: [200, 200, 200, 200], late: 'TypeError', came: false });
});

test('an answer whose worker the browser stopped breaks, and the next request finds one', {
  skip: driver.canStop === false && 'this browser stops no worker on demand',
}, async () => {
  const seen = await rig.run(async ({ open, boot, told, app, inPage, front, sleep }) => {
    await open();
    await inPage(() => {
      window.short = fetch('/broken')
        .then((r) => r.text())
        .then(
          () => 'whole',
          (error) => error.name
        );
    });
    await sleep(300);
    await front('stop');
    const next = [await inPage(() => window.short), await inPage(async () => (await fetch('/echo')).status)];
    // Without a link the request waits; the one that comes is by the boot frame of another opening.
    told.deaf = true;
    await front('stop');
    await inPage(() => {
      window.late = fetch('/echo?late', { method: 'POST', body: 'x' }).then(
        ({ status }) => status,
        ({ name }) => name
      );
    });
    await sleep(300);
    await boot(false, undefined, 'http://localhost:5174');
    return [...next, await inPage(() => window.late), app.seen.some(({ path }) => path === '/echo?late')];
  });
  assert.deepEqual(seen, ['TypeError', 200, 'TypeError', false]);
});

test('a page keeps its worker through its own clean-up and a newer version; without it, it is brought back', async () => {
  const seen = await rig.run(async ({ open, inPage, front, until, title, told }) => {
    // As the page script of no page of ours: from a frame's untouched window.
    const native = async (what) => {
      const { ServiceWorkerContainer: clean } = document.body.appendChild(
        document.createElement('iframe')
      ).contentWindow;
      const [mine] = await clean.prototype.getRegistrations.call(navigator.serviceWorker);
      if (what === 'update') await mine.update();
      if (what === 'unregister') await mine.unregister();
      return !!(mine.waiting || mine.installing);
    };
    await open();
    const cleaned = await inPage(async () => {
      const { serviceWorker } = navigator;
      void serviceWorker.ready.then((mine) => mine.unregister());
      for (const mine of await serviceWorker.getRegistrations()) await mine.unregister();
      await new Promise((resolve) => setTimeout(resolve, 300));
      return (await fetch('/echo')).status;
    });
    await front('renew');
    await inPage(native, 'update');
    await until('the newer one to wait', () => inPage(native));
    const served = await inPage(async () => (await fetch('/echo')).status);
    await open('/page?2');
    const waits = await inPage(native);
    await inPage(native, 'unregister');
    await inPage(() => void setTimeout(() => location.assign('/page?after'), 20));
    await title('page ?after');
    return { cleaned, served, waits, unserved: told.unserved };
  });
  assert.deepEqual(seen, { cleaned: 200, served: 200, waits: false, unserved: ['/page?after'] });
});

test('a hostile page finds no port and no bootstrap', async () => {
  const seen = await rig.run(async ({ open, inPage, click, app, until, sleep }) => {
    await open();
    const found = await inPage(async () => {
      window.heard = [];
      const add = async (src, there) => {
        const frame = document.body.appendChild(Object.assign(document.createElement('iframe'), { src }));
        while (!there(frame.contentDocument)) await new Promise((resolve) => setTimeout(resolve, 50));
        return frame;
      };
      const { ServiceWorkerContainer: clean } = (await add('about:blank', () => true)).contentWindow;
      /** Offers the worker a port of the page's, from the window it is run in. */
      const offer = async (get) => {
        const [{ active }] = await get.call(navigator.serviceWorker);
        const { port1, port2 } = new MessageChannel();
        port1.onmessage = ({ data }) => top[0].heard.push(data.t);
        active.postMessage({ t: 'link', address: 'http://localhost:1' }, [port2]);
      };
      await offer(clean.prototype.getRegistrations);
      const named = await add('/page?named', (page) => page.title === 'page ?named');
      await named.contentWindow.eval(`history.replaceState(null, '', '/__mx/boot.html'); ${offer}`)(
        clean.prototype.getRegistrations
      );
      const framed = await add('/__mx/boot.html', (page) => page?.URL !== 'about:blank');
      return { open: !!framed.contentDocument, status: (await fetch('/echo')).status, heard };
    });
    await click({ href: '/to?at=/__mx/boot.html' });
    await until('the redirect', () => app.seen.some(({ path }) => path.endsWith('boot.html')));
    await sleep(300);
    return found;
  });
  assert.deepEqual(seen, { open: false, status: 200, heard: [] });
  assert.equal(
    rig.reached.filter((line) => line === 'GET /__mx/boot.html').length,
    2,
    "the parent's and the one refused"
  );
});

test('a neighbouring host that posts while a page starts does not reach the PC', {
  skip: driver.oneTab === true && 'this browser opens no second tab here',
}, async () => {
  const seen = await rig.run(async ({ open, enter, front, app, sleep }) => {
    await open();
    await front('beside');
    for (let start = 0; start < 60; start += 1) {
      await enter('/page?start');
      await sleep(20);
    }
    await front('alone');
    return app.seen.filter(({ method }) => method !== 'GET').length;
  });
  assert.equal(seen, 0);
  assert.deepEqual(rig.evil, ['sent'], 'it was at work, and heard nothing');
});
