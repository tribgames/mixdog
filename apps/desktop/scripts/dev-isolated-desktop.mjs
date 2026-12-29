// A Windows desktop of its own for one isolated instance: its windows are shown there, so they paint and take the focus as
// any others do, but no display, taskbar or Alt+Tab of the user ever has them. Whatever it starts runs there too.
import { createRequire } from 'node:module';

const require = createRequire(import.meta.url);

const GENERIC_ALL = 0x10000000;
/** Every write goes to the end, wherever the supervisor's own lines have put it. */
const FILE_APPEND_DATA = 0x4;
const FILE_SHARE_ALL = 0x7;
const OPEN_ALWAYS = 4;
const INVALID_HANDLE = 0xffffffffffffffffn;
const STARTF_USESTDHANDLES = 0x100;
const CREATE_SUSPENDED = 0x4;
const CREATE_NO_WINDOW = 0x08000000;
const CREATE_UNICODE_ENVIRONMENT = 0x400;
const RESUME_FAILED = 0xffffffff;
const WM_CLOSE = 0x10;
/** The class of every system dialog: message boxes, task dialogs, file, folder and colour pickers. */
const DIALOG_CLASS = '#32770';

let win32 = null;

function loadWin32() {
  if (win32) return win32;
  const koffi = require('koffi');
  const k32 = koffi.load('kernel32.dll');
  const u32 = koffi.load('user32.dll');
  koffi.proto('int __stdcall DesktopWindowProc(intptr window, intptr param)');
  win32 = {
    address: (buffer) => BigInt(koffi.address(buffer)),
    CreateDesktopW: u32.func('intptr __stdcall CreateDesktopW(str16, void*, void*, uint32_t, uint32_t, void*)'),
    SetThreadDesktop: u32.func('int __stdcall SetThreadDesktop(intptr)'),
    EnumDesktopWindows: u32.func('int __stdcall EnumDesktopWindows(intptr, DesktopWindowProc*, intptr)'),
    IsWindowVisible: u32.func('int __stdcall IsWindowVisible(intptr)'),
    GetClassNameW: u32.func('int __stdcall GetClassNameW(intptr, void*, int)'),
    InternalGetWindowText: u32.func('int __stdcall InternalGetWindowText(intptr, void*, int)'),
    PostMessageW: u32.func('int __stdcall PostMessageW(intptr, uint32_t, uintptr, intptr)'),
    CreateFileW: k32.func(
      'uintptr __stdcall CreateFileW(str16, uint32_t, uint32_t, void*, uint32_t, uint32_t, intptr)'
    ),
    CreateProcessW: k32.func(
      'int __stdcall CreateProcessW(str16, void*, void*, void*, int, uint32_t, void*, str16, void*, void*)'
    ),
    ResumeThread: k32.func('uint32_t __stdcall ResumeThread(uintptr)'),
    TerminateProcess: k32.func('int __stdcall TerminateProcess(uintptr, uint32_t)'),
    CloseHandle: k32.func('int __stdcall CloseHandle(uintptr)'),
    GetLastError: k32.func('uint32_t __stdcall GetLastError()'),
  };
  return win32;
}

const wide = (text) => Buffer.from(`${text}\0`, 'utf16le');

/** One argument as CommandLineToArgvW reads it back. */
function quoted(argument) {
  if (argument && !/[\s"]/.test(argument)) return argument;
  return `"${argument.replace(/(\\*)"/g, '$1$1\\"').replace(/(\\+)$/, '$1$1')}"`;
}

/** Makes the desktop `name`, which lasts as long as this process or one started on it. */
export function createHiddenDesktop(name) {
  const api = loadWin32();
  const desktop = api.CreateDesktopW(name, null, null, 0, GENERIC_ALL, null);
  if (!desktop) throw new Error(`CreateDesktopW failed (error ${api.GetLastError()}).`);

  function textOf(read, window) {
    const text = Buffer.alloc(512);
    return text.toString('utf16le', 0, read(window, text, 256) * 2);
  }

  return {
    /** Starts `program` there, its output added to the end of `logPath`. It runs nothing before `own` has taken its pid into
     *  what ends it; where that answers false it never runs. */
    spawn(program, args, { cwd, env, logPath, own }) {
      const inheritable = Buffer.alloc(24);
      inheritable.writeUInt32LE(24, 0);
      inheritable.writeUInt32LE(1, 16);
      const log = api.CreateFileW(logPath, FILE_APPEND_DATA, FILE_SHARE_ALL, inheritable, OPEN_ALWAYS, 0, 0);
      if (BigInt(log) === INVALID_HANDLE) throw new Error(`Could not open ${logPath} (error ${api.GetLastError()}).`);
      try {
        const desktopName = wide(name);
        const startup = Buffer.alloc(104);
        startup.writeUInt32LE(104, 0);
        startup.writeBigUInt64LE(api.address(desktopName), 16);
        startup.writeUInt32LE(STARTF_USESTDHANDLES, 60);
        startup.writeBigUInt64LE(BigInt(log), 88);
        startup.writeBigUInt64LE(BigInt(log), 96);
        const environment = wide(
          Object.entries(env)
            .filter(([, value]) => value !== undefined)
            .map(([key, value]) => `${key}=${value}\0`)
            .join('')
        );
        const started = Buffer.alloc(24);
        const ok = api.CreateProcessW(
          program,
          wide([program, ...args].map(quoted).join(' ')),
          null,
          null,
          1,
          CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
          environment,
          cwd,
          startup,
          started
        );
        if (!ok) throw new Error(`Could not start ${program} on its own desktop (error ${api.GetLastError()}).`);
        const handle = started.readBigUInt64LE(0);
        const thread = started.readBigUInt64LE(8);
        const pid = started.readUInt32LE(16);
        let runs = false;
        try {
          if (!own(pid)) throw new Error(`${program} was not started: nothing would end it with its instance.`);
          runs = api.ResumeThread(thread) !== RESUME_FAILED;
          if (!runs) throw new Error(`Could not resume ${program} (error ${api.GetLastError()}).`);
          return { pid };
        } finally {
          if (!runs) api.TerminateProcess(handle, 1);
          api.CloseHandle(thread);
          api.CloseHandle(handle);
        }
      } finally {
        api.CloseHandle(log);
      }
    },
    /** For the dialogs no code of the app opens: Chromium's picker of an `<input type="file">`, an error box of a program it
     *  runs (the app answers its own, src/main/unseen-run.ts). Nobody can answer one there: each is closed, which answers
     *  it as cancelled, and told to `onCancelled` once by its title. Windows reports a new window to another process only
     *  through a message loop, which Node has not, so they are looked for. */
    cancelDialogs(onCancelled, everyMs = 250) {
      // A message reaches only windows of the sending thread's own desktop.
      if (!api.SetThreadDesktop(desktop)) throw new Error(`SetThreadDesktop failed (error ${api.GetLastError()}).`);
      let known = new Set();
      const timer = setInterval(() => {
        const open = new Set();
        api.EnumDesktopWindows(
          desktop,
          (window) => {
            if (api.IsWindowVisible(window) && textOf(api.GetClassNameW, window) === DIALOG_CLASS) open.add(window);
            return 1;
          },
          0
        );
        for (const window of open) {
          if (!known.has(window)) onCancelled(textOf(api.InternalGetWindowText, window));
          api.PostMessageW(window, WM_CLOSE, 0, 0);
        }
        known = open;
      }, everyMs);
      timer.unref();
    },
  };
}
