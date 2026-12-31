// The pictures of an update's popup that the app draws itself, one object of it in its own tokens: light or dark, and in
// the reader's language. An item of the changelog names one as `drawn:<name>` (docs/release-notes.md).
import {
  ArrowUp,
  Bot,
  ChartPie,
  ChevronDown,
  ChevronRight,
  FileText,
  Folder,
  FolderTree,
  Globe,
  Layers,
  MessageCircle,
  Plus,
  SquareTerminal,
} from 'lucide-react';
import type { ComponentProps, CSSProperties, ReactNode } from 'react';

import { MIXY_AVATAR } from '../../shared/core-src/runtime/shared/agent-avatar.mjs';
import { MascotAvatar } from '../agent-avatar';
import { t } from '../i18n';
import { ProviderIcon } from '../provider-display';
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

type Look = ComponentProps<typeof MascotAvatar>['avatar'];
/** The faces the roles have in the website's post about them. */
const WORKER: Look = { species: 'labrador', accessory: 'collar', expression: 'calm', color: '#f2c94c' };
const REVIEWER: Look = { species: 'shiba', accessory: 'glasses', expression: 'calm', color: '#5cc98a' };
const WEB_SEARCH: Look = { species: 'labrador', accessory: 'none', expression: 'happy', color: '#ef6fb0' };

const Role = ({ look, name, provider, model }: { look: Look; name: string; provider: string; model: string }) => (
  <div className="art-role">
    <MascotAvatar avatar={look} />
    <b>{name}</b>
    <span>
      <ProviderIcon provider={provider} width={13} height={13} />
      {model}
    </span>
  </div>
);

/** What a request carries: the talk before it and `files` files. All but the last `fresh` of them, and then the talk too,
 *  were in an earlier request. */
const Request = ({ files, fresh }: { files: number; fresh: number }) => {
  const again = files > fresh || undefined;
  return (
    <span>
      <i className="is-talk" data-again={again}>
        <MessageCircle size={11} />
      </i>
      {[1, 2, 3].slice(0, files).map((file) => (
        <i key={file} data-again={file <= files - fresh || undefined}>
          <FileText size={11} />
        </i>
      ))}
    </span>
  );
};

/** A colour for each who gives, and what each gave to the chart's columns, from the foot up. */
const GIVERS = ['blue', 'teal', 'gold', 'pink', 'purple'];
const GIVEN = ['32402', '43320', '34032', '43423', '30532', '24443', '43304', '35433', '53043', '44534', '35442'];
const tone = (name: string) => `var(--mx-chart-${name})`;

/** A column of the chart: its pieces lie on each other, and each comes from the one who gave it. */
const Column = ({ pieces, turn }: { pieces: string; turn: number }) => {
  let up = 0;
  return (
    <p>
      {GIVERS.map((name, giver) => {
        const tall = Number(pieces[giver]) * 4;
        if (!tall) return null;
        const style = {
          '--tall': `${tall}px`,
          '--tone': tone(name),
          '--turn': turn,
          '--from': giver * 2 + 1 - turn,
          '--up': `${up}px`,
        };
        up += tall + 2;
        return <i key={name} style={style as CSSProperties} />;
      })}
    </p>
  );
};

/** Everybody before the chart, from one edge of the picture to the other. */
const Crowd = () => (
  <div className="art-crowd">
    {[-4, -2, 0, 2, 4, 6, 8, 10, 12, 14].map((at) => (
      <i key={at} style={{ '--at': at } as CSSProperties} />
    ))}
    {GIVERS.map((name, giver) => (
      <i key={name} className="is-giver" style={{ '--at': giver * 2 + 1, '--tone': tone(name) } as CSSProperties} />
    ))}
  </div>
);

// One act in a window of the app each: something held goes to its place, work goes out to a team, what was read again and
// again is read once, and what several people give becomes one chart.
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
  roles: () => (
    <AppWindow>
      <div className="art-team">
        <Role look={MIXY_AVATAR} name="Lead" provider="anthropic" model="Claude Opus 5.6" />
        <svg
          className="art-ways"
          viewBox="0 0 48 81"
          preserveAspectRatio="xMaxYMid slice"
          fill="none"
          stroke="currentColor"
          aria-hidden="true"
        >
          <path d="M0 40.5h48M20 40.5v-32a8 8 0 0 1 8-8h20M20 40.5v32a8 8 0 0 0 8 8h20" />
        </svg>
        <Role look={WORKER} name="Worker" provider="openai" model="GPT-6.3 Astra" />
        <Role look={REVIEWER} name="Reviewer" provider="google" model="Gemini 4 Neon" />
        <Role look={WEB_SEARCH} name="Web Search" provider="xai" model="Grok 4.7" />
      </div>
    </AppWindow>
  ),
  reading: () => (
    <AppWindow>
      <div className="art-talk">
        <i className="is-mine" />
      </div>
      <div className="art-read">
        <Bot size={18} />
        <p>
          <Request files={1} fresh={1} />
          <Request files={2} fresh={1} />
          <Request files={3} fresh={1} />
        </p>
      </div>
      <div className="art-read is-once">
        <MascotAvatar avatar={MIXY_AVATAR} />
        <p>
          <Request files={3} fresh={3} />
        </p>
      </div>
    </AppWindow>
  ),
  stats: () => (
    <>
      <AppWindow rail={false}>
        <div className="art-chart">
          {GIVEN.map((pieces, turn) => (
            <Column key={pieces} pieces={pieces} turn={turn} />
          ))}
        </div>
      </AppWindow>
      <span className="art-address">
        <Globe size={11} />
        mixdog.ai/stats
      </span>
      <Crowd />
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
