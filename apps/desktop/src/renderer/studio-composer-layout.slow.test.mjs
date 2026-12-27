import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';

const buildStyles = () =>
  build({
    stdin: {
      resolveDir: fileURLToPath(new URL('.', import.meta.url)),
      loader: 'css',
      contents: `
        @import "./font-faces.css";
        @import "./ui/tokens.css";
        @import "./styles.css";
        @import "./desktop.css";
        @import "./pane-layout.css";
        @import "./pane-side-dock-bottom.css";
        @import "./mobile-web-runtime.css";
        @import "./agent-chat.css";
      `,
    },
    outfile: 'studio-composer-layout.css',
    bundle: true,
    write: false,
    loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' },
    external: ['*.jpg', '*.png', '*.webp'],
  });

test('Studio reserves the session dock frame and fade as the draft grows at any pane width', async () => {
  const result = await buildStyles();
  const browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  try {
    const page = await browser.newPage();
    await page.setViewport({ width: 2500, height: 800 });
    await page.setContent('<!doctype html><html><head></head><body></body></html>');
    // Bootstrap and the session geometry harness load styles before mounting.
    // Styling an already painted form starts its shadow transition from none.
    await page.addStyleTag({ content: result.outputFiles[0].text });
    await page.addStyleTag({
      content: '.fixture { position:absolute; top:0; height:700px; display:flex; flex-direction:column; }',
    });
    await page.evaluate(() => {
      document.documentElement.dataset.mixdogTheme = 'dark';
      document.body.innerHTML = `
      <div class="workspace fixture" id="session">
        <section class="conversation">
          <div class="transcript-shell"><div class="transcript"><div style="height:1800px"></div></div></div>
          <div class="composer-region">
            <form class="composer"><div class="composer-input-row"><textarea rows="1"></textarea></div></form>
            <div class="composer-model-line"><button>Model</button></div>
          </div>
        </section>
      </div>
      <div class="studio-root fixture" id="studio">
        <div class="studio-pane"><div class="studio-shell">
          <div class="studio-stage-host">
            <div class="studio-results"><div class="last-tile" style="height:1800px"></div></div>
          </div>
          <div class="studio-dock">
            <div class="studio-composer"><div class="studio-composer-bar"><textarea rows="1"></textarea></div></div>
            <div class="studio-composer-controls"><button class="studio-board-trigger">Board</button>
              <span class="studio-composer-controls-gap"></span><button class="studio-model-trigger">Model</button></div>
          </div>
        </div></div>
      </div>
      `;
    });
    const cases = ['dark', 'light'].flatMap((theme) => [390, 840, 1200].map((width) => ({ theme, width })));
    for (const { theme, width } of cases) {
      await page.evaluate(async (theme) => {
        document.documentElement.dataset.mixdogTheme = theme;
        // Theme changes legitimately animate; compare the settled app state.
        document.body.getBoundingClientRect();
        await document.fonts.ready;
        await Promise.all(document.getAnimations().map((animation) => animation.finished));
      }, theme);
      let singleLine;
      for (const lines of [1, 5]) {
        const geometry = await page.evaluate(
          ({ width, lines }) => {
            for (const id of ['session', 'studio']) {
              const root = document.getElementById(id);
              root.style.width = `${width}px`;
              root.style.left = id === 'session' ? '0px' : `${width + 16}px`;
              root.querySelector('textarea').value = Array(lines).fill('A draft line').join('\n');
            }
            const measure = (id, shellSelector, scrollSelector, dockSelector, cardSelector, controlsSelector) => {
              const root = document.getElementById(id);
              const shell = root.querySelector(shellSelector);
              const scroll = root.querySelector(scrollSelector);
              const dock = root.querySelector(dockSelector);
              const card = root.querySelector(cardSelector);
              const controls = root.querySelector(controlsSelector);
              scroll.scrollTop = scroll.scrollHeight;
              const bounds = (node) => node.getBoundingClientRect();
              const fade = getComputedStyle(shell, '::after');
              return {
                viewportBottom: bounds(scroll).bottom,
                viewportHeight: bounds(scroll).height,
                dockTop: bounds(dock).top,
                dockBottom: bounds(dock).bottom,
                paneBottom: bounds(root).bottom,
                cardTopGap: bounds(card).top - bounds(dock).top,
                cardLeft: bounds(card).left - bounds(root).left,
                cardWidth: bounds(card).width,
                cardHeight: bounds(card).height,
                controlsGap: bounds(controls).top - bounds(card).bottom,
                floorGap: bounds(root).bottom - bounds(controls).bottom,
                radius: getComputedStyle(card).borderRadius,
                bottomBorder: getComputedStyle(card).borderBottom,
                shadow: getComputedStyle(card).boxShadow,
                background: getComputedStyle(card).backgroundColor,
                fadeBottom: parseFloat(fade.bottom),
                fadeHeight: parseFloat(fade.height),
                fadeBackground: fade.backgroundImage,
                fadeZ: Number(fade.zIndex),
                dockZ: Number(getComputedStyle(dock).zIndex),
                tailGap: id === 'studio' ? bounds(dock).top - bounds(root.querySelector('.last-tile')).bottom : null,
              };
            };
            return {
              session: measure(
                'session',
                '.transcript-shell',
                '.transcript',
                '.composer-region',
                '.composer',
                '.composer-model-line'
              ),
              studio: measure(
                'studio',
                '.studio-stage-host',
                '.studio-results',
                '.studio-dock',
                '.studio-composer',
                '.studio-composer-controls'
              ),
            };
          },
          { width, lines }
        );
        const { session, studio } = geometry;
        const label = `${theme} / ${width}px / ${lines} lines`;
        assert.equal(studio.viewportBottom, studio.dockTop, `${label}: gallery ends above the dock, not behind it`);
        assert.equal(studio.dockBottom, studio.paneBottom, `${label}: dock stays inside the pane`);
        for (const key of [
          'cardTopGap',
          'cardLeft',
          'cardWidth',
          'cardHeight',
          'controlsGap',
          'floorGap',
          'radius',
          'bottomBorder',
          'shadow',
          'background',
          'fadeBottom',
          'fadeHeight',
          'fadeBackground',
          'dockZ',
        ]) {
          assert.equal(studio[key], session[key], `${label}: ${key} matches the session`);
        }
        assert.ok(studio.fadeZ < studio.dockZ, `${label}: fade cannot cover the input edge`);
        assert.notEqual(session.shadow, 'none', `${label}: the themed reference has a shadow`);
        assert.equal(studio.tailGap, session.fadeHeight, `${label}: the final tile clears the fade`);
        assert.ok(studio.floorGap > 0, `${label}: controls and bottom edge are not clipped`);
        if (lines === 1) singleLine = studio;
        else {
          assert.ok(studio.cardHeight > singleLine.cardHeight, `${label}: real textarea growth is exercised`);
          assert.equal(
            singleLine.viewportHeight - studio.viewportHeight,
            studio.cardHeight - singleLine.cardHeight,
            `${label}: draft growth takes its own room from the gallery`
          );
        }
      }
    }

    // A prompt longer than the 5-line box overflows, keeps its scrollbar visible, and shows edge fades for touch browsers.
    const overflow = await page.evaluate(() => {
      const textarea = document.querySelector('#studio textarea');
      textarea.value = Array(10).fill('A long prompt line that overflows the five-line box').join('\n');
      const baseStyle = getComputedStyle(textarea);
      textarea.setAttribute('data-overflow-bottom', 'true');
      const bottomMask = getComputedStyle(textarea).maskImage || getComputedStyle(textarea).webkitMaskImage;
      textarea.setAttribute('data-overflow-top', 'true');
      const bothMask = getComputedStyle(textarea).maskImage || getComputedStyle(textarea).webkitMaskImage;
      return {
        overflowY: baseStyle.overflowY,
        scrollbarWidth: baseStyle.scrollbarWidth,
        scrollHeight: textarea.scrollHeight,
        clientHeight: textarea.clientHeight,
        bottomMask,
        bothMask,
      };
    });
    assert.equal(overflow.overflowY, 'auto');
    assert.notEqual(overflow.scrollbarWidth, 'none', 'overflowing Studio prompt must not hide its scrollbar');
    assert.ok(overflow.scrollHeight > overflow.clientHeight, '10-line prompt overflows the 5-line cap');
    assert.match(overflow.bottomMask, /linear-gradient/, 'bottom overflow renders a touch-visible fade mask');
    assert.match(overflow.bothMask, /linear-gradient/, 'mid-scroll overflow renders top and bottom fade masks');
  } finally {
    await browser.close();
  }
});

