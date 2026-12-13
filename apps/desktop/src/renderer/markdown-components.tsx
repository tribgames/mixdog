// One markdown element grammar for both pipelines: the lazy react-markdown
// chunk (MarkdownBody) and the worker AST renderer (MarkdownAstBody) build
// their overrides here so links, tables, and code cards never diverge.
import React, {
  useContext,
  useLayoutEffect,
  useRef,
  useSyncExternalStore,
  type ComponentType,
  type ReactNode,
} from 'react';
import { Play } from 'lucide-react';
import { subscribeUiLanguage, t } from './i18n';
import { markTabStripFades } from './tab-strip-fades';
import { childrenText, MarkdownLink, MarkdownSessionContext } from './MarkdownLink';
import { MarkdownCodeLines } from './markdown-code-lines';
import { LOCAL_IMAGE_TAG } from './markdown-plugins';
import { MarkdownLocalImage } from './markdown-local-image';
import {
  onTerminalCommandAvailabilityChanged,
  requestTerminalCommand,
  terminalCommandRequestsAvailable,
} from './terminal-command-request';

// Code blocks in these languages are shell commands a Run control enters in
// the conversation's terminal.
const SHELL_LANGUAGES = new Set(['bash', 'sh', 'shell', 'zsh', 'powershell', 'pwsh', 'ps1', 'cmd', 'bat']);

function RunInTerminal({ code }: { code: CodeOnUse }) {
  const sessionId = useContext(MarkdownSessionContext);
  const available = useSyncExternalStore(
    onTerminalCommandAvailabilityChanged,
    terminalCommandRequestsAvailable,
    terminalCommandRequestsAvailable
  );
  if (!sessionId || !available) return null;
  return (
    <button
      type="button"
      className="markdown-code-run"
      aria-label={t('Run in terminal')}
      data-tooltip={t('Run in terminal')}
      onClick={() => requestTerminalCommand(sessionId, code.text())}
    >
      <Play size={14} aria-hidden="true" />
    </button>
  );
}

/** A code block's text, read only when a control uses it: `revision` is new whenever the text is (the block's tree
 *  node), `empty` when it has none. */
export interface CodeOnUse {
  revision: unknown;
  empty: boolean;
  text: () => string;
}

/** Whether `children` render any text, read up to the first that does. */
function rendersText(node: ReactNode): boolean {
  if (typeof node === 'string') return node.length > 0;
  if (typeof node === 'number') return true;
  if (Array.isArray(node)) {
    for (const child of node) if (rendersText(child)) return true;
    return false;
  }
  return React.isValidElement(node) && rendersText((node.props as { children?: ReactNode }).children);
}

/** The text `children`, the code of the block whose tree node is `node`, render (a line break ending it left out). */
function codeOnUse(node: unknown, children: ReactNode): CodeOnUse {
  return {
    revision: node ?? children,
    empty: !rendersText(children),
    text: () => childrenText(children).replace(/\n$/, ''),
  };
}

/** A table's cells wrap inside the column; one whose words still do not fit
 *  scrolls sideways inside its frame. Only then is the wrapper a scroll region
 *  (data-overflowing): a scroll container that never scrolled still sent every
 *  wheel over the table through a main-thread hit test. Attributes are written
 *  straight to the DOM, so a resize or a scroll renders nothing. */
