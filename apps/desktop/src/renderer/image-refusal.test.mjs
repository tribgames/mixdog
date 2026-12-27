import assert from 'node:assert/strict';
import test from 'node:test';
import { continueWithoutRequest, imageRefusalOf, replaceRequest, undoRequest } from './image-refusal';

const refusal = {
  blockers: [
    { messageId: 'row-7', part: 2, name: 'scan.heic', message: 'Nothing…', actions: ['replace', 'continueWithout'] },
    { messageId: 'row-9', part: 0, name: '', message: 'Another…', actions: ['replace', 'continueWithout'] },
  ],
  newContextOffered: true,
  message: 'Nothing was sent. …',
};

test('each fix is the request the core method takes, naming the images by message and position', () => {
  const read = imageRefusalOf({ imageRefusal: refusal });
  assert.deepEqual(continueWithoutRequest(read.blockers), {
    type: 'continueWithout',
    images: [
      { messageId: 'row-7', part: 2 },
      { messageId: 'row-9', part: 0 },
    ],
  });
  assert.deepEqual(undoRequest([read.blockers[1]]), { type: 'undo', images: [{ messageId: 'row-9', part: 0 }] });
  assert.deepEqual(replaceRequest(read.blockers[0], 'AAAA', 'new.png'), {
    type: 'replace',
    image: { messageId: 'row-7', part: 2 },
    data: 'AAAA',
    name: 'new.png',
  });
});
