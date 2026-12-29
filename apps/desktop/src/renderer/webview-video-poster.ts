// Android's WebView draws, over every video without a poster and until it plays, a picture of its own: a grey play mark as
// large as the video's box lets it be, which a page's `object-fit: fill` flattens. Such a video is given its first frame as its
// poster instead, drawn from a copy of it nobody sees: the video itself is neither moved nor started, so its page hears of
// nothing and its place stays unset, and a poster it is given later shows.
const ANDROID_WEBVIEW = '; wv)';

/** The app calls it for its own players, a page the phone shows gets its text (`isPage`): it names nothing outside itself. */
function giveVideoPosters(isPage: boolean): void {
  // Clear, and the size of a video whose own is not known yet: its box stays what it was.
  const BLANK =
    'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAASwAAACWAQAAAABMIIh/AAAAAnRSTlMAAHaTzTgAAAAdSURBVHja7cEBDQAAAMKg909tDjegAAAAAADgyQAW2gABZjAL2AAAAABJRU5ErkJggg==';
  const prototype = HTMLVideoElement.prototype;
  const { getAttribute } = prototype;
  // The poster each video has from here; null once its page asked for one.
  const given = new WeakMap<HTMLVideoElement, string | null>();
  const isOurs = (video: HTMLVideoElement) => {
    const now = getAttribute.call(video, 'poster');
    return given.get(video) !== null && (!now || now === given.get(video));
  };
  // A poster as large as the video, so its box is the one the video gives it.
  const give = (video: HTMLVideoElement, inner = '') => {
    if (!isOurs(video)) return;
    const { videoWidth: width, videoHeight: height } = video;
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}">${inner}</svg>`;
    const poster = width ? `data:image/svg+xml,${encodeURIComponent(svg)}` : BLANK;
    given.set(video, poster);
    video.setAttribute('poster', poster);
  };
  // A file with a picture and an end, which nobody has played or moved.
  const wantsFrame = (video: HTMLVideoElement) =>
    isOurs(video) &&
    video.paused &&
    !video.autoplay &&
    !video.currentTime &&
    !video.played.length &&
    !video.srcObject &&
    video.videoWidth > 0 &&
    Number.isFinite(video.duration) &&
    video.seekable.length > 0 &&
    video.seekable.end(0) > 0;
  // Gives `video` the frame `from` shows; false while that has none.
  const draw = (video: HTMLVideoElement, from: HTMLVideoElement) => {
    const scale = Math.min(1, 1280 / Math.max(from.videoWidth, from.videoHeight));
    const canvas = document.createElement('canvas');
    canvas.width = Math.ceil(from.videoWidth * scale);
    canvas.height = Math.ceil(from.videoHeight * scale);
    const context = canvas.getContext('2d') as CanvasRenderingContext2D;
    try {
      context.drawImage(from, 0, 0, canvas.width, canvas.height);
      if (!context.getImageData(0, 0, 1, 1).data[3]) return false;
      give(video, `<image width="100%" height="100%" href="${canvas.toDataURL('image/jpeg', 0.72)}"/>`);
    } catch {
      // Another server's picture, which nobody may read: the poster stays clear.
    }
    return true;
  };

  // A phone has few decoders: one copy for the whole document, which the others wait for while they are on the screen.
  const copy = document.createElement('video');
  copy.muted = true;
  copy.preload = 'metadata';
  const waiting = new Set<HTMLVideoElement>();
  // Addresses only the player that has them open can read.
  const closed = new Set<string>();
  let copied: HTMLVideoElement | null = null;
  let frame = 0;
  let timer = 0;
  const next = () => {
    for (const video of waiting) {
      if (copied || document.hidden) return;
      waiting.delete(video);
      if (!wantsFrame(video)) continue;
      const source = video.currentSrc;
      // One that decodes already, as every stream does, has the frame itself.
      if (closed.has(source) || video.getVideoPlaybackQuality().totalVideoFrames) {
        shown.unobserve(video);
        if (!draw(video, video)) video.requestVideoFrameCallback(() => wantsFrame(video) && draw(video, video));
        continue;
      }
      copied = video;
      timer = window.setTimeout(end, 5000);
      frame = copy.requestVideoFrameCallback(() => {
        draw(video, copy);
        end();
      });
      copy.crossOrigin = new URL(source).origin === origin ? null : 'anonymous';
      copy.src = source;
    }
  };
  const release = () => {
    copied = null;
    clearTimeout(timer);
    copy.cancelVideoFrameCallback(frame);
    copy.removeAttribute('src');
    copy.load();
  };
  const end = () => {
    if (copied) shown.unobserve(copied);
    release();
    next();
  };
  copy.onerror = end;
  const shown = new IntersectionObserver((entries) => {
    for (const { isIntersecting, target } of entries) {
      const video = target as HTMLVideoElement;
      if (isIntersecting) waiting.add(video);
      else if (!waiting.delete(video) && video === copied) release();
    }
    next();
  });
  document.addEventListener('visibilitychange', () => {
    if (document.hidden && copied) {
      waiting.add(copied);
      release();
    }
    next();
  });
  const on = (type: string, act: (video: HTMLVideoElement) => void) =>
    document.addEventListener(type, ({ target }) => target instanceof HTMLVideoElement && act(target), true);
  for (const type of ['play', 'seeking', 'emptied']) on(type, (video) => video === copied && end());
  for (const type of ['loadstart', 'resize']) on(type, (video) => give(video));
  // Before the WebView draws it and asks for its own picture: that request, once given up, never lets go of one of the few
  // threads everything is loaded on.
  const bare = 'video:not([poster])';
  new MutationObserver((records) => {
    for (const node of records.flatMap(({ addedNodes }) => [...addedNodes])) {
      if (!(node instanceof Element)) continue;
      for (const video of node.matches(bare) ? [node] : node.querySelectorAll(bare)) give(video as HTMLVideoElement);
    }
  }).observe(document, { childList: true, subtree: true });
  on('loadeddata', (video) => {
    shown.unobserve(video);
    shown.observe(video);
  });
  if (!isPage) return;

  const revoke = URL.revokeObjectURL;
  URL.revokeObjectURL = (url) => {
    closed.add(url);
    revoke.call(URL, url);
  };
  // A page that asks for the poster is not told of this one: it goes, for good.
  const asked = (video: HTMLVideoElement) => {
    if (!given.get(video) || !isOurs(video)) return;
    given.set(video, null);
    video.removeAttribute('poster');
  };
  const poster = Object.getOwnPropertyDescriptor(prototype, 'poster') as PropertyDescriptor;
  Object.defineProperty(prototype, 'poster', {
    ...poster,
    get(this: HTMLVideoElement) {
      asked(this);
      return poster.get?.call(this);
    },
  });
  for (const name of ['getAttribute', 'hasAttribute'] as const) {
    const native = prototype[name] as (attribute: string) => string & boolean;
    prototype[name] = function (this: HTMLVideoElement, attribute: string) {
      if (String(attribute).toLowerCase() === 'poster') asked(this);
      return native.call(this, attribute);
    };
  }
}

export function installVideoPosters(): void {
  if (!navigator.userAgent.includes(ANDROID_WEBVIEW)) return;
  document.documentElement.setAttribute('data-mixdog-android-webview', '');
  giveVideoPosters(false);
}

/** Part of the page bridge's script (page-fetch-bridge.ts). */
export const PAGE_VIDEO_POSTER_SOURCE = `
  if (navigator.userAgent.includes(${JSON.stringify(ANDROID_WEBVIEW)})) (${giveVideoPosters})(true);
`;
