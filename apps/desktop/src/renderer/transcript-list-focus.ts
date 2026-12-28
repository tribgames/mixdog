import { Component, type ReactNode, type RefObject } from 'react';

interface FocusLetGoProps {
  space: RefObject<HTMLElement | null>;
  /** Whether the row of this `data-timeline-key` is still mounted once the commit under way is made. */
  stays: (key: string | undefined) => boolean;
}

/** Takes the focus off a row that is about to be unmounted. Taken away with the row, it has the browser lay the page out
 *  before the spacers have the height of the rows that went, and move the view. */
export class FocusLetGo extends Component<FocusLetGoProps> {
  override getSnapshotBeforeUpdate(): null {
    const space = this.props.space.current;
    const focused = space?.ownerDocument.activeElement as HTMLElement | null | undefined;
    if (!space || !focused || focused === space || !space.contains(focused)) return null;
    const row = focused.closest<HTMLElement>('.transcript-virtual-row');
    if (row && !this.props.stays(row.dataset.timelineKey)) focused.blur();
    return null;
  }

  override componentDidUpdate(): void {}

  override render(): ReactNode {
    return null;
  }
}
