import assert from 'node:assert/strict';
import test from 'node:test';
import { SOURCES, compare, official, requestsOf, setAside } from './price-check.mjs';

const XAI = `
| Model | Context | Input / 1M tokens | Cached input / 1M tokens | Output / 1M tokens |
| --- | --- | --- | --- | --- |
| grok-9 | 1M | $2.00 | $0.50 | $6.00 |

| Tool | Tool Name | Description | Cost / 1k Calls |
| --- | --- | --- | --- |
| Web Search | \`web_search\` | Search the internet | $5 |

Priority requests are billed at a **2x** premium over standard rates.

## Grok 9 Fast pricing (Grok Build only)

| Prompt tokens | Input | Cached input | Output |
|---|---|---|---|
| \\< 200k | $4.00 / 1M | $1.00 / 1M | $12.00 / 1M |
`;
const pages = (xai) => async (url) => {
  if (url === SOURCES.find((source) => source.vendor === 'xAI').url) return xai;
  throw new Error('offline');
};
const answered = (stated, fee) =>
  stated.flatMap((each) =>
    requestsOf(each, 0).map(({ requestServiceTier: tier }) => {
      const factor = tier || each.model.endsWith('-fast') ? 2 : 1;
      return {
        inputCostPerM: 2 * factor,
        outputCostPerM: 6 * factor,
        cacheReadCostPerM: 0.5 * factor,
        webSearchCostPerCall: fee,
      };
    })
  );

test('a wrong fee is found, and a noted one is reported again after its end date', async () => {
  const { stated } = await official(pages(XAI), '2026-12-27');
  assert.deepEqual(compare(stated, answered(stated, 0.005)).differences, []);

  const { differences } = compare(stated, answered(stated, 0.01));
  const { source, ...row } = differences[0];
  assert.equal(differences.length, 1);
  assert.deepEqual(row, { model: 'xai/grok-9', terms: '', field: 'webSearchCostPerCall', ours: 0.01, official: 0.005 });
  const known = [{ ...row, reason: 'a promotion', until: '2026-12-31' }];
  assert.deepEqual(
    [setAside(differences, known, '2026-12-31').open.length, setAside(differences, known, '2027-01-01').open.length],
    [0, 1]
  );
});

test('a page that changed its form, or that did not answer, is unread and states nothing', async () => {
  for (const changed of [XAI.replace('| $2.00 |', '| from $2.00 |'), XAI.replace('Cost / 1k Calls', 'Cost')]) {
    const { stated, unreadPages } = await official(pages(changed), '2026-12-27');
    assert.deepEqual(stated, []);
    assert.deepEqual(unreadPages.map((page) => page.vendor).sort(), SOURCES.map((source) => source.vendor).sort());
  }
});