const PHONE_HARNESS = `
  import { useRef, useState } from "react";
  import { flushSync } from "react-dom";
  import { createRoot } from "react-dom/client";
  import { StudioAttachMenu } from "./studio-attach-menu";
  import { StudioSelectionBar } from "./studio-cleanup";
  import { StudioComposer } from "./studio-composer";
  import { useStudioPaneStrip } from "./studio-pane-strip";
  import { StudioStripTools } from "./studio-strip-tools";

  const noop = () => {};
  const still = "data:image/svg+xml," + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"/>');
  const picture = (name) => ({ base64: name, mime: "image/svg+xml", url: still + name });
  const option = (id, value) => ({ id, label: id, value, valueLabel: value, options: [{ value, label: value }], onPick: noop });
  function Composer() {
    const [prompt, setPrompt] = useState("");
    return (
      <StudioComposer
        boardId="" boards={[{ id: "b", name: "Winter" }]} dropping={false} fileInput={useRef(null)} kind="image"
        kindsOffered={["image", "video"]} lane="gemini" model="flash"
        modelEntries={[{ lane: "gemini", laneLabel: "Gemini", model: "flash", label: "Gemini 3.1 Flash Image" }]}
        price={{ credits: null, cutout: false, pending: false, error: "" }} prompt={prompt} promptRef={useRef(null)}
        railTaken={false} references={window.attached ? [picture("a"), picture("b")] : []} clips={[]}
        room={{ image: 5, video: 0, audio: 0 }} ways={null} routeRows={[option("aspectRatio", "16:9"), option("resolution", "2K")]}
        slider={null} onFiles={async () => {}} onGenerate={noop} onKindChange={noop} onOpenReference={async () => {}}
        onPromptChange={setPrompt} onSlotMove={noop} onSlotRemove={noop} onSelectBoard={noop} onSelectModel={noop}
      />
    );
  }
  function Strip() {
    useStudioPaneStrip({ pane: "p", balance: 1240, total: 30, visibleCount: 30, selecting: false, onSelecting: noop, onCleanUp: noop });
    return <StudioStripTools leafId="p" />;
  }
  const PARTS = {
    composer: () => <Composer />,
    selection: () => (
      <StudioSelectionBar
        boards={[{ id: "b", name: "Winter" }]} selectedCount={12800} visibleCount={30} onSelectAll={noop}
        onMoveToBoard={noop} onNewBoard={noop} onDownload={noop} onDelete={noop} onExit={noop}
      />
    ),
    strip: () => <Strip />,
    recent: () => (
      <StudioAttachMenu
        anchor={{ current: null }} trigger={{ current: null }} chooseDisabled={false} items={[{ kind: "image", item: picture("a") }]}
        refusal={() => null} onClose={noop} onChooseFile={noop} onPick={noop} onForget={noop}
      />
    ),
  };
  const root = createRoot(document.getElementById("studio"));
  window.show = (name) => {
    const Part = PARTS[name];
    flushSync(() => root.render(<Part key={name + Boolean(window.attached)} />));
    return new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
  };
`;

