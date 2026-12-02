interface VideoPoster {
  url: string;
  /** Clip length in seconds, read off the decoded metadata. */
  duration: number;
}

/** Full-resolution stills held the grid in GPU memory and a repaint storm took the window down; tiles need ~420px. */
export function thumbFromImage(dataUrl: string, maxEdge = 420, signal?: AbortSignal): Promise<string> {
  return new Promise((resolve, reject) => {
    const image = new Image();
    const cleanup = () => {
      image.onload = null;
      image.onerror = null;
      signal?.removeEventListener('abort', abort);
    };
    const abort = () => {
      cleanup();
      image.src = '';
      reject(new Error('thumbnail decode cancelled'));
    };
    if (signal?.aborted) {
      abort();
      return;
    }
    signal?.addEventListener('abort', abort, { once: true });
    image.crossOrigin = 'anonymous';
    image.onerror = () => {
      cleanup();
      reject(new Error('thumbnail decode failed'));
    };
    image.onload = () => {
      cleanup();
      try {
        const scale = Math.min(1, maxEdge / Math.max(image.naturalWidth, image.naturalHeight));
        const canvas = document.createElement('canvas');
        canvas.width = Math.max(1, Math.round(image.naturalWidth * scale));
        canvas.height = Math.max(1, Math.round(image.naturalHeight * scale));
        const context = canvas.getContext('2d');
        if (!context) throw new Error('no 2d context');
        context.drawImage(image, 0, 0, canvas.width, canvas.height);
        resolve(canvas.toDataURL('image/jpeg', 0.78));
      } catch (reason) {
        reject(reason);
      }
    };
    image.src = dataUrl;
  });
}

/** A live <video> per tile kept a decoder alive and blacked out the window on Windows; a one-shot canvas grab leaves only images. */
export function posterFromVideo(sourceUrl: string, maxEdge = 420, signal?: AbortSignal): Promise<VideoPoster> {
  if (signal?.aborted) {
    return Promise.reject(new Error('thumbnail decode cancelled'));
  }
  return new Promise((resolve, reject) => {
    const video = document.createElement('video');
    video.muted = true;
    video.playsInline = true;
    video.preload = 'auto';
    video.crossOrigin = 'anonymous';
    let settled = false;
    const cleanup = () => {
      video.onerror = null;
      video.onloadeddata = null;
      video.onseeked = null;
      signal?.removeEventListener('abort', abort);
      video.removeAttribute('src');
      video.load();
    };
    const fail = (reason: unknown) => {
      if (settled) return;
      settled = true;
      cleanup();
      reject(reason instanceof Error ? reason : new Error('poster capture failed'));
    };
    const capture = () => {
      if (settled) return;
      try {
        const scale = Math.min(1, maxEdge / Math.max(video.videoWidth || 1, video.videoHeight || 1));
        const canvas = document.createElement('canvas');
        canvas.width = Math.max(1, Math.round((video.videoWidth || maxEdge) * scale));
        canvas.height = Math.max(1, Math.round((video.videoHeight || maxEdge) * scale));
        const context = canvas.getContext('2d');
        if (!context) throw new Error('canvas unavailable');
        context.drawImage(video, 0, 0, canvas.width, canvas.height);
        const poster = canvas.toDataURL('image/jpeg', 0.72);
        const duration = Number.isFinite(video.duration) ? Math.round(video.duration) : 0;
        settled = true;
        cleanup();
        resolve({ url: poster, duration });
      } catch (reason) {
        fail(reason);
      }
    };
    const abort = () => fail(new Error('thumbnail decode cancelled'));
    signal?.addEventListener('abort', abort, { once: true });
    video.onerror = () => fail(new Error('video decode failed'));
    video.onloadeddata = () => {
      video.onloadeddata = null;
      try {
        const target = Math.min(0.1, (video.duration || 1) / 2);
        if (!Number.isFinite(target) || target <= 0 || Math.abs((video.currentTime || 0) - target) < 1e-6) {
          capture();
          return;
        }
        video.currentTime = target;
      } catch (reason) {
        fail(reason);
      }
    };
    video.onseeked = capture;
    video.src = sourceUrl;
  });
}

/** A sound's length in seconds, read off its metadata; 0 when it does not decode. */
export function soundLength(sourceUrl: string): Promise<number> {
  return new Promise((resolve) => {
    const audio = new Audio();
    const settle = (seconds: number) => {
      audio.onloadedmetadata = null;
      audio.onerror = null;
      audio.removeAttribute('src');
      audio.load();
      resolve(seconds);
    };
    audio.preload = 'metadata';
    audio.onloadedmetadata = () => settle(Number.isFinite(audio.duration) ? Math.round(audio.duration) : 0);
    audio.onerror = () => settle(0);
    audio.src = sourceUrl;
  });
}
