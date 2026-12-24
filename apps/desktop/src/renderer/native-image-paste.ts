import { useEffect, useState } from 'react';
import { NATIVE_IMAGE_EVENT, nativeAppInfo, type NativeImageEvent } from '../shared/native-app';

/** The file of an image, sound or video the phone shell handed over. */
export function nativeImageFile(detail: NativeImageEvent): File {
  const bytes = Uint8Array.from(atob(detail.data), (char) => char.charCodeAt(0));
  return new File([bytes], detail.name, { type: detail.type });
}

/** The shown conversation's composer attaches the files the phone shell hands over (the keyboard's clipboard image,
 *  a drop, the clipboard's on request). */
export function useNativeImagePaste(active: boolean, attach: (files: File[]) => unknown): void {
  useEffect(() => {
    if (!active) return;
    const onImage = (event: Event) => {
      const detail = (event as CustomEvent<NativeImageEvent | undefined>).detail;
      if (detail?.data) void attach([nativeImageFile(detail)]);
    };
    window.addEventListener(NATIVE_IMAGE_EVENT, onImage);
    return () => window.removeEventListener(NATIVE_IMAGE_EVENT, onImage);
  }, [active, attach]);
}

/** Whether the phone's clipboard holds an image, asked each time `open` turns true. False anywhere else. */
export function useClipboardImage(open: boolean): boolean {
  const [held, setHeld] = useState(false);
  useEffect(() => {
    if (!open) {
      setHeld(false);
      return;
    }
    let cancelled = false;
    void nativeAppInfo()
      ?.call?.('hasClipboardImage')
      .then((answer) => {
        if (!cancelled) setHeld(answer === true);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [open]);
  return held;
}

/** The clipboard's images go to the composer, as `useNativeImagePaste` receives them. */
export function pasteClipboardImage(): void {
  void nativeAppInfo()
    ?.call?.('pasteClipboardImage')
    .catch(() => {});
}
