import assert from 'node:assert/strict';
import test from 'node:test';
import { markdownPlainText } from './markdown-plain-text.ts';

const plain = (...lines) => markdownPlainText(lines.join('\n'));
const text = (...lines) => lines.join('\n');

test('a Korean reply loses its marks and keeps its words, lines, table, lists, links and code', async () => {
  assert.equal(
    await plain(
      '## 로그인 화면',
      '',
      '**이메일**과 *비밀번호* 칸을 넣었습니다.',
      '버튼은 ~~회색~~ `파란색`입니다.',
      '',
      '| 항목 | 상태 |',
      '| --- | :-: |',
      '| **이메일** 칸 | 완료 |',
      '| 비밀번호<br>찾기 | [문서](https://example.com/guide) |',
      '',
      '- 첫 번째',
      '  - 안쪽 항목',
      '- 두 번째',
      '',
      '3. 셋',
      '4. 넷',
      '',
      '> 확인이 필요합니다.',
      '',
      '---',
      '',
      '```ts',
      'const 이름 = "a_b*c";',
      '',
      '  return 이름; // # 주석',
      '```'
    ),
    text(
      '로그인 화면',
      '',
      '이메일과 비밀번호 칸을 넣었습니다.',
      '버튼은 회색 파란색입니다.',
      '',
      '항목\t상태',
      '이메일 칸\t완료',
      '비밀번호 찾기\t문서 (https://example.com/guide)',
      '',
      '• 첫 번째',
      '  • 안쪽 항목',
      '• 두 번째',
      '',
      '3. 셋',
      '4. 넷',
      '',
      '확인이 필요합니다.',
      '',
      'const 이름 = "a_b*c";',
      '',
      '  return 이름; // # 주석'
    )
  );
});

test('an address follows a link or image only where the text is not that address, its Korean letters as written', async () => {
  assert.equal(
    await plain('[위키](https://ko.wikipedia.org/wiki/서울%20시) https://example.com/a www.example.com a@example.com'),
    '위키 (https://ko.wikipedia.org/wiki/서울%20시) https://example.com/a www.example.com a@example.com'
  );
  assert.equal(
    await plain('[app.ts](src/app.ts), `src/app.ts:12`, src/main.ts'),
    'app.ts (src/app.ts), src/app.ts:12, src/main.ts'
  );
  assert.equal(
    await plain('![구조](docs/구조.png) ![](https://example.com/a.png)'),
    '구조 (docs/구조.png) https://example.com/a.png'
  );
});

test('an item keeps its paragraphs, code and tasks under its own bullet or number', async () => {
  assert.equal(
    await plain('1. 설치', '', '   ```sh', '   npm test', '', '   npm run dev', '   ```', '', '2. 실행'),
    text('1. 설치', '', '   npm test', '', '   npm run dev', '', '2. 실행')
  );
  assert.equal(await plain('- [x] 끝난 일', '- [ ] 남은 일'), text('☑ 끝난 일', '☐ 남은 일'));
});

test('escapes, comments, hard breaks, notes and math leave no mark of their own', async () => {
  assert.equal(await plain('a \\* b &amp; c  ', '다음 줄<!-- 숨김 -->'), text('a * b & c', '다음 줄'));
  assert.equal(await plain('사실[^1]입니다.', '', '[^1]: 출처'), text('사실[1]입니다.', '', '1. 출처'));
  assert.equal(await plain('$$x^2$$ 값'), 'x^2 값');
});

test('typeset blocks stand apart as other blocks do, those KaTeX cannot read too', async () => {
  const block = (tex) => ['$$', tex, '$$', ''];
  assert.equal(await plain('앞', '', ...block('a'), ...block('b'), '뒤'), text('앞', '', 'a', '', 'b', '', '뒤'));
  assert.equal(await plain(...block('\\frac{a'), ...block('\\frac{b')), text('\\frac{a', '', '\\frac{b'));
  assert.equal(await plain('- 항목', '  $$', '  a', '  $$', '- 다음'), text('• 항목', '  a', '• 다음'));
});