/** A phone's page: a session's composer as markup, the Studio's parts from their own modules under it. */
async function openPhone(t, width) {
  const [styles, bundle] = await Promise.all([
    buildStyles(),
    build({
      stdin: { resolveDir: fileURLToPath(new URL('.', import.meta.url)), loader: 'tsx', contents: PHONE_HARNESS },
      bundle: true,
      write: false,
      outfile: 'studio-phone-parts.js',
      format: 'iife',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"' },
    }),
  ]);
  const browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.setViewport({ width, height: 740, hasTouch: true });
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  const region = (id, content) =>
    `<div class="studio-shell"><div class="composer-region" id="${id}">${content}</div></div>`;
  await page.setContent(`<!doctype html><html data-mixdog-mobile-tabs data-mixdog-theme="dark"><head></head><body>
    ${region(
      'session',
      `<form class="composer" data-card=""><div class="composer-input-row"><div class="composer-text-field">
      <textarea rows="1"></textarea></div></div><div class="composer-footer"><button class="composer-tool"></button>
      <span class="composer-primary-actions"><button class="send-button"></button></span></div></form>`
    )}${region('studio', '')}</body></html>`);
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  await page.addScriptTag({ content: bundle.outputFiles.find((file) => file.path.endsWith('.js')).text });
  return page;
}

