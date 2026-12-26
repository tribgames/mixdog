import { useId } from 'react';
import { t } from './i18n';
import type { SubmenuItemProps } from './submenu';
import { Switch } from './ui/switch';

type RouteSheetSwitchProps = {
  enabled: boolean;
  disabled: boolean;
  /** Its place among the sheet's pane rows: resting on it closes an open pane. */
  itemProps?: SubmenuItemProps;
  onChange(enabled: boolean): void;
};

/** Daybreak Blue for this route only (unlike Auto, which is global). The
 *  product name stays untranslated; the hint carries the meaning. */
export function RouteDaybreakToggle(props: RouteSheetSwitchProps) {
  return (
    <RouteSheetSwitch
      label="Daybreak Blue"
      description={t('Broader access for defensive cybersecurity work')}
      dataRow="daybreak"
      {...props}
    />
  );
}

function RouteSheetSwitch({
  label,
  description,
  dataRow,
  enabled,
  disabled,
  itemProps,
  onChange,
}: RouteSheetSwitchProps & { label: string; description?: string; dataRow?: string }) {
  const id = useId();
  return (
    <div className="route-sheet-row route-sheet-toggle" title={description} data-route-toggle={dataRow} {...itemProps}>
      <label className="route-sheet-label" htmlFor={id}>
        {label}
      </label>
      <Switch id={id} label={label} checked={enabled} disabled={disabled} onChange={onChange} />
    </div>
  );
}
