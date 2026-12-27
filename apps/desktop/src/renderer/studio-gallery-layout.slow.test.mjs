import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';

const HARNESS = `
  import { createRef } from "react";
  import { createRoot } from "react-dom/client";
  import { StudioGallery } from "./studio-gallery";

  const root = createRoot(document.getElementById("root"));
  const still = "data:image/svg+xml," + encodeURIComponent(
    '<svg xmlns="http://www.w3.org/2000/svg" width="640" height="360"><rect width="100%" height="100%" fill="#49607a"/></svg>'
  );
  const noop = () => {};
  const videoAsset = {
    id: "video-1",
    kind: "video",
    lane: "dreamina",
    model: "seedance-2.0",
    prompt: "A paper boat drifting through a rainy street at dusk",
    options: { aspectRatio: "16:9" },
    durationSeconds: 8,
    mime: "video/mp4",
    bytes: 1024,
    createdAt: Date.UTC(2026, 8, 28, 6, 27),
  };
  const { gridWidth = 640, width = 320, height = 180, following = false } = window.gallery ?? {};
  const layoutSections = [
    {
      id: "today",
      label: "Today",
      rows: [
        [{ asset: videoAsset, width, height }],
        ...(following ? [[{ asset: { ...videoAsset, id: "video-2" }, width, height }]] : []),
      ],
    },
  ];

  root.render(
    <div className="studio-root">
      <div className="studio-pane">
        <div className="studio-shell">
          <div className="studio-stage-host">
            <StudioGallery
              assetUrl={() => ""}
              balance={null}
              boards={[]}
              openBoard={null}
              onMoveToBoard={noop}
              onNewBoard={noop}
              makeVideoState={() => ({ enabled: false, reason: "" })}
              onMakeVideo={noop}
              onCopyPrompt={noop}
              onOpenFolder={noop}
              onSelectFrom={noop}
              checkedIds={new Set()}
              cleanup={null}
              durations={{}}
              eagerThumbnailCount={4}
              failedThumbs={{}}
              gridMotionReady
              gridRef={createRef()}
              gridWidth={gridWidth}
              hasAvailableLane
              hoverId=""
              kind="video"
              kindCounts={{ video: 1 }}
              kindsOffered={["image", "video"]}
              layoutSections={layoutSections}
              loading={false}
              localTransport
              mediaForeground
              narrowPane={false}
              pendingJobs={[]}
              resultsRef={createRef()}
              rowHeight={180}
              selectedId=""
              selecting={false}
              thumbs={{ [videoAsset.id]: still }}
              tileSize={180}
              tileSizes={[140, 180, 220]}
              visibleAssets={[videoAsset]}
              onCancel={noop}
              onDelete={noop}
              onDismiss={noop}
              onHoverEnd={noop}
              onHoverStart={noop}
              modelLabel={() => "Seedance 2.0"}
              onKindChange={noop}
              onOpen={noop}
              sharpOf={noop}
              onSizingEnd={noop}
              onRegenerate={noop}
              onResultsScroll={noop}
              onRetry={noop}
              onSave={noop}
              onSelectMode={noop}
              onThumbnailError={noop}
              onThumbnailLoad={noop}
              onThumbnailStall={noop}
              onTileSizeChange={noop}
              onToggleChecked={noop}
              onUseAsReference={noop}
            />
          </div>
        </div>
      </div>
    </div>
  );
`;

function measureVideoTile() {
  const tile = document.querySelector('.studio-tile');
  const badge = tile.querySelector('.studio-tile-badge');
  const label = tile.querySelector('.studio-tile-label');
  const labelText = tile.querySelector('.studio-tile-label-text');
  const inspect = (node) => {
    const style = getComputedStyle(node);
    const rect = node.getBoundingClientRect();
    const opacity = Number.parseFloat(style.opacity);
    const laidOut = style.display !== 'none' && style.visibility !== 'hidden' && rect.width > 0 && rect.height > 0;
    return {
      opacity,
      visible: laidOut && opacity > 0,
      fullyVisible: laidOut && opacity === 1,
      box: {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
        width: rect.width,
        height: rect.height,
      },
    };
  };
  return {
    tile: inspect(tile).box,
    badge: { ...inspect(badge), text: badge.textContent.trim() },
    label: { ...inspect(label), text: labelText.textContent.trim() },
  };
}

async function moveAndAwaitHoverTransition(page, x, y) {
  await page.evaluate(() => {
    const label = document.querySelector('.studio-tile-label');
    window.__hoverLabelTransition = new Promise((resolve) => {
      const onEnd = (event) => {
        if (event.target !== label || event.propertyName !== 'opacity') return;
        label.removeEventListener('transitionend', onEnd);
        resolve();
      };
      label.addEventListener('transitionend', onEnd);
    });
  });
  await page.mouse.move(x, y);
  await page.evaluate(async () => {
    await window.__hoverLabelTransition;
    const nodes = [document.querySelector('.studio-tile-label'), document.querySelector('.studio-tile-badge')];
    await Promise.all(nodes.flatMap((node) => node.getAnimations()).map((animation) => animation.finished));
  });
}

