import assert from 'node:assert/strict';
import test from 'node:test';

import {
  routeDrillBox,
  routeDropdownBox,
  routeFlyoutBox,
  routeFlyoutFit,
  routePanelStyle,
  routeSheetBox,
} from './route-editor-logic.ts';
import { routePaneLayout } from './route-editor-layout.ts';

const viewport = { left: 0, top: 0, width: 1400, height: 900 };

test('the composer line pill at a pane right end opens its sheet above it, right edges aligned', () => {
  // A 900px pane: the pill sits at its right end, under the composer card.
  const pane = { left: 300, top: 0, width: 900, height: 900 };
  const pill = { left: 1010, right: 1160, top: 850, bottom: 878 };
  const box = routeSheetBox(pill, 160, pane, 150, 'above', 'end');
  assert.equal(box.placement, 'above');
  assert.equal(box.top + box.height, 850 - 6);
  assert.equal(box.left + box.width, 1160);
});

test('a dialog field sheet opens below its field, right edges aligned, even with room above', () => {
  const field = { left: 900, right: 1100, top: 400, bottom: 432 };
  const box = routeSheetBox(field, 120, viewport, 224, 'below', 'end');
  assert.equal(box.placement, 'below');
  assert.equal(box.top, 432 + 6);
  assert.equal(box.left + box.width, 1100);
});

test('a dialog field sheet flips above only when below cannot hold it and above is roomier', () => {
  const field = { left: 900, right: 1100, top: 820, bottom: 852 };
  const box = routeSheetBox(field, 120, viewport, 224, 'below', 'end');
  assert.equal(box.placement, 'above');
  assert.equal(box.top + box.height, 820 - 6);
});

test('a sheet is capped only where neither side holds all its rows', () => {
  const field = { left: 900, right: 1100, top: 400, bottom: 432 };
  assert.equal(routeSheetBox(field, 224, viewport, 224, 'above', 'end').capped, false);
  const short = { left: 0, top: 0, width: 1400, height: 200 };
  const low = { left: 900, right: 1100, top: 100, bottom: 132 };
  assert.equal(routeSheetBox(low, 224, short, 224, 'above', 'end').capped, true);
  assert.equal(routeDropdownBox(low, 224, short, 130).capped, true);
});

test('a dropdown in a wide dialog lane is chip-anchored and content-sized, not lane-wide', () => {
  // Chip 130px at x=900; the lane runs 570px from the chip's left edge.
  const lane = { left: 900, right: 1470 - 70, top: 400, bottom: 432 };
  const box = routeDropdownBox(lane, 120, viewport, 130);
  assert.equal(box.left, 900);
  assert.equal(box.width, 224);
  assert.equal(routeDropdownBox(lane, 120, viewport, 300).width, 300);
  assert.equal(routeDropdownBox(lane, 120, viewport, 2000).width, 500);
});

test('a drilled model catalog keeps its 280px width when the selected name (chip) is short', () => {
  const lane = { left: 900, right: 1400, top: 400, bottom: 432 };
  const chip = 130;
  const catalogWidth = 280; // preferredFlyoutWidth('model')
  const box = routeDropdownBox(lane, 300, viewport, Math.max(chip, catalogWidth));
  assert.equal(box.width, 280);
  // A narrow lane still caps it.
  assert.equal(routeDropdownBox({ ...lane, right: 1100 }, 300, viewport, catalogWidth).width, 200);
});

test('a dropdown in a narrow side-panel lane still fills the lane', () => {
  const lane = { left: 1000, right: 1180, top: 400, bottom: 432 };
  const box = routeDropdownBox(lane, 120, viewport, 130);
  assert.equal(box.left, 1000);
  assert.equal(box.width, 180);
});

test('a flyout is as tall as its content up to the cap, aligned with its row', () => {
  const sheet = { left: 400, top: 200, width: 224, height: 200, maxHeight: 200, placement: 'below' };
  const short = routeFlyoutBox(sheet, 360, viewport, 236, 280, 'right', 90);
  assert.equal(short.placement, 'right');
  assert.equal(short.left, 400 + 224 + 6);
  assert.equal(short.top, 236);
  assert.equal(short.height, 90);
  assert.equal(short.maxHeight, 360);
  // The flyout's height is left to its content; max-height carries the cap.
  assert.deepEqual(routePanelStyle(short), { left: 630, top: 236, width: 280, maxHeight: 360 });
  const long = routeFlyoutBox(sheet, 360, viewport, 236, 280, 'right', 2000);
  assert.equal(long.height, 360);
  assert.equal(long.top, 236);
});

