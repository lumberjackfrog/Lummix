function libraryIdle(epoch) {
  if (top !== window || location.origin !== 'https://open.spotify.com') return null;
  const key = Symbol.for('lummix.library.activity');
  let watch = window[key];
  if (watch && watch.epoch !== epoch) { watch.stop.abort(); delete window[key]; watch = null; }
  if (!epoch) return null;
  const visible = el => !!el?.getClientRects().length && getComputedStyle(el).visibility !== 'hidden';
  const any = selector => [...document.querySelectorAll(selector)].some(visible);
  const signedIn = any('[data-testid="user-widget-link"],[data-testid="user-widget-avatar"],[data-testid="user-widget-dropdown"],[data-testid="user-widget-button"],header a[href^="/user/"],nav a[href^="/user/"]');
  // Chromium may pause muted-autoplay media when its document becomes hidden.
  const playing = [...document.querySelectorAll('audio,video')].filter(media => !media.paused && !media.ended);
  const mutedOnly = playing.length > 0 && playing.every(media => media.muted || media.volume === 0);
  if (!signedIn || mutedOnly || any('[data-testid="login-button"],[data-testid="signup-button"],input[type="password"]')) {
    watch?.stop.abort(); delete window[key]; return null;
  }
  if (!watch) {
    const stop = new AbortController(), held = new Set();
    watch = {epoch, stop, held, composing:false, dragging:false, last:performance.now()};
    window[key] = watch;
    const on = (type, fn) => window.addEventListener(type, event => {
      if (event.isTrusted) { watch.last = performance.now(); fn?.(event); }
    }, {capture:true, passive:true, signal:stop.signal});
    for (const type of ['pointermove','wheel','scroll','keydown','keyup','input','focusin','focusout','visibilitychange']) on(type);
    on('pointerdown', e => held.add(e.pointerId));
    for (const type of ['pointerup','pointercancel']) on(type, e => held.delete(e.pointerId));
    on('compositionstart', () => watch.composing = true); on('compositionend', () => watch.composing = false);
    on('dragstart', () => watch.dragging = true); on('dragend', () => watch.dragging = false);
    on('blur', e => { if (e.target === window) { held.clear(); watch.composing = watch.dragging = false; } });
  }
  const editing = document.activeElement?.matches('iframe,textarea,select,[contenteditable]:not([contenteditable="false"]),[role="textbox"],[role="combobox"],input:not([type="range"]):not([type="button"]):not([type="checkbox"]):not([type="radio"])');
  if (document.hidden || editing || watch.held.size || watch.composing || watch.dragging ||
      any('dialog[open],[aria-modal="true"],[role="dialog"],[role="menu"],[role="listbox"],[aria-expanded="true"][aria-haspopup]')) {
    watch.last = performance.now();
    return null;
  }
  return [epoch, Math.min(86_400_000,Math.floor(performance.now() - watch.last))];
}
