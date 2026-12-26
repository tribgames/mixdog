import type { ChromeUiaElement } from '../../browser/chrome-uia';

export interface ComputerCommand {
  action: string;
  steps?: Array<Partial<ComputerCommand> & { action: string }>;
  window?: string;
  window_id?: string;
  frame_id?: string;
  ref?: string;
  element?: number;
  text?: string;
  keys?: string;
  dy?: number;
  amount?: number;
  direction?: 'up' | 'down' | 'left' | 'right';
  app?: string;
  /** drag destination ref. */
  to?: string;
  to_element?: number;
  /** click family without ref: frame pixels; move_window: physical coordinates. */
  x?: number;
  y?: number;
  /** drag destination in frame pixels. */
  to_x?: number;
  to_y?: number;
  /** drag along several frame-pixel points instead of one straight line. */
  waypoints?: Array<{ x: number; y: number }>;
  /** terminate_process: repeated intent for an action with nothing to undo. */
  confirm?: string;
  /** move_window size in physical pixels. */
  width?: number;
  height?: number;
  /** click family: modifier keys held during the click, e.g. "ctrl+shift". */
  modifiers?: string;
  delivery?: 'background' | 'foreground';
  /** Another step of this sequence follows on the same target, so the cursor
   *  theme stays and the post-dispatch settle belongs to the last step. */
  input_continues?: boolean;
  read_only?: boolean;
  /** wait: seconds to pause (0..30). */
  duration?: number;
  /** wait: opt in to ending before `duration` once the window set, foreground, titles and bounds stop changing; otherwise a fixed pause. */
  quiet?: boolean;
  /** verify: predicates, bounded wait, and consecutive satisfied samples. */
  expect?: Array<Record<string, unknown>>;
  timeout_ms?: number;
  stable_samples?: number;
  /** invoke_menu: exact menu labels from the bar down. */
  path?: string[];
  /** zoom: [x0, y0, x1, y1] region in frame pixels. */
  region?: number[];
  /** screenshot display index (0-based) for multi-monitor setups. */
  screen?: number;
  quality?: number;
  maxWidth?: number;
  query?: string;
  role?: string;
  visible_only?: boolean;
  include_noninteractive?: boolean;
  include_structure?: boolean;
  max_elements?: number;
  /** list(kind="history"): how many of the most recent records to return. */
  limit?: number;
  continuation?: string;
  mode?: 'state' | 'som' | 'vision' | 'ax';
  include_ocr?: boolean;
  ocr_language?: string;
  max_ocr_words?: number;
  state?: 'minimize' | 'maximize' | 'restore';
  session_id?: string;
  /** Core-supplied: the values a reply hides, each with its marker. They go to the worker alone, which hides them before it cuts
   *  a text. */
  secrets?: [value: string, marker: string][];
  /** Host-supplied: latest input injection tick seen across every worker, so
   *  another session's synthetic input is not mistaken for the user's. */
  known_injection_tick?: number | null;
  capture_after?: boolean;
  /** Host-supplied on the capture that follows an action: that observation
   *  wants the cheapest fresh state, not a fresh verdict on a provider the
   *  session already found stalled. */
  observation_after?: boolean;
  /** Host-supplied on that capture: the reply may list only the elements that
   *  changed against the observation the model holds (capture-delta.ts). */
  observation_delta?: boolean;
  capture_delay_ms?: number;
  capture_after_mode?: 'state' | 'som' | 'vision' | 'ax';
  capture_after_max_elements?: number;
  capture_after_include_ocr?: boolean;
  capture_after_ocr_language?: string;
  capture_after_max_ocr_words?: number;
  /** inline keeps the frame in the reply; file writes it beside the run. */
  image_output?: string;
  capture_after_image_output?: string;
  /** Declared coordinate space the caller presents observations in (`frame` or `normalized_1000`). */
  coordinate_space?: string;
  /** fill_saved_login: the saved login (username or masked label) and which
   *  of its values goes into the focused field. */
  saved_account?: string;
  field?: string;
  /** fill_saved_login and turn_settle: the runtime's agent turn number for the
   *  session, which scopes a password fill's protection. */
  turn_id?: number;
  /** fill_saved_login and turn_settle: the sending runtime process's owner id
   *  (secret-input.ts SavedLoginTurn). */
  runtime_id?: string;
  /** fill_saved_login run by the core (browser/saved-login-host.ts): do one worker step of the fill and answer the
   *  worker's response unsettled (saved_login_response); the core owns the vault lookup and the order. */
  saved_login_step?: 'check' | 'type';
  /** The value of a `type` step, for the one write. */
  saved_login_text?: string;
  /** The target the check step proved, handed back with the `type` step. */
  saved_login_expected?: Record<string, unknown>;
}

