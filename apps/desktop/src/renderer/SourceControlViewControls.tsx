import { t } from './i18n';
import { SearchField } from './ui/fields';
import { Segmented } from './ui/segments';

export type SourceControlView = 'changes' | 'history';

export function SourceControlViewControls({
  fileCount,
  fileFilter,
  historyQuery,
  view,
  onFileFilterChange,
  onHistoryQueryChange,
  onViewChange,
}: {
  fileCount: number;
  fileFilter: string;
  historyQuery: string;
  view: SourceControlView;
  onFileFilterChange(value: string): void;
  onHistoryQueryChange(value: string): void;
  onViewChange(view: SourceControlView): void;
}) {
  const changes = view === 'changes';
  return (
    <div className="dock-scm-view-controls">
      <SearchField
        size="sm"
        value={changes ? fileFilter : historyQuery}
        label={changes ? t('Filter changed files') : t('Search commits')}
        placeholder={changes ? t('Filter') : t('Search commits')}
        onChange={changes ? onFileFilterChange : onHistoryQueryChange}
      />
      <Segmented
        size="sm"
        fill
        label={t('Changes or history')}
        value={view}
        options={[
          { value: 'changes', label: fileCount > 0 ? `${t('Changes')} ${fileCount}` : t('Changes') },
          { value: 'history', label: t('History') },
        ]}
        onChange={onViewChange}
      />
    </div>
  );
}
