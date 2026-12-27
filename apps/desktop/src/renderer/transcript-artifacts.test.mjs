import test from 'node:test';
import assert from 'node:assert/strict';
import { transcriptArtifacts } from './transcript-artifacts.ts';

const media = (result, args = { action: 'generate', kind: 'image' }) => ({ kind: 'tool', name: 'media', args, result });
const office = (path, extra = {}) => ({
  kind: 'tool',
  name: 'office',
  args: { action: 'create' },
  result: { ok: true, artifacts: [{ path, operation: 'create' }], ...extra },
});

test('completed media and Office outputs become deduplicated artifacts, including aggregate envelopes', () => {
  const image = media({ ok: true, assetId: 'image-a', output: 'C:/work/a.png' });
  const document = office('C:/work/report.docx');
  const items = [
    image,
    { ...image, result: { content: [{ type: 'text', text: JSON.stringify(image.result) }] } },
    {
      aggregate: true,
      toolMembers: [
        media({ ok: true, status: 'done', kind: 'video', assetId: 'video-b' }, { action: 'status' }),
        document,
      ],
    },
    media({ ok: true, assetId: 'speech-c', output: 'C:/work/speech.mp3' }, { action: 'generate', kind: 'audio' }),
    office('C:/work/form.hwp'),
    office('C:/work/form.hwpx'),
  ];
  assert.deepEqual(
    transcriptArtifacts(items).map(({ kind, name }) => ({ kind, name })),
    [
      { kind: 'image', name: 'a.png' },
      { kind: 'video', name: 'video-b' },
      { kind: 'document', name: 'report.docx' },
      { kind: 'audio', name: 'speech.mp3' },
      { kind: 'document', name: 'form.hwp' },
      { kind: 'document', name: 'form.hwpx' },
    ]
  );
  assert.deepEqual(transcriptArtifacts(JSON.parse(JSON.stringify(items))), transcriptArtifacts(items));
});
