import '../../src/renderer/ui/tokens.css';
import '../../src/renderer/styles.css';
import '../../src/renderer/desktop.css';
import '../../src/renderer/pane-layout.css';
import { useEffect, useState } from 'react';
import { createRoot } from 'react-dom/client';
import { SourceControlDock } from '../../src/renderer/SourceControlDock';
import { Select } from '../../src/renderer/ui/select';
import type { DesktopGitFile, DesktopGitStatus } from '../../src/shared/contract';

const VIEW_TABS = {
  changes: '.dock-scm-view-controls [role="radio"]:first-child',
  history: '.dock-scm-view-controls [role="radio"]:last-child',
};

const changedFile = (path: string, overrides: Partial<DesktopGitFile> = {}): DesktopGitFile => ({
  path,
  index: ' ',
  worktree: 'M',
  untracked: false,
  conflicted: false,
  stagedAdditions: 0,
  stagedDeletions: 0,
  unstagedAdditions: 1,
  unstagedDeletions: 0,
  additions: 1,
  deletions: 0,
  ...overrides,
});

const status: DesktopGitStatus = {
  repository: true,
  branch: 'feature/source-control-overlays',
  detached: false,
  unborn: false,
  upstream: true,
  upstreamName: 'origin/feature/source-control-overlays',
  remote: true,
  remoteUrl: 'https://github.com/example/project.git',
  /* The WIDEST corner counts the badges can ever paint (`99+` and a two-digit
     behind): if these fit their button's corner at 290px, every smaller count
     does. */
  ahead: 128,
  behind: 99,
  operation: '',
  files: [
    changedFile('apps/desktop/src/renderer/SourceControlDock.tsx'),
    changedFile('apps/desktop/src/renderer/desktop.css'),
    changedFile('apps/desktop/src/renderer/UtilityDock.tsx'),
    changedFile('docs/notes.md', { index: 'M', worktree: ' ' }),
    changedFile('generated/cache.txt', { index: '?', worktree: '?', untracked: true }),
  ],
};

const MANY_FILES = Array.from({ length: 2000 }, (_, index) =>
  changedFile(
    `apps/desktop/src/renderer/generated/section-${String(Math.floor(index / 50)).padStart(2, '0')}` +
      `/module-${String(index).padStart(4, '0')}.tsx`,
    index % 7 === 0 ? { index: 'M', worktree: ' ' } : {}
  )
);
const manyStatus: DesktopGitStatus = { ...status, files: MANY_FILES };
/** …and the history that goes with it: `gitLog` pages it with skip/limit, so
 *  scrolling — not a `Load more` button — is what fetches page 2 and 3. */
const MANY_COMMITS = Array.from({ length: 120 }, (_, index) => ({
  hash: `${String(index).padStart(4, '0')}aaaaaaaaaaaabbbbbbbbbbbbcccc`,
  shortHash: `${String(index).padStart(4, '0')}aaa`,
  subject: `Generated commit number ${index} on the windowed history surface`,
  author: index % 3 === 0 ? 'Ada Lovelace' : 'Grace Hopper',
  when: `${index + 1} minutes ago`,
  authoredAt: '2026-07-31T09:12:00.000Z',
  pushed: true,
  parents: [] as string[],
  refs: [] as string[],
}));
/** Switched per scenario by `measure`, exactly like `branchMode`. */
let rowMode: 'few' | 'many' = 'few';
/** Every `gitLog` skip the surface asked for in the current scenario. */
const gitLogSkips: number[] = [];
let applyRowMode: (mode: 'few' | 'many') => void = () => {};

