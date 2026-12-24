// A reply as plain text: the app's own parse of its Markdown, written out without the marks.
import type { MarkdownAstRoot } from './markdown-ast';
import { LOCAL_IMAGE_TAG, PATH_LINK_CLASS } from './markdown-plugins';
import { decodePath, isLocalMarkdownLink } from './markdown-url';
import { parseEntryMarkdownAstNow, parseStreamingMarkdownAst } from './markdown-worker-client';

type AstNode = MarkdownAstRoot['children'][number];

const childrenOf = (node: AstNode): AstNode[] => node.children ?? [];

function hasClass(node: AstNode, name: string): boolean {
  const names = node.properties?.className;
  return Array.isArray(names) && names.includes(name);
}

/** An address as it was written: the parse percent-encodes the letters a URL cannot hold. */
function writtenAddress(href: string): string {
  if (isLocalMarkdownLink(href)) return decodePath(href);
  return href.replace(/(?:%[89a-f][\da-f])+/gi, (letters) => decodePath(letters));
}

/** A link's or image's text, its address after it unless the text already is that address. */
function withAddress(text: string, href: unknown): string {
  const address = writtenAddress(String(href ?? ''));
  // The parse gives a bare `www.` or mail address its scheme.
  if (!address || [text, `http://${text}`, `mailto:${text}`].includes(address)) return text;
  return text ? `${text} (${address})` : address;
}

function lineText(nodes: readonly AstNode[]): string {
  return nodes.map(inlineText).join('');
}

function inlineText(node: AstNode): string {
  if (node.type === 'text') return node.value ?? '';
  const properties = node.properties ?? {};
  switch (node.tagName) {
    case 'input':
      return properties.checked ? '☑' : '☐';
    case 'img':
      return withAddress(String(properties.alt ?? ''), properties.src);
    case LOCAL_IMAGE_TAG:
      return withAddress(String(properties.alt ?? ''), properties.dataSrc);
    // Typeset math holds its TeX source beside two drawings of it.
    case 'semantics':
      return lineText(childrenOf(node).filter((child) => child.tagName === 'annotation'));
  }
  if (hasClass(node, 'katex-html') || 'dataFootnoteBackref' in properties) return '';
  const text = lineText(childrenOf(node));
  if ('dataFootnoteRef' in properties) return `[${text}]`;
  return node.tagName === 'a' && !hasClass(node, PATH_LINK_CLASS) ? withAddress(text, properties.href) : text;
}

function listText(list: AstNode): string {
  const items = childrenOf(list).filter((child) => child.tagName === 'li');
  // A list written with blank lines between its items holds paragraphs.
  const gap = items.some((item) => childrenOf(item).some((child) => child.tagName === 'p')) ? '\n\n' : '\n';
  const first = Number(list.properties?.start ?? 1);
  return items
    .map((item, index) => {
      const bullet = hasClass(item, 'task-list-item') ? '' : '• ';
      const marker = list.tagName === 'ol' ? `${first + index}. ` : bullet;
      const indent = ' '.repeat(marker.length || 2);
      return marker + blocksText(childrenOf(item), gap).replace(/\n(?!\n|$)/g, `\n${indent}`);
    })
    .join(gap);
}

/** A row a line, its cells apart by tabs: what copying a drawn table gives. */
function tableText(table: AstNode): string {
  return childrenOf(table)
    .flatMap(childrenOf)
    .filter((row) => row.tagName === 'tr')
    .map((row) =>
      childrenOf(row)
        .filter((cell) => cell.type === 'element')
        .map((cell) => inlineText(cell).replace(/\s*\n\s*/g, ' '))
        .join('\t')
    )
    .join('\n');
}

/** A block's text; null for what runs inside a line. */
function blockText(node: AstNode): string | null {
  switch (node.tagName) {
    case 'p':
    case 'h1':
    case 'h2':
    case 'h3':
    case 'h4':
    case 'h5':
    case 'h6':
      return hasClass(node, 'sr-only') ? '' : lineText(childrenOf(node)).trimEnd();
    case 'pre':
      return lineText(childrenOf(node));
    case 'blockquote':
    case 'section':
      return blocksText(childrenOf(node), '\n\n');
    case 'ul':
    case 'ol':
      return listText(node);
    case 'table':
      return tableText(node);
    case 'hr':
      return '';
    default:
      return null;
  }
}

function blocksText(nodes: readonly AstNode[], gap: string): string {
  const parts: string[] = [];
  let line = '';
  const endLine = () => {
    parts.push(line.trim());
    line = '';
  };
  for (const node of nodes) {
    // The parse writes this text between blocks: typeset math and raw HTML have no tag that tells them from a line.
    if (node.type === 'text' && node.value === '\n') {
      endLine();
      continue;
    }
    const block = blockText(node);
    if (block === null) {
      line += inlineText(node);
      continue;
    }
    endLine();
    parts.push(block);
  }
  endLine();
  return parts.filter(Boolean).join(gap);
}

export async function markdownPlainText(markdown: string): Promise<string> {
  // Parsed in the press itself where the page can: a browser may refuse a copy that comes long after it.
  const root = parseEntryMarkdownAstNow(markdown) ?? (await parseStreamingMarkdownAst(markdown));
  return blocksText(root.children, '\n\n');
}
