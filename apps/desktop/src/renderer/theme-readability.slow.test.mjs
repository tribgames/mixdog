import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import ts from 'typescript';
import { plateTones } from './skin-color';
import { SKIN_MANIFEST } from './skin-manifest';
import { freshPage } from './test-support/shared-chrome.mjs';

// Execute the production palette functions without starting Monaco workers or
// a PTY. Their DOM/CSS reads still run in Chromium against the actual stylesheet.
async function paletteDeclarations(file, names) {
  const source = ts.createSourceFile(
    file,
    await readFile(new URL(file, import.meta.url), 'utf8'),
    ts.ScriptTarget.Latest,
    true,
    file.endsWith('.tsx') ? ts.ScriptKind.TSX : ts.ScriptKind.TS
  );
  return source.statements
    .filter(
      (node) =>
        (ts.isFunctionDeclaration(node) && names.includes(node.name?.text)) ||
        (ts.isVariableStatement(node) &&
          node.declarationList.declarations.some((declaration) => names.includes(declaration.name.getText(source))))
    )
    .map((node) => node.getText(source))
    .join('\n');
}

function luminance(hex) {
  assert.match(hex, /^#[0-9a-f]{6}$/i, 'palette colors must be opaque');
  const channels = hex
    .slice(1)
    .match(/../g)
    .map((channel) => {
      const value = Number.parseInt(channel, 16) / 255;
      return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
    });
  return channels[0] * 0.2126 + channels[1] * 0.7152 + channels[2] * 0.0722;
}

function contrast(foreground, background) {
  const a = luminance(foreground);
  const b = luminance(background);
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
}

/** A computed colour, `rgb(…)` or `color(srgb …)`, as #rrggbb. */
function computedHex(color) {
  const srgb = color.startsWith('color(srgb');
  return `#${color
    .match(/[\d.]+/g)
    .slice(0, 3)
    .map((value) =>
      Math.round(srgb ? Number(value) * 255 : Number(value))
        .toString(16)
        .padStart(2, '0')
    )
    .join('')}`;
}

/** A figure's caption and its warning note stay readable on the card's raised plate. */
function cardInkReadable(paper, label) {
  for (const id of ['paper-card-label', 'paper-card-note']) {
    const ratio = contrast(computedHex(paper[id].color), computedHex(paper['paper-card'].bg));
    assert.ok(ratio >= 4.5, `${label}: ${id} ${paper[id].color} on ${paper['paper-card'].bg} = ${ratio.toFixed(2)}`);
  }
}

test('theme palettes, panel surfaces and italic labels remain readable in dark and white', async (t) => {
  const page = await freshPage(t);
  await page.setContent(`
    <div class="markdown"><em id="emphasis">한글 English emphasis</em></div>
    <div class="workspace-tab preview"><div class="workspace-tab-main"><span id="preview">Preview</span></div></div>
    <div class="dock-pr-row" data-draft><div class="dock-pr-row-label"><b id="draft">Draft PR</b></div></div>
    <pre class="markdown-code"><code class="hljs-emphasis" id="code">code emphasis</code></pre>
    <span id="regular">Regular label</span>
  `);
  for (const file of [
    './ui/tokens.css',
    './desktop/01-tokens.css',
    './desktop/03-titlebar.css',
    './desktop/05-shell.css',
    './desktop/06-activity-rail.css',
    './desktop/09-sidebar-chrome.css',
    './desktop/10-rail-pages.css',
    './desktop/11-sidebar-usage.css',
    './desktop/12-transcript.css',
    './desktop/13-tool-cards.css',
    './desktop/17-settings.css',
    './desktop/22-markdown.css',
    './desktop/25-scm-dock.css',
    './desktop/28-usage-explorer.css',
    './desktop/30-dialogs.css',
    './desktop/33-skin.css',
    './settings/settings.css',
  ]) {
    await page.addStyleTag({ content: await readFile(new URL(file, import.meta.url), 'utf8') });
  }
  const declarations = await Promise.all([
    paletteDeclarations('./TerminalPane.tsx', ['cssVar', 'terminalTheme']),
    paletteDeclarations('./monaco-setup.ts', [
      'themeColorProbe',
      'colorProbe',
      'channelHex',
      'alphaHex',
      'resolveThemeColor',
      'withAlpha',
      'currentMonacoColors',
    ]),
  ]);
  const { outputText } = ts.transpileModule(declarations.join('\n'), {
    compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS },
  });
  await page.addScriptTag({
    content: `{ const exports = {}; ${outputText}
      window.themeFixture = { terminalTheme, currentMonacoColors };
    }`,
  });
  const samples = [];
  // Return to dark as well: changing the app palette must not recolor a
  // dark terminal or leave an editor selection on its previous palette.
  for (const theme of ['dark', 'light', 'dark']) {
    samples.push(
      await page.evaluate((theme) => {
        document.documentElement.dataset.mixdogTheme = theme;
        return {
          theme,
          terminal: window.themeFixture.terminalTheme(),
          editor: window.themeFixture.currentMonacoColors(theme === 'light'),
          labels: ['emphasis', 'preview', 'draft', 'code', 'regular'].map((id) => {
            const style = getComputedStyle(document.getElementById(id));
            return {
              id,
              fontStyle: style.fontStyle,
              synthesisStyle: style.fontSynthesisStyle,
              synthesisWeight: style.fontSynthesisWeight,
            };
          }),
        };
      }, theme)
    );
  }

  await t.test('terminal text and cursor keep contrast on the permanent dark canvas', () => {
    for (const { theme, terminal } of samples) {
      assert.ok(contrast(terminal.foreground, terminal.background) >= 4.5, theme);
      assert.equal(terminal.cursor, terminal.foreground);
      assert.equal(terminal.cursorAccent, terminal.background);
      assert.deepEqual(terminal, samples[0].terminal);
    }
  });
  await t.test('editor menu selections use readable ink on a distinct opaque surface', () => {
    for (const { theme, editor } of samples) {
      assert.equal(editor['editor.background'], theme === 'light' ? '#fcfcfc' : '#111113');
      assert.ok(contrast(editor['menu.selectionForeground'], editor['menu.selectionBackground']) >= 4.5, theme);
      assert.notEqual(editor['menu.selectionBackground'], editor['menu.background']);
      assert.equal(editor['menu.selectionForeground'], editor['menu.foreground']);
    }
    assert.notEqual(samples[0].editor['menu.selectionBackground'], samples[1].editor['menu.selectionBackground']);
  });
  await t.test('emphasis and preview labels allow italics without synthetic bold', () => {
    for (const { labels } of samples) {
      for (const label of labels) {
        assert.equal(label.fontStyle, label.id === 'regular' ? 'normal' : 'italic', label.id);
        assert.equal(label.synthesisStyle, 'auto', label.id);
        assert.equal(label.synthesisWeight, 'none', label.id);
      }
    }
  });
  await t.test('light chrome is neutral and secondary text remains readable on every regular surface', async () => {
    const palette = await page.evaluate(() => {
      document.documentElement.dataset.mixdogTheme = 'light';
      const style = getComputedStyle(document.documentElement);
      const value = (name) => style.getPropertyValue(`--mx-${name}`).trim();
      return {
        inks: ['text', 'text-muted'].map(value),
        surfaces: [
          'bg-deep',
          'window-band',
          'workspace-sheet',
          'bg-base',
          'bg-layer-1',
          'bg-layer-2',
          'bg-layer-3',
        ].map(value),
      };
    });
    for (const color of [...palette.inks, ...palette.surfaces]) {
      assert.match(color, /^#[0-9a-f]{6}$/i);
      const channels = color.slice(1).match(/../g);
      assert.equal(channels[0], channels[1], color);
      assert.equal(channels[1], channels[2], color);
    }
    for (const ink of palette.inks) {
      for (const surface of palette.surfaces) {
        assert.ok(contrast(ink, surface) >= 4.5, `${ink} on ${surface}`);
      }
    }
    assert.ok(luminance(palette.surfaces[1]) < luminance(palette.surfaces[2]), 'sidebar sits under the reading canvas');
    assert.ok(
      luminance(palette.surfaces[2]) < luminance(palette.surfaces[3]),
      'popups and the prompt card sit above it'
    );
  });
  await t.test('native Mica connects the frame and sidebar while documents and right docks stay opaque', async () => {
    await page.evaluate(() => {
      document.documentElement.dataset.windowMaterial = 'mica';
      document.body.insertAdjacentHTML(
        'beforeend',
        `
        <div class="app-shell">
          <header class="topbar" id="mica-titlebar"></header>
          <div class="desktop-body">
            <nav class="activity-rail" id="mica-rail"></nav>
            <aside class="workbench-side-panel" data-side="left" id="mica-sidebar">
              <div class="workbench-side-panel-content" id="mica-sidebar-content">
                <div class="sidebar session-sidebar" id="mica-sidebar-list"></div>
              </div>
            </aside>
            <main class="main-panel" id="mica-main">
              <div class="pane-surface-handoff-layer" id="mica-handoff"></div>
              <aside class="pane-side-dock" id="mica-dock">
                <div class="workbench-side-panel"></div>
              </aside>
            </main>
          </div>
        </div>
      `
      );
    });
    for (const [theme, dock, workspace, frame] of [
      ['dark', 'rgb(24, 24, 27)', 'rgb(17, 17, 19)', [0, 0, 0, 0]],
      ['light', 'rgb(247, 247, 247)', 'rgb(252, 252, 252)', [247, 247, 247, 127.5]],
      ['dark', 'rgb(24, 24, 27)', 'rgb(17, 17, 19)', [0, 0, 0, 0]],
    ]) {
      const surfaces = await page.evaluate((theme) => {
        document.documentElement.dataset.mixdogTheme = theme;
        const sidebar = getComputedStyle(document.getElementById('mica-sidebar'));
        // Normalize color-mix and rgba serialization to the same RGBA sample.
        const canvas = document.createElement('canvas');
        canvas.width = canvas.height = 1;
        const context = canvas.getContext('2d');
        const rgba = (color) => {
          context.clearRect(0, 0, 1, 1);
          context.fillStyle = color;
          context.fillRect(0, 0, 1, 1);
          return [...context.getImageData(0, 0, 1, 1).data];
        };
        return {
          frame: rgba(getComputedStyle(document.body).backgroundColor),
          sidebar: { rgba: rgba(sidebar.backgroundColor), opacity: sidebar.opacity },
          panels: ['mica-main', 'mica-dock', 'mica-handoff'].map((id) => {
            const style = getComputedStyle(document.getElementById(id));
            return { id, background: style.backgroundColor, opacity: style.opacity };
          }),
          chrome: ['mica-titlebar', 'mica-rail', 'mica-sidebar-content', 'mica-sidebar-list'].map(
            (id) => getComputedStyle(document.getElementById(id)).backgroundColor
          ),
        };
      }, theme);
      // Half alpha has no 8-bit value: Chromium's canvas stores it as 128 from
      // rgba() and 127 from the color() that color-mix serializes to.
      assert.ok(Math.abs(surfaces.frame[3] - frame[3]) <= 0.5, `frame alpha ${surfaces.frame[3]}`);
      // Dark keeps its opaque sidebar; paper lets 5% of native Mica through.
      const expectedSidebar = theme === 'light' ? [252, 252, 252, 240] : [24, 24, 27, 255];
      assert.equal(surfaces.sidebar.rgba[3], expectedSidebar[3]);
      // Reading back an 8-bit premultiplied canvas rounds RGB by up to two
      // steps at half alpha.
      for (let channel = 0; channel < 3; channel++) {
        assert.ok(Math.abs(surfaces.frame[channel] - frame[channel]) <= 2);
        assert.ok(Math.abs(surfaces.sidebar.rgba[channel] - expectedSidebar[channel]) <= 2);
      }
      if (theme === 'light') {
        const nativeTransmission = (1 - surfaces.frame[3] / 255) * (1 - surfaces.sidebar.rgba[3] / 255);
        // 8-bit alpha quantization moves the product by a few thousandths.
        assert.ok(Math.abs(nativeTransmission - 0.03) < 0.005, 'only 3% of native Mica reaches the wide panel');
      }
      assert.equal(surfaces.sidebar.opacity, '1');
      for (const panel of surfaces.panels) {
        const background = panel.id === 'mica-dock' ? dock : workspace;
        assert.equal(panel.background, background, `${theme}: ${panel.id}`);
        assert.equal(panel.opacity, '1', theme);
      }
      assert.ok(
        surfaces.chrome.every((color) => color === 'rgba(0, 0, 0, 0)'),
        JSON.stringify(surfaces.chrome)
      );
    }
  });
  await t.test('folding the sidebar transfers its seam to the rail without a double main-panel edge', async () => {
    // The seam corners belong to narrow windows; wider ones use the joined
    // sheet from pane-layout.css, which this page does not load.
    const viewport = page.viewport();
    await page.setViewport({ width: 760, height: 600 });
    try {
      for (const theme of ['light', 'dark']) {
        for (const collapsed of [false, true, false]) {
          const seam = await page.evaluate(
            ({ theme, collapsed }) => {
              document.documentElement.dataset.mixdogTheme = theme;
              document.querySelector('.app-shell').classList.toggle('sidebar-collapsed', collapsed);
              document.getElementById('mica-sidebar').style.display = collapsed ? 'none' : '';
              const rail = getComputedStyle(document.getElementById('mica-rail'));
              const panel = getComputedStyle(document.getElementById('mica-main'));
              const sidebar = getComputedStyle(document.getElementById('mica-sidebar'));
              return {
                color: rail.borderRightColor,
                expected: getComputedStyle(document.documentElement).getPropertyValue('--mx-border-structure').trim(),
                width: rail.borderRightWidth,
                shadow: panel.boxShadow,
                corner: panel.borderTopLeftRadius,
                sidebarCorner: sidebar.borderTopLeftRadius,
                sidebarShadow: sidebar.boxShadow,
              };
            },
            { theme, collapsed }
          );
          assert.equal(seam.width, '1px');
          assert.equal(seam.color, collapsed ? seam.expected : 'rgba(0, 0, 0, 0)');
          assert.match(seam.shadow, /0px 1px 0px 0px inset$/);
          assert.equal(seam.corner, collapsed ? '8px' : '0px');
          assert.equal(seam.sidebarCorner, '8px');
          assert.match(seam.sidebarShadow, /1px 1px 0px 0px inset$/);
        }
      }
    } finally {
      await page.setViewport(viewport);
    }
  });
  await t.test('without native Mica both panels stay opaque in their theme tones', async () => {
    await page.evaluate(() => {
      delete document.documentElement.dataset.windowMaterial;
    });
    for (const [theme, sidebar, workspace] of [
      ['dark', 'rgb(24, 24, 27)', 'rgb(17, 17, 19)'],
      ['light', 'rgb(252, 252, 252)', 'rgb(252, 252, 252)'],
    ]) {
      const colors = await page.evaluate((theme) => {
        document.documentElement.dataset.mixdogTheme = theme;
        return ['mica-sidebar', 'mica-main'].map((id) => getComputedStyle(document.getElementById(id)).backgroundColor);
      }, theme);
      assert.deepEqual(colors, [sidebar, workspace]);
    }
  });
  await t.test('icons and all usage meter states keep contrast in the rail and popup', async (st) => {
    await page.evaluate(() => {
      document.body.insertAdjacentHTML(
        'beforeend',
        `
        <nav class="activity-rail" id="contrast-rail"><button id="contrast-icon" style="transition:none">○</button></nav>
        <div id="contrast-popup"></div>
      `
      );
      for (const tone of ['', 'tone-warning', 'tone-danger']) {
        document
          .getElementById('contrast-rail')
          .insertAdjacentHTML(
            'beforeend',
            `<span class="rail-usage-pin-brand"><span class="rail-usage-pin-mark"></span><svg class="rail-usage-pin-meter"><rect class="rail-usage-pin-track"></rect><rect class="rail-usage-pin-fill ${tone}"></rect></svg></span>`
          );
        document
          .getElementById('contrast-popup')
          .insertAdjacentHTML('beforeend', `<div class="sidebar-usage-meter ${tone}"><i><i></i></i><b>71%</b></div>`);
      }
    });
    for (const theme of ['light', 'dark']) {
      const colors = await page.evaluate((theme) => {
        document.documentElement.dataset.mixdogTheme = theme;
        const root = getComputedStyle(document.documentElement);
        const canvas = document.createElement('canvas');
        canvas.width = canvas.height = 1;
        // A software canvas from the first read: an accelerated one rounded the
        // first composite a level apart from later ones (divider #2d2d30 against
        // the same colour's track #2c2c2f).
        const context = canvas.getContext('2d', { willReadFrequently: true });
        // Composite nested alpha fills over their track, not directly over
        // the page. A meter's track remains underneath its filled segment.
        const composite = (color, background) => {
          context.fillStyle = background;
          context.fillRect(0, 0, 1, 1);
          context.fillStyle = color;
          context.fillRect(0, 0, 1, 1);
          return (
            '#' +
            [...context.getImageData(0, 0, 1, 1).data]
              .slice(0, 3)
              .map((value) => value.toString(16).padStart(2, '0'))
              .join('')
          );
        };
        const frame = root.getPropertyValue('--mx-window-band').trim();
        const popup = root.getPropertyValue('--mx-bg-base').trim();
        // The rail's own divider is the floor an empty usage ring must reach.
        const divider = composite(getComputedStyle(document.getElementById('contrast-rail')).borderRightColor, frame);
        const icon = document.getElementById('contrast-icon');
        const idle = composite(getComputedStyle(icon).color, frame);
        icon.classList.add('is-active');
        const tile = composite(getComputedStyle(icon, '::before').backgroundColor, frame);
        const selected = composite(getComputedStyle(icon).color, tile);
        icon.classList.remove('is-active');
        const meters = [
          ...document.querySelectorAll('#contrast-rail .rail-usage-pin-brand, #contrast-popup .sidebar-usage-meter'),
        ].map((element) => {
          // The rail draws a ring with no figure; the popup meter keeps its bar and figure.
          if (element.closest('#contrast-rail')) {
            const track = composite(getComputedStyle(element.querySelector('.rail-usage-pin-track')).fill, frame);
            const arc = element.querySelector('.rail-usage-pin-fill');
            const fill = composite(getComputedStyle(arc).fill, track);
            return { name: arc.getAttribute('class'), surface: frame, track, fill, text: null };
          }
          const track = composite(getComputedStyle(element.querySelector(':scope > i')).backgroundColor, popup);
          const fill = composite(getComputedStyle(element.querySelector('i > i')).backgroundColor, track);
          const text = composite(getComputedStyle(element.querySelector('b')).color, popup);
          return { name: element.className, surface: popup, track, fill, text };
        });
        return { frame, divider, idle, tile, selected, meters };
      }, theme);
      assert.ok(contrast(colors.idle, colors.frame) >= 3, `${theme}: idle icon`);
      assert.ok(contrast(colors.selected, colors.tile) >= 3, `${theme}: selected icon`);
      assert.notEqual(colors.idle, colors.selected);
      const dividerFloor = contrast(colors.divider, colors.frame);
      assert.ok(dividerFloor > 1, `${theme}: the rail divider is visible`);
      for (const meter of colors.meters) {
        const fill = `${meter.fill} on ${meter.track} = ${contrast(meter.fill, meter.track).toFixed(2)}`;
        assert.ok(contrast(meter.fill, meter.track) >= 3, `${theme}: ${meter.name} fill ${fill}`);
        if (meter.text) assert.ok(contrast(meter.text, meter.surface) >= 4.5, `${theme}: ${meter.name} text`);
        else {
          // A ring has no figure: its empty track must read on the rail at
          // least as well as the rail's own divider does.
          const track = `${meter.track} on ${meter.surface} = ${contrast(meter.track, meter.surface).toFixed(2)}`;
          st.diagnostic(`${theme} ${meter.name}: arc ${fill}; track ${track}; divider ${dividerFloor.toFixed(2)}`);
          assert.ok(contrast(meter.track, meter.surface) >= dividerFloor, `${theme}: ${meter.name} track ${track}`);
        }
      }
    }
  });
  await t.test('usage groups stand bare, parted by space, in both themes; selections stay filled', async () => {
    await page.evaluate(() => {
      const quota = '<span class="sidebar-usage-meter"><small>5H</small><em>2h</em><b>42%</b><i><i></i></i></span>';
      const group = `<div class="sidebar-usage-row"><span class="sidebar-usage-line"><b>Claude</b></span><span class="sidebar-usage-meters">${quota}${quota}</span></div>`;
      document.body.insertAdjacentHTML(
        'beforeend',
        `
        <div class="sidebar-usage-list" id="item-usage">${group}${group}</div>
        <div class="session-sidebar"><div class="session-row selected" id="item-selected" style="transition:none"></div></div>
        <div class="message user"><div class="message-body" id="item-bubble"></div></div>
      `
      );
    });
    for (const theme of ['light', 'dark']) {
      const items = await page.evaluate((theme) => {
        document.documentElement.dataset.mixdogTheme = theme;
        const root = getComputedStyle(document.documentElement);
        const read = (id) => {
          const style = getComputedStyle(document.getElementById(id));
          return { background: style.backgroundColor, shadow: style.boxShadow };
        };
        const groups = [...document.querySelectorAll('#item-usage > .sidebar-usage-row')];
        const windows = [...groups[0].querySelectorAll('.sidebar-usage-meter')].map((node) =>
          node.getBoundingClientRect()
        );
        return {
          popup: root.getPropertyValue('--mx-popup-bg').trim(),
          base: root.getPropertyValue('--mx-bg-base').trim(),
          layer1: root.getPropertyValue('--mx-bg-layer-1').trim(),
          groups: groups.map((node) => {
            const { backgroundColor, borderWidth, boxShadow } = getComputedStyle(node);
            const drawn = ['::before', '::after'].map((pseudo) => getComputedStyle(node, pseudo).content);
            return { backgroundColor, borderWidth, boxShadow, drawn };
          }),
          groupGap: groups[1].firstElementChild.getBoundingClientRect().top - windows[1].bottom,
          windowGap: windows[1].top - windows[0].bottom,
          cards: [read('item-selected'), read('item-bubble')],
        };
      }, theme);
      const [selected, bubble] = items.cards;
      // No plate, line or frame marks a usage group: only the wider space around it does.
      const bare = {
        backgroundColor: 'rgba(0, 0, 0, 0)',
        borderWidth: '0px',
        boxShadow: 'none',
        drawn: ['none', 'none'],
      };
      assert.deepEqual(items.groups, [bare, bare], theme);
      assert.ok(items.windowGap > 0, `${theme}: windows of a group are apart: ${items.windowGap}`);
      assert.ok(
        items.groupGap > items.windowGap,
        `${theme}: groups ${items.groupGap}px apart, their windows ${items.windowGap}px`
      );
      assert.notEqual(selected.background, 'rgba(0, 0, 0, 0)', theme);
      assert.notEqual(bubble.background, 'rgba(0, 0, 0, 0)', theme);
      assert.deepEqual([selected.shadow, bubble.shadow], ['none', 'none'], theme);
      if (theme === 'light') {
        assert.deepEqual(
          [selected.background, bubble.background],
          [
            'rgb(230, 230, 230)',
            // 5% of the #222 ink over the #fcfcfc sheet.
            'color(srgb 0.94549 0.94549 0.94549)',
          ]
        );
      }
      // Popups keep the base plate in both themes; border and shadow lift them.
      assert.equal(items.popup, items.base, 'popup plate');
    }
  });
  await t.test('windows share one grammar in both themes: framed cards, unbanded tables, bare controls', async () => {
    await page.evaluate(() => {
      document.body.insertAdjacentHTML(
        'beforeend',
        `
        <div id="paper-window">
          <i id="paper-tone"></i>
          <aside class="mixdog-settings__rail" id="paper-rail"></aside>
          <div class="settings-group-body" id="paper-group"></div>
          <div class="usage-table-shell" id="paper-table">
            <table class="usage-table"><thead><tr><th id="paper-th">A</th></tr></thead>
              <tbody class="stats-provider"><tr class="stats-provider-row"><td id="paper-group-row">B</td></tr></tbody>
            </table>
            <nav class="quota-history-pager" id="paper-pager"></nav>
          </div>
          <section class="stats-surface">
            <div class="stats-trend" id="paper-chart"></div>
            <div class="stats-card" data-tone="warning" id="paper-card">
              <small id="paper-card-label">Used</small><b>55%</b><em id="paper-card-note">35 pts over pace</em>
            </div>
          </section>
          <button class="mx-icon-button stats-period-arrow" id="paper-arrow" style="transition:none">‹</button>
          <div class="tool-panel" id="paper-tool"><div class="tool-section-header" id="paper-tool-head"></div></div>
          <div class="notice" id="paper-notice"></div>
          <div class="markdown"><table><tr><th id="paper-md-th">C</th></tr></table></div>
        </div>
      `
      );
    });
    const read = (theme) =>
      page.evaluate((theme) => {
        document.documentElement.dataset.mixdogTheme = theme;
        const probe = document.getElementById('paper-tone');
        const tone = (name) => {
          probe.style.color = `var(--mx-${name})`;
          return getComputedStyle(probe).color;
        };
        const elements = Object.fromEntries(
          [
            'paper-rail',
            'paper-group',
            'paper-table',
            'paper-th',
            'paper-group-row',
            'paper-pager',
            'paper-chart',
            'paper-card',
            'paper-card-label',
            'paper-card-note',
            'paper-arrow',
            'paper-tool',
            'paper-tool-head',
            'paper-notice',
            'paper-md-th',
          ].map((id) => {
            const style = getComputedStyle(document.getElementById(id));
            return [
              id,
              {
                bg: style.backgroundColor,
                color: style.color,
                shadow: style.boxShadow,
                border: `${style.borderTopWidth} ${style.borderTopColor}`,
                right: `${style.borderRightWidth} ${style.borderRightColor}`,
              },
            ];
          })
        );
        return {
          elements,
          tones: Object.fromEntries(
            ['bg-base', 'bg-layer-1', 'window-band', 'workspace-sheet', 'border-muted', 'surface-plate'].map((name) => [
              name,
              tone(name),
            ])
          ),
        };
      }, theme);
    const clear = 'rgba(0, 0, 0, 0)';
    for (const theme of ['light', 'dark']) {
      const { elements: paper, tones } = await read(theme);
      // Containers: no plate, one hairline frame.
      for (const id of ['paper-group', 'paper-notice']) {
        assert.equal(paper[id].bg, clear, `${theme}: ${id}`);
        assert.match(paper[id].shadow, /0px 0px 0px 1px/, `${theme}: ${id}`);
      }
      // The usage dialog's figures and charts keep a raised plate inside their frame.
      assert.equal(paper['paper-chart'].bg, tones['bg-layer-1'], theme);
      assert.match(paper['paper-chart'].shadow, /0px 0px 0px 1px/, theme);
      assert.equal(paper['paper-card'].bg, tones['bg-layer-1'], theme);
      cardInkReadable(paper, theme);
      // Tool output sits bare inside its list card, which is the one frame.
      assert.equal(paper['paper-tool'].bg, clear, theme);
      assert.equal(paper['paper-tool'].shadow, 'none', theme);
      // The table card's frame is a real border so its opaque header and
      // rows cannot paint over it.
      assert.equal(paper['paper-table'].bg, clear, theme);
      assert.equal(paper['paper-table'].shadow, 'none', theme);
      assert.equal(paper['paper-table'].border, `1px ${tones['border-muted']}`, theme);
      // Tables: no banded fills; the sticky header takes the dialog surface.
      assert.equal(paper['paper-th'].bg, tones['bg-base'], theme);
      for (const id of ['paper-group-row', 'paper-pager', 'paper-md-th']) {
        assert.equal(paper[id].bg, clear, `${theme}: ${id}`);
      }
      // Settings nav: one band step plus one hairline.
      assert.equal(paper['paper-rail'].bg, tones['window-band'], theme);
      assert.equal(paper['paper-rail'].right, `1px ${tones['border-muted']}`, theme);
      // Sticky tool header takes the canvas tone, not a grey band.
      assert.equal(paper['paper-tool-head'].bg, tones['workspace-sheet'], theme);
      // The period stepper's arrows are the app's bare icon button.
      assert.equal(paper['paper-arrow'].bg, clear, theme);
      assert.match(paper['paper-arrow'].border, /^0px /, theme);
    }
    // Every skin's look, mode and plate tone: the card's ink on its raised plate.
    for (const skin of SKIN_MANIFEST) {
      for (const theme of ['light', 'dark']) {
        for (const plate of ['tint', 'light', 'dark']) {
          const plateTone = plateTones(plate, theme, skin.cast);
          await page.evaluate(
            ({ id, plate, plateTone }) => {
              const root = document.documentElement;
              root.dataset.mixdogSkin = id;
              root.dataset.mixdogSkinPlate = plate;
              root.style.setProperty('--mx-skin-tint', plateTone.tint);
              root.style.setProperty('--mx-skin-ink', plateTone.ink);
              root.style.setProperty('--mx-skin-chrome-ink', plateTone.ink);
              root.style.setProperty('--mx-skin-chrome-muted', plateTone.muted);
            },
            { id: skin.id, plate, plateTone }
          );
          const { elements: paper } = await read(theme);
          cardInkReadable(paper, `${skin.id} ${theme} ${plate}`);
        }
      }
    }
    await page.evaluate(() => {
      const root = document.documentElement;
      delete root.dataset.mixdogSkin;
      delete root.dataset.mixdogSkinPlate;
      for (const name of ['tint', 'ink', 'chrome-ink', 'chrome-muted']) root.style.removeProperty(`--mx-skin-${name}`);
    });
    await page.evaluate(() => document.getElementById('paper-window').remove());
  });
  t.diagnostic(
    JSON.stringify(
      samples.slice(0, 2).map(({ theme, terminal, editor }) => ({
        theme,
        terminalContrast: Number(contrast(terminal.foreground, terminal.background).toFixed(2)),
        menuSelectionContrast: Number(
          contrast(editor['menu.selectionForeground'], editor['menu.selectionBackground']).toFixed(2)
        ),
      }))
    )
  );
});

test('diff line numbers keep 4.5:1 on every row background in both themes', async (t) => {
  const page = await freshPage(t);
  await page.setContent(`
    <div id="surface">
      <div class="diff-tailwindcss-wrapper" data-theme="dark"><div class="diff-style-root">
        ${['plain', 'add', 'del', 'hunk', 'expand']
          .map(
            (kind) =>
              `<div id="lib-${kind}" class="diff-line-num" style="color:var(--diff-${kind === 'hunk' ? 'plain' : kind === 'add' || kind === 'del' ? 'plain' : kind}-lineNumber-color--);background-color:var(--diff-${kind}-lineNumber--)"><div>12</div></div>`
          )
          .join('')}
      </div></div>
      ${['session-diff-section', 'tool-diff-frame']
        .map(
          (frame) =>
            `<div class="${frame}" id="${frame}"><div class="inline-diff">${['ctx', 'add', 'del']
              .map(
                (kind) =>
                  `<div class="inline-diff-row" data-kind="${kind}"><span class="inline-diff-ln" id="${frame}-${kind}">12</span><span class="inline-diff-mk" id="${frame}-${kind}-mk">+</span></div>`
              )
              .join('')}</div></div>`
        )
        .join('')}
    </div>
  `);
  for (const file of [
    './ui/tokens.css',
    './desktop/01-tokens.css',
    './desktop/25-scm-dock.css',
    './desktop/27-search-review.css',
  ]) {
    await page.addStyleTag({ content: await readFile(new URL(file, import.meta.url), 'utf8') });
  }
  const rows = [];
  for (const theme of ['dark', 'light']) {
    const measured = await page.evaluate((theme) => {
      document.documentElement.dataset.mixdogTheme = theme;
      document.querySelector('.diff-tailwindcss-wrapper').dataset.theme = theme;
      const canvas = document.createElement('canvas');
      canvas.width = canvas.height = 1;
      const context = canvas.getContext('2d', { willReadFrequently: true });
      const rgb = (color, under) => {
        context.fillStyle = under;
        context.fillRect(0, 0, 1, 1);
        context.fillStyle = color;
        context.fillRect(0, 0, 1, 1);
        return [...context.getImageData(0, 0, 1, 1).data].slice(0, 3);
      };
      const root = getComputedStyle(document.documentElement);
      const grounds = ['bg-base', 'workspace-sheet', 'bg-layer-1'].map((name) =>
        rgb(root.getPropertyValue(`--mx-${name}`).trim(), '#000')
      );
      const hex = (c) => `#${c.map((v) => v.toString(16).padStart(2, '0')).join('')}`;
      const out = [];
      const sample = (id, ground) => {
        const element = document.getElementById(id);
        const style = getComputedStyle(element);
        const bg = rgb(style.backgroundColor, hex(ground));
        // The row's tint paints on the row, so read it from the parent for inline rows.
        const row = element.closest('.inline-diff-row');
        const base = row ? rgb(getComputedStyle(row).backgroundColor, hex(ground)) : bg;
        out.push({ id, bg: hex(row ? base : bg), ink: hex(rgb(style.color, hex(row ? base : bg))) });
      };
      for (const ground of grounds) {
        for (const kind of ['plain', 'add', 'del', 'hunk', 'expand']) sample(`lib-${kind}`, ground);
        for (const frame of ['session-diff-section', 'tool-diff-frame']) {
          for (const kind of ['ctx', 'add', 'del']) {
            sample(`${frame}-${kind}`, ground);
            sample(`${frame}-${kind}-mk`, ground);
          }
        }
      }
      return out;
    }, theme);
    rows.push(...measured.map((row) => ({ theme, ...row })));
  }
  const report = rows.map(
    (row) => `${row.theme} ${row.id} ${row.ink} on ${row.bg} = ${contrast(row.ink, row.bg).toFixed(2)}`
  );
  t.diagnostic(report.join('\n'));
  for (const row of rows) {
    if (row.id.endsWith('-mk')) continue;
    assert.ok(contrast(row.ink, row.bg) >= 4.5, `${row.theme} ${row.id}: ${row.ink} on ${row.bg}`);
  }
});

test('on the phone the terminal keys read on the dark terminal in every theme, and a chosen theme paints the composer card', async (t) => {
  const page = await freshPage(t);
  await page.setContent(`
    <div class="terminal-key-bar" id="bar">
      <button class="terminal-key-bar-key" id="key" style="transition:none">Esc</button>
      <button class="terminal-key-bar-key" id="armed" aria-pressed="true" style="transition:none">Ctrl</button>
    </div>
    <pre class="composer-island-output-log" data-empty="true" id="empty">No output</pre>
    <form class="composer" id="composer"></form>
    <div id="surface" style="background:var(--mx-composer-surface)"></div>
  `);
  for (const file of [
    './ui/tokens.css',
    './desktop/01-tokens.css',
    './desktop/07-mobile-chrome.css',
    './desktop/15-composer.css',
    './desktop/26-editor.css',
  ])
    await page.addStyleTag({ content: await readFile(new URL(file, import.meta.url), 'utf8') });
  const read = (theme, vars = {}) =>
    page.evaluate(
      ([theme, vars]) => {
        const root = document.documentElement;
        root.dataset.mixdogMobileTabs = '';
        root.dataset.mixdogTheme = theme;
        root.removeAttribute('style');
        for (const [name, value] of Object.entries(vars)) root.style.setProperty(name, value);
        const context = document.createElement('canvas').getContext('2d', { willReadFrequently: true });
        const over = (...paints) => {
          context.clearRect(0, 0, 1, 1);
          for (const paint of paints) {
            context.fillStyle = paint;
            context.fillRect(0, 0, 1, 1);
          }
          return `#${[...context.getImageData(0, 0, 1, 1).data]
            .slice(0, 3)
            .map((value) => value.toString(16).padStart(2, '0'))
            .join('')}`;
        };
        const style = (id) => getComputedStyle(document.getElementById(id));
        const terminal = style('bar').backgroundColor;
        const ink = (id) => [
          id,
          over(terminal, style(id).backgroundColor, style(id).color),
          over(terminal, style(id).backgroundColor),
        ];
        return {
          inks: [ink('key'), ink('armed'), ['empty', over(terminal, style('empty').color), over(terminal)]],
          composer: over(style('composer').backgroundColor),
          surface: over(style('surface').backgroundColor),
        };
      },
      [theme, vars]
    );
  for (const theme of ['basic', 'light']) {
    for (const [id, ink, plate] of (await read(theme)).inks) {
      const ratio = contrast(ink, plate);
      assert.ok(ratio >= 4.5, `${theme} ${id}: ${ink} on ${plate} = ${ratio.toFixed(2)}`);
    }
  }
  const chosen = await read('dracula', { '--mx-bg-base': '#301050', '--mx-bg-layer-1': '#401860' });
  assert.equal(chosen.composer, chosen.surface, "the card follows the theme's surface");
});

test('every terminal key stands clear of the others on a phone 360, 390 or 412 px wide', async (t) => {
  const page = await freshPage(t);
  const labels = ['Esc', 'Tab', 'Ctrl', 'Alt', '←', '↓', '↑', '→', '^C'];
  const keys = labels.map((label) => `<button class="terminal-key-bar-key">${label}</button>`).join('');
  await page.setContent(`<body style="margin:0"><div class="terminal-key-bar">${keys}</div></body>`);
  for (const file of [
    './ui/tokens.css',
    './desktop/01-tokens.css',
    './desktop/07-mobile-chrome.css',
    './desktop/26-editor.css',
  ])
    await page.addStyleTag({ content: await readFile(new URL(file, import.meta.url), 'utf8') });
  for (const width of [360, 390, 412]) {
    await page.setViewport({ width, height: 800 });
    const boxes = await page.evaluate(() => {
      document.documentElement.dataset.mixdogMobileTabs = '';
      return [...document.querySelectorAll('.terminal-key-bar-key')].map((key) => {
        const box = key.getBoundingClientRect();
        const label = document.createRange();
        label.selectNodeContents(key);
        const text = label.getBoundingClientRect();
        return {
          name: key.textContent,
          left: box.left,
          right: box.right,
          height: box.height,
          text: [text.left, text.right],
        };
      });
    });
    assert.equal(boxes.length, labels.length);
    boxes.forEach((key, index) => {
      const at = `${key.name} at ${width} px`;
      assert.ok(key.left >= (boxes[index - 1]?.right ?? 0), `${at} starts after the key before it`);
      assert.ok(key.right <= width, `${at} ends on the screen`);
      assert.ok(key.text[0] >= key.left && key.text[1] <= key.right, `${at} holds its label`);
      assert.equal(key.height, 44);
    });
  }
});
