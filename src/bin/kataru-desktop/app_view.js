// アプリ画面に注入し、タイトルバーの表示に必要な状態を伝える。
(() => {
  if (window.top !== window) return;
  // 画面側で、タイトルバーと重なる操作（サイドバーの開閉ボタンなど）を出し分けるための目印。
  window.kataruDesktop = true;
  // ウインドウの切り替えでフォーカスが移ったら、アクティブ状態を確認し直してもらう。
  window.addEventListener('focus', () => window.ipc.postMessage('activation'));
  window.addEventListener('blur', () => window.ipc.postMessage('activation'));

  // ブラウザ既定のコンテキストメニューは出さない。入力欄の編集メニューは画面側で表示する。
  window.addEventListener('contextmenu', (event) => event.preventDefault());

  // テーマはhtml要素のclassで切り替わる。
  const properties = {
    bg: '--bg-primary',
    text: '--text-primary',
    muted: '--text-muted',
    border: '--border-color',
    hover: '--bg-hover',
  };
  let lastReported = '';
  const report = () => {
    const style = getComputedStyle(document.documentElement);
    const theme = {};
    for (const [name, property] of Object.entries(properties)) {
      theme[name] = style.getPropertyValue(property).trim();
    }
    const message = JSON.stringify(theme);
    if (message === lastReported) return;
    lastReported = message;
    window.ipc.postMessage(`theme:${message}`);
  };
  const setupAllEdges = () => {
    if (!window.__kataruDesktopAllEdges) return;
    const style = document.createElement('style');
    style.textContent = [
      '.kataru-desktop-frame {',
      '  position: fixed; inset: 0; pointer-events: none; z-index: 2147483646;',
      '  border-left: 1px solid var(--border-color);',
      '  border-right: 1px solid var(--border-color);',
      '  border-bottom: 1px solid var(--border-color);',
      '}',
      '.kataru-desktop-resize { position: fixed; z-index: 2147483647; }',
      '.kataru-desktop-resize-w { left: 0; top: 0; bottom: 10px; width: 5px; cursor: w-resize; }',
      '.kataru-desktop-resize-e { right: 0; top: 0; bottom: 10px; width: 5px; cursor: e-resize; }',
      '.kataru-desktop-resize-s { left: 10px; right: 10px; bottom: 0; height: 5px; cursor: s-resize; }',
      '.kataru-desktop-resize-sw { left: 0; bottom: 0; width: 10px; height: 10px; cursor: sw-resize; }',
      '.kataru-desktop-resize-se { right: 0; bottom: 0; width: 10px; height: 10px; cursor: se-resize; }',
      'html.kataru-desktop-maximized .kataru-desktop-frame,',
      'html.kataru-desktop-maximized .kataru-desktop-resize { display: none; }',
    ].join('\n');
    (document.head || document.documentElement).appendChild(style);

    const host = document.body || document.documentElement;
    const frame = document.createElement('div');
    frame.className = 'kataru-desktop-frame';
    frame.setAttribute('aria-hidden', 'true');
    host.appendChild(frame);

    for (const dir of ['w', 'e', 's', 'sw', 'se']) {
      const edge = document.createElement('div');
      edge.className = `kataru-desktop-resize kataru-desktop-resize-${dir}`;
      edge.setAttribute('aria-hidden', 'true');
      edge.addEventListener('mousedown', (event) => {
        if (event.button !== 0) return;
        event.preventDefault();
        window.ipc.postMessage(`resize-${dir}`);
      });
      host.appendChild(edge);
    }
  };

  window.__kataruSetMaximized = (maximized) => {
    document.documentElement.classList.toggle('kataru-desktop-maximized', Boolean(maximized));
  };

  // WebKitGTKはwryのhotkeys_zoomに対応していないため、拡大縮小ショートカットを自前で中継する。
  if (window.__kataruDesktopAllEdges) {
    window.addEventListener('keydown', (event) => {
      if (!event.ctrlKey || event.altKey || event.metaKey) return;
      let shortcut = null;
      if (event.key === '+' || event.key === '=' || event.code === 'NumpadAdd') {
        shortcut = 'zoom-in';
      } else if (event.key === '-' || event.code === 'NumpadSubtract') {
        shortcut = 'zoom-out';
      } else if (event.key === '0' || event.code === 'Numpad0') {
        shortcut = 'zoom-reset';
      }
      if (!shortcut) return;
      event.preventDefault();
      window.ipc.postMessage(`shortcut:${shortcut}`);
    });
  }

  const start = () => {
    setupAllEdges();
    report();
    new MutationObserver(report).observe(document.documentElement, {
      attributes: true,
      attributeFilter: ['class', 'style'],
    });
  };
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', start, { once: true });
  } else {
    start();
  }
})();
