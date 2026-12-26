import test from 'node:test';
import { auditGlyphBackdrop, auditLooks, auditOtherLooks } from './theme-contrast-audit.mjs';

test('every text the app draws holds 4.5:1 on the pixels it is drawn on, in the built-in look and a fitted theme', auditLooks);

test('every text of the page at rest holds 4.5:1 on the colours under it, in every other look', auditOtherLooks);

test('glyphs drawn over a backdrop they vanish into read at that backdrop, not the box around it', auditGlyphBackdrop);