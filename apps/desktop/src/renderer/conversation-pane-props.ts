import type { ReactNode } from 'react';
import type {
  DesktopModelSelection,
  DesktopOrchestrationMode,
  DesktopProjectSummary,
  DesktopPromptContent,
  DesktopSubmitOptions,
  DesktopWorkflowState,
  SessionSnapshot,
} from '../shared/contract';
import type { ConversationView } from './desktop-snapshot-store';
import type { SessionWork } from './session-work';
import type { CommandSurface as CommandSurfaceName, SettingsSection } from './slash-commands';
import type { TranscriptAssistantRowProps } from './TranscriptAssistantRow';

export type ConversationProps = {
  snapshot: ConversationView;
  routeSnapshot: ConversationView;
  /** Pane ownership resolves to this canonical session address. */
  sessionAddress?: string;
  /** The session this pane was pointed at. `sessionAddress` keeps showing the outgoing one until the incoming lane
   *  is read; the composer belongs to this one from the click on, with nothing of it loaded until its lane lands. */
  selectedSessionId?: string;
  /** The selected session's lane cannot be read (it ended, or its read failed): what waits for it is dropped. */
  selectedUnavailable?: boolean;
  promotedDraftId?: string;
  invokeResult: <T>(action: () => T | Promise<T>) => Promise<T | undefined>;
  errors: string[];
  submit: (content: DesktopPromptContent, options?: DesktopSubmitOptions) => Promise<unknown>;
  applySnapshot: (snapshot: SessionSnapshot | null) => void;
  transitioning: boolean;
  composerFocusRequest: number;
  onNewTask: () => void;
  /** Session-pane /clear · /new: close this session's tab and open a New
   *  Task in its place with the session's settings inherited. */
  onClearToNewTask?: (sessionId: string) => void;
  onClearProject: () => void;
  onResumeSession: (id: string) => void;
  onOpenSessions: () => void;
  onOpenProjects: () => void;
  onOpenSettings: (section?: SettingsSection | null) => void;
  projects: DesktopProjectSummary[];
  showProjectSelector: boolean;
  activeProjectPath: string;
  activeProjectLabel: string;
  onSelectProject: (path: string) => void;
  draftMode?: boolean;
  /** Distinct New Task pane identity: pressing New task mints a new one, so
   *  the composer opens clean instead of inheriting the previous draft. */
  draftId?: string;
  draftModelSelection?: DesktopModelSelection | null;
  draftWorkflow?: DesktopWorkflowState | null;
  draftOrchestrationMode?: DesktopOrchestrationMode | null;
  onDraftModelSelection?: (selection: DesktopModelSelection) => void;
  onRoutePreferenceApplied?: (
    selection: DesktopModelSelection,
    options?: { modelChoice?: boolean; agentChat?: boolean }
  ) => void;
  onDraftWorkflow?: (workflow: DesktopWorkflowState) => void;
  onDraftOrchestrationMode?: (mode: DesktopOrchestrationMode) => void;
  onOpenCommandSurface: (surface: CommandSurfaceName) => void;
  /** Context card → Inherit session and /inherit, run in place. The pane holds the source session and its route; the
   *  host creates the heir and opens its tab. */
  onInheritSession?: (sourceSessionId: string, route: DesktopModelSelection) => Promise<void>;
  onOpenFile?: (project: string, rel: string, line?: number, accessToken?: string, column?: number) => void;
  /** Reveals a transcript folder link in the pane's side-dock Files tree. */
  onOpenFolder?: (project: string, rel: string) => void;
  /** The island's changed-files segment: opens the pane's side dock on the
   *  session diff; absent where the surface has no dock. */
  onOpenSessionDiff?: () => void;
  /** The island's jobs panel opens an agent's session. */
  onOpenAgentSession?: (sessionId: string, title: string, ownerSessionId: string) => void;
  /** The session panel's Project row: the sidebar session menu's move. */
  onMoveSessionToProject?: (sessionId: string, projectPath: string) => Promise<void>;
  onAddProject?: (onAdded?: (projectPath: string) => void) => void;
  /** The pane the conversation is drawn in: its session panel shows this session. */
  paneLeafId?: string;
  /** Selector-driven rows retain their component identity through settlement. */
  renderAssistantRow?: (props: TranscriptAssistantRowProps) => ReactNode;
  /** The Goal segment of the composer island. */
  goalIsland?: ReactNode;
  /** Context gauge seated in the composer footer beside the model trigger
   *  on every surface. */
  contextIndicator?: ReactNode;
  /** The last turn's speed and cache hit, on the line under the composer. */
  usageReadout?: ReactNode;
  /** Transcript-only child-agent view: no submit, retry, approval, review, or
   *  other session runtime-mutating controls are mounted. */
  readOnly?: boolean;
  /** Only the focused, visible session performs background review refreshes. */
  reviewActive?: boolean;
  /** The surface is on screen in its pane (focused or not); a parked one
   *  (behind a file or utility tab) docks no approvals, so they float. */
  surfaceVisible?: boolean;
  /** A warm New Task → session commit paints the requested transcript under
   *  the prior watermark for one frame so Chromium uploads its raster before
   *  it becomes visible. Route identity and interaction are already current. */
  warmPaintHandoff?: boolean;
  /** The rich Markdown chunk this session's rows need has not resolved yet.
   *  The timeline stays UNMOUNTED until it has (the surface cover holds the
   *  frame): the timeline mounts once, with the real rows, so the entry
   *  offset is resolved exactly once. */
  transcriptPending?: boolean;
  /** This session's entry settled: populated rows mounted and placed, or none to show. */
  onEntryRevealed?: (sessionKey: string) => void;
  /** This session's entry, its records in hand, stayed unshown with no read out for as long as a read is given. */
  onEntryStalled?: (sessionKey: string) => void;
  /** The transcript is hidden awaiting its reveal. The pane keeps its loading
   *  cover up for as long as this holds. */
  onTranscriptHiddenChange?: (hidden: boolean) => void;
  /** The pane's loading cover, laid over the transcript viewport only: the
   *  composer dock below it stays painted and usable while rows load. */
  transcriptCover?: ReactNode;
  /** The transcript list is held back one frame behind the cover; the shell
   *  and composer are already mounted. */
  transcriptListHeld?: boolean;
  /** Moves on the commit that brings the conversation up to date after the page was away (conversation-return-hold.ts):
   *  that commit is painted as one restore. */
  restoreRevision?: number;
  /** The lane the transcript's rows show while it differs from `snapshot` (held over the page's return,
   *  conversation-return-hold.ts); the composer and every control read `snapshot`. */
  transcriptSnapshot?: ConversationView;
  /** What the session of the rows works on (session-work.ts). */
  sessionWork?: SessionWork;
};
