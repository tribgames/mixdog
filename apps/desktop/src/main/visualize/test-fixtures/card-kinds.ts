/**
 * One conversation in a real Electron, its window hidden: a tab of every kind the visualize tool opens, each card asking
 * for its picture once the turn's end has released the conversation from memory. The service, the off-screen renders and
 * the vendor scripts are the real ones; only the core's page server is stood in for, with the headers and storage shim
 * it answers with. Prints one CARD_KINDS_RESULT line.
 */
import { randomBytes } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createServer, type IncomingMessage, type ServerResponse } from 'node:http';
import type { AddressInfo } from 'node:net';
import { extname, join } from 'node:path';
import { app, BrowserWindow, nativeImage } from 'electron';

import { withSandboxStorageShim } from '../../../shared/sandbox-storage-shim';
import type { VisualizeInlineContent } from '../../../shared/visualize';
import { createCoreLocalPages, setCoreLocalPages } from '../../core-local-pages';
import { createDesktopVisualize } from '../host';

const directory = process.env.CARD_KINDS_DIRECTORY as string;
app.setPath('userData', join(directory, 'user-data'));
app.on('window-all-closed', () => undefined);

const SESSION = 'cards';
const cwd = join(directory, 'project');

type ServedFile = { type: string; body: Buffer };
/** What each lease serves: a virtual page's files, or a folder. */
const leases = new Map<string, Map<string, ServedFile> | string>();
const TYPES: Record<string, string> = { '.html': 'text/html; charset=utf-8', '.svg': 'image/svg+xml' };

async function servePage(request: IncomingMessage, response: ServerResponse): Promise<void> {
  const [, token = '', ...rest] = decodeURIComponent(new URL(request.url ?? '/', 'http://x').pathname).split('/');
  const lease = leases.get(token);
  const name = rest.join('/');
  const file: ServedFile | undefined =
    typeof lease === 'string'
      ? await readFile(join(lease, name)).then(
          (body) => ({ type: TYPES[extname(name)] ?? 'application/octet-stream', body }),
          () => undefined
        )
      : lease?.get(name);
  if (!file) {
    response.writeHead(404).end();
    return;
  }
  const sandboxed = typeof lease !== 'string';
  const html = sandboxed && file.type.startsWith('text/html');
  const body = html ? Buffer.from(withSandboxStorageShim(file.body.toString('utf8'))) : file.body;
  response.writeHead(200, {
    'Content-Type': file.type,
    'Content-Length': body.length,
    'Cache-Control': 'no-store',
    'X-Content-Type-Options': 'nosniff',
    'Referrer-Policy': 'no-referrer',
    'Allow-CSP-From': '*',
    ...(sandboxed ? { 'Content-Security-Policy': 'sandbox allow-scripts' } : {}),
  });
  response.end(body);
}

/** The core's calls behind `coreLocalPages`, its blob store included (a vendor script is over one request's size). */
function standInCore(origin: () => string) {
  const blobs = new Map<string, Buffer>();
  const lease = (served: Map<string, ServedFile> | string, page: string): string => {
    const token = randomBytes(16).toString('hex');
    leases.set(token, served);
    return `${origin()}/${token}/${page}`;
  };
  const invoke = async (name: string, args: unknown[]): Promise<unknown> => {
    if (name === 'localPageRevokeOwner') return undefined;
    if (name === 'localPageUrlIn') return lease(args[0] as string, args[1] as string);
    if (name !== 'localPageVirtualIn') throw new Error(`unexpected core call ${name}`);
    const files = args[0] as Array<{ path: string; type: string; dataBase64: string | { $blobRef: string } }>;
    const served = new Map<string, ServedFile>();
    for (const { path, type, dataBase64 } of files) {
      const body = typeof dataBase64 === 'string' ? Buffer.from(dataBase64, 'base64') : blobs.get(dataBase64.$blobRef);
      if (!body) throw new Error(`no uploaded body for ${path}`);
      served.set(path, { type, body });
    }
    return lease(served, 'index.html');
  };
  const call = async (method: string, params: unknown): Promise<unknown> => {
    const { digest, offset, bytesB64 = '' } = params as { digest: string; offset: number; bytesB64?: string };
    const held = blobs.get(digest);
    if (method === 'blob/read' && held) return {};
    if (method !== 'blob/put') throw new Error(`${method}: blobNotFound`);
    blobs.set(digest, Buffer.concat([held?.subarray(0, offset) ?? Buffer.alloc(0), Buffer.from(bytesB64, 'base64')]));
    return {};
  };
  return { invoke, call };
}

/** A picture whose left half is `red`, else blue: what an image file and a document's page show here. */
const picture = (width: number, height: number): Buffer => {
  const bitmap = Buffer.alloc(width * height * 4, 255);
  for (let at = 0; at < width * height; at += 1) bitmap[at * 4 + (at % width < width / 2 ? 0 : 2)] = 0;
  return nativeImage.createFromBitmap(bitmap, { width, height }).toPNG();
};