/** The four-row fixture every geometry rule was written against… */
const BASE_BRANCHES = [
  { name: 'main', current: false, remote: false, upstream: 'origin/main', lastCommitRelative: '2 days ago' },
  {
    name: 'feature/source-control-overlays',
    current: true,
    remote: false,
    upstream: 'origin/feature/source-control-overlays',
    lastCommitRelative: '3 minutes ago',
  },
  { name: 'release/2026.02', current: false, remote: false, upstream: '', lastCommitRelative: '3 weeks ago' },
  { name: 'origin/main', current: false, remote: true, upstream: '', lastCommitRelative: '2 days ago' },
];
const MANY_BRANCHES = [
  ...BASE_BRANCHES,
  ...Array.from({ length: 36 }, (_, index) => ({
    name: `feature/generated/long-branch-name-${String(index + 1).padStart(2, '0')}`,
    current: false,
    remote: index % 4 === 3,
    upstream: '',
    lastCommitRelative: `${index + 1} days ago`,
  })),
];
/** Switched per scenario by `measure`. */
let branchMode: 'few' | 'many' = 'few';

(window as unknown as { mixdogDesktop: unknown }).mixdogDesktop = {
  gitStatus: async () => (rowMode === 'many' ? manyStatus : status),
  // History surface: long subjects, ref badges and an unpushed head — the
  // exact content that used to wrap the rows into 3-4 lines.
  gitLog: async (_cwd: string, _query: string, skip = 0, limit = 40) => {
    gitLogSkips.push(skip);
    if (rowMode === 'many') return MANY_COMMITS.slice(skip, skip + limit);
    return [
      {
        hash: 'aaaaaaaaaaaabbbbbbbbbbbbccccccccccccdddd',
        shortHash: 'aaaaaaa',
        subject: 'Port the History surface of the Source Control dock to the new grammar',
        author: 'Ada Lovelace',
        when: '2 minutes ago',
        authoredAt: '2026-07-31T09:12:00.000Z',
        pushed: false,
        parents: ['bbbbbbbbbbbb'],
        refs: ['main', 'origin/main', 'v0.9.87'],
      },
      {
        hash: 'bbbbbbbbbbbbccccccccccccddddddddddddeeee',
        shortHash: 'bbbbbbb',
        subject: 'Rewrite the changed-files list with the flat checkbox grammar',
        author: 'Grace Hopper',
        when: '3 hours ago',
        authoredAt: '2026-07-31T06:00:00.000Z',
        pushed: true,
        parents: ['cccccccccccc'],
        refs: [],
      },
      {
        hash: 'ccccccccccccddddddddddddeeeeeeeeeeeeffff',
        shortHash: 'ccccccc',
        subject: 'Fix',
        author: 'mixdog-bot',
        when: 'yesterday',
        authoredAt: '2026-07-30T10:00:00.000Z',
        pushed: true,
        parents: [],
        refs: ['release/2026.02'],
      },
    ];
  },
  gitShow: async (_cwd: string, hash: string) => ({
    hash,
    shortHash: hash.slice(0, 7),
    subject: 'Port the History surface of the Source Control dock to the new grammar',
    author: 'Ada Lovelace',
    email: 'ada@example.com',
    authoredAt: '2026-07-31T09:12:00.000Z',
    parents: ['bbbbbbbbbbbb'],
    files: [
      { path: 'apps/desktop/src/renderer/SourceControlDock.tsx', status: 'M', additions: 132, deletions: 96 },
      { path: 'apps/desktop/src/renderer/desktop.css', status: 'M', additions: 74, deletions: 48 },
    ],
  }),
  // A REAL round trip, not an already-resolved promise: the branch panel opens
  // instantly and its rows land one IPC later, which is exactly the sequence
  // the panel's height has to survive.
  gitBranches: async () => {
    await new Promise((resolve) => setTimeout(resolve, 80));
    return branchMode === 'many' ? MANY_BRANCHES : BASE_BRANCHES;
  },
  gitStage: async () => {},
  gitUnstage: async () => {},
  gitCommit: async () => '',
  gitFetch: async () => '',
  gitPull: async () => '',
  gitPush: async () => '',
};

