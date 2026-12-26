import { ArrowDown, ChevronDown } from 'lucide-react';
import {
  type CSSProperties,
  Fragment,
  type ReactNode,
  type Ref,
  type RefObject,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
} from 'react';

import { emptyStateHost } from '../empty-state-host';
import { useMediaBand } from '../use-responsive-shell-bands';
import { classes } from './classes';
import './table.css';

/** From here down a table shows two lines a row: the name with one figure, the rest under the name. */
export const PHONE_TABLE_QUERY = '(max-width: 680px)';

interface ColumnBase<R, K extends string> {
  id: K;
  /** The head's word. Never empty: a column of icon buttons keeps it `quiet`. */
  label: string;
  /** What the head means, on hover. */
  hint?: string;
  /** On hover over the cell. */
  title?(row: R): string | undefined;
  /** Among the first to go: left out from 900 px down. */
  fold?: boolean;
}

interface ToldColumn<R> {
  /** Its head sorts by it. */
  sort?: boolean;
  /** Its words in a phone's second line: the value with its label when left out, false for none. */
  under?: ((row: R) => ReactNode) | false;
}

/** A column says what it holds, and that alone decides its side, its width and its head's place. */
export type TableColumn<R, K extends string = string> = ColumnBase<R, K> &
  (
    | { kind: 'rank'; value(row: R): string | number }
    | ({
        /** What the row is, exactly one a table. It takes the room the others leave and is cut short first. */
        kind: 'name';
        value(row: R): ReactNode;
        /** Before the name; the head stands over the name. */
        icon?(row: R): ReactNode;
        /** Behind the name, never cut. */
        tag?(row: R): ReactNode;
        /** A second line. */
        sub?(row: R): ReactNode;
        /** Makes the name a button: `expanded` for a row that folds the ones under it. */
        press?(row: R): { run(): void; expanded?: boolean } | undefined;
        /** "24%" when left out. */
        width?: string;
      } & Pick<ToldColumn<R>, 'sort'>)
    | ({
        kind: 'text';
        value(row: R): ReactNode;
        sub?(row: R): ReactNode;
        /** As wide as its longest words when left out; with it they are cut short. */
        width?: string;
      } & ToldColumn<R>)
    | ({
        kind: 'figure';
        value(row: R): string | number;
        /** Heavier in a `heading` row: the figures read first. */
        strong?: boolean;
      } & ToldColumn<R>)
    | ({
        /** A bar and its figure. An empty figure leaves the bar out. */
        kind: 'share';
        value(row: R): string;
        /** 0 to 100, or several drawn over one another, the longest first. */
        parts(row: R): number | readonly number[];
        /** A colour of its own. */
        ink?(row: R): string | undefined;
        width?: string;
      } & ToldColumn<R>)
    | ({ kind: 'status'; value(row: R): string; tone?(row: R): 'ok' | 'warn' | 'bad' | undefined } & ToldColumn<R>)
    | {
        /** The buttons at the row's end; put it last. */
        kind: 'action';
        value(row: R): ReactNode;
        /** Icon buttons alone: the head is only read out. */
        quiet?: boolean;
        /** On a phone below the name instead of at the row's end. */
        under?: boolean;
      }
  );

export interface TableSort<K extends string = string> {
  id: K;
  /** The smallest first. */
  up?: boolean;
}

type Told<R, K extends string> = Extract<TableColumn<R, K>, { kind: 'text' | 'figure' | 'share' | 'status' }>;
type Named<R, K extends string> = Extract<TableColumn<R, K>, { kind: 'name' }>;

const isTold = <R, K extends string>(column: TableColumn<R, K>): column is Told<R, K> =>
  column.kind === 'text' || column.kind === 'figure' || column.kind === 'share' || column.kind === 'status';

/** A phone's one figure stands as a figure, its bar below the name. */
const placeOf = (kind: TableColumn<never>['kind'], phone: boolean) => (phone && kind === 'share' ? 'figure' : kind);

function Head<R, K extends string>({
  column,
  phone,
  held,
  sort,
  onSort,
}: {
  column: TableColumn<R, K>;
  phone: boolean;
  /** The table above gives the width. */
  held: boolean;
  sort?: TableSort<K>;
  onSort?(sort: TableSort<K>): void;
}) {
  const sorted = sort?.id === column.id;
  const words = (
    <>
      {column.label}
      <ArrowDown size={12} aria-hidden="true" />
    </>
  );
  let label: ReactNode = column.label;
  if (column.kind === 'action' && column.quiet) label = <span className="sr-only">{column.label}</span>;
  else if (onSort && 'sort' in column && column.sort) {
    const up = sorted ? !sort.up : column.kind === 'name' || column.kind === 'text';
    label = (
      <button type="button" className="mx-table-sort" onClick={() => onSort({ id: column.id, up })}>
        {words}
      </button>
    );
  } else if (sorted) label = <span className="mx-table-sort">{words}</span>;
  let order: 'ascending' | 'descending' | undefined;
  if (sorted) order = sort.up ? 'ascending' : 'descending';
  return (
    <th
      scope="col"
      data-kind={placeOf(column.kind, phone)}
      data-lead={column.kind === 'name' && column.icon ? '' : undefined}
      data-fold={column.fold ? '' : undefined}
      aria-sort={order}
      title={column.hint}
      style={!phone && !held && 'width' in column && column.width ? { width: column.width } : undefined}
    >
      {label}
    </th>
  );
}