test('a flyout beside an above-opened sheet stays inside the band above the sheet bottom', () => {
  const sheet = { left: 400, top: 8, width: 224, height: 56, maxHeight: 56, placement: 'above' };
  const box = routeFlyoutBox(sheet, 360, viewport, 20, 280, 'right');
  assert.equal(box.top, 8);
  assert.equal(box.height, 56);
  assert.equal(box.maxHeight, 56);
  assert.ok(box.top + box.height <= 64);
});

test('a drilled pane never takes more than the real room, even under one row', () => {
  const tiny = { left: 0, top: 0, width: 400, height: 30 };
  const sheet = { left: 10, top: 8, width: 224, height: 12, maxHeight: 12, placement: 'above' };
  const box = routeDrillBox(sheet, 200, tiny);
  assert.equal(box.height, 12);
  assert.equal(box.top, 8);
});

// The phone: no room for a second column, so a pane drills into the sheet.
test('a drilled pane is as tall as its content, its edge toward the trigger pinned', () => {
  const phone = { left: 0, top: 0, width: 412, height: 870 };
  const above = { left: 52, top: 420, width: 224, height: 352, maxHeight: 352, placement: 'above' };
  const { box, drilled } = routePaneLayout(above, phone, { maxHeight: 340, width: 224 }, 600);
  assert.equal(drilled, true);
  // Four delegation modes and the back header: 248px, bottom still on the sheet's.
  const fitted = routeFlyoutFit(box, 248);
  assert.equal(fitted.height, 248);
  assert.equal(fitted.top + fitted.height, 772);
  assert.equal('height' in routePanelStyle(fitted), false, 'the content sets the height');
  // Content past the cap scrolls inside it.
  assert.equal(routeFlyoutFit(box, 2000).height, box.height);
  // Below its trigger, the top stays.
  const below = { ...above, top: 100, placement: 'below' };
  const short = routeFlyoutFit(routePaneLayout(below, phone, { maxHeight: 176 }, 150).box, 110);
  assert.deepEqual([short.top, short.height], [100, 110]);
});

test('a drilled model catalog keeps its full height, so filtering does not move its search field', () => {
  const phone = { left: 0, top: 0, width: 412, height: 870 };
  const sheet = { left: 52, top: 420, width: 224, height: 352, maxHeight: 352, placement: 'above' };
  const { box } = routePaneLayout(sheet, phone, { maxHeight: 360, width: 280, catalog: true }, 600);
  assert.equal(routeFlyoutFit(box, 80), box);
  assert.equal(routePanelStyle(box).height, box.height);
});

test('a drilled model catalog gets the width it asks for, inside the phone screen', () => {
  const phone = { left: 0, top: 0, width: 412, height: 870 };
  const sheet = { left: 52, top: 420, width: 224, height: 352, maxHeight: 352, placement: 'above' };
  const catalog = { maxHeight: 360, width: 280, catalog: true };
  const { box, drilled } = routePaneLayout(sheet, phone, catalog, 600);
  assert.equal(drilled, true);
  assert.deepEqual([box.left, box.width], [52, 280]);
  // Near the right edge it shifts left only as far as the 8px screen inset needs.
  const nearRight = routePaneLayout({ ...sheet, left: 180 }, phone, catalog, 600).box;
  assert.deepEqual([nearRight.left, nearRight.width], [412 - 8 - 280, 280]);
  // A screen narrower than the catalog gives it all the room inside the insets.
  const narrow = { left: 0, top: 0, width: 260, height: 870 };
  const squeezed = routePaneLayout({ ...sheet, left: 8 }, narrow, catalog, 600).box;
  assert.deepEqual([squeezed.left, squeezed.width], [8, 260 - 16]);
  // A sheet lined up with its pill's right edge keeps that edge and grows leftwards.
  const endAligned = routePaneLayout({ ...sheet, left: 150, align: 'end' }, phone, catalog, 600).box;
  assert.deepEqual([endAligned.left + endAligned.width, endAligned.width], [150 + 224, 280]);
  // A pane that does not start at the screen edge keeps the inset from its own right edge.
  const pane = { left: 300, top: 0, width: 300, height: 870 };
  const inPane = routePaneLayout({ ...sheet, left: 360 }, pane, catalog, 600).box;
  assert.deepEqual([inPane.left + inPane.width, inPane.width], [300 + 300 - 8, 280]);
});

