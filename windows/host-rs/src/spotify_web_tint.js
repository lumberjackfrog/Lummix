function applyLibraryTint(colors) {
  if (location.origin !== 'https://open.spotify.com' || window !== top) return;
  const id = 'lummix-library-tint';
  const existing = document.getElementById(id);
  if (!colors || !Array.isArray(colors) || colors.length !== 4 ||
      !colors.every(color => /^#[a-f\d]{6}$/i.test(color)) ||
      /\/(?:login|signup|authorize|account|password)(?:\/|$)/i.test(location.pathname)) {
    existing?.remove();
    return;
  }
  const [background, panel, text, accent] = colors;
  const style = existing || document.createElement('style');
  style.id = id;
  // Prefer player landmarks and accessible HTML. The class and test names support
  // Spotify layouts that put the actual painted surfaces inside those landmarks.
  const shell = ':root:not(:has(input[type="password"],input[autocomplete="one-time-code"]))' +
    ':is(:has([data-testid="now-playing-bar"],.Root__now-playing-bar,[aria-label="Now playing bar"]),' +
    ':has(:is(main,[role="main"])):has(:is(nav,[role="navigation"])):has(:is(footer,[role="contentinfo"]) input[type="range"]))';
  const main = ':is(main,[role="main"],.Root__main-view,[data-testid="main-view-container"],' +
    '.main-view-container__scroll-node,.main-view-container__scroll-node-child,[data-testid="playlist-page"])';
  const side = ':is(nav,[role="navigation"],.Root__nav-bar,.Root__right-sidebar,.Root__now-playing-bar,' +
    '[data-testid="global-nav-bar"],[data-testid="left-sidebar"],[data-testid="right-sidebar"],' +
    '[data-testid="now-playing-bar"],[aria-label="Now playing bar"],footer,[role="contentinfo"])';
  const title = ':is(h1,[role="heading"][aria-level="1"])';
  const header = ':is([data-testid="entity-header"],[data-testid="playlist-header"],[data-testid="collection-header"],' +
    'main > header,main section > header,[role="main"] section > header,' +
    `:is(main,[role="main"]) > :is(section,div) > :is(header,div):has(${title})` +
    ':not(:has([role="grid"],[data-testid="tracklist-row"])))';
  const tracks = `${shell} ${header} + :is(div,section):has([data-testid="action-bar-row"],[role="grid"])`;
  const headerColor = `color-mix(in srgb,${accent} 35%,${panel})`;
  const grid = ':is(#main,[data-testid="root"],[style*="--panel-gap"]) > :is(main,div)' +
    ':is(:has(> [data-testid="global-nav-bar"]),:has(:is(main,[role="main"])))';
  const gutter = `color-mix(in srgb,${background} 80%,${accent})`;
  const pane = ':is(#Desktop_PanelContainer_Id,[data-npv-root],[data-testid="right-sidebar"],' +
    '[data-testid="now-playing-bar"],nav,main)';
  const cornerStrip = 'div:has(> div:nth-child(5):last-child):not(:has(> :not(div:empty)))';
  const css = `@media (forced-colors:none) {
    ${shell}, ${shell} body, ${shell} :is(#main,.Root__top-container,.Root__top-bar,.Root__globalNav) {
      background-color:${background} !important;
    }
    ${shell} ${main}, ${shell} ${side} {
      --background-base:${background}; --background-highlight:${panel}; --background-elevated-base:${panel};
      --text-base:${text}; background-color:${background} !important;
    }
    ${shell} ${side} {--background-base:${panel};background-color:${panel} !important;}
    /* The resize hit targets are transparent. The layout grid and the padding
       around its player/sidebar panels supply the visible horizontal and vertical seams. */
    ${shell} ${grid},
    ${shell} ${grid} > :is([id^="Desktop_"][id$="Sidebar_Id"],
      :has(> :is([data-testid="now-playing-bar"],.Root__now-playing-bar,[aria-label="Now playing bar"],
        [data-testid="LayoutResizer__resize-bar"],.LayoutResizer__resize-bar))) {
      background-color:${gutter} !important;
    }
    /* Four clipped corners and a spacer beside the pane have their own black
       fills. Spotify also draws an 8px outer ring on the Now Playing surface. */
    ${shell} ${grid} ${cornerStrip}:has(+ ${pane},+ * ${pane}) > div,
    ${shell} ${grid} :is(${pane},:has(${pane})) + ${cornerStrip} > div {background-color:${gutter} !important;}
    ${shell} :is(#Desktop_PanelContainer_Id,[data-testid="right-sidebar"]) [data-npv-root]::after {
      box-shadow:0 0 0 8px ${gutter} !important;
    }
    ${shell} :is(nav,[role="navigation"],aside,.Root__right-sidebar,[data-testid="right-sidebar"])
      :where(div,section,aside):not([role="button"]) {
      --background-base:${panel} !important; --background-elevated-base:${panel} !important;
    }
    ${shell} ${header},
    ${shell} ${header} :is(div,section):is([style*="background-color"],[style*="--background-base"]):is(:empty,:has(${title})) {
      --background-base:${panel} !important;
      background:linear-gradient(155deg,${headerColor},${panel}) !important;
    }
    ${shell} :is([data-testid="overscroll-background"],[data-testid="entityTopbar"]),
    ${shell} [data-testid="topbar"] > [style*="--background-base"] {
      --background-base:${panel} !important; background-color:${panel} !important;
    }
    /* Spotify paints the hero and the fade below it on separate decorative layers.
       The album image and the contents of the sticky toolbar keep their own styles. */
    ${shell} [data-testid="background-image"] + :empty[style*="--background-base"] {
      background-image:linear-gradient(155deg,color-mix(in srgb,${headerColor} 82%,transparent),
        color-mix(in srgb,${panel} 90%,transparent)) !important;
    }
    ${tracks} {background-color:${background} !important;}
    ${tracks} > :empty[style*="--background-base"] {
      --background-base:${panel} !important;
      background:linear-gradient(to bottom,${panel},transparent) !important;
    }
    ${shell} :is([data-testid="playlist-tracklist"],[data-testid="album-tracklist"],
      main [role="grid"],[role="main"] [role="grid"]) {background-color:${background} !important;}
    ${shell} :is(main,nav,[role="main"],[role="navigation"]) :focus-visible {outline-color:${accent};}
  }`;
  if (style.textContent !== css) style.textContent = css;
  if (!existing) (document.head || document.documentElement).append(style);
}