function Probe() {
  const [slot, setSlot] = useState<HTMLElement | null>(null);
  const [rows, setRows] = useState<'few' | 'many'>('few');
  useEffect(() => {
    applyRowMode = setRows;
  }, []);
  return (
    <>
      <header className="utility-dock-header" data-panel-header="source-control">
        <div className="utility-dock-title">
          <b>Source Control</b>
        </div>
        <span className="utility-dock-header-actions utility-dock-scm-actions" ref={setSlot} />
      </header>
      <SourceControlDock
        projectPath="C:\\work\\mixdog"
        status={rows === 'many' ? manyStatus : status}
        statusReady={true}
        loading={false}
        statusError=""
        onRefreshStatus={async () => {}}
        headerSlot={slot}
        active={true}
        readinessKey="probe"
        onReadyChange={() => {}}
        projectSelect={
          <span id="project-select">
            <Select
              size="sm"
              label="Switch project"
              value="C:\\work\\mixdog"
              options={[
                { value: 'C:\\work\\mixdog', label: 'mixdog' },
                { value: 'C:\\work\\other', label: 'other' },
              ]}
              onChange={() => {}}
            />
          </span>
        }
      />
    </>
  );
}

createRoot(document.getElementById('pane') as HTMLElement).render(<Probe />);

const frames = () =>
  new Promise<void>((resolve) => {
    requestAnimationFrame(() => requestAnimationFrame(() => setTimeout(() => resolve(), 20)));
  });
const nextFrame = async () => {
  await new Promise<void>((resolve) => setTimeout(() => resolve(), 16));
};
/** Past the branch IPC's round trip, then two more frames. */
const settleFrames = async () => {
  await new Promise<void>((resolve) => setTimeout(() => resolve(), 200));
  await frames();
};

const round = (value: number) => Math.round(value * 100) / 100;

const rectFrom = (element: Element | null) => {
  if (!element) return null;
  const rect = element.getBoundingClientRect();
  return {
    left: round(rect.left),
    top: round(rect.top),
    right: round(rect.right),
    bottom: round(rect.bottom),
    width: round(rect.width),
    height: round(rect.height),
  };
};

const rectOf = (selector: string) => rectFrom(document.querySelector(selector));

const click = async (selector: string) => {
  const element = document.querySelector<HTMLElement>(selector);
  if (!element) throw new Error(`probe: missing ${selector}`);
  element.click();
  await frames();
};

const labelReport = (selector: string) => {
  const element = document.querySelector<HTMLElement>(selector);
  if (!element) return { selector, rendered: false };
  const rect = element.getBoundingClientRect();
  const visible = rect.width > 0 && rect.height > 0;
  return {
    selector,
    rendered: visible,
    text: element.textContent || '',
    width: round(rect.width),
    // A truncated label whose box is narrower than a few glyphs is the "P."
    // stub the user reported.
    clipped: element.scrollWidth > element.clientWidth + 1,
    fullWidth: element.scrollWidth,
  };
};

const rectIn = (row: Element, selector: string) => rectFrom(row.querySelector(selector));

const searchBoxReport = (selector: string) => {
  const element = document.querySelector(selector);
  if (!element) return null;
  const rect = element.getBoundingClientRect();
  const style = window.getComputedStyle(element);
  const icon = rectIn(element, 'svg');
  const field = rectIn(element, 'input');
  const number = (value: string) => round(Number.parseFloat(value) || 0);
  return {
    left: round(rect.left),
    top: round(rect.top),
    right: round(rect.right),
    bottom: round(rect.bottom),
    width: round(rect.width),
    height: round(rect.height),
    paddingLeft: number(style.paddingLeft),
    paddingRight: number(style.paddingRight),
    borderWidth: number(style.borderTopWidth),
    radius: number(style.borderTopLeftRadius),
    iconInset: icon ? round(icon.left - rect.left) : null,
    iconWidth: icon ? round(icon.width) : null,
    textInset: field ? round(field.left - rect.left) : null,
  };
};

