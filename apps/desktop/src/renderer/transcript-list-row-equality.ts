import { Fragment, isValidElement, memo } from 'react';
import { HeightSeat } from './transcript-height-motion';

type Props = Readonly<Record<string, unknown>>;

const MEMO = (memo(() => null) as unknown as { $$typeof: symbol }).$$typeof;

const drawnFromProps = new Set<unknown>([Fragment, HeightSeat]);

/** Says of components rows are made of that what they draw follows from their props and from what they hear themselves
 *  (contexts, stores, state), with no work in an effect of every commit: drawn again with the same props they change
 *  nothing. A `memo` component says so itself; a row with any other component in it draws with every list of rows. */
export function declareDrawnFromProps(...components: readonly unknown[]): void {
  for (const component of components) drawnFromProps.add(component);
}

const drawsFromProps = (type: unknown): boolean =>
  typeof type === 'string' || drawnFromProps.has(type) || (type as { $$typeof?: symbol }).$$typeof === MEMO;

function sameProps(a: Props, b: Props): boolean {
  const names = Object.keys(a);
  return (
    names.length === Object.keys(b).length &&
    names.every((name) => Object.hasOwn(b, name) && drawsSame(a[name], b[name]))
  );
}

/** Whether `b` draws what `a` does: the same value, a list of the same values, or an element whose component draws from
 *  its props alone, given the same ones, whichever they are. False wherever that cannot be told. */
export function drawsSame(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (Array.isArray(a) && Array.isArray(b)) {
    return a.length === b.length && a.every((entry, at) => drawsSame(entry, b[at]));
  }
  if (!isValidElement<Props>(a) || !isValidElement<Props>(b)) return false;
  return a.type === b.type && a.key === b.key && drawsFromProps(a.type) && sameProps(a.props, b.props);
}
