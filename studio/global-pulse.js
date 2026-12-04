/* The optional lights follow the authenticated Web Player's own Windows render session. */
(() => {
  'use strict';
  const media = 'http://127.0.0.1:41838';
  const previewOrigin = 'http://127.0.0.1:41836';
  const reduced = matchMedia('(prefers-reduced-motion: reduce)');
  const toggle = document.getElementById('global-pulse');
  const gentleToggle = document.getElementById('gentle-pulse');
  const mixer = document.querySelector('.frame .mixer');
  const wrist = document.getElementById('native-wrist');
  const standalone = document.documentElement.classList.contains('wrist-pulse');
  const surface = standalone ? document.body : mixer;
  if (!surface) return;
  const layer = document.createElement('span');
  layer.className = 'lum-pulse-layer';
  layer.setAttribute('aria-hidden','true');
  surface.prepend(layer);
  let windowRim;
  if (!standalone) {
    windowRim = document.createElement('div');
    windowRim.className = 'lum-window-beat';
    windowRim.setAttribute('aria-hidden','true');
    for (const side of ['top','right','bottom','left']) {
      const strip = document.createElement('span');
      strip.dataset.edge = side;
      windowRim.append(strip);
    }
    document.body.append(windowRim);
  }

  let player, token, wristOpen = false, timer, request;
  let baseline = 0, recentPeak = 0, level = 0, lastPaint = -1;
  let enabled = false, gentle = false, lastGentleBeat = -Infinity;
  function visible() {
    if (document.hidden) return false;
    if (standalone || document.documentElement.dataset.boardView === 'wrist') return wristOpen;
    return mixer.getClientRects().length > 0;
  }
  function active() {
    return visible() && (!reduced.matches || gentle) && (standalone ? enabled : toggle.checked) && player?.playing;
  }
  function paint(value) {
    if (value === lastPaint) return;
    lastPaint = value;
    layer.style.opacity = String(value);
    if (mixer) mixer.style.setProperty('--lum-art-pulse', String(value));
    windowRim?.style.setProperty('--lum-window-pulse', String(value));
    if (wristOpen && wrist && document.documentElement.dataset.boardView !== 'desktop') {
      wrist.contentWindow?.postMessage({type:'lum-global-pulse', value}, previewOrigin);
    }
  }
  function clear() { baseline = 0; recentPeak = 0; level = 0; lastGentleBeat = -Infinity; paint(0); }
  function follow(peak) {
    // Windows meters the actual listening volume. Compare attacks to the song's
    // own recent level so turning down the headphones does not erase the beat.
    recentPeak = Math.max(peak, recentPeak * .94);
    const aboveNoise = peak >= .00006;
    const rise = aboveNoise ? Math.max(0, peak - baseline) : 0;
    const accent = Math.min(1, rise / Math.max(.00015, recentPeak * .23));
    const body = aboveNoise ? .12 * Math.min(1, peak / Math.max(.0004, recentPeak)) : 0;
    baseline += (peak - baseline) * (peak > baseline ? .42 : .30);
    const target = body + .86 * accent;
    if (reduced.matches) {
      // Limit distinct accents to two per second and leave the artwork still.
      const now = performance.now();
      if (accent >= .27 && now-lastGentleBeat >= 500) {
        level = .32 + .44*accent;
        lastGentleBeat = now;
      } else {
        level *= .70;
      }
    } else {
      level = Math.max(target, level * .55);
    }
    if (level < .015) level = 0;
    paint(Number(level.toFixed(2)));
  }
  async function read() {
    timer = null;
    if (!active() || request) return;
    const current = new AbortController();
    request = current;
    let next = 80;
    try {
      const options = {cache:'no-store', credentials:'omit', signal:AbortSignal.any([current.signal, AbortSignal.timeout(1500)])};
      if (!token) {
        const prefs = await fetch(media + '/mix/preferences', options);
        if (!prefs.ok) throw Error();
        const data = await prefs.json();
        if (request !== current || !active()) return;
        token = data.token;
      }
      const result = await fetch(media + '/mix/web-peak', {...options, headers:{'X-Lum-Mix-Token':token}});
      if (result.status === 403) token = null;
      const sample = result.ok ? await result.json() : null;
      if (request !== current || !active()) return;
      if (sample?.state === 'ready' && Number.isFinite(sample.peak) && sample.peak >= 0 && sample.peak <= 1) {
        follow(sample.peak);
      } else {
        clear();
        next = 1000;
      }
    } catch {
      if (request === current) clear();
      next = 1500;
    } finally {
      if (request === current) {
        request = null;
        if (active()) timer = setTimeout(read, next);
      }
    }
  }
  function stop() {
    clearTimeout(timer); timer = null;
    request?.abort(); request = null;
    clear();
  }
  function reconcile() {
    if (!standalone) gentle = gentleToggle?.checked === true;
    document.documentElement.toggleAttribute('data-gentle-pulse', reduced.matches && gentle);
    if (gentleToggle) {
      const hidden = !reduced.matches || !toggle.checked;
      document.getElementById('gentle-pulse-row').hidden = hidden;
      document.getElementById('gentle-pulse-note').hidden = hidden;
    }
    if (!active()) stop();
    else if (!timer && !request) timer = setTimeout(read,0);
  }
  function bind(info) {
    const next = info?.state === 'ready' ? info : null;
    if (player?.title !== next?.title || player?.artist !== next?.artist) stop();
    player = next;
    reconcile();
  }

  if (!standalone) {
    const key = 'lum-pref-global-pulse';
    try { toggle.checked = localStorage.getItem(key) === 'true'; } catch {}
    toggle.addEventListener('change', () => {
      try { localStorage.setItem(key,String(toggle.checked)); } catch {}
      reconcile();
    });
    gentleToggle?.addEventListener('change',reconcile);
    for (const event of ['lum-preferences-applied','lum-view','visibilitychange']) document.addEventListener(event,reconcile);
    reduced.addEventListener('change',reconcile);
    new MutationObserver(reconcile).observe(mixer,{attributes:true,attributeFilter:['hidden']});
    wrist.addEventListener('load', () => { wristOpen = false; reconcile(); });
    window.addEventListener('message', event => {
      if (event.source !== wrist.contentWindow || event.origin !== previewOrigin || event.data?.type !== 'lum-wrist-music-drawer') return;
      wristOpen = event.data.open === true; lastPaint = -1;
      if (!wristOpen) wrist.contentWindow?.postMessage({type:'lum-global-pulse',value:0},previewOrigin);
      reconcile();
    });
    window.LumGlobalPulse = {bind};
    return;
  }

  // The XSOverlay window hosts only this transparent rendering surface. Credentials stay on the studio origin.
  let refreshTimer, refreshRequest;
  async function refresh() {
    clearTimeout(refreshTimer);
    if (!visible() || refreshRequest) return;
    const current = new AbortController();
    refreshRequest = current;
    const options = {cache:'no-store',credentials:'omit',signal:AbortSignal.any([current.signal,AbortSignal.timeout(3500)])};
    try {
      const prefs = await fetch(media+'/mix/preferences',options);
      if (!prefs.ok) throw Error();
      const data = await prefs.json();
      if (refreshRequest !== current) return;
      token = data.token;
      enabled = data.settings?.globalPulse === true;
      gentle = data.settings?.reducedMotionBeatGlow === true;
      bind(enabled && data.spotifyWebPlaying === true ? {state:'ready', playing:true} : null);
    } catch {
      if (refreshRequest === current) bind(null);
    } finally {
      if (refreshRequest === current) {
        refreshRequest = null;
        if (visible()) refreshTimer = setTimeout(refresh, enabled && !player?.playing ? 1800 : 5000);
      }
    }
  }
  function syncVisibility() {
    if (visible()) { refresh(); return; }
    clearTimeout(refreshTimer);
    refreshRequest?.abort(); refreshRequest = null;
    bind(null);
  }
  function localParent(origin) {
    if (origin === 'null') return true; // XSOverlay loads its own Wrist.html from disk.
    try {
      const url = new URL(origin);
      return ['http:','https:'].includes(url.protocol) && ['127.0.0.1','localhost','[::1]'].includes(url.hostname);
    } catch { return false; }
  }
  window.addEventListener('message',event => {
    const data = event.data;
    if (parent === window || event.source !== parent || !localParent(event.origin) || data?.type !== 'lummix-pulse-display') return;
    if (typeof data.accent === 'string' && /^(#|rgba?\()/i.test(data.accent) && CSS.supports('color', data.accent)) {
      surface.style.setProperty('--lum-control-accent', data.accent);
    }
    if (wristOpen !== (data.show === true)) { wristOpen = data.show === true; syncVisibility(); }
  });
  reduced.addEventListener('change',() => {reconcile();syncVisibility();});
  document.addEventListener('visibilitychange',syncVisibility);
  window.addEventListener('pagehide',() => { wristOpen = false; syncVisibility(); });
  if (parent !== window) parent.postMessage({type:'lummix-pulse-ready'},'*');
})();