function Bar({ parts, ink }: { parts: number | readonly number[]; ink?: string }) {
  const drawn = typeof parts === 'number' ? [parts] : parts;
  return (
    <i className="mx-table-bar" style={ink ? ({ '--ink': ink } as CSSProperties) : undefined} aria-hidden="true">
      {drawn.map((part, index) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: the parts of one bar keep their order
        <b key={index} data-behind={index < drawn.length - 1 ? '' : undefined} style={{ width: `${part}%` }} />
      ))}
    </i>
  );
}

/** A name with its icon, its tag and, for a phone, what the other columns say. */
function Name<R, K extends string>({
  column,
  row,
  under,
}: {
  column: Named<R, K>;
  row: R;
  /** A phone's: the bar, the words and the buttons below the name. */
  under?: { bar?: ReactNode; words: ReactNode[]; actions: ReactNode[] };
}) {
  const press = column.press?.(row);
  const folds = press?.expanded !== undefined;
  const words = [column.sub?.(row), ...(under?.words ?? [])].filter(Boolean);
  const line = (
    <>
      {column.icon && <span className="mx-table-icon">{column.icon(row)}</span>}
      <span className="mx-table-word">{column.value(row)}</span>
      {folds && <ChevronDown className="mx-table-chevron" size={12} aria-hidden="true" />}
      {column.tag?.(row)}
    </>
  );
  return (
    <>
      {press ? (
        <button
          type="button"
          className={classes('mx-table-name', !folds && 'is-link')}
          aria-expanded={press.expanded}
          onClick={press.run}
        >
          {line}
        </button>
      ) : (
        <span className="mx-table-name">{line}</span>
      )}
      {(words.length > 0 || under?.bar) && (
        <span className="mx-table-under" data-lead={column.icon ? '' : undefined}>
          {under?.bar}
          {words.length > 0 && (
            <small className="mx-table-sub">
              {words.map((word, index) => (
                // biome-ignore lint/suspicious/noArrayIndexKey: the columns keep their order
                <Fragment key={index}>
                  {index > 0 && ' · '}
                  {word}
                </Fragment>
              ))}
            </small>
          )}
        </span>
      )}
      {under?.actions.map((action, index) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: the columns keep their order
        <span key={index} className="mx-table-under" data-lead={column.icon ? '' : undefined}>
          {action}
        </span>
      ))}
    </>
  );
}

function told<R, K extends string>(column: Told<R, K>, row: R): ReactNode {
  if (column.kind !== 'status') return column.value(row);
  return <span data-tone={column.tone?.(row) ?? 'plain'}>{column.value(row)}</span>;
}

/** One column of a row in the second line under the name. */
function toldUnder<R, K extends string>(column: Told<R, K>, row: R): ReactNode {
  if (column.fold || column.under === false) return null;
  if (column.under) return column.under(row);
  const value = column.value(row);
  if (value === '' || value === null || value === undefined) return null;
  return column.kind === 'text' || column.kind === 'status' ? told(column, row) : `${column.label} ${value}`;
}

function Cell<R, K extends string>({
  column,
  row,
  under,
}: {
  column: TableColumn<R, K>;
  row: R;
  under?: Parameters<typeof Name<R, K>>[0]['under'];
}) {
  const place = {
    'data-kind': placeOf(column.kind, Boolean(under)),
    'data-fold': column.fold ? '' : undefined,
    title: column.title?.(row),
  };
  if (column.kind === 'name') {
    return (
      <th {...place} scope="row">
        <Name column={column} row={row} under={under} />
      </th>
    );
  }
  if (column.kind === 'share' && !under) {
    const value = column.value(row);
    return (
      <td {...place}>
        {value && (
          <span className="mx-table-share">
            <Bar parts={column.parts(row)} ink={column.ink?.(row)} />
            <span>{value}</span>
          </span>
        )}
      </td>
    );
  }
  const sub = column.kind === 'text' ? column.sub?.(row) : undefined;
  return (
    <td
      {...place}
      data-cut={column.kind === 'text' && column.width ? '' : undefined}
      data-strong={column.kind === 'figure' && column.strong ? '' : undefined}
    >
      {isTold(column) ? told(column, row) : column.value(row)}
      {sub && <small className="mx-table-sub">{sub}</small>}
    </td>
  );
}

/** The figure that stays a column on a phone. */
function phoneFigure<R, K extends string>(columns: ReadonlyArray<TableColumn<R, K>>, id?: K) {
  const figures = columns.filter(isTold);
  return (
    figures.find((column) => column.id === id) ??
    figures.findLast((column) => column.kind === 'figure' || column.kind === 'share')
  );
}

