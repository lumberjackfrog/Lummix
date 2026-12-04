function spotifyVolume(percent) {
  if (location.origin !== 'https://open.spotify.com' || top !== window) return null;
  const bar = document.querySelector('[data-testid="now-playing-bar"],[aria-label="Now playing bar"]');
  if (!bar) return null;
  const visible = el => el && el.getClientRects().length && getComputedStyle(el).visibility !== 'hidden';
  // Spotify Connect can expose a different device's volume in this same bar.
  if ([...document.querySelectorAll('[data-testid="connect-bar"]')].some(visible) ||
      [...bar.querySelectorAll('button[aria-label]')].some(el => /^(playing on |listening on |reproduciendo en |escuchando en )/i.test(el.getAttribute('aria-label')))) return null;
  const selectors = 'input[type="range"],[role="slider"]';
  const matches = [...bar.querySelectorAll(selectors)].filter(el => {
    if (el.matches(':disabled,[aria-disabled="true"],[aria-readonly="true"]') ||
        el.closest('[hidden],[inert],[aria-hidden="true"],[aria-disabled="true"]')) return false;
    const name = el.getAttribute('aria-label') || [...(el.labels || [])].map(label => label.textContent).join(' ').trim();
    return !!el.closest('[data-testid="volume-bar"],[data-testid="volume-bar-slider"],[data-testid="progress-bar-volume"],.volume-bar') ||
      /^(change volume|volume|cambiar (?:el )?volumen|ajustar (?:el )?volumen)$/i.test(name);
  });
  if (matches.length !== 1) return null;
  const slider = matches[0];
  const minimum = Number(slider.getAttribute('min') ?? slider.getAttribute('aria-valuemin') ?? 0);
  const maximum = Number(slider.getAttribute('max') ?? slider.getAttribute('aria-valuemax') ?? 100);
  const value = slider.matches('input') ? slider.valueAsNumber : Number(slider.getAttribute('aria-valuenow') ?? NaN);
  if (minimum !== 0 || ![1,100].includes(maximum) || !Number.isFinite(value) || value < 0 || value > maximum) return null;
  const declaredStep = Number(slider.getAttribute('step')) * 100 / maximum;
  const wholeStep = Math.round(declaredStep);
  const step = wholeStep >= 1 && wholeStep <= 100 && Math.abs(declaredStep - wholeStep) < 0.00001 ? wholeStep : 1;
  const reading = percent === undefined;
  if (reading) percent = 50;
  if (!Number.isInteger(percent) || percent < 0 || percent > 100) return null;
  // A clipped native range may publish coarser increments than its visible pointer rail.
  // Keep the independent readback and target the nearest value this range can represent.
  if (!reading && percent !== 100) percent = Math.min(100, Math.round(percent / step) * step);

  // Use the visible rail. Spotify also exposes the accessible range through a clipped label.
  // Its bounding box alone can lie outside the actual clickable volume control.
  for (let rail = slider; rail && rail !== bar; rail = rail.parentElement) {
    if (rail.querySelector('button') || rail.querySelectorAll(selectors).length > 1) break;
    const bounds = rail.getBoundingClientRect();
    if (bounds.width < 24 || bounds.height < 1 || bounds.height > 64 || bounds.width < 2 * bounds.height) continue;
    const fraction = getComputedStyle(rail).direction === 'rtl' ? 1 - percent / 100 : percent / 100;
    const x = Math.min(bounds.right - 0.01, Math.max(bounds.left + 0.01, bounds.left + bounds.width * fraction));
    const y = bounds.top + bounds.height / 2;
    const target = document.elementFromPoint(x,y);
    if (target && rail.contains(target) && !target.closest('button,a')) {
      return reading ? [Math.round(100 * value / maximum), step] : [x,y,percent];
    }
  }
  return null;
}
