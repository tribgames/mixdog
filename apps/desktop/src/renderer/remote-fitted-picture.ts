// A picture of the PC as this screen fits it: it comes in the answer that says what the file is, and its original crosses only when
// it is asked for (fitted-picture.ts).
import type { VisualizeRemotePaneFile } from '../shared/visualize';
import { registerFittedPicture, screenBox } from './fitted-picture';
import type { RemotePageCache } from './remote-page-cache';
import { rangeBytes } from './remote-file-range';

type PictureAnswer = Pick<VisualizeRemotePaneFile, 'mime' | 'version' | 'width' | 'height' | 'fitted' | 'data'>;

/** What the host is asked of a picture: one inside this box (pixels), unless it is the one of the version `known`. */
export interface PictureAsk {
  width: number;
  height: number;
  known?: string;
}

const slotOf = (file: string, { width, height }: PictureAsk): string => `fitted:${width}x${height}:${file}`;

export function askPicture(cache: RemotePageCache | undefined, file: string): PictureAsk {
  const box = screenBox();
  const known = cache?.file(slotOf(file, box))?.picture?.version;
  return { ...box, ...(known ? { known } : {}) };
}

/** The picture of `file` as `answer` to `ask` has it: its bytes, and a new URL for it each time it is opened. Null for one that is
 *  read as it is. */
export function takePicture(
  cache: RemotePageCache | undefined,
  file: string,
  ask: PictureAsk,
  answer: PictureAnswer,
  read: (signal?: AbortSignal) => Promise<Blob>
): { bytes: number; open(): string } | null {
  const slot = slotOf(file, ask);
  const { version, width, height, fitted, data } = answer;
  const sent =
    data === undefined
      ? undefined
      : {
          bytes: rangeBytes(data).slice(),
          mime: fitted ?? answer.mime,
          picture: { version: version ?? '', width, height, fitted: fitted !== undefined },
        };
  if (sent && version) cache?.keepFile(slot, sent);
  const held = cache?.file(slot);
  const shown = sent ?? (held?.picture?.version === version ? held : undefined);
  if (!shown?.picture) return null;
  const { bytes, mime, picture } = shown;
  return {
    bytes: bytes.length,
    open() {
      const url = URL.createObjectURL(new Blob([bytes as BlobPart], { type: mime }));
      if (picture.fitted && picture.width && picture.height) {
        const scale = Math.min(1, ask.width / picture.width, ask.height / picture.height);
        registerFittedPicture(url, {
          width: picture.width,
          height: picture.height,
          fitted: Math.max(1, Math.round(picture.width * scale)),
          read,
        });
      }
      return url;
    },
  };
}
