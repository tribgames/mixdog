import type { DesktopTidyEngine } from '../../shared/contract';
import { CapabilityIcon } from '../CapabilityIcon';
import { t } from '../i18n';
import { Chip } from '../ui/chip';
import { Fold } from '../ui/group';
import { Button } from '../ui/primitives';
import { CHIP_TONES, ExtensionItemList, ExtensionItemRow, ExtensionNote, ExtensionSection } from './extension-detail';
import { engineRowState, type TidyEngineSnapshot, type TidyInstallProgress } from './tidy-status';

type EngineRow = { engine: DesktopTidyEngine } & ReturnType<typeof engineRowState>;

function EngineRows({
  rows,
  retryable,
  busy,
  onInstallEngine,
}: {
  rows: EngineRow[];
  retryable: boolean;
  busy: boolean;
  onInstallEngine(id: string): void;
}) {
  return rows.map(({ engine, tag, description, tone, state }) => (
    <ExtensionItemRow
      key={engine.id}
      icon={<CapabilityIcon name="code-tidy" size={16} />}
      title={engine.title}
      description={description}
      tone={tone}
      control={
        <>
          {tag?.label && <Chip tone={CHIP_TONES[tag.tone ?? 'muted']}>{tag.label}</Chip>}
          {retryable && engine.installable && (state === 'pending' || state === 'failed') ? (
            <Button
              disabled={busy}
              aria-label={t('Install {{name}}', { name: engine.title })}
              onClick={() => onInstallEngine(engine.id)}
            >
              {t(state === 'failed' ? 'Retry' : 'Install')}
            </Button>
          ) : null}
        </>
      }
      dataAttributes={{ 'data-tidy-engine': engine.id }}
    />
  ));
}

export function TidyEngines({
  status,
  installStatus,
  installed,
  busy,
  onInstallEngine,
}: {
  status: TidyEngineSnapshot;
  installStatus: TidyInstallProgress | null;
  /** Feature installed: only then can a single engine be fetched on its own. */
  installed: boolean;
  busy: boolean;
  onInstallEngine(id: string): void;
}) {
  const isInstallingActive = installStatus?.active === true;
  const rows: EngineRow[] = status.engines
    .filter((e) => e.id !== 'ast-grep' && e.id !== 'ast_grep' && !e.kind?.includes('structural'))
    .map((engine) => {
      const installEngine = installStatus?.engines.find((ie) => ie.id === engine.id);
      return { engine, ...engineRowState({ engine, installEngine, isInstallingActive }) };
    });

  // Present, downloading and failed engines stay in view; the ones that only
  // download on first use (or need a host toolchain) fold away.
  const active = rows.filter((row) => row.state !== 'optional');
  const optional = rows.filter((row) => row.state === 'optional');
  const installedCount = rows.filter((row) => row.state === 'installed').length;

  return (
    <>
      <ExtensionSection title={t('Engines')} count={installedCount}>
        <ExtensionItemList>
          <EngineRows
            rows={active}
            retryable={installed && !isInstallingActive}
            busy={busy}
            onInstallEngine={onInstallEngine}
          />
        </ExtensionItemList>
        <ExtensionNote>
          {t('Structural rules are built in; engines download to {{toolsDir}}.', {
            toolsDir: status.toolsDir,
          })}
        </ExtensionNote>
      </ExtensionSection>
      {optional.length > 0 ? (
        <Fold title={t('Not installed')} note={optional.length}>
          <EngineRows rows={optional} retryable={false} busy={busy} onInstallEngine={onInstallEngine} />
        </Fold>
      ) : null}
    </>
  );
}
