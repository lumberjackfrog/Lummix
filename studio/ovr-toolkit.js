(() => {
  'use strict';
  const endpoint = 'http://127.0.0.1:41839/ovr-toolkit/settings';
  const dialog = document.getElementById('settings-dialog');
  const panel = document.getElementById('ovr-toolkit-panel');
  const state = document.getElementById('ovr-addon-state');
  const help = document.getElementById('ovr-addon-help');
  const install = document.getElementById('ovr-addon-install');
  const remove = document.getElementById('ovr-addon-remove');
  const refresh = document.getElementById('ovr-addon-refresh');
  const labels = {installable: 'Install wrist module', update: 'Update wrist module', repair: 'Repair wrist module'};
  let manager;
  let busy = false;

  async function check(action) {
    if (busy || (action && !manager)) return;
    busy = true;
    panel.setAttribute('aria-busy', 'true');
    for (const button of [install, remove, refresh]) button.disabled = true;
    const options = {cache: 'no-store', credentials: 'omit', redirect: 'error', signal: AbortSignal.timeout(6000)};
    if (action) {
      options.method = 'POST';
      options.headers = {'Content-Type': 'application/json', 'X-Lummix-OVR-Manager': manager};
      options.body = JSON.stringify({action});
    }
    try {
      const response = await fetch(endpoint, options);
      if (!response.ok) throw Error();
      const status = await response.json();
      if (typeof status.message !== 'string' || typeof status.manager !== 'string') throw Error();
      manager = status.manager;
      state.textContent = status.message;
      install.hidden = !Object.hasOwn(labels, status.state);
      if (!install.hidden) install.textContent = labels[status.state];
      remove.hidden = status.removable !== true;
      remove.textContent = ['detached', 'conflict'].includes(status.state) ? 'Disconnect wrist access' : 'Remove wrist module';
      help.hidden = status.state !== 'ready';
    } catch {
      manager = undefined;
      install.hidden = remove.hidden = help.hidden = true;
      state.textContent = 'Open the Lummix desktop app, then choose Check again.';
    } finally {
      busy = false;
      panel.removeAttribute('aria-busy');
      for (const button of [install, remove, refresh]) button.disabled = false;
    }
  }

  dialog.addEventListener('lummix-settings-category', event => {
    if (event.detail.category === 'ovr-toolkit') check();
  });
  refresh.addEventListener('click', () => check());
  install.addEventListener('click', () => check('install'));
  remove.addEventListener('click', () => check('remove'));
})();