test('a phone gives the Studio composer the session composer’s card, field and buttons, with everything in reach', async (t) => {
  const page = await openPhone(t, 360);
  await page.evaluate(() => window.show('composer'));
  const cards = await page.evaluate(() =>
    ['session', 'studio'].map((id) => {
      const card = document.querySelector(`#${id} .composer`);
      const frame = card.getBoundingClientRect();
      return ['textarea', '.composer-tool', '.send-button'].map((selector) => {
        const node = card.querySelector(selector);
        const box = node.getBoundingClientRect();
        return [
          frame.left,
          frame.width,
          frame.height,
          box.left - frame.left,
          box.top - frame.top,
          box.width,
          box.height,
        ]
          .map(Math.round)
          .concat(getComputedStyle(node).fontSize);
      });
    })
  );
  assert.deepEqual(cards[1], cards[0]);
  const reach = await page.evaluate(async () => {
    window.attached = true;
    await window.show('composer');
    const card = document.querySelector('#studio .composer');
    const frame = card.getBoundingClientRect();
    const seen = (node) => {
      const box = node.getBoundingClientRect();
      return box.height >= 20 && box.top >= frame.top && box.bottom <= frame.bottom && box.right <= frame.right;
    };
    const line = document.querySelector('#studio .composer-context-line').getBoundingClientRect();
    return {
      card: [...card.querySelectorAll('.attachment-card, textarea, .composer-tool, .model-trigger, .send-button')].map(
        seen
      ),
      kind: document.querySelector('#studio .mx-segments').getBoundingClientRect().left - line.left < 16,
      page: document.documentElement.scrollWidth,
    };
  });
  assert.deepEqual(reach, { card: Array(6).fill(true), kind: true, page: 360 });
});

test('selecting on a phone shows Select all in full and every action in reach', async (t) => {
  const page = await openPhone(t, 360);
  const seen = await page.evaluate(async () => {
    await window.show('selection');
    const card = document.querySelector('.studio-selection-card');
    const frame = card.getBoundingClientRect();
    return [...card.querySelectorAll('button')].map((node) => {
      const box = node.getBoundingClientRect();
      const inside = box.left >= frame.left && box.right <= frame.right && box.bottom <= frame.bottom;
      const reach = box.width >= 36 && box.height >= 36;
      return { inside, whole: node.scrollWidth <= node.clientWidth, reach };
    });
  });
  assert.deepEqual(seen, Array(5).fill({ inside: true, whole: true, reach: true }));
});

test('a phone’s ⋯ keeps the danger colour of what deletes, and its recent files a × that shows', async (t) => {
  const page = await openPhone(t, 360);
  for (const theme of ['dark', 'light']) {
    await page.evaluate((theme) => {
      document.documentElement.dataset.mixdogTheme = theme;
      return window.show('strip');
    }, theme);
    await page.$eval('.pane-dock-toggle[data-view="more"]', (node) => node.click());
    await page.waitForSelector('[data-phone-sheet] button[data-action-id]');
    const rows = await page.$$eval('[data-phone-sheet] button[data-action-id]', (nodes) => {
      const probe = document.body.appendChild(document.createElement('i'));
      probe.style.color = 'var(--mx-danger)';
      const danger = getComputedStyle(probe).color;
      return nodes.map((node) => [node.dataset.actionId, getComputedStyle(node).color === danger]);
    });
    assert.deepEqual(
      rows,
      [
        ['credits', false],
        ['older-7', true],
        ['older-30', true],
        ['older-90', true],
        ['missing', true],
        ['all', true],
      ],
      theme
    );
    await page.evaluate(() => window.show('recent'));
    const cross = await page.$eval('.studio-recent-x', (node) =>
      getComputedStyle(node)
        .color.match(/[\d.]+/g)
        .slice(0, 3)
        .map(Number)
    );
    assert.ok(Math.min(...cross) > 200, `${theme}: the × is ${cross}`);
  }
});

test('a model of the phone’s sheet stands on a sheet row', async (t) => {
  const page = await openPhone(t, 390);
  const height = await page.evaluate(() => {
    document.body.innerHTML = `<div class="route-sheet-flyout route-sheet-flyout--model model-catalog-panel"
      data-phone-sheet="tall"><button class="model-option-row">Model</button></div>`;
    return document.querySelector('.model-option-row').offsetHeight;
  });
  assert.equal(height, 48);
});
