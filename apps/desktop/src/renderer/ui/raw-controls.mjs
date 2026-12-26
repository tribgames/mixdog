import ts from 'typescript';

const TAGS = new Set(['input', 'select', 'textarea']);
/** Nothing of these shows: the file chooser opens from a button of the app. */
const UNSEEN = new Set(['file', 'hidden']);
const KINDS = new Set(['checkbox', 'radio', 'range']);

function kindOf(tag, type) {
  if (tag !== 'input') return tag;
  if (UNSEEN.has(type)) return null;
  return KINDS.has(type) ? type : 'input';
}

function typeOf(attributes) {
  for (const attribute of attributes) {
    if (!ts.isJsxAttribute(attribute) || attribute.name.getText() !== 'type') continue;
    const value = attribute.initializer;
    if (value && ts.isStringLiteral(value)) return value.text;
    if (value && ts.isJsxExpression(value) && value.expression && ts.isStringLiteralLike(value.expression)) {
      return value.expression.text;
    }
  }
  return '';
}

/** How many of the browser's own form controls `source` draws, by kind: `input` (any that is typed in), `textarea`,
 *  `select`, `checkbox`, `radio`, `range`. */
export function rawControls(file, source) {
  const found = {};
  if (!/<(?:input|select|textarea)\b|createElement\(\s*['"](?:input|select|textarea)/.test(source)) return found;
  const count = (kind) => {
    if (kind) found[kind] = (found[kind] ?? 0) + 1;
  };
  const visit = (node) => {
    if (ts.isJsxSelfClosingElement(node) || ts.isJsxOpeningElement(node)) {
      const tag = node.tagName.getText();
      if (TAGS.has(tag)) count(kindOf(tag, typeOf(node.attributes.properties)));
    } else if (ts.isCallExpression(node) && /(?:^|\.)createElement$/.test(node.expression.getText())) {
      const [tag] = node.arguments;
      if (tag && ts.isStringLiteralLike(tag) && TAGS.has(tag.text) && !/^document\./.test(node.expression.getText())) {
        count(kindOf(tag.text, ''));
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX));
  return found;
}