/** One response line from the resident PowerShell host. */
export interface PowerShellResponse {
  id: number;
  ok: boolean;
  result?: {
    text?: string;
    title?: string;
    window_id?: string;
    x?: number;
    y?: number;
    width?: number;
    height?: number;
    [key: string]: unknown;
  };
  error?: string;
}

export interface ComputerFrameMetadata {
  id: string;
  width: number;
  height: number;
  kind: 'window' | 'screen';
  sourceId?: string;
  windowId?: string;
  displayId?: string;
}

export interface ComputerCommandResult {
  text: string;
  /** A fill_saved_login step: the worker's response (ok, error, result), as it came. */
  saved_login_response?: PowerShellResponse;
  /** Trusted status, separate from user-owned text such as clipboard data. */
  isError?: boolean;
  image?: { mimeType: string; data: string };
  frame?: ComputerFrameMetadata;
  captureAttempts?: import('./capture-attempts').CaptureAttempt[];
}

export interface CaptureFrame {
  id: string;
  sessionId: string;
  capturedAt: number;
  kind: 'screen' | 'window';
  sourceId: string;
  nativeBackend?: import('./capture-attempts').NativeCaptureBackend;
  windowId?: string;
  displayId?: string;
  originX: number;
  originY: number;
  physicalWidth: number;
  physicalHeight: number;
  captureWidth: number;
  captureHeight: number;
  windowX?: number;
  windowY?: number;
  windowWidth?: number;
  windowHeight?: number;
  targetWindowX?: number;
  targetWindowY?: number;
  targetWindowWidth?: number;
  targetWindowHeight?: number;
  relatedWindowIds?: string[];
  displayX?: number;
  displayY?: number;
  displayWidth?: number;
  displayHeight?: number;
}

export interface PixelUnavailable {
  code: 'pixel_unavailable';
  reason:
    | 'capture_source_unavailable'
    | 'window_hidden'
    | 'empty_frame'
    | 'blank_black_frame'
    | 'blank_white_frame'
    | 'coordinate_mismatch';
  message: string;
  sampled_pixels?: number;
  near_black_ratio?: number;
  near_white_ratio?: number;
  expected_aspect_ratio?: number;
  actual_aspect_ratio?: number;
}

export interface ComputerElementRecord extends ChromeUiaElement {
  mark: number;
  center_x: number;
  center_y: number;
  frame_id?: string;
  window_id?: string;
}

export interface OcrWordRecord {
  text: string;
  line: number;
  x: number;
  y: number;
  width: number;
  height: number;
  center_x: number;
  center_y: number;
}

export interface ElementAliasTarget {
  kind: 'ref' | 'point';
  ref?: string;
  frameId?: string;
  windowId?: string;
  x?: number;
  y?: number;
}

export interface ComputerInputObservation {
  ready: boolean;
  monitor: string;
  sequence: number;
  /** Why the observation was not foreground-ready, carried so a later refusal
   *  can name the cause instead of pointing at a field the caller may not hold. */
  reason?: string;
}

export interface ComputerObservationGuard {
  includeWindow(windowId: string): void;
  close(): void;
}

export interface ObservedWindowScope {
  primaryWindowId: string;
  relatedWindowIds: string[];
  observedAt: number;
  inputObservation?: ComputerInputObservation;
}

export interface ScreenshotCapture {
  /** Only window-owned render surfaces are eligible for a window capture. */
  route?: 'app_owned' | 'window_surface' | 'composited';
  image?: { mimeType: string; data: string };
  /** Lossless pixels for OCR; never included in the model-facing response. */
  ocrImage?: { data: string; width: number; height: number };
  description: string;
  frameId?: string;
  windowId?: string;
  frame?: CaptureFrame;
  pixelUnavailable?: PixelUnavailable;
  captureAttempts?: import('./capture-attempts').CaptureAttempt[];
}
