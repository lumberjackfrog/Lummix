function stopSpotify(id, phase, readTrack) {
  if (location.origin !== 'https://open.spotify.com' || top !== window) return {state:'unavailable'};
  const key = Symbol.for('lummix.player.stop');
  const bar = () => document.querySelector('[data-testid="now-playing-bar"],[aria-label="Now playing bar"]');
  const control = () => bar()?.querySelector('button[data-testid="control-button-playpause"]');
  const state = () => {
    const button = control();
    if (!button || button.disabled || button.getAttribute('aria-disabled') === 'true') return null;
    const label = button.getAttribute('aria-label');
    return label === 'Play' ? 'paused' : label === 'Pause' ? 'playing' : navigator.mediaSession?.playbackState;
  };
  const identity = () => {
    const t = readTrack();
    return t?.[0] ? [t[0],t[1],t[5]] : null;
  };
  const same = () => {
    const saved = window[key], actual = identity();
    return saved?.id === id && actual && saved.song.every((v,i) => actual[i] === v);
  };
  const result = name => {
    const pending = window[key]?.id === id ? window[key] : null;
    const song = pending?.song;
    if (pending && name !== 'release') delete window[key];
    return name === 'ok' && song ? {state:name,title:song[0],artist:song[1]} : {state:name};
  };
  const timeline = () => {
    const sliders = [...(bar()?.querySelectorAll('input[type="range"],[role="slider"]') || [])].filter(el =>
      el.closest('[data-testid="playback-progressbar"],[data-testid="playback-progress-bar"]') ||
      /^(change progress|seek|playback position|cambiar (?:el )?progreso)$/i.test(el.getAttribute('aria-label') || '') ||
      (el.closest('[data-testid="progress-bar"]') && !el.closest('[data-testid="volume-bar"],[data-testid="progress-bar-volume"],.volume-bar') &&
       !/volume|volumen/i.test(el.getAttribute('aria-label') || '')));
    if (sliders.length !== 1) return null;
    const slider = sliders[0];
    if (slider.matches(':disabled,[aria-disabled="true"],[aria-readonly="true"]') ||
        slider.closest('[inert],[hidden],[aria-disabled="true"]')) return null;
    const min = Number(slider.getAttribute('min') ?? slider.getAttribute('aria-valuemin') ?? 0);
    const max = Number(slider.getAttribute('max') ?? slider.getAttribute('aria-valuemax') ?? NaN);
    const value = slider.matches('input') ? slider.valueAsNumber : Number(slider.getAttribute('aria-valuenow') ?? NaN);
    return min === 0 && max > min && Number.isFinite(max) && Number.isFinite(value) && value >= min && value <= max
      ? {slider,min,max,value} : null;
  };
  const startPoint = slider => {
    const region = bar();
    for (let rail = slider; rail && rail !== region; rail = rail.parentElement) {
      if (rail.querySelector('button') || rail.querySelectorAll('input[type="range"],[role="slider"]').length > 1) break;
      const rect = rail.getBoundingClientRect();
      if (rect.width < 36 || rect.height < 2 || rect.height > 54 || rect.width < 3*rect.height) continue;
      const rightToLeft = getComputedStyle(rail).direction === 'rtl';
      for (const edge of [0,0.05,0.6,1.1]) {
        const x = rightToLeft ? rect.right-edge : rect.left+edge, y = rect.top+rect.height/2;
        const hit = document.elementFromPoint(x,y);
        if (hit && rail.contains(hit) && !hit.closest('button,a')) return [x,y];
      }
    }
    return null;
  };
  if (phase === 'begin') {
    const song = identity(), before = state();
    if (!song || !['playing','paused'].includes(before)) return result('unavailable');
    window[key] = {id,song};
    if (before === 'playing') control().click();
  } else if (!same()) return result('unavailable');
  if (phase === 'release') return result(state() === 'paused' ? 'release' : 'unavailable');

  // Read the provider again after its asynchronous pause or seek commit. Hidden players
  // can throttle timers; each wake checks the current evidence before the deadline.
  return (async () => {
    const deadline = performance.now() + 2300;
    while (same()) {
      const paused = state() === 'paused';
      if (paused) {
        const range = timeline();
        if (!range) return result('paused');
        if (range.value === range.min ||
            (phase === 'finish' && window[key].from > 1000 && range.max >= 10000 && range.value <= 1000)) return result('ok');
        if (phase === 'begin') {
          const point = startPoint(range.slider);
          window[key].from = range.value;
          return point ? {state:'seek',point} : result('paused');
        }
      } else if (phase !== 'begin') return result('unavailable');
      if (performance.now() >= deadline) return result(paused ? 'paused' : 'unavailable');
      await new Promise(resolve => setTimeout(resolve,45));
    }
    return result('unavailable');
  })();
}