const INLINE: Record<'mermaid' | 'svg' | 'chart' | 'html' | 'markdown', string> = {
  mermaid: [
    'flowchart TD',
    '  A[시작] --> B{로그인?}',
    '  B -->|예| C[대시보드]',
    '  B -->|아니오| D[로그인 화면]',
    '  D --> B',
    '  C --> E[끝]',
  ].join('\n'),
  svg: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 100"><circle cx="50" cy="50" r="40" fill="#c33"/></svg>',
  chart: JSON.stringify({
    xAxis: { type: 'category', data: ['a', 'b', 'c'] },
    yAxis: {},
    series: [{ type: 'bar', data: [3, 5, 2] }],
  }),
  html: '<h1 style="background:#c33;color:#fff">Sketch</h1>',
  markdown: '# Title\n\n- one\n- two\n',
};

/** What a card shows: 'drawn', a single flat colour, or nothing. */
const shows = (thumbnail: string | undefined): string => {
  if (!thumbnail) return 'nothing';
  const bitmap = nativeImage.createFromDataURL(thumbnail).resize({ width: 64 }).toBitmap();
  return bitmap.every((byte, at) => at < 4 || byte === bitmap[at - 4]) ? 'flat' : 'drawn';
};

async function run() {
  const server = createServer((request, response) => void servePage(request, response));
  await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
  const core = standInCore(() => `http://127.0.0.1:${(server.address() as AddressInfo).port}`);
  setCoreLocalPages(
    createCoreLocalPages(
      core.invoke as Parameters<typeof createCoreLocalPages>[0],
      core as unknown as Parameters<typeof createCoreLocalPages>[1]
    )
  );

  await mkdir(cwd, { recursive: true });
  await writeFile(join(cwd, 'page.html'), '<!doctype html><h1 style="background:#c33">Page</h1>');
  await writeFile(join(cwd, 'logo.svg'), INLINE.svg);
  await writeFile(join(cwd, 'photo.png'), picture(640, 400));
  await writeFile(join(cwd, 'report.pdf'), '%PDF-1.4\n');

  const warnings: string[] = [];
  const { warn } = console;
  console.warn = (...parts: unknown[]) => {
    warnings.push(parts.map(String).join(' '));
    warn(...parts);
  };
  const window = new BrowserWindow({ show: false });
  const visualize = createDesktopVisualize({
    window: () => window,
    browserAvailable: () => false,
    versionsDirectory: join(directory, 'versions'),
    invokeDesktopOperation: async (method) => {
      if (method !== 'documentPreviewPagesIn') throw new Error(`unexpected operation ${method}`);
      return { pageCount: 1, pages: [{ mime: 'image/png', base64: picture(300, 420).toString('base64') }] };
    },
  });
  const open = (input: Record<string, unknown>) =>
    visualize.execute({ sessionId: SESSION, cwd, action: 'open', input } as Parameters<typeof visualize.execute>[0]);

  const opened: string[] = ['split'];
  await visualize.setShownSessions([]);
  await visualize.setTurnActive(SESSION, true);
  await open({ targets: ['page.html', 'logo.svg'] });
  for (const [kind, source] of Object.entries(INLINE)) {
    opened.push(kind);
    await open({ content: { kind, source } as VisualizeInlineContent, label: kind });
  }
  for (const [kind, target] of [
    ['image', 'photo.png'],
    ['pdf', 'report.pdf'],
  ]) {
    opened.push(kind);
    await open({ targets: [target] });
  }
  await visualize.setTurnActive(SESSION, false);
  await visualize.settled();
  const released = opened.every((_kind, index) => visualize.tabView(SESSION, `v${index + 1}`) === null);

  const ask = (tabId: string) => visualize.command({ sessionId: SESSION, tabId, action: 'thumbnail', version: 1 });
  const cards: Record<string, string> = {};
  for (const [index, kind] of opened.entries()) cards[kind] = shows((await ask(`v${index + 1}`))?.thumbnail);

  const failed: string[] = [];
  for (const content of [
    { kind: 'mermaid', source: 'flowchart TD\n  A[' },
    { kind: 'html', source: '<!-- nothing to see -->' },
  ] as VisualizeInlineContent[]) {
    const before = warnings.length;
    const result = await visualize.execute({
      sessionId: 'broken',
      cwd,
      action: 'open',
      input: { content, label: content.kind, newTab: true },
    } as Parameters<typeof visualize.execute>[0]);
    const tabId = result.tabs?.at(-1)?.id ?? '';
    const command = { sessionId: 'broken', tabId, action: 'thumbnail', version: 1 } as const;
    await visualize.command(command);
    const answer = await visualize.command(command);
    failed.push(`${content.kind}: ${shows(answer?.thumbnail)}, ${warnings.length - before} warning`);
  }
  await visualize.settled();
  return { released, cards, failed, warnings };
}

app.whenReady().then(
  async () => {
    try {
      console.log(`CARD_KINDS_RESULT ${JSON.stringify(await run())}`);
      app.exit(0);
    } catch (error) {
      console.error(error);
      app.exit(1);
    }
  },
  () => app.exit(1)
);
