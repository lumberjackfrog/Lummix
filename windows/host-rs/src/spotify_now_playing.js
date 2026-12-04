(() => {
  if (location.origin !== 'https://open.spotify.com' || window !== top) return null;
  const text = (value, max) => typeof value === 'string'
    ? value.normalize('NFC').replace(/\s+/g, ' ').trim().slice(0, max) : '';
  const session = navigator.mediaSession;
  const metadata = session?.metadata;
  const bar = document.querySelector('[data-testid="now-playing-bar"], [aria-label="Now playing bar"]');
  const button = bar?.querySelector('[data-testid="control-button-playpause"], button[aria-label="Play"], button[aria-label="Pause"]');
  const canonical = link => {
    if (!link || link.origin !== location.origin) return '';
    const match = /^\/(?:intl-[\w-]+\/)?(track|episode|album|artist|show)\/([A-Za-z0-9]{22})\/?$/.exec(link.pathname);
    return match ? 'https://open.spotify.com/' + match[1] + '/' + match[2] : '';
  };
  const links = bar ? [...bar.querySelectorAll('a[href]')].filter(canonical) : [];
  const titleLink = links.find(link => /\/(track|episode)\//.test(link.pathname)) ||
    links.find(link => link.matches('[data-testid="context-item-link"]') ||
      link.closest('[data-testid="context-item-info-title"]')) ||
    links.find(link => /\/album\//.test(link.pathname) && link.closest('[role="region"], section[aria-label], section[aria-labelledby]'));
  const barTitle = text(titleLink?.textContent, 180);
  const sessionTitle = text(metadata?.title, 180);
  const title = barTitle || sessionTitle;
  const state = session?.playbackState;
  if (!title || (!barTitle && state !== 'playing' && state !== 'paused')) return null;
  // The two public surfaces can update separately on a skip. Never attach the previous
  // Media Session's artist, album or image to a newly rendered song.
  const artists = links.filter(link => /\/(artist|show)\//.test(link.pathname))
    .map(link => text(link.textContent, 160)).filter(Boolean);
  const sessionArtist = text(metadata?.artist, 160);
  const agrees = (!barTitle || barTitle === sessionTitle) &&
    (!artists.length || !sessionArtist || artists.join(', ') === sessionArtist);
  const artist = text(artists.join(', ') || (agrees && metadata?.artist), 160);
  const cdn = value => typeof value === 'string' && value.length <= 512 &&
    /^https:\/\/(?:i\.scdn\.co|image-cdn-[a-z0-9-]+\.spotifycdn\.com)\/image\/[a-zA-Z0-9]+$/.test(value);
  const publicArt = agrees && Array.isArray(metadata?.artwork)
    ? metadata.artwork.filter(image => cdn(image.src)) : [];
  const size = image => Number.parseInt(image.sizes, 10) || 0;
  const best = publicArt.sort((a, b) => Math.abs(size(a) - 640) - Math.abs(size(b) - 640))[0];
  const coverImage = bar?.querySelector('[data-testid="cover-art-image"], [data-testid="cover-art"] img, [data-testid="now-playing-widget"] img, img[src*="/image/"]');
  const barArt = coverImage?.currentSrc || coverImage?.src;
  const artwork = best?.src || ((!sessionTitle || agrees) && cdn(barArt) ? barArt : '');
  const label = button?.getAttribute('aria-label');
  const playing = label === 'Pause' || (label !== 'Play' && (state === 'playing' ||
    (state !== 'paused' && Array.from(document.querySelectorAll('audio,video')).some(media => !media.paused && !media.ended))));
  const enabled = control => Boolean(control && !control.disabled && control.getAttribute('aria-disabled') !== 'true');
  const controls = [enabled(button), ...['control-button-skip-back','control-button-skip-forward']
    .map(id => enabled(bar?.querySelector('button[data-testid="'+id+'"]')))];
  return [title, artist, text(agrees && metadata?.album, 180), playing, artwork, canonical(titleLink), controls];
})()
