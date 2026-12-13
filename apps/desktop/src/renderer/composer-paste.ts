import type React from 'react';
// @ts-expect-error The shared TUI module is plain ESM and has no declaration file.
import { shouldFoldPastedText } from '../../../../src/tui/paste-text-policy.mjs';
import { pastedTextFields } from './composer-support';
import type { useComposerAttachments } from './use-composer-attachments';

function pastedFiles(clipboard: DataTransfer): File[] {
  const itemFiles = Array.from(clipboard.items || [])
    .filter((item) => item.kind === 'file')
    .map((item) => item.getAsFile())
    .filter((file): file is File => Boolean(file));
  return itemFiles.length ? itemFiles : Array.from(clipboard.files);
}

type ComposerAttachmentsApi = ReturnType<typeof useComposerAttachments>;

/** Rich copies (Word, Excel, browsers) carry a rendered image beside their text, so files attach only when the clipboard holds no plain text. */
export function handleComposerPaste(
  event: React.ClipboardEvent<HTMLTextAreaElement>,
  {
    attachFiles,
    attachmentSequence,
    insertAttachment,
  }: {
    attachFiles: ComposerAttachmentsApi['attachFiles'];
    attachmentSequence: ComposerAttachmentsApi['attachmentSequence'];
    insertAttachment: ComposerAttachmentsApi['insertAttachment'];
  }
) {
  const text = event.clipboardData.getData('text/plain').replace(/\r\n?/g, '\n');
  const files = text.trim() ? [] : pastedFiles(event.clipboardData);
  if (files.length) {
    event.preventDefault();
    void attachFiles(files);
    return;
  }
  if (!shouldFoldPastedText(text)) return;
  const id = attachmentSequence.current++;
  const inserted = insertAttachment({
    id,
    ...pastedTextFields(id, text),
    kind: 'text',
    mimeType: 'text/plain',
    source: 'paste',
    chipOnly: true,
  });
  if (inserted) event.preventDefault();
}