const lineReport = (element: Element | null, name: string) => {
  if (!element) return { name, rendered: false };
  const box = element as HTMLElement;
  const rect = box.getBoundingClientRect();
  const style = getComputedStyle(box);
  // `display:none` collapses the rect, but `visibility:hidden` / `opacity:0`
  // keep a full-sized box, so both signals are needed.
  const painted = style.display !== 'none' && style.visibility !== 'hidden' && Number(style.opacity || '1') > 0.01;
  return {
    name,
    rendered: rect.width > 0 && rect.height > 0,
    visible: rect.width > 0 && rect.height > 0 && painted,
    // The commit subject is allowed TWO lines (a -webkit-line-clamp box), so
    // its rule counts line boxes instead of asking for an unwrapped line.
    lineHeight: round(Number.parseFloat(style.lineHeight) || 0),
    text: box.textContent || '',
    left: round(rect.left),
    top: round(rect.top),
    right: round(rect.right),
    bottom: round(rect.bottom),
    width: round(rect.width),
    height: round(rect.height),
    // scrollHeight beyond the box height means the line wrapped.
    wrapped: box.scrollHeight > box.clientHeight + 1,
    clipped: box.scrollWidth > box.clientWidth + 1,
  };
};

/** The scroll geometry a WINDOWED list has to keep truthful: the container's
 *  own scroll height, where it currently sits, and the two spacers that stand
 *  in for the rows that are not mounted (SourceControlDock `useRowWindow`). */
const scrollMetrics = (selector: string) => {
  const node = document.querySelector<HTMLElement>(selector);
  if (!node) return null;
  const style = getComputedStyle(node);
  return {
    clientHeight: round(node.clientHeight),
    scrollHeight: round(node.scrollHeight),
    scrollTop: round(node.scrollTop),
    padding: round((parseFloat(style.paddingTop) || 0) + (parseFloat(style.paddingBottom) || 0)),
    spacers: [...node.querySelectorAll<HTMLElement>('.dock-scm-row-spacer')].map((spacer) =>
      round(spacer.getBoundingClientRect().height)
    ),
    scrollable: node.scrollHeight > node.clientHeight + 1,
  };
};

/** Scrolls a list and waits for the window to re-render around the new
 *  position (and for any page it asks for on the way). */
const scrollList = async (selector: string, top: number) => {
  const node = document.querySelector<HTMLElement>(selector);
  if (!node) throw new Error(`probe: missing ${selector}`);
  node.scrollTop = top;
  await frames();
  await frames();
  return node;
};

/** Count of "Show N more" / "Load more" pager controls; the lists must render none. */
const pagerControls = () =>
  document.querySelectorAll('.dock-scm-load-more').length +
  [...document.querySelectorAll('button')].filter((button) =>
    /^(Show \d+ more|Load more)$/.test((button.textContent || '').trim())
  ).length;

