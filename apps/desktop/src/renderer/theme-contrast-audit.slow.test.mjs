import test from 'node:test';
import { auditGlyphBackdrop, auditLooksOf } from './theme-contrast-audit.mjs';

test('every text the app draws holds 4.5:1 on what it is drawn on, in every look (part 1)', (t) =>
  auditLooksOf(t, import.meta.url));

test('glyphs drawn over a backdrop they vanish into read at that backdrop, not the box around it', auditGlyphBackdrop);
