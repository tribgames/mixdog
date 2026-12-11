// The real composer's dock as a mounted pane renders it, laid out again by the app's stylesheets in Chrome.
import assert from 'node:assert/strict';
import { appStyles } from './app-styles.mjs';
import { freshPage } from './shared-chrome.mjs';

/** The pane's dock (composer region) and its transcript's last row, as markup. */
export function composerSnapshot(document) {
  const rows = document.querySelectorAll('.transcript-virtual-row');
  assert.ok(rows.length > 0, 'the transcript paints its rows');
  return { region: document.querySelector('.composer-region').outerHTML, row: rows[rows.length - 1].outerHTML };
}

/** Each snapshot laid out in Chrome (desktop 800px, or a 390px phone), the transcript's last row stacked on the dock
 *  and both held to the pane's floor as an end-pinned transcript is: the boxes of the row, the card, the draft field,
 *  the mic and the send disc; the draft points something else paints over; every other element whose box overlaps the
 *  draft (pointer-transparent ones included). */
export async function composerLayouts(t, snapshots, { mobile, draft }) {
  const page = await freshPage(t);
  const width = mobile ? 390 : 800;
  await page.setViewport({ width, height: 700 });
  await page.setContent(
    `<!doctype html><html${mobile ? ' data-mixdog-mobile-tabs' : ''}><head><style>${await appStyles()}</style></head>` +
      `<body><div class="conversation" style="width:${width}px;height:700px;display:flex;flex-direction:column;justify-content:flex-end"></div></body></html>`
  );
  const measured = {};
  for (const [state, { region, row }] of Object.entries(snapshots)) {
    measured[state] = await page.evaluate(
      (regionMarkup, rowMarkup, text) => {
        const pane = document.querySelector('.conversation');
        pane.innerHTML = `<div class="probe-row"></div>${regionMarkup}`;
        const last = pane.firstElementChild;
        last.innerHTML = rowMarkup;
        last.firstElementChild.removeAttribute('style');
        const form = pane.querySelector('form.composer');
        const field = form.querySelector('textarea');
        field.value = text;
        const box = (node) => {
          if (!node) return null;
          const rect = node.getBoundingClientRect();
          return [rect.left, rect.top, rect.width, rect.height].map((value) => Math.round(value * 10) / 10);
        };
        const rect = field.getBoundingClientRect();
        const covered = [];
        for (let y = rect.top + 2; y < rect.bottom - 1; y += 6) {
          for (let x = rect.left + 2; x < rect.right - 1; x += 10) {
            const hit = document.elementFromPoint(x, y);
            if (!field.contains(hit)) covered.push(`${Math.round(x)},${Math.round(y)}`);
          }
        }
        const overlapping = [...pane.querySelectorAll('*')]
          .filter((node) => node !== field && !node.contains(field) && !field.contains(node))
          .filter((node) => {
            const style = getComputedStyle(node);
            if (style.display === 'none' || style.visibility === 'hidden') return false;
            const other = node.getBoundingClientRect();
            const across = Math.min(other.right, rect.right) - Math.max(other.left, rect.left);
            const down = Math.min(other.bottom, rect.bottom) - Math.max(other.top, rect.top);
            return across > 0.5 && down > 0.5;
          })
          .map((node) => `${node.tagName.toLowerCase()}.${[...node.classList].join('.')}`);
        return {
          lastRow: box(last.firstElementChild),
          form: box(form),
          field: box(field),
          mic: box(form.querySelector('.composer-mic')),
          send: box(form.querySelector('.send-button')),
          actions: box(form.querySelector('.composer-primary-actions')),
          covered: covered.length,
          overlapping,
        };
      },
      region,
      row,
      draft
    );
  }
  return measured;
}
