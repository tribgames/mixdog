import { app, BrowserWindow } from 'electron';

const MOVES = 1_200;

app.setPath('userData', process.env.MOVED_FRAMES_DIRECTORY as string);
void app.whenReady().then(async () => {
  const window = new BrowserWindow({ show: false, width: 900, height: 600 });
  window.webContents.on('render-process-gone', (_event, details) => {
    console.log(`MOVED_FRAMES_RESULT ${JSON.stringify({ gone: details })}`);
    app.exit(0);
  });
  await window.loadURL('data:text/html,<body></body>');
  const result = await window.webContents.executeJavaScript(`${process.env.MOVED_FRAMES_SCRIPT}
    (async () => {
      document.body.innerHTML = '<div id="a"></div><div id="b"></div>';
      const host = document.createElement('div');
      host.innerHTML = '<section><p>before</p><iframe></iframe><iframe></iframe><p>after</p></section>';
      const frames = [...host.querySelectorAll('iframe')];
      let loads = 0;
      const loaded = frames.map((frame) => new Promise((resolve) => {
        frame.addEventListener('load', () => { loads += 1; resolve(); });
        frame.srcdoc = '<input><div style="height:3000px"></div>';
      }));
      const places = [document.getElementById('a'), document.getElementById('b')];
      places[0].append(host);
      await Promise.all(loaded);
      const inner = frames[0].contentWindow;
      const input = inner.document.querySelector('input');
      input.value = 'typed';
      input.focus({ preventScroll: true });
      inner.scrollTo(0, 500);
      const before = host.innerHTML;
      for (let move = 1; move <= ${MOVES}; move += 1) {
        moving.moveInPage(host, places[move % 2]);
        if (move % 100 === 0) await new Promise((resolve) => setTimeout(resolve));
      }
      return {
        loads,
        value: frames[0].contentDocument.querySelector('input')?.value,
        focused: document.activeElement === frames[0] && inner.document.activeElement === input,
        scrolled: inner.scrollY,
        sameOrder: host.innerHTML === before,
        place: host.parentElement.id,
      };
    })()`);
  console.log(`MOVED_FRAMES_RESULT ${JSON.stringify(result)}`);
  app.exit(0);
});
