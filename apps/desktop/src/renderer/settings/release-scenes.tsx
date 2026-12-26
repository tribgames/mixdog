// The pictures of an update's popup that the app draws itself, one object of it in its own tokens: light or dark, and in
// the reader's language. An item of the changelog names one as `drawn:<name>` (docs/release-notes.md).
import {
  ArrowUp,
  Bot,
  ChartPie,
  ChevronDown,
  ChevronRight,
  Folder,
  FolderTree,
  Layers,
  MessageCircle,
  Plus,
  SquareTerminal,
} from 'lucide-react';
import type { ReactNode } from 'react';

import { t } from '../i18n';
import { DRAWN_PICTURES, type DrawnPicture, drawnName } from './changelog';
import './release-scenes.css';

/** The drawn picture an item names; null for a file, or a name this build does not know. */
export const drawnPicture = (picture: string | undefined): DrawnPicture | null =>
  DRAWN_PICTURES.find((name) => name === drawnName(picture)) ?? null;

const CAPTIONS = ['M0 5h10', 'M1 1h8v8H1z', 'm0 0 10 10M10 0 0 10'];

const Pointer = () => (
  <svg className="art-pointer" width="16" height="22" viewBox="0 0 16 22" aria-hidden="true">
    <path
      d="M1.5 1.5v15.2l3.6-3.3 2.6 6.1 2.7-1.2-2.6-6h4.9z"
      fill="#fff"
      stroke="#14171d"
      strokeWidth="1.2"
      strokeLinejoin="round"
    />
  </svg>
);

const Talk = () => (
  <div className="art-talk">
    <i className="is-mine" />
    <i />
    <i />
  </div>
);

function AppWindow({
  className = '',
  rail = true,
  held,
  children,
}: {
  className?: string;
  rail?: boolean;
  /** What holds it, over the whole of it. */
  held?: ReactNode;
  children: ReactNode;
}) {
  return (
    <div className={`art-window ${className}`}>
      <header>
        {CAPTIONS.map((path) => (
          <svg key={path} viewBox="0 0 10 10" fill="none" stroke="currentColor" aria-hidden="true">
            <path d={path} />
          </svg>
        ))}
      </header>
      {rail && (
        <nav>
          <MessageCircle size={12} />
          <Bot size={12} />
          <Layers size={12} />
          <Folder size={12} />
        </nav>
      )}
      <div className="art-sheet">{children}</div>
      {held}
    </div>
  );
}

// Three acts in one window of the app each: something is held, goes to its place and rests there.
const SCENES: Record<DrawnPicture, () => ReactNode> = {
  composer: () => (
    <AppWindow>
      <Talk />
      <div className="art-composer">
        <Plus size={14} />
        <b>Claude Opus 5.6</b>
        <span className="art-effort">High</span>
        <ChevronDown size={12} />
        <span className="art-slot">
          <i className="art-mark" />
          <span className="art-held art-chip">
            <ChartPie size={13} />
            {t('Usage')}
            <b>48%</b>
            <Pointer />
          </span>
        </span>
        <span className="art-send">
          <ArrowUp size={15} />
        </span>
      </div>
    </AppWindow>
  ),
  panels: () => (
    <AppWindow>
      <Talk />
      <span className="art-line-in" />
      <div className="art-dock">
        <section>
          <header>
            <FolderTree size={13} />
            {t('Files')}
          </header>
          <p>
            <ChevronRight size={11} />
            docs
          </p>
          <p>
            <ChevronRight size={11} />
            src
          </p>
        </section>
        <section className="art-place-to">
          <i className="art-mark" />
          <div className="art-held art-terminal">
            <header>
              <SquareTerminal size={13} />
              {t('Terminal')}
            </header>
            <pre>
              {'> npm run dev\n'}
              <i>➜</i> <u>localhost:5173</u>
            </pre>
            <Pointer />
          </div>
        </section>
      </div>
    </AppWindow>
  ),
  windows: () => (
    <>
      <AppWindow className="is-origin">
        <div className="art-tabs">
          <span>
            <MessageCircle size={11} />
            {t('New task')}
          </span>
          <span className="is-gone" />
        </div>
        <Talk />
        <span className="art-line-in" />
      </AppWindow>
      <AppWindow className="art-held is-own" rail={false} held={<Pointer />}>
        <div className="art-tabs">
          <b>
            <MessageCircle size={11} />
            {t('Shop page')}
          </b>
        </div>
        <Talk />
      </AppWindow>
    </>
  ),
};

export function ReleaseScene({ name }: { name: DrawnPicture }) {
  return (
    <div className={`release-art is-${name}`} aria-hidden="true">
      {SCENES[name]()}
    </div>
  );
}
