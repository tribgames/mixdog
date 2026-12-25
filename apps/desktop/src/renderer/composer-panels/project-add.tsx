import { createRoot, type Root } from 'react-dom/client';
import type { DesktopProjectSummary } from '../../shared/contract';
import { projectAddDialogModule } from '../first-screen-deferred';

let root: Root | undefined;

async function addProject(path: string, name: string): Promise<void> {
  await window.mixdogDesktop.addProject(path);
  if (name) await window.mixdogDesktop.renameProject(path, name);
}

/** The app's add-project dialog. It stands in a root of its own: a press in it is one outside the panel, which closes with
 *  it. `onAdded` is given the new project's path. */
export async function openProjectAdd(
  projects: readonly DesktopProjectSummary[],
  onAdded: (path: string) => void
): Promise<void> {
  const { ProjectAddDialogHost } = await projectAddDialogModule.load();
  root ??= createRoot(document.body.appendChild(document.createElement('div')));
  root.render(
    <ProjectAddDialogHost
      ref={(dialog) => dialog?.open()}
      projects={projects}
      onChooseFolder={() => window.mixdogDesktop.chooseProject()}
      onCreateProject={async (path, name) => {
        await addProject(path, name);
        onAdded(path);
      }}
    />
  );
}
