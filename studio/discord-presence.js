(() => {
  'use strict';
  const byId = id => document.getElementById(id);
  const dialog = byId('settings-dialog'), share = byId('discord-share');
  const state = byId('discord-state'), controls = byId('discord-sharing-controls');
  const endpoint = 'http://127.0.0.1:41838/mix/discord-presence';
  const statuses = {
    off:'Sharing is off.', connecting:'Connecting to Discord desktop…', disconnecting:'Clearing the Lummix activity…',
    waiting_discord:'Waiting for Discord desktop. Open Discord and sign in.',
    waiting_track:'Discord is connected. Play a song in Library.',
    sharing:'Discord accepted your current song.', paused:'Discord accepted the paused song.',
    rejected:'Discord declined this activity. You can still use the Spotify connection in Discord.',
    protocol_error:'Discord could not complete the connection. Lummix will try again.',
    unavailable:'Reopen Lummix to reconnect to Discord.',
    settings_unreadable:'Lummix could not read your saved sharing preference. Sharing is off.'
  };
  let current, token = '', busy = false, available = false, message = '';
  let version = 0, timer, pendingEnabled = null;
  const visible = () => dialog.open && dialog.dataset.category === 'discord' && !document.hidden;
  function render() {
    controls.hidden = !current?.applicationId;
    share.checked = pendingEnabled ?? (current?.enabled === true);
    share.disabled = busy || !available || !current?.applicationId;
    state.hidden = controls.hidden && available && !message && current.state === 'off';
    state.textContent = message || (!available ? 'Lummix could not check Discord sharing. Reopen Settings to try again.' :
      statuses[current.state] || 'Checking the Discord connection…');
  }
  async function request(body) {
    const options = {cache:'no-store', credentials:'omit', signal:AbortSignal.timeout(4500)};
    if (body) Object.assign(options, {method:'POST', headers:{'Content-Type':'application/json','X-Lum-Mix-Token':token}, body:JSON.stringify(body)});
    const response = await fetch(endpoint,options);
    if (!response.ok) throw Error(String(response.status));
    const data = await response.json();
    if (typeof data.enabled !== 'boolean' || typeof data.applicationId !== 'string' || !data.token) throw Error('invalid response');
    return data;
  }
  function accept(data) { current = data; token = data.token; available = true; }
  function next() {
    clearTimeout(timer);
    if (visible() && (current?.enabled || !available || current?.state === 'disconnecting')) timer = setTimeout(refresh,5000);
  }
  async function refresh() {
    if (!visible() || busy) return;
    const read = ++version;
    try {
      const data = await request();
      if (read !== version) return;
      accept(data); message = '';
    } catch (error) {
      if (read !== version) return;
      available = false;
      message = error.message === '404' ? 'Update Lummix to use Discord activity.' : '';
    }
    render(); next();
  }
  async function apply(enabled) {
    if (busy || !available || !current?.applicationId) return;
    const identity = current.applicationId;
    const body = {enabled, applicationId:identity};
    ++version; clearTimeout(timer); busy = true; pendingEnabled = enabled; message = 'Saving…'; render();
    try {
      let data;
      try { data = await request(body); }
      catch (error) {
        if (error.message !== '403') throw error;
        accept(await request());
        if (current.applicationId !== identity) throw Error('identity changed');
        data = await request(body);
      }
      accept(data);
      message = '';
    } catch {
      try { accept(await request()); } catch { available = false; }
      message = 'Lummix could not confirm that change. Check the connection and try again.';
    } finally { busy = false; pendingEnabled = null; render(); next(); }
  }
  share.addEventListener('change', () => apply(share.checked));
  document.addEventListener('lummix-settings-category', () => {
    clearTimeout(timer);
    if (visible()) refresh();
  });
  dialog.addEventListener('close', () => { clearTimeout(timer); ++version; });
  document.addEventListener('visibilitychange',() => { clearTimeout(timer); if (visible()) refresh(); });
})();
