/** Monaco's own text buffer and an editor standing on it. Import this after the test's DOM is installed. */
import { Range } from 'monaco-editor/esm/vs/editor/common/core/range.js';
import { TextModel } from 'monaco-editor/esm/vs/editor/common/model/textModel.js';
import { StandaloneServices } from 'monaco-editor/esm/vs/editor/standalone/browser/standaloneServices.js';
import { IInstantiationService } from 'monaco-editor/esm/vs/platform/instantiation/common/instantiation.js';

/** Monaco's own text buffer. */
export const textModel = (text) =>
  StandaloneServices.get(IInstantiationService).createInstance(
    TextModel,
    text,
    'plaintext',
    TextModel.DEFAULT_CREATION_OPTIONS,
    null
  );

/** An editor on `model`: 20px lines, in a view 200px tall. */
export function editorOn(model, { selections, scrollTop, scrollLeft = 0 }) {
  return {
    selections,
    scroll: { scrollTop, scrollLeft },
    getModel: () => model,
    getSelections() {
      return this.selections;
    },
    setSelections(next) {
      this.selections = next;
    },
    getPosition() {
      return this.selections[0].getPosition();
    },
    getScrollTop() {
      return this.scroll.scrollTop;
    },
    getScrollLeft() {
      return this.scroll.scrollLeft;
    },
    getTopForPosition: (lineNumber) => (lineNumber - 1) * 20,
    getVisibleRanges() {
      const first = Math.ceil(this.scroll.scrollTop / 20) + 1;
      const last = Math.min(first + 9, model.getLineCount());
      return first > last ? [] : [new Range(first, 1, last, model.getLineMaxColumn(last))];
    },
    setScrollPosition(next) {
      this.scroll = { ...this.scroll, ...next };
    },
    focus() {},
  };
}
