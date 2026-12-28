import type { LucideIcon } from 'lucide-react';

import { t } from './i18n';
import { Tabs } from './ui/segments';

export type SidebarToolbarSection<Id extends string> = {
  id: Id;
  label: string;
  icon: LucideIcon;
};

export function SidebarSectionToolbar<Id extends string>({
  label,
  sections,
  active,
  onChange,
  panels,
}: {
  label: string;
  sections: ReadonlyArray<SidebarToolbarSection<Id>>;
  active: Id;
  onChange(section: Id): void;
  /** The sections are tabs, each tied to its page (`tabPanel` in ui/segments.tsx). */
  panels?: string;
}) {
  const face = ({ icon: Icon, label: name }: SidebarToolbarSection<Id>) => (
    <>
      <Icon size={14} aria-hidden="true" />
      <span>{t(name)}</span>
    </>
  );
  if (panels)
    return (
      <Tabs
        className="sidebar-section-toolbar"
        tabClassName="sidebar-section-tab"
        label={label}
        panels={panels}
        items={sections.map((item) => ({ id: item.id, label: face(item) }))}
        value={active}
        onChange={onChange}
      />
    );
  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: label names the toolbar container without adding a role, which would change screen-reader semantics
    <div className="sidebar-section-toolbar" aria-label={label}>
      {sections.map((item) => (
        <button
          type="button"
          key={item.id}
          className={active === item.id ? 'is-active' : ''}
          aria-pressed={active === item.id}
          onClick={() => onChange(item.id)}
        >
          {face(item)}
        </button>
      ))}
    </div>
  );
}
