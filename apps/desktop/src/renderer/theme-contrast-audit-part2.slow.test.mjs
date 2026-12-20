import test from 'node:test';
import { auditLooksOf } from './theme-contrast-audit.mjs';

test('every text the app draws holds 4.5:1 on what it is drawn on, in every look (part 2)', (t) =>
  auditLooksOf(t, import.meta.url));
