/** What `textEncodingOf` reads of a file. */
export const TEXT_HEAD_BYTES = 4096;

/** The encoding of the text a file starting with `head` holds, or '' when it holds no text: any file whose head has no
 *  NUL byte and a low control-character ratio counts, instead of trusting an extension whitelist. UTF-16 is known by its
 *  byte order mark. */
export function textEncodingOf(head: Uint8Array): '' | 'utf-8' | 'utf-16le' | 'utf-16be' {
  if (head[0] === 0xff && head[1] === 0xfe) return 'utf-16le';
  if (head[0] === 0xfe && head[1] === 0xff) return 'utf-16be';
  if (head.length === 0) return 'utf-8';
  let control = 0;
  for (const byte of head) {
    if (byte === 0) return '';
    if (byte < 9 || (byte > 13 && byte < 32)) control += 1;
  }
  return control / head.length <= 0.3 ? 'utf-8' : '';
}

export async function fileLooksLikeText(file: File): Promise<boolean> {
  try {
    return textEncodingOf(new Uint8Array(await file.slice(0, TEXT_HEAD_BYTES).arrayBuffer())) === 'utf-8';
  } catch {
    return false;
  }
}
