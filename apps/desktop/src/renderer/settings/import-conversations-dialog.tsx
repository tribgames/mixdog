import { useRef } from 'react';
import { isConversationImportJobActive } from '../../shared/contract-import';
import { t } from '../i18n';
import { SHOW_IMPORTED_CHATS_EVENT } from '../import-conversation-events';
import { importJobStore } from '../import-job-store';
import { Dialog } from '../ui/dialog';
import { desktopApi, useImportJob, useImportListing } from './import-conversations-hooks';
import { importSelectionPayload } from './import-conversations-model';
import { ImportJobView, ImportPicker, importFrame } from './import-conversations-parts';
import './import-conversations-dialog.css';

export { adoptImportJob } from './import-conversations-hooks';

export function ImportConversationsDialog({ onClose }: { onClose(): void }) {
  const api = desktopApi();
  const listing = useImportListing(api);
  const { job, jobMode, starting, error, setError, start, stop } = useImportJob(api, onClose);

  const jobRef = useRef(job);
  jobRef.current = job;
  // Closing a finished summary acknowledges it, so it is not shown again on reopen.
  const close = () => {
    const shown = jobRef.current;
    if (shown && !isConversationImportJobActive(shown)) importJobStore.acknowledge(shown.jobId);
    onClose();
  };
  const chooseFile = async () => {
    setError('');
    setError(await listing.chooseFile());
  };

  const startImport = () => {
    const { list, selection, selectedCount, settled, singleRow } = listing;
    if (!list || !settled || selectedCount === 0) return;
    void start(importSelectionPayload(selection, list.viewId), singleRow !== null, singleRow);
  };

  const viewChats = () => {
    window.dispatchEvent(new Event(SHOW_IMPORTED_CHATS_EVENT));
    close();
  };

  const batchJob = job && jobMode === 'batch' ? job : null;
  const running = batchJob !== null && isConversationImportJobActive(batchJob);
  const busy = starting || (job !== null && jobMode === 'single');

  return (
    <Dialog
      size="middle"
      closeLabel={t('Close import')}
      onClose={close}
      {...importFrame({
        batchJob,
        running,
        showEmpty: listing.showEmpty,
        selectedCount: listing.selectedCount,
        canContinue: listing.singleRow !== null,
        busy,
        onStop: stop,
        onViewChats: viewChats,
        onStart: startImport,
      })}
      error={batchJob ? '' : error}
    >
      {batchJob ? (
        <ImportJobView job={batchJob} running={running} />
      ) : (
        <ImportPicker listing={listing} busy={busy} onChooseFile={() => void chooseFile()} />
      )}
    </Dialog>
  );
}
