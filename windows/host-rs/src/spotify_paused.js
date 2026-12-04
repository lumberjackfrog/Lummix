(() => {
  // Return a fixed blocker code or the revision and two timeline numbers. No guest bridge.
  if (location.origin !== 'https://open.spotify.com' || document.readyState !== 'complete') return 10;
  const key = Symbol.for('Lummix.pausedPlayerObservation');
  const bar = document.querySelector('[data-testid="now-playing-bar"], [aria-label="Now playing bar"]');
  const button = bar?.querySelector('button[data-testid="control-button-playpause"], button[aria-label="Play"], button[aria-label="Pause"]');
  if (!bar) return 10;
  const text = value => (value || '').normalize('NFC').replace(/\s+/g, ' ').trim();
  const itemPath = type => new RegExp('^/(?:intl-[a-zA-Z-]+/)?(?:' + type + ')/[A-Za-z0-9]{22}/?$');
  const canonical = (link, path) => link.origin === location.origin && path.test(link.pathname);
  const trackPath = itemPath('track|episode'), albumPath = itemPath('album'), artistPath = itemPath('artist');
  const mediaTitle = text(navigator.mediaSession?.metadata?.title);
  const titleMarker = '[data-testid="context-item-link"], [data-testid="context-item-info-title"]';
  const albumTitle = link => {
    const title = text(link.textContent);
    if (!canonical(link, albumPath) || !title) return false;
    if (mediaTitle === title) return true;
    if (link.closest(titleMarker) || link.querySelector(titleMarker)) return true;
    // Some signed-in players link the song title to its album. Its named Now Playing
    // region independently identifies that exact title and the sibling artist link(s).
    const region = link.closest('[role="region"], section[aria-label], section[aria-labelledby]');
    if (!region || !bar.contains(region)) return false;
    const ids = (region.getAttribute('aria-labelledby') || '').split(/\s+/).filter(Boolean);
    const name = text(ids.length ? ids.map(id => document.getElementById(id)?.textContent || '').join(' ') : region.getAttribute('aria-label'));
    const artists = [...region.querySelectorAll('a[href*="/artist/"]')].filter(artist => canonical(artist, artistPath))
      .map(artist => text(artist.textContent)).filter(Boolean);
    return artists.length > 0 && name === 'Now playing: ' + title + ' by ' + artists.join(', ');
  };
  const links = [...bar.querySelectorAll('a[href]')];
  const track = links.find(link => canonical(link, trackPath)) || links.find(albumTitle);
  const slider = bar?.querySelector('[data-testid="playback-progressbar"] input[type="range"], [data-testid="playback-progressbar-container"] input[type="range"], input[type="range"][data-testid="playback-progressbar"], [data-testid="playback-progressbar"] [role="slider"], input[type="range"][aria-label="Change progress"], [role="slider"][aria-label="Change progress"]');
  const enabled = element => element && !element.disabled && element.getAttribute('aria-disabled') !== 'true';
  const position = Number(slider?.value ?? slider?.getAttribute('aria-valuenow') ?? NaN);
  const duration = Number(slider?.max || slider?.getAttribute('aria-valuemax') || NaN);
  const transport = navigator.mediaSession?.playbackState;
  const label = button?.getAttribute('aria-label')?.trim();
  // Play is the affirmative English transport action. Localized controls can independently
  // establish a pause via the document's Media Session and Spotify's main transport button.
  const explicitPause = label === 'Play' ||
    (transport === 'paused' && label && label !== 'Pause' && button.matches('[data-testid="control-button-playpause"]'));
  const adOrLoading = '[aria-busy="true"], [data-testid^="ad-"], [data-testid*="advertisement" i], [data-testid*="loading" i]';
  const shown = element => element.getClientRects().length > 0 && getComputedStyle(element).visibility !== 'hidden';
  const activeOverlay = [...document.querySelectorAll('[role="dialog"], dialog[open], [data-testid="login-button"], input[type="password"]')]
    .some(shown);
  if (activeOverlay) return 14;
  if (bar.matches(adOrLoading) || [...bar.querySelectorAll(adOrLoading)].some(shown)) return 15;
  if (!enabled(button) || !explicitPause || transport === 'playing') return 11;
  if (!track) return 12;
  if (!enabled(slider) || !Number.isFinite(position) || !Number.isFinite(duration) ||
      position < 0 || duration <= position || (position === 0 && transport !== 'paused')) return 13;

  // Reject playing (including muted), seeking, failed or starved media even when the UI says Play.
  for (const media of document.querySelectorAll('audio, video')) {
    if (!media.paused) return 16;
    if (media.seeking || media.error) return 17;
    // Evergreen can automatically pause a playing muted element when its controller hides.
    // Its paused flag then cannot prove the listener stopped that element.
    if ((media.muted || media.volume === 0) && media.played.length > 0 && !media.ended) return 16;
    if (media.currentSrc && !media.ended && media.readyState < HTMLMediaElement.HAVE_FUTURE_DATA) {
      // An explicitly paused transport can coexist with an unused metadata-only preview.
      const unusedPreload = transport === 'paused' && !media.autoplay && !shown(media) &&
        ['none', 'metadata'].includes(media.preload) && media.played.length === 0 && media.currentTime === 0 && position > 0;
      if (!unusedPreload) return 17;
    }
  }
  let watch = document[key];
  const title = text(track.textContent);
  if (!watch || watch.button !== button || watch.track !== track || watch.slider !== slider || watch.title !== title) {
    const revision = watch ? watch.revision + 1 : 1;
    watch?.stop();
    watch = { button, track, slider, title, revision };
    const changed = () => { ++watch.revision; };
    const observer = new MutationObserver(records => {
      if (records.some(r => r.type !== 'attributes' || r.oldValue !== r.target.getAttribute(r.attributeName))) changed();
    });
    const options = { attributes: true, attributeOldValue: true };
    observer.observe(button, { ...options, attributeFilter: ['aria-label', 'aria-disabled', 'disabled'], childList: true });
    observer.observe(track, { ...options, attributeFilter: ['href', 'aria-label', 'title'], childList: true, characterData: true, subtree: true });
    observer.observe(slider, { ...options, attributeFilter: ['value', 'max', 'aria-valuenow', 'aria-valuemax', 'aria-disabled', 'disabled'] });
    const events = ['play', 'playing', 'waiting', 'seeking', 'emptied', 'loadstart', 'stalled', 'ended', 'error'];
    const mediaChanged = event => { if (event.target instanceof HTMLMediaElement) changed(); };
    for (const event of events) document.addEventListener(event, mediaChanged, true);
    watch.stop = () => {
      observer.disconnect();
      for (const event of events) document.removeEventListener(event, mediaChanged, true);
    };
    Object.defineProperty(document, key, { configurable: true, value: watch });
  }
  return [watch.revision, position, duration];
})()