test('a measured flyout is shifted up only as far as the bounds require', () => {
  const sheet = { left: 400, top: 500, width: 224, height: 300, maxHeight: 300, placement: 'below' };
  // Placed at its cap first: 360px from a row at 700 would cross the bottom inset.
  const capped = routeFlyoutBox(sheet, 360, viewport, 700, 280, 'right');
  assert.equal(capped.top, 900 - 8 - 360);
  // Its content is only 100px tall: it goes back to its row.
  const fitted = routeFlyoutFit(capped, 100);
  assert.equal(fitted.top, 700);
  assert.equal(fitted.height, 100);
  assert.equal(routeFlyoutFit(fitted, 100), fitted, 'a stable measure is a no-op');
  assert.equal(routeFlyoutFit(capped, 250).top, 900 - 8 - 250);
});

test('composer model flyout: the full list ends at the sheet bottom, a filtered list goes back on its row', () => {
  // The composer sheet opened above its pill (as measured in the dev app).
  const sheet = { left: 463, top: 660, width: 224, height: 152, maxHeight: 152, placement: 'above' };
  // Placed while the sheet still runs its opening morph, the row reads low (760).
  const opened = routeFlyoutBox(sheet, 360, viewport, 760, 280, 'right');
  // First measure re-reads the settled row (664): the full list is bottom-constrained.
  const full = routeFlyoutFit(opened, 360, 664);
  assert.equal(full.height, 360);
  assert.equal(full.top + full.height, 812);
  // Filtered down to 124px: it returns to its row instead of hugging the bottom.
  const filtered = routeFlyoutFit(full, 124, 664);
  assert.equal(filtered.top, 664);
  assert.equal(filtered.height, 124);
  // Even without a fresh row read, the corrected anchor is remembered.
  assert.equal(routeFlyoutFit(full, 124).top, 664);
  // Growing again shifts up only as far as the sheet bottom requires.
  assert.equal(routeFlyoutFit(filtered, 229, 664).top, 812 - 229);
});

test('a flyout opens on the left only when the right side lacks room', () => {
  const sheet = { left: 1100, top: 200, width: 224, height: 200, maxHeight: 200, placement: 'below' };
  const box = routeFlyoutBox(sheet, 360, viewport, 236, 280, 'right', 90);
  assert.equal(box.placement, 'left');
  assert.equal(box.left + box.width, 1100 - 6);
});

test('a sized stack fallback keeps its explicit height', () => {
  const box = { left: 0, top: 0, width: 100, height: 50, maxHeight: 50, placement: 'below' };
  assert.equal(routePanelStyle(box).height, 50);
});

test('a submenu from a low row of a sheet above the pill grows up from the sheet bottom', () => {
  const sheet = { left: 400, top: 560, width: 224, height: 200, maxHeight: 200, placement: 'above' };
  const box = routeFlyoutBox(sheet, 120, viewport, 704, undefined, 'right');
  assert.equal(box.placement, 'right');
  assert.equal(box.top + box.height, sheet.top + sheet.height);
});

test('a submenu from a high row keeps the row top', () => {
  const sheet = { left: 400, top: 560, width: 224, height: 200, maxHeight: 200, placement: 'above' };
  assert.equal(routeFlyoutBox(sheet, 120, viewport, 570, undefined, 'right').top, 570);
});

test('a sheet below its pill keeps the row-top placement down to the viewport edge', () => {
  const sheet = { left: 400, top: 100, width: 224, height: 200, maxHeight: 200, placement: 'below' };
  assert.equal(routeFlyoutBox(sheet, 120, viewport, 250, undefined, 'right').top, 250);
});
