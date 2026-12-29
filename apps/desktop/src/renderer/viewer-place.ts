import { PDF_VIEWER_ORIGIN, type ViewerPlace, viewerPlace } from '../shared/viewer-place';

/** A viewer answers at once; one that does not is gone or stuck, and tells no place. */
const ANSWER_MS = 2_000;

interface Viewer {
  port: MessagePort;
  /** The questions under way, by their id. */
  asked: Map<number, (place: unknown) => void>;
}

/** The frames that show a document, each with its own viewer once that is there: several may show one file, under one address. */
const frames = new Map<HTMLIFrameElement, { viewer?: Viewer; arrived(viewer: Viewer): void }>();

globalThis.window?.addEventListener('message', (event) => {
  const [port] = event.ports ?? [];
  if (event.origin !== PDF_VIEWER_ORIGIN || event.data?.mixdogViewer !== true || !port || !event.source) return;
  // The viewer lies in the frame of its file.
  const file = (event.source as Window).parent;
  const [, entry] = [...frames].find(([frame]) => frame.contentWindow === file) ?? [];
  if (!entry) return;
  entry.viewer?.port.close();
  const viewer: Viewer = { port, asked: new Map() };
  port.onmessage = ({ data }) => viewer.asked.get(data?.id)?.(data.place);
  entry.viewer = viewer;
  entry.arrived(viewer);
});

let questions = 0;

function ask({ port, asked }: Viewer, put?: ViewerPlace): Promise<unknown> {
  questions += 1;
  const id = questions;
  return new Promise((resolve) => {
    const answer = (place: unknown) => {
      clearTimeout(timer);
      asked.delete(id);
      resolve(place);
    };
    const timer = setTimeout(() => answer(null), ANSWER_MS);
    asked.set(id, answer);
    port.postMessage({ id, put });
  });
}

/** Where the viewer in `frame` stands; null when it cannot be put back there with all that is in it. */
export function askViewerPlace(frame: HTMLIFrameElement | null): Promise<ViewerPlace | null> {
  const viewer = frame ? frames.get(frame)?.viewer : undefined;
  return viewer ? ask(viewer).then(viewerPlace) : Promise.resolve(null);
}

/** Takes the viewer `frame` is about to show, and puts it at `place()`, if there is one, saying when it stands there. Returns
 *  the end of it. */
export function returnViewer(
  frame: HTMLIFrameElement,
  place: () => ViewerPlace | undefined,
  onPlaced: () => void
): () => void {
  frames.set(frame, {
    arrived(viewer) {
      const to = place();
      if (to) void ask(viewer, to).then(onPlaced);
    },
  });
  return () => {
    frames.get(frame)?.viewer?.port.close();
    frames.delete(frame);
  };
}
