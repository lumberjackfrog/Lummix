function controlSpotify(action) {
  if (location.origin !== 'https://open.spotify.com' || window !== top) return 'unavailable';
  const bar = document.querySelector('[data-testid="now-playing-bar"],[aria-label="Now playing bar"]');
  const selectors = {toggle:'playpause', previous:'skip-back', next:'skip-forward'};
  if (!bar || !Object.hasOwn(selectors, action)) return 'unavailable';
  const button = bar.querySelector('button[data-testid="control-button-' + selectors[action] + '"]');
  if (!button || button.disabled || button.getAttribute('aria-disabled') === 'true') return 'unavailable';
  button.click();
  return 'ok';
}