/** The gallery in a page of this size; `gallery` sets its tile and whether another follows, `phone` the phone's marker. */
async function openGallery(t, { viewport, phone = false, gallery }) {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
      bundle: true,
      write: false,
      outfile: 'studio-gallery-layout.js',
      format: 'iife',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"' },
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents: '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./desktop.css";',
      },
      outfile: 'studio-gallery-layout.css',
      bundle: true,
      write: false,
      loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' },
    }),
  ]);
  const browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setViewport(viewport);
  await page.setContent('<!doctype html><html><head></head><body><div id="root"></div></body></html>');
  await page.evaluate(
    (phone, gallery) => {
      document.documentElement.toggleAttribute('data-mixdog-mobile-tabs', phone);
      window.gallery = gallery;
    },
    phone,
    gallery
  );
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  for (const file of bundle.outputFiles.filter((file) => file.path.endsWith('.css'))) {
    await page.addStyleTag({ content: file.text });
  }
  await page.addStyleTag({
    content: '#root { position: fixed; inset: 0; display: flex; }',
  });
  await page.addScriptTag({ content: bundle.outputFiles.find((file) => file.path.endsWith('.js')).text });
  await page.waitForFunction(() => {
    const img = document.querySelector('.studio-tile img');
    return Boolean(img?.complete && img.naturalWidth > 0);
  });
  await page.evaluate(async () => {
    await document.fonts.ready;
    await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
  return { page, errors };
}

test('Studio video tile hides its duration badge under the hover label and leads the label with length', async (t) => {
  const { page, errors } = await openGallery(t, { viewport: { width: 960, height: 640 } });
  const before = await page.evaluate(measureVideoTile);
  assert.equal(before.badge.fullyVisible, true, 'duration badge shows without hover');
  assert.equal(before.badge.text, '8s', 'duration badge shows the video length');
  assert.equal(before.label.visible, false, 'tile label stays hidden without hover');

  const centerX = before.tile.left + before.tile.width / 2;
  const centerY = before.tile.top + before.tile.height / 2;
  await moveAndAwaitHoverTransition(page, centerX, centerY);

  const hovered = await page.evaluate(measureVideoTile);
  assert.equal(hovered.label.fullyVisible, true, 'tile label shows on hover');
  assert.match(hovered.label.text, /^8s\s*·/, 'hover label starts with the video length');
  assert.equal(hovered.badge.visible, false, 'duration badge is not visible under the hover label');

  await moveAndAwaitHoverTransition(page, 1, 1);

  const after = await page.evaluate(measureVideoTile);
  assert.equal(after.badge.fullyVisible, true, 'duration badge shows again after hover leaves');
  assert.equal(after.label.visible, false, 'tile label hides again after hover leaves');
  assert.deepEqual(errors, [], 'no renderer errors');
});

test('a tap on a phone tile opens its picture, not its menu, right under the strip', async (t) => {
  for (const tile of [
    { width: 50, height: 50 },
    { width: 80, height: 80 },
    { width: 180, height: 110 },
  ]) {
    const { page, errors } = await openGallery(t, {
      viewport: { width: 390, height: 844, hasTouch: true },
      phone: true,
      gallery: { ...tile, gridWidth: 366 },
    });
    const frame = await page.evaluate(() => {
      const tile = document.querySelector('.studio-tile').getBoundingClientRect();
      return {
        centre: document
          .elementFromPoint(tile.left + tile.width / 2, tile.top + tile.height / 2)
          .closest('button')
          .className.split(' ')[0],
        more: document.querySelector('.studio-tile-more')?.getBoundingClientRect().width ?? null,
        over: document.querySelector('.studio-results').getBoundingClientRect().top,
      };
    });
    const label = `${tile.width}px tile`;
    assert.equal(frame.centre, 'studio-tile-open', `its middle opens it: ${label}`);
    assert.equal(frame.more, tile.width < 76 ? null : 36, `its menu button: ${label}`);
    assert.equal(frame.over, 0, 'no row of tools over the pictures');
    assert.deepEqual(errors, []);
    await page.close();
  }
});

test('a portrait picture alone in its row fills it', async (t) => {
  const { page } = await openGallery(t, {
    viewport: { width: 390, height: 844, hasTouch: true },
    phone: true,
    gallery: { width: 366, height: 488, gridWidth: 366, following: true },
  });
  const [tile, grid] = await page.evaluate(() =>
    ['.studio-tile', '.studio-grid'].map((selector) => document.querySelector(selector).getBoundingClientRect().width)
  );
  assert.equal(tile, grid);
});
