/** A microphone whose recorder captures one chunk at start and hands it over when stopped. */
export function installMicrophone(t, window) {
  const track = { muted: false, stop() {}, addEventListener() {}, removeEventListener() {} };
  const stream = { getTracks: () => [track], getAudioTracks: () => [track] };
  Object.defineProperty(window.navigator, 'mediaDevices', {
    configurable: true,
    value: { getUserMedia: async () => stream },
  });
  class Recorder {
    static isTypeSupported() {
      return true;
    }
    mimeType = 'audio/webm;codecs=opus';
    state = 'inactive';
    start() {
      this.state = 'recording';
      this.ondataavailable({ data: new window.Blob(['speech']) });
      queueMicrotask(() => this.onstart());
    }
    stop() {
      this.state = 'inactive';
      this.onstop();
    }
  }
  for (const [key, value] of Object.entries({
    MediaRecorder: Recorder,
    Blob: window.Blob,
    FileReader: window.FileReader,
  })) {
    const previous = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, writable: true, value });
    t.after(() => (previous ? Object.defineProperty(globalThis, key, previous) : delete globalThis[key]));
  }
}
