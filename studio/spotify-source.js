/* The trusted mixer controls the embedded Spotify pane through the native bridge. */
(() => {
  'use strict';
  const el = id => document.getElementById(id);
  const root = document.documentElement;
  const slot = el('spotify-web-slot');
  const web = el('spotify-web-pane');
  const sleepSwitch = el('spotify-web-sleep');
  const memorySwitch = el('spotify-web-memory');
  const nav = web.querySelector('nav');
  const commands = new Map([...nav.querySelectorAll('[data-web-action]')].map(button => [button.dataset.webAction,button]));
  const libraryButton = el('spotify-web-library'), listeningButton = el('spotify-web-listen');
  const listening = el('spotify-web-listening');
  function read(key) { try { return localStorage.getItem(key); } catch { return null; } }
  // The native host confirms capture before the controls describe an outgoing music route.
  let captureState = '', broadcast = false, routeKnown = false, sentBroadcast, sentPulse;
  function routeLabel() {
    const label = el('player-music-state');
    const strip = el('music').closest('.strip-content');
    strip.inert = !routeKnown || !broadcast;
    const status = {receiving:'In the VRChat mix', direct_to_cable:'Direct to cable', web_waiting:'Waiting for web audio',
      waiting_audio:'Waiting for web audio', connecting:'Connecting web audio', waiting_spotify:'Waiting for web player',
      web_unavailable:'Waiting for the web player', unsupported:'Web capture unavailable', unavailable:'Web capture unavailable', off:'Mix paused'};
    label.textContent = !routeKnown ? 'Checking route…' : !broadcast ? 'Microphone only' : (status[captureState] || 'Waiting for web audio');
    strip.title = broadcast ? 'Volume sent to the VRChat microphone' : 'Enable Send web music to VRChat in Audio settings';
    el('web-mix-settings').hidden = !routeKnown || broadcast;
  }
  function nativeBridge() {
    try {
      const origin = 'http://127.0.0.1:41835';
      const host = new URL(top.location.href);
      const mixerDocument = location.origin === origin || (location.href === 'about:srcdoc' &&
        window.origin === origin && parent === top && frameElement === top.document.getElementById('canvas'));
      if (!mixerDocument || host.origin !== origin || !['/','/index.html'].includes(host.pathname) || host.searchParams.get('app') !== '1' ||
          host.searchParams.get('view') === 'wrist') return null;
      const bridge = top.chrome?.webview;
      if (typeof bridge?.postMessage === 'function' && typeof bridge.addEventListener === 'function') return bridge;
    } catch {}
    return null;
  }
  const bridge = nativeBridge();
  const transportButtons = [...web.querySelectorAll('[data-web-transport]')];
  const actions = new Set(['previous','toggle','next','stop']);
  const capabilities = {previous:'canPrevious',toggle:'canToggle',next:'canNext',stop:'canStop'};
  const pendingControls = new Map();
  function endControl(action) {
    clearTimeout(pendingControls.get(action));
    pendingControls.delete(action);
    for (const button of transportButtons) {
      if (button.dataset.webTransport === action) button.removeAttribute('aria-busy');
    }
  }
  function transport(action) {
    if (!bridge || !actions.has(action) || webMedia.state !== 'ready' || !webMedia.title ||
        webMedia[capabilities[action]] === false) return false;
    const feedback = el('web-transport-feedback');
    if (feedback) feedback.textContent = '';
    clearTimeout(pendingControls.get(action));
    const button = transportButtons.find(item => item.dataset.webTransport === action);
    button?.setAttribute('aria-busy','true');
    pendingControls.set(action, setTimeout(() => endControl(action), 1500));
    bridge.postMessage('spotify-web:transport:' + action);
    return true;
  }
  for (const button of transportButtons) button.addEventListener('click', () => {
    if (!button.disabled) transport(button.dataset.webTransport);
  });
  let lastTheme;
  document.addEventListener('lum-web-album-theme', ({detail}) => {
    if (!bridge) return;
    const colors = ['background','panel','text','accent'].map(key => detail?.[key]);
    const theme = colors.every(value => typeof value === 'string' && /^#[a-f0-9]{6}$/i.test(value))
      ? colors.map(value => value.slice(1).toLowerCase()).join(',') : 'off';
    if (lastTheme === theme) return;
    lastTheme = theme;
    bridge.postMessage('spotify-web:theme:' + theme);
  });
  root.dataset.spotifyPlayer = 'web';
  let playerView = 'library';
  let webMedia = {state:'unavailable',title:'',artist:'',album:'',artwork:'',playing:false};
  const frames = [window];
  if (bridge) while (frames.at(-1) !== top) frames.push(frames.at(-1).parent);
  let lastBounds = '', posted = false, queued = false;
  let sleepEnabled, sentSleep;
  let memorySaver, sentMemory;
  let returnSeconds = 0, libraryEpoch = 0, localActivity = performance.now();
  const pointers = new Set();
  const markActivity = () => {
    if (playerView === 'library' && returnSeconds) localActivity = performance.now();
  };
  function armLibrary() {
    markActivity();
    libraryEpoch = libraryEpoch >= 0x7fffffff ? 1 : libraryEpoch + 1;
    const seconds = playerView === 'library' ? returnSeconds : 0;
    bridge?.postMessage(`spotify-web:idle:${libraryEpoch}:${seconds}`);
  }
  function setLibraryReturn(seconds) {
    if (![0,30,60,120,300].includes(seconds)) return;
    el('spotify-web-return').value = String(seconds);
    el('spotify-web-return').disabled = !bridge;
    if (seconds !== returnSeconds) { returnSeconds = seconds; armLibrary(); }
  }
  function sendSleep() {
    if (!bridge || sleepEnabled === undefined || sentSleep === sleepEnabled) return;
    bridge.postMessage(sleepEnabled ? 'spotify-web:sleep:on' : 'spotify-web:sleep:off');
    sentSleep = sleepEnabled;
  }
  function setSleep(value) {
    sleepEnabled = value === true;
    sleepSwitch.checked = sleepEnabled;
    sleepSwitch.disabled = false;
    sendSleep();
  }
  function sendMemorySaver() {
    if (!bridge || memorySaver === undefined || sentMemory === memorySaver) return;
    bridge.postMessage(memorySaver ? 'spotify-web:memory:on' : 'spotify-web:memory:off');
    sentMemory = memorySaver;
  }
  function setMemorySaver(value) {
    memorySaver = value !== false;
    memorySwitch.checked = memorySaver;
    memorySwitch.disabled = false;
    sendMemorySaver();
  }
  function webState(state,back = false,forward = false) {
    const labels = {loading:'Loading Spotify…',ready:'',error:'Spotify couldn’t load.',
      blocked:'This page can’t open here. Choose email on Spotify to sign in inside the mixer.'};
    web.dataset.state = state;
    el('spotify-web-status').textContent = labels[state];
    commands.get('back').disabled = !back;
    commands.get('forward').disabled = !forward;
    commands.get('reload').querySelector('span').textContent = state === 'error' || state === 'blocked' ? 'Retry' : 'Reload';
  }
  function publishWebMedia(data = {}) {
    const ready = data.state === 'ready';
    const label = key => ready && typeof data[key] === 'string' ? data[key].slice(0,512) : '';
    const artwork = ready && typeof data.artwork === 'string' && data.artwork.length <= 800_000 &&
      data.artwork.startsWith('data:image/jpeg;base64,') ? data.artwork : '';
    if (el('web-transport-feedback') && (webMedia.title !== label('title') || webMedia.artist !== label('artist'))) {
      el('web-transport-feedback').textContent = '';
    }
    webMedia = {state:ready ? 'ready' : 'unavailable',title:label('title'),artist:label('artist'),
      album:label('album'),artwork,playing:ready && data.playing === true};
    for (const key of Object.values(capabilities)) webMedia[key] = ready && data[key] !== false;
    for (const button of transportButtons) {
      const action = button.dataset.webTransport;
      button.disabled = !bridge || !ready || !webMedia.title || !webMedia[capabilities[action]];
      if (button.disabled) endControl(action);
    }
    document.dispatchEvent(new CustomEvent('lum-spotify-web-media',{detail:webMedia}));
  }
  bridge?.addEventListener('message', ({data}) => {
    if (data?.type === 'spotify-web-library-idle' && data.epoch === libraryEpoch && returnSeconds &&
        playerView === 'library' && webMedia.playing && web.dataset.state === 'ready' && lastBounds &&
        performance.now() - localActivity >= returnSeconds * 1000 && !pointers.size &&
        frames.every(win => !win.document.hidden && !win.document.querySelector('dialog[open]') &&
          !win.document.activeElement?.matches('textarea, select, [contenteditable="true"], input:not([type="range"]):not([type="checkbox"]):not([type="button"])'))) {
      showView('listening');
    }
    if (data?.type === 'spotify-web-media') publishWebMedia(data);
    if (data?.type === 'spotify-web-control' && actions.has(data.action)) endControl(data.action);
    if (data?.type === 'spotify-web-control' && data.ok === false) {
      const feedback = el('web-transport-feedback') || el('spotify-web-status');
      feedback.textContent = data.paused ? 'Playback paused. Spotify did not confirm a rewind.' : 'Spotify could not complete that control. Open Library to see the player.';
    }
    if (data?.type === 'spotify-web' && ['loading','ready','error','blocked'].includes(data.state)) {
      webState(data.state,data.canBack === true,data.canForward === true);
    }
  });
  function intersect(box,left,top,right,bottom) {
    box.left = Math.max(box.left,left); box.top = Math.max(box.top,top);
    box.right = Math.min(box.right,right); box.bottom = Math.min(box.bottom,bottom);
  }
  function viewport(win) {
    const view = win.visualViewport;
    return {left:view?.offsetLeft || 0,top:view?.offsetTop || 0,
      width:view?.width || win.innerWidth,height:view?.height || win.innerHeight};
  }
  function clipAncestors(box,node) {
    for (let parent = node.parentElement; parent; parent = parent.parentElement) {
      const style = parent.ownerDocument.defaultView.getComputedStyle(parent);
      const x = style.overflowX !== 'visible', y = style.overflowY !== 'visible';
      if (!x && !y) continue;
      const rect = parent.getBoundingClientRect();
      const sx = rect.width / (parent.offsetWidth || 1), sy = rect.height / (parent.offsetHeight || 1);
      const left = rect.left + parent.clientLeft*sx, top = rect.top + parent.clientTop*sy;
      intersect(box,x ? left : -Infinity,y ? top : -Infinity,
        x ? left + parent.clientWidth*sx : Infinity,y ? top + parent.clientHeight*sy : Infinity);
    }
  }
  function bounds() {
    const rect = slot.getBoundingClientRect();
    const box = {left:rect.left,top:rect.top,right:rect.right,bottom:rect.bottom};
    // The site is a native child window. Its own clipping must follow the rounded
    // Studio pane, including any part cropped by scrolling or an outer iframe.
    const body = slot.closest('.lum-viz-body') || slot;
    const edge = body.getBoundingClientRect();
    const radius = parseFloat(getComputedStyle(body).borderBottomRightRadius) || 0;
    const shape = {left:edge.left,right:edge.right,bottom:edge.bottom,
      rx:radius*edge.width/(body.offsetWidth || 1),ry:radius*edge.height/(body.offsetHeight || 1)};
    let node = slot;
    for (const win of frames) {
      const view = viewport(win);
      clipAncestors(box,node);
      intersect(box,view.left,view.top,view.left + view.width,view.top + view.height);
      if (box.right - box.left < 2 || box.bottom - box.top < 2) return '';
      if (win === top) {
        const x = Math.ceil((box.left - view.left)*10000/view.width);
        const y = Math.ceil((box.top - view.top)*10000/view.height);
        const w = Math.floor((box.right - view.left)*10000/view.width) - x;
        const h = Math.floor((box.bottom - view.top)*10000/view.height) - y;
        if (w <= 0 || h <= 0) return '';
        const horizontal = value => Math.round(value*10000/view.width);
        const vertical = value => Math.round(value*10000/view.height);
        const lower = [horizontal(shape.rx),vertical(shape.ry),
          horizontal(Math.min(shape.rx,Math.max(0,box.left-shape.left))),
          horizontal(Math.min(shape.rx,Math.max(0,shape.right-box.right))),
          vertical(Math.min(shape.ry,Math.max(0,shape.bottom-box.bottom)))];
        return [x,y,w,h].join(',')+';'+lower.join(',');
      }
      node = win.frameElement;
      const frame = node.getBoundingClientRect();
      const sx = frame.width / (node.offsetWidth || 1), sy = frame.height / (node.offsetHeight || 1);
      const frameLeft = frame.left + node.clientLeft*sx, frameTop = frame.top + node.clientTop*sy;
      box.left = frameLeft + box.left*sx; box.right = frameLeft + box.right*sx;
      box.top = frameTop + box.top*sy; box.bottom = frameTop + box.bottom*sy;
      shape.left = frameLeft + shape.left*sx; shape.right = frameLeft + shape.right*sx;
      shape.bottom = frameTop + shape.bottom*sy; shape.rx *= sx; shape.ry *= sy;
    }
    return '';
  }
  function place() {
    if (!bridge) return;
    const obscured = playerView === 'listening' || root.dataset.boardView === 'wrist' ||
      frames.some(win => win.document.hidden || win.document.querySelector('dialog[open]'));
    const rectangle = obscured ? '' : bounds();
    if (rectangle === lastBounds) return;
    lastBounds = rectangle;
    if (rectangle) { posted = true; bridge.postMessage('spotify-web:show:' + rectangle); }
    else if (posted) bridge.postMessage('spotify-web:park');
  }
  function schedule() {
    if (!bridge || queued) return;
    queued = true;
    requestAnimationFrame(() => { queued = false; place(); });
  }
  function closeWeb() {
    if (posted) bridge?.postMessage('spotify-web:close');
    posted = false; lastBounds = '';
  }
  function showView(next) {
    playerView = next;
    web.dataset.view = next;
    const browse = next === 'library';
    nav.hidden = !bridge;
    slot.hidden = !browse;
    listening.hidden = browse;
    libraryButton.setAttribute('aria-pressed', String(browse));
    listeningButton.setAttribute('aria-pressed', String(!browse));
    armLibrary();
    if (!browse && bridge && !posted) {
      posted = true;
      bridge.postMessage('spotify-web:open');
    }
    place();
    schedule();
  }
  if (bridge) {
    const observer = new ResizeObserver(schedule);
    observer.observe(slot);
    for (const win of frames) {
      for (const type of ['pointermove','wheel','keydown','input','focusin','scroll']) {
        win.document.addEventListener(type,markActivity,{capture:true,passive:true});
      }
      win.document.addEventListener('pointerdown',e=>{pointers.add(e.pointerId);markActivity();},true);
      const release=e=>{pointers.delete(e.pointerId);markActivity();};
      win.document.addEventListener('pointerup',release,true);
      win.document.addEventListener('pointercancel',release,true);
      win.addEventListener('blur',()=>{pointers.clear();markActivity();});
      if (win.frameElement) observer.observe(win.frameElement);
      win.addEventListener('resize',schedule);
      win.addEventListener('scroll',schedule,true);
      win.visualViewport?.addEventListener('resize',schedule);
      win.visualViewport?.addEventListener('scroll',schedule);
      win.document.addEventListener('fullscreenchange',schedule);
      win.document.addEventListener('visibilitychange',place);
      new MutationObserver(place).observe(win.document.documentElement,{subtree:true,attributes:true,attributeFilter:['open']});
    }
    document.addEventListener('lum-view',place);
    window.addEventListener('pagehide',() => closeWeb());
    window.addEventListener('pageshow',schedule);
    for (const [action,button] of commands) button.addEventListener('click',() => {
      if (!button.disabled) bridge.postMessage('spotify-web:' + action);
    });
    libraryButton.addEventListener('click',() => showView('library'));
    listeningButton.addEventListener('click',() => showView('listening'));
    el('web-listening-browse').addEventListener('click',() => {
      showView('library');
      libraryButton.focus();
    });
  }
  el('spotify-web-fallback').hidden = Boolean(bridge);
  web.hidden = false;
  for (const id of ['spotify-web-return-setting','spotify-web-sleep-setting','spotify-web-sleep-help','spotify-web-memory-setting','spotify-web-memory-help']) {
    el(id).hidden = !bridge;
  }
  el('player-music-state').hidden = false;
  window.LumSpotifySource = {
    get webMedia() { return webMedia; },
    get selectionReady() { return true; },
    setSleep,
    setMemorySaver,
    setLibraryReturn,
    transport,
    setPulse(value) {
      const enabled = value === true;
      if (bridge && sentPulse !== enabled) {
        sentPulse = enabled;
        bridge.postMessage('spotify-web:pulse:' + (enabled ? 'on' : 'off'));
      }
    },
    setBroadcast(value) {
      broadcast = value === true;
      routeKnown = true;
      routeLabel();
      if (bridge && sentBroadcast !== broadcast) {
        sentBroadcast = broadcast;
        bridge.postMessage('spotify-web:broadcast:' + (broadcast ? 'on' : 'off'));
      }
    },
    disconnected() {
      routeKnown = false;
      routeLabel();
      if (sleepEnabled === undefined) setSleep(false);
      if (memorySaver === undefined) setMemorySaver(read('lum-pref-spotify-web-memory') !== 'false');
    },
    capture(value) {
      captureState = value;
      routeLabel();
    }
  };
  routeLabel();
  showView('library');
  document.dispatchEvent(new Event('lum-spotify-selection-ready'));
})();
