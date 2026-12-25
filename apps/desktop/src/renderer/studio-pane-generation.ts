import type { Dispatch, SetStateAction } from 'react';
import { localFileMimeTypeForPath } from '../shared/local-files';
import { t } from './i18n';
import { absolutePathsForDragPayload, localFilesFromPaths, readFileDragPayload } from './file-drag';
import {
  type StudioAttachments,
  type StudioSlotContext,
  type StudioSlotItem,
  type StudioSlotTarget,
  studioAttachmentsTakeOneMore,
  studioFitAttachments,
  studioHoldsItem,
  studioShownAttachments,
  studioShowsClip,
  studioShowsItem,
  studioSlotAdd,
  studioSlotOccupant,
  studioSlotPut,
  studioWayMissing,
} from './studio-attachments';
import { type StudioAnswer, studioAnswerOf, studioStartsOf } from './studio-asked-runs';
import { type posterFromVideo, soundLength } from './studio-media-decode';
import type { QueuedMediaRequest, StudioMediaJob, StudioReference } from './studio-media-types';
import {
  mediaReferencesOf,
  requestOptions,
  studioModelRoom,
  studioPickWay,
  studioVideoWay,
  studioWayFor,
  studioWayReworks,
  studioWayRoom,
} from './studio-request-options';
import {
  callCapability,
  MEDIA_KINDS,
  type MediaAsset,
  type MediaKind,
  type MediaLane,
  type modelControls,
  type StudioApi,
  type StudioClip,
  type StudioInput,
  type StudioOptions,
} from './studio-support';
import { rawNotice, type ScreenNotice } from './ErrorNotice';
import { namedFileType, scheduleVideoPosterFallback, studioReferenceName } from './studio-pane-support';
import type { StudioPaneWork } from './studio-pane-work';
import { takingInput } from './unsent-input';

/** A picked file's bytes in base64 and its data URL. */
function readDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(reader.error);
    reader.onload = () => resolve(String(reader.result || ''));
    reader.readAsDataURL(file);
  });
}

/** The file's MIME type, read from its filename extension when the browser gives none or only a generic one. */
function fileMimeType(file: File): string {
  return namedFileType(file.type) || localFileMimeTypeForPath(file.name);
}

/** A picked image file as a reference: its bytes in base64, its type and a data URL to show it. */
export async function readStudioReference(file: File): Promise<StudioReference> {
  const url = await readDataUrl(file);
  const base64 = url.split(',')[1] || '';
  const guessed = fileMimeType(file);
  const mime = guessed.startsWith('image/') ? guessed : 'image/png';
  return { base64, mime, url: file.type !== mime && base64 ? `data:${mime};base64,${base64}` : url };
}

/** What a picked file is to a run: a picture, a video or an audio clip; null for any other file. */
export function fileInputKind(file: File): StudioInput | null {
  const mime = fileMimeType(file);
  if (mime.startsWith('image/')) return 'image';
  if (mime.startsWith('video/')) return 'video';
  return mime.startsWith('audio/') ? 'audio' : null;
}

/** A start's run joins the list; without one, why. */
export function showStartAnswer(
  answer: StudioAnswer,
  setJobs: Dispatch<SetStateAction<StudioMediaJob[]>>,
  setError: (notice: ScreenNotice) => void
): void {
  if ('refused' in answer) {
    setError(rawNotice(answer.refused));
    return;
  }
  const { job } = answer;
  if (job) setJobs((current) => [job, ...current]);
  else setError(t("Couldn't start generation."));
}

/** Per-pane in-flight `generate()` starts, keyed by the pane's stable `setJobs` setter. */
const startingGenerations = new WeakSet<Dispatch<SetStateAction<StudioMediaJob[]>>>();

/** Synchronous capture so `StudioComposer` observes `generate()` even when wrapped as `() => void generate()`. */
let activeGenerateCapture: ((promise: Promise<boolean>) => void) | null = null;

/** Runs `invoke` and returns the promise of a Studio `generate()` started synchronously inside it, or any
 *  promise returned directly by `invoke`. */
