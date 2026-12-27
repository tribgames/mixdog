// The larger pictures a phone's tiles lay over their thumbnails. They belong to the pane, not to a tile: the column
// slider regroups the rows and mounts every tile anew, and each finds here what was read for it before.
import { useCallback, useEffect, useRef, useState } from 'react';
import type { MediaAsset } from './studio-support';

/** One work's larger picture, as its tile asks for it. */
export interface StudioSharpPicture {
  /** The address of the bytes read for it, '' when there are none to be had; undefined: read it. */
  held(): string | undefined;
  read(): Promise<string>;
}

function createSharpPictures() {
  const held = new Map<string, string>();
  const reading = new Map<string, Promise<string>>();
  const drop = (id: string) => {
    URL.revokeObjectURL(held.get(id) ?? '');
    held.delete(id);
  };
  return {
    held: (id: string) => held.get(id),
    /** Bytes read, and the answer that there are none, are kept. A failed read is not, and neither is a lane's address,
     *  which lasts only as long as its connection. */
    read(id: string, load: () => Promise<string>): Promise<string> {
      const under = reading.get(id);
      if (under) return under;
      const run = load().then(
        (url) => {
          if (reading.get(id) === run) {
            reading.delete(id);
            if (!url || url.startsWith('blob:')) held.set(id, url);
            return url;
          }
          URL.revokeObjectURL(url);
          return '';
        },
        (reason) => {
          if (reading.get(id) === run) reading.delete(id);
          throw reason;
        }
      );
      reading.set(id, run);
      return run;
    },
    /** Lets go of every work `keep` rejects, its read under way too. */
    retain(keep: (id: string) => boolean) {
      for (const id of [...held.keys()]) if (!keep(id)) drop(id);
      for (const id of [...reading.keys()]) if (!keep(id)) reading.delete(id);
    },
  };
}

export function useStudioSharpPictures(load: (asset: MediaAsset) => Promise<string>) {
  const [pictures] = useState(createSharpPictures);
  const loadRef = useRef(load);
  loadRef.current = load;
  useEffect(() => () => pictures.retain(() => false), [pictures]);
  const sharpOf = useCallback(
    (asset: MediaAsset): StudioSharpPicture => ({
      held: () => pictures.held(asset.id),
      read: () => pictures.read(asset.id, () => loadRef.current(asset)),
    }),
    [pictures]
  );
  return { sharpOf, retainSharp: pictures.retain };
}