function MarkdownTable({
  children,
  'data-md-unit': unit,
  'data-wide': wide,
  'data-narrow': narrow,
}: {
  children?: ReactNode;
  'data-md-unit'?: string;
  /** Six or more columns / under four (markdown-ast markTableColumns). */
  'data-wide'?: boolean;
  'data-narrow'?: boolean;
}) {
  const scroller = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const box = scroller.current;
    const table = box?.firstElementChild;
    if (!box || !table) return undefined;
    const sync = () => {
      const overflowing = box.scrollWidth - box.clientWidth > 1;
      box.toggleAttribute('data-overflowing', overflowing);
      box.toggleAttribute('data-scrollable', overflowing);
      // A table that fits again while focused keeps its focus stop until
      // focus leaves it, so focus never drops to the page.
      const region = overflowing || box === box.ownerDocument.activeElement;
      if (region !== box.hasAttribute('tabindex')) {
        if (region) {
          box.tabIndex = 0;
          box.setAttribute('role', 'region');
          box.setAttribute('aria-label', t('Scrollable table'));
        } else {
          for (const name of ['tabindex', 'role', 'aria-label']) box.removeAttribute(name);
        }
      }
      markTabStripFades(box);
    };
    // The observer's first delivery runs after the frame's layout and before
    // its paint, so the first frame already carries the flag.
    const observer = new ResizeObserver(sync);
    observer.observe(box);
    observer.observe(table);
    const onScroll = () => markTabStripFades(box);
    box.addEventListener('scroll', onScroll, { passive: true });
    box.addEventListener('focusout', sync);
    const stopRelabel = subscribeUiLanguage(() => {
      if (box.hasAttribute('aria-label')) box.setAttribute('aria-label', t('Scrollable table'));
    });
    return () => {
      observer.disconnect();
      box.removeEventListener('scroll', onScroll);
      box.removeEventListener('focusout', sync);
      stopRelabel();
    };
  }, []);
  return (
    <div className="markdown-table-frame" data-md-unit={unit}>
      <div ref={scroller} className="markdown-table">
        <table data-wide={wide ? '' : undefined} data-narrow={narrow ? '' : undefined}>
          {children}
        </table>
      </div>
    </div>
  );
}

// A cell holding Han or Kana is marked `data-cjk` so it wraps between
// characters (22-markdown.css); under `keep-all` such a run is one unbreakable word.
const HAN_OR_KANA = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/;

type MarkdownCellProps = React.ComponentPropsWithoutRef<'td'> & { node?: unknown };

function markdownCell(Tag: 'td' | 'th') {
  return function MarkdownTableCell({ node: _node, children, ...props }: MarkdownCellProps) {
    return (
      <Tag {...props} data-cjk={HAN_OR_KANA.test(childrenText(children)) ? '' : undefined}>
        {children}
      </Tag>
    );
  };
}

const MarkdownTd = markdownCell('td');
const MarkdownTh = markdownCell('th');

export type MarkdownCopyControl = ComponentType<{
  value: string | CodeOnUse;
  label: string;
  className: string;
}>;

type MarkdownComponents = ReturnType<typeof createMarkdownComponents>;

// Component types must be stable: toJsxRuntime runs on every landed parse of a
// live tail, and a fresh `pre`/`table` type per call remounted every code card
// and table wrapper (with its copy control) on each streamed token.
const componentsByCopyControl = new WeakMap<MarkdownCopyControl, MarkdownComponents>();

export function markdownComponents(CopyControl: MarkdownCopyControl): MarkdownComponents {
  let components = componentsByCopyControl.get(CopyControl);
  if (!components) {
    components = createMarkdownComponents(CopyControl);
    componentsByCopyControl.set(CopyControl, components);
  }
  return components;
}

function createMarkdownComponents(CopyControl: MarkdownCopyControl) {
  return {
    a: MarkdownLink,
    [LOCAL_IMAGE_TAG]: MarkdownLocalImage,
    table: MarkdownTable,
    td: MarkdownTd,
    th: MarkdownTh,
    pre({
      children,
      node,
      'data-md-unit': unit,
      'data-md-place': place,
    }: {
      children?: ReactNode;
      /** The block's tree node: a new one shows a new text. */
      node?: unknown;
      'data-md-unit'?: string;
      /** The code block's place in its reply (markdown-block-parking, PLACE_PROP). */
      'data-md-place'?: string;
    }) {
      const child = React.Children.count(children) === 1 ? React.Children.only(children) : null;
      if (!React.isValidElement(child)) {
        return (
          <pre data-scrollable data-md-unit={unit}>
            {children}
          </pre>
        );
      }
      const props = child.props as { className?: string; children?: ReactNode };
      const language = props.className?.match(/language-([^\s]+)/)?.[1] || '';
      const code = codeOnUse(node, props.children);
      return (
        <div className="markdown-code" data-md-unit={unit}>
          {/* No language, no label — a bare "code" caption named nothing. */}
          <header>
            <span>{language}</span>
            <span className="markdown-code-actions">
              {SHELL_LANGUAGES.has(language.toLowerCase()) && <RunInTerminal code={code} />}
              <CopyControl value={code} label="Copy code" className="markdown-code-copy" />
            </span>
          </header>
          <pre data-scrollable>
            <MarkdownCodeLines place={place} className={props.className}>
              {props.children}
            </MarkdownCodeLines>
          </pre>
        </div>
      );
    },
  };
}