export function runStudioGenerate(invoke: () => unknown): Promise<unknown> | null {
  let captured: Promise<boolean> | null = null;
  const previous = activeGenerateCapture;
  activeGenerateCapture = (promise) => {
    if (!captured) captured = promise;
  };
  let returned: unknown;
  try {
    returned = invoke();
  } finally {
    activeGenerateCapture = previous;
  }
  if (captured) return captured;
  if (returned && typeof (returned as PromiseLike<unknown>).then === 'function') return Promise.resolve(returned);
  return null;
}

/** What a picked clip's slot shows. A clip the window cannot decode still goes to the model, shown by its
 *  mark alone. */
async function clipLook(
  url: string,
  kind: StudioClip['kind'],
  captureVideoPoster: typeof posterFromVideo
): Promise<Pick<StudioClip, 'poster' | 'seconds'>> {
  if (kind === 'audio') return { seconds: await soundLength(url) };
  try {
    const poster = await scheduleVideoPosterFallback(() => captureVideoPoster(url));
    return { poster: poster.url, seconds: poster.duration };
  } catch {
    return {};
  }
}

// Composer-side actions: reference images and clips in, queued generation runs out.
export function createStudioGenerationActions({
  activeModel,
  api,
  attachments,
  boardId,
  captureVideoPoster,
  controls,
  getApplyState,
  kind,
  lane,
  options,
  prompt,
  setAttachments,
  setError,
  setJobs,
  setOptions,
  showNotice,
  work,
}: {
  activeModel: string;
  api: StudioApi | undefined;
  attachments: StudioAttachments<StudioReference>;
  /** The open board, which new runs join ('' = none). */
  boardId: string;
  captureVideoPoster: typeof posterFromVideo;
  controls: ReturnType<typeof modelControls>;
  /** Live state read at apply time so async file reads respect switches made while reading. */
  getApplyState?: () => {
    attachments: StudioAttachments<StudioReference>;
    controls: ReturnType<typeof modelControls>;
    kind: MediaKind;
    options: StudioOptions;
  };
  kind: MediaKind;
  lane: MediaLane | null;
  options: StudioOptions;
  prompt: string;
  setAttachments: Dispatch<SetStateAction<StudioAttachments<StudioReference>>>;
  setError: (notice: ScreenNotice) => void;
  setJobs: Dispatch<SetStateAction<StudioMediaJob[]>>;
  setOptions: Dispatch<SetStateAction<StudioOptions>>;
  /** The composer's passing notice; the pane's error banner stays until dismissed. */
  showNotice: (message: string, tone: 'info' | 'error') => void;
  /** What the pane has on its way; a start and a file being read count as such. */
  work?: StudioPaneWork;
}) {
  const readState = () => (getApplyState ? getApplyState() : { attachments, controls, kind, options });
  /** The way joined becomes the way in use. */
  const enterWay = (way: string, live = readState()) => {
    if (way !== studioVideoWay(live.controls, live.kind, live.options)) {
      setOptions((current) => studioPickWay(current, live.controls, way));
    }
  };
  const openReference = async (reference: StudioReference, index: number) => {
    try {
      await api?.openAttachmentImage?.(reference.url, studioReferenceName(reference, index));
    } catch (reason) {
      setError(rawNotice(reason));
    }
  };

  // A file that joins no slot says so instead of vanishing.
  const reportLeftOut = () => showNotice(t('Some files skipped: slots full or unsupported type.'), 'info');
  const reportDuplicate = () => showNotice(t('Already attached.'), 'info');
  // Files join the way that takes them at apply time (studioWayFor), deduplicating before room is consumed.
  // `cut`: files were already left out before these were read, so the one notice covers them too.
  // `target`: a slot the user aimed the files at; `held`: what it held then (read now when unset).
  const addFiles = async (files: FileList | File[], cut = false, target?: StudioSlotTarget | null, held?: string) => {
    const all = [...files];
    const inputs = all.map(fileInputKind);
    const initial = readState();
    const targetHeld = target ? (held ?? studioSlotOccupant(initial.attachments, target)) : '';
    const initialInputs = inputs.filter((input): input is StudioInput => input !== null);
    if (studioWayFor(initial.controls, initial.kind, initial.options, initialInputs) === null) {
      reportLeftOut();
      return;
    }
    // Cut to the model's room for each kind before anything is read: what stays out is never read.
    const most = studioModelRoom(initial.controls, initial.kind);
    const taken: Record<StudioInput, number> = { image: 0, video: 0, audio: 0 };
    const candidates: { file: File; input: StudioInput }[] = [];
    for (const [index, file] of all.entries()) {
      const input = inputs[index];
      if (!input || taken[input] >= most[input]) continue;
      taken[input] += 1;
      candidates.push({ file, input });
    }
    const leftOut = all.length - candidates.length;
    // A file that cannot be read stays out alone; the rest still join.
    const unread: string[] = [];
    const loaded = await Promise.all(
      candidates.map(async ({ file, input }): Promise<StudioSlotItem<StudioReference> | null> => {
        try {
          if (input === 'image') {
            const reference = await readStudioReference(file);
            return reference.base64 ? { kind: 'image', item: reference } : null;
          }
          const url = await readDataUrl(file);
          const base64 = url.split(',')[1] || '';
          if (!base64) return null;
          const mime = fileMimeType(file);
          // The window decodes a clip by the type it is known by, which its own data URL may not name.
          const playable = file.type === mime ? url : `data:${mime};base64,${base64}`;
          const clip: StudioClip = {
            kind: input,
            mime,
            name: file.name,
            base64,
            ...(await clipLook(playable, input, captureVideoPoster)),
          };
          return { kind: input, item: clip };
        } catch {
          unread.push(file.name);
          return null;
        }
      })
    );
    if (unread[0]) setError(t('{{name}}: could not read file.', { name: unread[0] }));
    const items = loaded.filter((entry): entry is StudioSlotItem<StudioReference> => entry !== null);
    addItems(items, target, cut || leftOut > 0, targetHeld);
  };
  /** Puts `items` into the slots of the way that takes them at apply time: `target` first when it takes one of
   *  them and still holds `held` (what the user saw when aiming at it, read now when unset), the rest into the
   *  next open slots. `leftOut`: files were already left out, and the one notice covers them too. Answers
   *  whether any joined. */
  const addItems = (
    items: StudioSlotItem<StudioReference>[],
    target?: StudioSlotTarget | null,
    leftOut = false,
    held?: string
  ): boolean => {
    const live = readState();
    const targetHeld = target ? (held ?? studioSlotOccupant(live.attachments, target)) : '';
    const liveWay = studioWayFor(
      live.controls,
      live.kind,
      live.options,
      items.map((entry) => entry.kind)
    );
    if (liveWay === null) {
      reportLeftOut();
      return false;
    }
    const liveCurrentWay = studioVideoWay(live.controls, live.kind, live.options);
    const liveTargetContext: StudioSlotContext = {
      room: studioWayRoom(live.controls, live.kind, liveWay),
      way: liveWay,
      rework: studioWayReworks(live.controls, liveWay),
    };
    const applyItems = (current: StudioAttachments<StudioReference>) => {
      const base = liveWay === liveCurrentWay ? current : studioFitAttachments(current, liveTargetContext);
      if (target && items.length && studioSlotOccupant(base, target) === targetHeld) {
        const matchKind: StudioInput = target.kind === 'frame' ? 'image' : target.kind;
        const matchIndex = items.findIndex((entry) => entry.kind === matchKind);
        if (matchIndex >= 0) {
          const first = items[matchIndex];
          const rest = items.filter((_, index) => index !== matchIndex);
          const put = studioSlotPut(base, liveTargetContext, target, first);
          if (put.outcome !== 'invalid') {
            const tail = rest.length
              ? studioSlotAdd(put.state, liveTargetContext, rest)
              : { state: put.state, added: 0, duplicates: 0, skipped: 0 };
            return {
              state: tail.state,
              added: (put.outcome === 'ok' ? 1 : 0) + tail.added,
              duplicates: (put.outcome === 'duplicate' ? 1 : 0) + tail.duplicates,
              skipped: (put.outcome === 'full' ? 1 : 0) + tail.skipped,
            };
          }
        }
      }
      // Aimed at a slot that took none of them, or that holds something else by now, they fill open places only.
      return studioSlotAdd(base, liveTargetContext, items, Boolean(target));
    };
    const preview = applyItems(live.attachments);
    // An item the way in use holds back is no copy when the way that takes it shows it: joining that way does.
    const revealed = items.filter(
      (entry) =>
        studioHoldsItem(live.attachments, entry) &&
        !studioShowsItem(live.attachments, entry) &&
        studioShowsItem(preview.state, entry)
    ).length;
    if (preview.duplicates > revealed) reportDuplicate();
    if (leftOut || preview.skipped > 0) reportLeftOut();
    if (!preview.added && !revealed) return false;
    setAttachments((current) => applyItems(current).state);
    enterWay(liveWay, live);
    return true;
  };
  const addDroppedFiles = async (transfer: DataTransfer, target?: StudioSlotTarget | null) => {
    const live = readState();
    const held = target ? studioSlotOccupant(live.attachments, target) : undefined;
    const most = studioModelRoom(live.controls, live.kind);
    // The drop's data is gone once the event ends: take the OS's files (a phone browser hands one over from
    // another app as a file item alone), or else the paths the app's own file drag names, now; a path is read
    // only when its file is reached below.
    const listed = Array.from(transfer.files ?? []);
    const native = listed.length
      ? listed
      : Array.from(transfer.items ?? []).flatMap((item) => {
          const file = item.kind === 'file' ? item.getAsFile() : null;
          return file ? [file] : [];
        });
    const paths = native.length ? [] : absolutePathsForDragPayload(readFileDragPayload(transfer));
    const sources = native.length
      ? native.map((file) => async () => ({ files: [file], errors: [] as string[] }))
      : paths.map((path) => () => localFilesFromPaths(window.mixdogDesktop, [path], 1));
    const shown = studioShownAttachments(live.attachments);
    const shownContents = [...shown.references, ...shown.clips].flatMap((entry) =>
      entry.base64 ? [entry.base64] : []
    );
    const contents = new Map<File, Promise<string>>();
    const content = (file: File) => {
      let read = contents.get(file);
      if (!read) {
        read = readDataUrl(file).then((url) => url.split(',')[1] || '');
        contents.set(file, read);
      }
      return read;
    };
    // Bytes are compared only between files of the same size.
    const byteLength = (base64: string) =>
      (base64.length * 3) / 4 - (base64.endsWith('==') ? 2 : base64.endsWith('=') ? 1 : 0);
    const files: File[] = [];
    const errors: string[] = [];
    const taken: Record<StudioInput, number> = { image: 0, video: 0, audio: 0 };
    let cut = false;
    let shownCopies = 0;
    const copiesEarlier = async (file: File) => {
      for (const earlier of files) {
        if (earlier.size === file.size && (await content(earlier)) === (await content(file))) return true;
      }
      return false;
    };
    const copiesShown = async (file: File) => {
      for (const existing of shownContents) {
        if (byteLength(existing) === file.size && (await content(file)) === existing) return true;
      }
      return false;
    };
    // A copy of a file dropped before it, or of one shown, is dropped before the rest is cut to the model's room
    // for its kind; a kind the model takes none of is left out without taking another kind's place. Once every kind
    // is full, the rest is cut unread.
    const full = () => MEDIA_KINDS.every((input) => taken[input] >= most[input]);
    for (const source of sources) {
      if (full()) {
        cut = true;
        break;
      }
      const loaded = await source();
      errors.push(...loaded.errors);
      for (const file of loaded.files) {
        const input = fileInputKind(file);
        if (!input) {
          files.push(file);
          continue;
        }
        if (most[input] <= 0) {
          cut = true;
          continue;
        }
        if (await copiesEarlier(file)) continue;
        if (await copiesShown(file)) {
          shownCopies += 1;
          continue;
        }
        if (taken[input] >= most[input]) {
          cut = true;
          continue;
        }
        files.push(file);
        taken[input] += 1;
      }
    }
    if (shownCopies) reportDuplicate();
    // A file the drop could not read is an error on the composer's edge.
    if (!taken.image && !taken.video && !taken.audio) {
      if (errors[0]) setError(errors[0]);
      else if (!shownCopies) showNotice(t('Drop an image to attach.'), 'info');
      return;
    }
    if (errors[0]) setError(errors[0]);
    await addFiles(files, cut, target, held);
  };
  /** A studio video or audio work joins the clips by its id, shown as the gallery shows it, when a way of the
   *  model takes one more of its kind and it is not already attached; dropped on a slot (`target`), it fills or
   *  replaces that slot. */
  const addAssetClip = (
    asset: MediaAsset,
    look: Pick<StudioClip, 'poster' | 'seconds'>,
    target?: StudioSlotTarget | null
  ) => {
    if (asset.kind === 'image') return false;
    const live = readState();
    const clipKind = asset.kind;
    const clip: StudioClip = { kind: clipKind, mime: asset.mime, name: asset.prompt, assetId: asset.id, ...look };
    if (studioShowsClip(live.attachments, clip)) {
      reportDuplicate();
      return false;
    }
    if (!target && !studioAttachmentsTakeOneMore(live.controls, live.kind, live.options, clipKind, live.attachments)) {
      return false;
    }
    return addItems([{ kind: clipKind, item: clip }], target);
  };

  const startRequest = async (queued: QueuedMediaRequest): Promise<boolean> => {
    setError('');
    // A run joins the board it was queued for; a fresh one, the open board.
    const request = { ...queued, boardId: queued.boardId ?? boardId };
    const starts = studioStartsOf(api);
    const ask = work?.ask(request) ?? { id: globalThis.crypto.randomUUID(), request };
    const input = {
      ...(request.boardId ? { boardId: request.boardId } : {}),
      lane: request.lane,
      kind: request.kind,
      model: request.model,
      prompt: request.prompt,
      options: { ...request.options },
      references: request.references.map((ref) => ({
        base64: ref.base64,
        mime: ref.mime,
      })),
      ...(request.clips?.length ? { mediaReferences: mediaReferencesOf(request.clips) } : {}),
      ...(request.edit ? { edit: request.edit } : {}),
    };
    let answer: StudioAnswer;
    try {
      const told = starts
        ? await starts.start(ask.id, input)
        : { run: await callCapability(api, 'startMediaJob', [input]) };
      answer = studioAnswerOf(told, request);
    } catch (refused) {
      answer = { refused };
    }
    const job = 'job' in answer ? answer.job : null;
    if (work?.answered(ask, job) ?? true) starts?.heard(ask.id);
    showStartAnswer(answer, setJobs, setError);
    return job !== null;
  };

  const following = <T>(asked: Promise<T>): Promise<T> => work?.run(asked) ?? asked;
  const startQueuedRequest = (queued: QueuedMediaRequest): Promise<boolean> => following(startRequest(queued));

  const generate = async (): Promise<boolean> => {
    // Only one start request in flight per press until startMediaJob answers; once the tile
    // lands, the next press can queue another run behind it.
    if (startingGenerations.has(setJobs)) return false;
    if (!lane || !prompt.trim()) return false;
    // The run sends exactly what the slots show; the rest stays kept for other models and ways.
    const way = studioVideoWay(controls, kind, options);
    const shown = studioShownAttachments(attachments);
    if (studioWayMissing(controls, way, { references: attachments.pictures, clips: shown.clips })) return false;
    // Capture every mutable composer field before crossing the async bridge.
    // Later prompt/reference edits belong only to the next queue slot.
    const request: QueuedMediaRequest = {
      lane: lane.id,
      kind,
      model: activeModel,
      prompt: prompt.trim(),
      options: { ...requestOptions(controls, kind, options, shown.references.length) },
      references: shown.references.map((ref) => ({ ...ref })),
      clips: shown.clips.map((clip) => ({ ...clip })),
    };
    startingGenerations.add(setJobs);
    const pending = startQueuedRequest(request).finally(() => {
      startingGenerations.delete(setJobs);
    });
    activeGenerateCapture?.(pending);
    return pending;
  };

  const dismissJob = (id: string) => setJobs((current) => current.filter((entry) => entry.id !== id));

  const cancel = async (id: string) => {
    try {
      const result = (await callCapability(api, 'cancelMediaJob', [id])) as {
        canceled?: boolean;
        alreadySubmitted?: boolean;
      } | null;
      if (result?.alreadySubmitted) {
        setError(t('Could not cancel — this generation was already submitted and will be charged.'));
        return;
      }
      // A cancel is deliberate: drop the slot instead of leaving a dead tile.
      dismissJob(id);
    } catch (reason) {
      setError(rawNotice(reason));
    }
  };

  return {
    addAssetClip,
    addDroppedFiles: (...dropped: Parameters<typeof addDroppedFiles>) =>
      following(takingInput(addDroppedFiles(...dropped))),
    addFiles: (...picked: Parameters<typeof addFiles>) => following(takingInput(addFiles(...picked))),
    addItems,
    cancel,
    dismissJob,
    generate,
    openReference,
    startQueuedRequest,
  };
}
