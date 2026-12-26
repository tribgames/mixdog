import { useState, type ComponentProps } from 'react';
import { PullRequestsPane } from '../PullRequestsPane';
import { t } from '../i18n';
import { GithubPanel } from './GithubPanel';
import { GITHUB_SECTIONS, type GithubSection } from './github-model';
import { useSurfaceActive, useSurfaceNavigationReset } from '../surface-activity';
import { Row } from '../ui/group';
import { Select } from '../ui/select';
import './github.css';

export function GithubDock(props: ComponentProps<typeof PullRequestsPane>) {
  const [section, setSection] = useState<'pulls' | GithubSection>(props.repositoryUrl ? 'pulls' : 'repositories');
  const active = useSurfaceActive();
  useSurfaceNavigationReset(active, () => {
    setSection(props.repositoryUrl ? 'pulls' : 'repositories');
  });
  return (
    <div className="github-dock">
      <div className="github-navigation">
        <Row size="sm" title="GitHub">
          <Select
            size="sm"
            label={t('GitHub view')}
            value={section}
            options={[
              { value: 'pulls', label: t('Pull requests') },
              ...GITHUB_SECTIONS.map(([id, title]) => ({ value: id, label: t(title) })),
            ]}
            onChange={(next) => setSection(next)}
          />
        </Row>
      </div>
      {section === 'pulls' ? (
        <PullRequestsPane {...props} />
      ) : (
        <GithubPanel
          key={`${props.projectPath}:${section}`}
          projectPath={props.projectPath}
          repositoryUrl={props.repositoryUrl}
          section={section}
        />
      )}
    </div>
  );
}
