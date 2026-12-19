/** A microphone whose recorder captures one chunk at start and hands it over when stopped. Every take
 *  reads as a second long, past the hook's too-short floor. */
export async function installMicrophone(t, window) {
  const { _setDictationClockForTest } = await import('../use-composer-dictation.ts');
  let clock = 0;
  _setDictationClockForTest(() => (clock += 1_000));
  t.after(() => _setDictationClockForTest());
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
