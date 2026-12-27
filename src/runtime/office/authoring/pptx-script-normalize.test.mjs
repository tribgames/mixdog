import test from 'node:test';
import assert from 'node:assert/strict';
import {
  mergeAccentSeries,
  orderChartChildren,
  orderPresentationLists,
  pruneUndeclaredAxisIds,
  uniqueShapeIds,
} from './pptx-script-normalize.mjs';

// pptxgenjs numbers a table frame as its ordinal times the slide number plus one: the first table on slide 5 took
// id 6 beside a text box that was id 6 too, and a batch naming shape 6 could not tell the two apart.
test('an authored slide gives every drawing object an id of its own', () => {
  const object = (tag, id) => `<p:${tag}><p:nv><p:cNvPr id="${id}" name="${tag}${id}"/></p:nv></p:${tag}>`;
  const xml = `<p:spTree>${object('sp', 1)}${object('sp', 2)}${object('graphicFrame', 6)}${object('sp', 5)}${object('sp', 6)}${object('sp', 25)}</p:spTree>`;
  const { xml: out, changed } = uniqueShapeIds(xml);
  assert.equal(changed, 1);
  assert.deepEqual(
    [...out.matchAll(/id="(\d+)"/g)].map((match) => Number(match[1])),
    [1, 2, 6, 5, 26, 25],
    'the table keeps its id; the later text box takes the next free one'
  );
  assert.equal(uniqueShapeIds(out).changed, 0, 'idempotent');
});

test('a 2D chart group keeps only the axis ids its plot area declares', () => {
  const xml =
    '<c:plotArea><c:barChart><c:barDir val="col"/><c:gapWidth val="80"/>' +
    '<c:axId val="11"/><c:axId val="22"/><c:axId val="33"/></c:barChart>' +
    '<c:catAx><c:axId val="11"/><c:crossAx val="22"/></c:catAx><c:valAx><c:axId val="22"/><c:crossAx val="11"/></c:valAx></c:plotArea>';
  const pruned = pruneUndeclaredAxisIds(xml);
  assert.equal(pruned.changed, true);
  assert.equal((pruned.xml.match(/<c:axId val="33"\/>/g) || []).length, 0);
  assert.equal((pruned.xml.match(/<c:axId val="\d+"\/>/g) || []).length, 4, 'two in the group, one per axis');
  assert.equal(pruneUndeclaredAxisIds(pruned.xml).changed, false);
  // A pie has no axes at all and is left as written.
  assert.equal(pruneUndeclaredAxisIds('<c:plotArea><c:pieChart/></c:plotArea>').changed, false);
});

test('the notes master list moves ahead of the slide list, and only when it follows it', () => {
  const written =
    '<p:presentation><p:sldMasterIdLst><p:sldMasterId id="1"/></p:sldMasterIdLst><p:sldIdLst><p:sldId id="256"/></p:sldIdLst>' +
    '<p:notesMasterIdLst><p:notesMasterId r:id="rId3"/></p:notesMasterIdLst><p:sldSz cx="1" cy="1"/></p:presentation>';
  const ordered = orderPresentationLists(written);
  assert.equal(ordered.changed, true);
  assert.ok(ordered.xml.indexOf('<p:notesMasterIdLst>') < ordered.xml.indexOf('<p:sldIdLst>'));
  assert.ok(ordered.xml.indexOf('</p:sldMasterIdLst>') < ordered.xml.indexOf('<p:notesMasterIdLst>'));
  assert.equal(orderPresentationLists(ordered.xml).changed, false);
});

test('chart children are put in schema order: axis tail, series points, chart-level flags', () => {
  const xml =
    '<c:barChart><c:barDir val="col"/><c:ser><c:idx val="0"/><c:order val="0"/><c:dLbls><c:showVal val="1"/></c:dLbls><c:dPt><c:idx val="2"/></c:dPt><c:cat/><c:val/></c:ser><c:varyColors val="0"/><c:gapWidth val="60"/><c:axId val="1"/></c:barChart>' +
    '<c:catAx><c:axId val="1"/><c:tickLblSkip val="1"/><c:crossAx val="2"/><c:noMultiLvlLbl val="0"/></c:catAx>';
  const ordered = orderChartChildren(xml);
  assert.equal(ordered.changed, true);
  assert.match(ordered.xml, /<c:barDir val="col"\/><c:varyColors val="0"\/><c:ser>/);
  assert.match(ordered.xml, /<c:order val="0"\/><c:dPt><c:idx val="2"\/><\/c:dPt><c:dLbls>/);
  assert.match(ordered.xml, /<c:crossAx val="2"\/><c:tickLblSkip val="1"\/><c:noMultiLvlLbl/);
  assert.equal(orderChartChildren(ordered.xml).changed, false);
  const line = orderChartChildren(
    '<c:lineChart><c:varyColors val="0"/><c:ser><c:idx val="0"/></c:ser><c:marker val="1"/><c:axId val="1"/></c:lineChart>'
  );
  assert.match(line.xml, /^<c:lineChart><c:grouping val="standard"\/><c:varyColors val="0"\/><c:ser>/);
});

test('replacement patterns in a series name are written literally when the accent series merge', () => {
  const ser = (name, values, color) =>
    `<c:ser><c:idx val="0"/><c:tx><c:strRef><c:f>x</c:f><c:strCache><c:pt idx="0"><c:v>${name}</c:v></c:pt></c:strCache></c:strRef></c:tx><c:spPr><a:solidFill><a:srgbClr val="${color}"/></a:solidFill></c:spPr><c:invertIfNegative val="0"/><c:val><c:numRef><c:numCache>${values.map((v, i) => `<c:pt idx="${i}"><c:v>${v}</c:v></c:pt>`).join('')}</c:numCache></c:numRef></c:val></c:ser>`;
  const xml = `<c:barChart><c:barDir val="col"/><c:grouping val="stacked"/>${ser('A$&B', [12, 18, 0], 'E7EBEE')}${ser('A$&B ·', [0, 0, 31], 'B81E38')}<c:overlap val="100"/></c:barChart>`;
  const merged = mergeAccentSeries(xml);
  assert.equal(merged.changed, true);
  assert.equal((merged.xml.match(/A\$&B/g) || []).length, 1);
  assert.equal((merged.xml.match(/<c:ser>/g) || []).length, 1);
});