/** Holds the heads on the edges of the table above, which sizes its columns by what they hold. */
function useColumnsOf(
  table: RefObject<HTMLTableElement | null>,
  above: RefObject<HTMLTableElement | null> | undefined,
  phone: boolean
) {
  useLayoutEffect(() => {
    const [from, to] = [above?.current?.tHead?.rows[0], table.current?.tHead?.rows[0]];
    if (phone || !from || !to) return undefined;
    const heads = [...from.cells];
    const cells = [...to.cells];
    const align = () => {
      heads.forEach((head, index) => {
        cells[index]?.style.setProperty('--held', `${head.getBoundingClientRect().width}px`);
      });
    };
    align();
    const observer = typeof ResizeObserver === 'undefined' ? undefined : new ResizeObserver(align);
    for (const head of heads) observer?.observe(head);
    return () => {
      observer?.disconnect();
      for (const cell of cells) cell.style.removeProperty('--held');
    };
  }, [table, above, phone]);
}

/** THE list with heads. Its columns say what they hold (`TableColumn`), never where it stands: a head cannot part from its
 *  cells. The rows come in the order they are shown; the table only tells which head was pressed. */
export function Table<R, K extends string = string>({
  label,
  columns,
  rows,
  rowKey,
  heading,
  current,
  rowData,
  sort,
  onSort,
  main,
  above,
  loading = false,
  busy = false,
  empty,
  footer,
  ref,
}: {
  /** What the list is, for a screen reader. */
  label: string;
  columns: ReadonlyArray<TableColumn<R, K>>;
  rows: readonly R[];
  rowKey(row: R): string;
  /** A row over the ones it sums up. */
  heading?(row: R): boolean;
  /** The row in use, in the accent. */
  current?(row: R): boolean;
  /** `data-…` attributes of a row. */
  rowData?(row: R): Record<`data-${string}`, string | undefined>;
  sort?: TableSort<K>;
  /** Left out, the order is fixed and the sorted head only shows its mark. */
  onSort?(sort: TableSort<K>): void;
  /** The figure that stays a column on a phone while nothing is sorted; the last one when left out. */
  main?: K;
  /** A table right above with the same columns: these stand under them. */
  above?: RefObject<HTMLTableElement | null>;
  /** The first rows are on their way. */
  loading?: boolean;
  /** Other rows are on their way; these still show. */
  busy?: boolean;
  /** Said where there are no rows. */
  empty?: ReactNode;
  /** Below the rows, in the card: its pages. */
  footer?: ReactNode;
  ref?: Ref<HTMLTableElement>;
}) {
  const table = useRef<HTMLTableElement>(null);
  useImperativeHandle(ref, () => table.current as HTMLTableElement, []);
  const phone = useMediaBand(PHONE_TABLE_QUERY);
  const held = Boolean(above) && !phone;
  useColumnsOf(table, above, phone);
  const figure = phone ? phoneFigure(columns, sort?.id ?? main) : undefined;
  const shown = phone
    ? columns.filter(
        (column) =>
          column.kind === 'rank' ||
          column.kind === 'name' ||
          column === figure ||
          (column.kind === 'action' && !column.under)
      )
    : columns;
  const rest = columns.filter((column) => !shown.includes(column));
  const under = (row: R) =>
    phone
      ? {
          bar: figure?.kind === 'share' && figure.value(row) !== '' && (
            <Bar parts={figure.parts(row)} ink={figure.ink?.(row)} />
          ),
          words: rest.filter(isTold).map((column) => toldUnder(column, row)),
          actions: rest.flatMap((column) => (column.kind === 'action' ? [column.value(row)] : [])),
        }
      : undefined;
  return (
    <div className="mx-table-card" aria-busy={loading || busy || undefined}>
      <table
        ref={table}
        className={classes('mx-table', held && 'is-held')}
        data-phone={phone ? '' : undefined}
        aria-label={label}
        inert={loading || undefined}
      >
        <thead>
          <tr>
            {shown.map((column) => (
              <Head key={column.id} column={column} phone={phone} held={held} sort={sort} onSort={onSort} />
            ))}
          </tr>
        </thead>
        <tbody aria-hidden={loading || undefined}>
          {loading &&
            [0, 1, 2].map((row) => (
              <tr key={row}>
                <td colSpan={shown.length}>
                  <span className="usage-skeleton" style={{ width: '35%' }} />
                </td>
              </tr>
            ))}
          {!loading && rows.length === 0 && empty && (
            <tr>
              <td className="mx-table-empty" colSpan={shown.length}>
                <div className="mx-empty-state" ref={emptyStateHost}>
                  {empty}
                </div>
              </td>
            </tr>
          )}
          {!loading &&
            rows.map((row) => (
              <tr
                key={rowKey(row)}
                data-heading={heading?.(row) ? '' : undefined}
                aria-current={current?.(row) || undefined}
                {...rowData?.(row)}
              >
                {shown.map((column) => (
                  <Cell key={column.id} column={column} row={row} under={under(row)} />
                ))}
              </tr>
            ))}
        </tbody>
      </table>
      {footer}
    </div>
  );
}