const measure = async (scenario: {
  width: number;
  height: number;
  branches?: 'few' | 'many';
  rows?: 'few' | 'many';
}) => {
  const { width, height } = scenario;
  branchMode = scenario.branches === 'many' ? 'many' : 'few';
  // The changed-file / history fixtures are swapped through React state, so
  // the dock re-renders with the list the scenario asks for.
  rowMode = scenario.rows === 'many' ? 'many' : 'few';
  gitLogSkips.length = 0;
  applyRowMode(rowMode);
  await frames();
  const dock = document.getElementById('dock') as HTMLElement;
  const shell = document.getElementById('shell') as HTMLElement;
  shell.style.height = `${window.innerHeight}px`;
  // The dock carries its width as an inline custom property in the real app
  // (UtilityDock.tsx:1094-1095); the 300px floor is overridden so the probe
  // can also sit at the ~290px the user reported.
  dock.style.width = `${width}px`;
  dock.style.minWidth = `${width}px`;
  dock.style.setProperty('--utility-dock-width', `${width}px`);
  dock.style.setProperty('--utility-dock-min-width', `${width}px`);
  await frames();
  const viewport = { width: window.innerWidth, height: window.innerHeight };
  const report: Record<string, unknown> = {
    dockWidth: width,
    shellHeight: height,
    requestedHeight: height,
    branchMode,
    viewport,
    dock: rectOf('.utility-dock'),
    panel: rectOf('.dock-source-control'),
    stage: rectOf('.dock-scm-view-stage'),
    toolbar: rectOf('.dock-scm-toolbar'),
    headerRow: rectOf('.utility-dock-header'),
    headerTitle: rectOf('.utility-dock-header .utility-dock-title'),
    headerFetchCount: document.querySelectorAll('.dock-scm-header-fetch').length,
    toolbarActionLabels: [...document.querySelectorAll('.dock-scm-toolbar .dock-scm-remote-verb')].map(
      (node) => node.textContent || ''
    ),
    // Branch, Push and Fetch must split the width evenly.
    toolbarSections: [...document.querySelectorAll('.dock-scm-toolbar-section')].map((section) => {
      const rect = section.getBoundingClientRect();
      return {
        kind:
          [...section.classList].find(
            (name) => name.startsWith('dock-scm-toolbar-') && name !== 'dock-scm-toolbar-section'
          ) || '',
        left: round(rect.left),
        top: round(rect.top),
        right: round(rect.right),
        width: round(rect.width),
        height: round(rect.height),
      };
    }),
    remoteLabel: lineReport(document.querySelector('.dock-scm-remote-label'), 'remote-label'),
    remoteVerb: lineReport(document.querySelector('.dock-scm-remote-verb'), 'remote-verb'),
    remoteIcon: Boolean(document.querySelector('.dock-scm-remote-button > svg')),
    labels: [
      labelReport('.dock-scm-remote-button > span'),
      labelReport('.dock-scm-branch-button > span'),
      labelReport('#project-select .mx-select-value'),
    ],
    // Ahead rides the Push corner and behind rides the Fetch corner: each
    // badge is measured on its OWN button, with its digits and its direction
    // arrow, and the old band under the toolbar must not come back.
    syncBadges: [...document.querySelectorAll('.dock-scm-ahead-behind')].map((node, index) => ({
      ...lineReport(node, `sync-badge-${index}`),
      direction: (node as HTMLElement).dataset.direction || '',
      arrow: lineReport(node.querySelector('svg'), `sync-arrow-${index}`),
      section:
        [...(node.parentElement?.classList || [])].find(
          (name) => name.startsWith('dock-scm-toolbar-') && name !== 'dock-scm-toolbar-section'
        ) || '',
    })),
    syncBands: document.querySelectorAll('.dock-scm-sync').length,
    // Changes tab: the shared filter box is the top of the dock's CONTROL
    // STACK, so it shares the Changes | History bar's edges, and it is the
    // SAME component as the History box (height + insets).
    changesFilter: searchBoxReport('.dock-scm-view-controls .mx-field'),
    changesRow: rectOf('.dock-scm-file'),
    // The select-all header checkbox and EVERY row checkbox must sit on one x
    // column: same gutter, same box width, so the left edge reads as one
    // column (jsdom cannot measure this either).
    checkAll: rectOf('.dock-scm-check-all input[type="checkbox"]'),
    rowChecks: [...document.querySelectorAll('.dock-scm-file input[type="checkbox"]')].map(rectFrom),
    // Path truncation (ScmPathText): jsdom cannot tell
    // whether the FILE NAME survived the narrow dock, so the name box, the
    // path column it sits in and the tooltip are measured here.
    changesFiles: [...document.querySelectorAll('.dock-scm-file')].map((row, index) => ({
      index,
      path: row.querySelector('.dock-scm-file-main')?.getAttribute('title') || '',
      copy: rectIn(row, '.dock-scm-file-copy'),
      tooltip: row.querySelector('.dock-scm-file-copy')?.getAttribute('title') || '',
      name: lineReport(row.querySelector('.dock-scm-file-name'), 'file-name'),
      directory: lineReport(row.querySelector('.dock-scm-file-path'), 'file-directory'),
    })),
  };

  // The changed-file list is SCROLLED, never paged: no `Show N more` control
  // may exist, only a window of rows may be mounted, and the container's own
  // scroll height must describe the WHOLE set.
  report.rowMode = rowMode;
  report.changesTotal = (rowMode === 'many' ? MANY_FILES : status.files).length;
  report.changesRendered = document.querySelectorAll('.dock-scm-file').length;
  report.changesRowHeight = rectOf('.dock-scm-file')?.height ?? 0;
  report.changesScroll = scrollMetrics('.dock-scm-scroll');
  report.pagerControls = pagerControls();
  if (rowMode === 'many') {
    const list = await scrollList('.dock-scm-scroll', 10_000_000);
    report.changesScrollEnd = scrollMetrics('.dock-scm-scroll');
    report.changesRenderedEnd = document.querySelectorAll('.dock-scm-file').length;
    report.changesLastRendered =
      [...document.querySelectorAll('.dock-scm-file-main')].at(-1)?.getAttribute('title') || '';
    report.changesLastExpected = MANY_FILES[MANY_FILES.length - 1].path;
    list.scrollTop = 0;
    await frames();
  }

  const openBranchPanel = () => {
    const trigger = document.querySelector<HTMLElement>('.dock-scm-branch-button');
    if (!trigger) throw new Error('probe: missing .dock-scm-branch-button');
    trigger.click();
  };
  openBranchPanel();
  await nextFrame();
  report.branchPanelFirst = rectOf('.dock-scm-branch-picker');
  report.branchPanelFirstLoading = Boolean(
    [...document.querySelectorAll('.dock-scm-branch-list > p')].some((node) =>
      (node.textContent || '').includes('Loading')
    )
  );
  await settleFrames();
  report.branchPanelSettled = rectOf('.dock-scm-branch-picker');
  report.branchPanel = report.branchPanelSettled;
  report.branchTrigger = rectOf('.dock-scm-branch-button');
  report.branchRows = document.querySelectorAll('.dock-scm-branch-row').length;
  // The list owns ONE height and scrolls inside it; with the many-branch
  // fixture that overflow is what keeps the panel's box stable.
  report.branchList = rectOf('.dock-scm-branch-list');
  report.branchListScroll = (() => {
    const list = document.querySelector('.dock-scm-branch-list');
    if (!list) return null;
    return {
      clientHeight: round(list.clientHeight),
      scrollHeight: round(list.scrollHeight),
      scrollable: list.scrollHeight > list.clientHeight + 1,
    };
  })();
  await click('.dock-scm-branch-button');
  // Cached reopen: the branches are already in state, so the loading row and
  // the rows render together and then the loading row leaves.
  openBranchPanel();
  await nextFrame();
  report.branchPanelReopenFirst = rectOf('.dock-scm-branch-picker');
  await settleFrames();
  report.branchPanelReopenSettled = rectOf('.dock-scm-branch-picker');
  await click('.dock-scm-branch-button');

  // The commit button is ONE action as wide as the fields over it.
  report.commitButton = rectOf('.dock-scm-commit > button');
  report.commitRow = rectOf('.dock-scm-commit > .mx-field');
  report.commitControls = document.querySelectorAll('.dock-scm-commit > button').length;

  // Tab bar: two EQUAL halves spanning the panel width.
  report.tabBar = rectOf('.dock-scm-view-controls .mx-segments');
  report.tabs = Object.entries(VIEW_TABS).map(([option, selector]) => ({
    option,
    ...rectOf(selector),
    label: lineReport(document.querySelector(`${selector} > span`), 'tab-label'),
  }));

  // History rows: fixed height, one-line title, byline, trailing indicators.
  await click(VIEW_TABS.history);
  await frames();
  await frames();
  report.historyRows = [...document.querySelectorAll('.dock-scm-commit-row')].map((row, index) => ({
    index,
    ...(row.getBoundingClientRect
      ? {
          height: round(row.getBoundingClientRect().height),
          width: round(row.getBoundingClientRect().width),
          right: round(row.getBoundingClientRect().right),
        }
      : {}),
    overflows: row.scrollWidth > row.clientWidth + 1,
    title: lineReport(row.querySelector('.dock-scm-commit-info > b'), 'title'),
    byline: lineReport(row.querySelector('.dock-scm-commit-info > small'), 'byline'),
    refs: rectIn(row, '.dock-scm-refs'),
    unpushed: Boolean(row.querySelector('.dock-scm-unpushed')),
    graphRail: Boolean(row.querySelector('svg.dock-scm-graph')),
  }));
  // History tab: same rule for the sticky `Search commits` box.
  report.historySearch = searchBoxReport('.dock-scm-view-controls .mx-field');
  report.historyRow = rectOf('.dock-scm-history .dock-scm-commit-row');
  report.historyRendered = document.querySelectorAll('.dock-scm-history .dock-scm-commit-row').length;
  report.historyScroll = scrollMetrics('.dock-scm-history');
  report.historySkips = [...gitLogSkips];
  if (rowMode === 'many') {
    // Scrolling towards the end IS the pager now: the next `gitLog` page has
    // to arrive without a button, and the loaded set has to keep growing.
    const list = await scrollList('.dock-scm-history', 10_000_000);
    await settleFrames();
    await scrollList('.dock-scm-history', 10_000_000);
    await settleFrames();
    report.historyScrollEnd = scrollMetrics('.dock-scm-history');
    report.historyRenderedEnd = document.querySelectorAll('.dock-scm-history .dock-scm-commit-row').length;
    report.historySkips = [...gitLogSkips];
    report.historyPagerControls = pagerControls();
    list.scrollTop = 0;
    await frames();
  }

  // Commit detail header (title, author, short SHA, and the copy control in
  // the header's action cluster beside Back).
  const firstRow = document.querySelector<HTMLElement>('.dock-scm-commit-row');
  if (firstRow) {
    firstRow.click();
    await frames();
    await frames();
  }
  report.commitHeader = rectOf('.dock-scm-commit-header');
  report.commitHeaderTitle = lineReport(document.querySelector('.dock-scm-commit-headline > b'), 'detail-title');
  report.commitHeaderMeta = rectOf('.dock-scm-commit-meta');
  // Copying lives in the header's action cluster, not on the byline SHA
  // (source-control-commit-detail.tsx) — the Back button is its sibling.
  report.commitCopy = rectOf('.dock-scm-commit-actions > button');
  // The header's CONTENT, not just its boxes: author and short SHA, plus the
  // file rows the detail lists.
  report.commitHeaderAuthor = lineReport(document.querySelector('.dock-scm-commit-author > span'), 'detail-author');
  report.commitHeaderSha = lineReport(document.querySelector('.dock-scm-commit-sha code'), 'detail-sha');
  report.commitFileRows = document.querySelectorAll('.dock-scm-commit-file').length;
  const back = document.querySelector<HTMLElement>('.dock-scm-commit-actions > button:last-child');
  if (back) {
    back.click();
    await frames();
  }
  await click(VIEW_TABS.changes);
  return report;
};

(window as unknown as { __probe: unknown }).__probe = {
  async run(
    scenarios: Array<{
      width: number;
      height: number;
      branches?: 'few' | 'many';
      rows?: 'few' | 'many';
    }>
  ) {
    const results = [];
    for (const scenario of scenarios) {
      results.push(await measure(scenario));
    }
    return results;
  },
};
