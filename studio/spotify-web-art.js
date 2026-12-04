/* Display the current track reported by the embedded Spotify player. */
(() => {
  const panel = document.getElementById('spotify-web-listening');
  const image = document.getElementById('web-listening-art');
  const title = document.getElementById('web-listening-title');
  const artist = document.getElementById('web-listening-artist');
  const album = document.getElementById('web-listening-album');
  const releaseLabel = album.querySelector('span');
  const state = document.getElementById('web-listening-state');
  const transport = document.getElementById('web-transport');
  const toggle = transport.querySelector('[data-web-transport="toggle"]');
  const text = value => typeof value === 'string' ? value.trim() : '';
  let artwork = '', labels = '';

  function clearCover() {
    image.hidden = true;
    delete panel.dataset.hasArt;
    panel.style.removeProperty('--web-art');
  }
  image.addEventListener('load', () => {
    if (!artwork || image.getAttribute('src') !== artwork || !image.naturalWidth) return;
    image.hidden = false;
    panel.dataset.hasArt = 'true';
    panel.style.setProperty('--web-art', 'url("' + artwork + '")');
  });
  image.addEventListener('error', () => {
    if (image.getAttribute('src') === artwork && image.complete && !image.naturalWidth) clearCover();
  });

  function update(media) {
    const track = media?.state === 'ready' ? text(media.title) : '';
    const performer = track ? text(media.artist) : '';
    const release = track ? text(media.album) : '';
    const playing = Boolean(track && media.playing);
    const playback = track ? (playing ? 'playing' : 'paused') : 'idle';
    if (panel.dataset.playback !== playback) {
      panel.dataset.playback = playback;
      state.textContent = track ? (playing ? 'Playing' : 'Paused') : 'Spotify Web Player';
      toggle.title = playing ? 'Pause' : 'Play';
      toggle.setAttribute('aria-label', toggle.title);
    }
    const signature = JSON.stringify([track, performer, release]);
    if (signature !== labels) {
      labels = signature;
      title.textContent = track || 'No track details yet';
      transport.hidden = !track;
      artist.textContent = track ? performer : 'Open Library to browse Spotify.';
      artist.hidden = !artist.textContent;
      releaseLabel.textContent = release;
      album.hidden = !release || release === track;
    }

    let nextArt = track && typeof media.artwork === 'string' ? media.artwork : '';
    if (nextArt === artwork) return;
    if (nextArt.length > 800_000 || !/^data:image\/jpeg;base64,[a-z0-9+/]+={0,2}$/i.test(nextArt)) nextArt = '';
    if (nextArt === artwork) return;
    artwork = nextArt;
    clearCover();
    if (artwork) image.src = artwork;
    else image.removeAttribute('src');
  }
  document.addEventListener('lum-spotify-web-media', event => update(event.detail));
})();
