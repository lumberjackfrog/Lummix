/* Drafts and previews stay in this window. The Windows helper owns the saved configuration and OSC. */
window.LumChatboxSettings = function createChatboxSettings(persist) {
  'use strict';
  const byId = id => document.getElementById(id);
  const form = byId('osc-options'), master = byId('vrchat-now-playing');
  const layout = byId('osc-layout'), note = byId('osc-note'), template = byId('osc-template');
  const gap = byId('osc-gap'), repeat = byId('osc-repeat'), every = byId('osc-repeat-every');
  const clear = byId('osc-clear'), destination = byId('osc-destination'), port = byId('osc-port');
  const status = byId('vrchat-chatbox-status');
  const check = byId('osc-check'), checkStatus = byId('osc-connection-status');
  const defaults = {
    vrchatNowPlaying:false, vrchatCaptionFormat:'title-artist', vrchatMusicNote:true,
    vrchatUpdateSeconds:10, vrchatRepeatSeconds:0, vrchatClearOnPause:true, vrchatOscPort:9000, vrchatDestination:'vrchat'
  };
  const example = {title:'Midnight Radio', artist:'Silverlight', elapsed:42, duration:218};
  const draft = {};
  let saved = {}, textEngine, host = false, options = false, writing = false;
  let pendingMaster = null, repeatDraft = 45, editingRepeat = null, message = '';
  let checking = false, checkedAddress = '', checkMessage = '';
  function value(key) {
    if (Object.hasOwn(draft,key)) return draft[key];
    return saved[key] ?? defaults[key];
  }
  const slotKey = () => layout.value.startsWith('custom-') ? 'vrchatTemplate' + layout.value.slice(-1) : '';
  function setControl(control, next) {
    const text = next == null ? '' : String(next);
    if (control.value !== text) control.value = text;
  }
  function edit(key, next) {
    if (next === (saved[key] ?? defaults[key])) delete draft[key];
    else draft[key] = next;
    message = '';
    render();
  }
  function preview() {
    const media = window.LumSpotifySource.webMedia;
    const live = media.state === 'ready' && Boolean(media.title.trim());
    const track = live ? media : example;
    byId('osc-preview-source').textContent = live ? (media.playing ? 'Current track' : 'Paused track') : 'Example track';
    const key = slotKey();
    const text = textEngine?.caption(track.title,track.artist,layout.value,note.checked,
      key ? value(key) || '' : '',track.elapsed,track.duration);
    byId('osc-preview-text').textContent = text || (textEngine ? 'Enter a message to preview it.' : 'Preparing preview…');
  }
  function validation() {
    for (const [key,min,max,label] of [
      ['vrchatUpdateSeconds',5,120,'Set the minimum time to 5–120 seconds.'],
      ['vrchatOscPort',1,65535,'Enter a listening port from 1 to 65535.']
    ]) {
      const n = value(key);
      if (!Number.isInteger(n) || n < min || n > max) return [key,label];
    }
    const seconds = value('vrchatRepeatSeconds');
    if (repeat.checked && (!Number.isInteger(seconds) || seconds < 15 || seconds > 300))
      return ['vrchatRepeatSeconds','Set the repeat time to 15–300 seconds.'];
    for (const slot of [1,2,3]) {
      const key = 'vrchatTemplate' + slot;
      if ((Object.hasOwn(draft,key) || key === slotKey()) && !textEngine?.validTemplate(value(key) || ''))
        return [key,'Custom ' + slot + ' needs text. Use up to 9 lines and 300 characters without control characters.'];
    }
    return [];
  }
  function render() {
    master.checked = pendingMaster ?? (saved.vrchatNowPlaying === true);
    master.disabled = !host || writing;
    setControl(layout,value('vrchatCaptionFormat'));
    note.checked = value('vrchatMusicNote');
    clear.checked = value('vrchatClearOnPause');
    setControl(destination,value('vrchatDestination'));
    const relay = destination.value === 'relay';
    byId('osc-port-label').textContent = relay ? 'Router input port' : 'VRChat input port';
    byId('vrchat-chatbox-setup').hidden = relay;
    byId('osc-router-help').hidden = !relay;
    setControl(port,value('vrchatOscPort'));
    setControl(gap,value('vrchatUpdateSeconds'));
    const seconds = value('vrchatRepeatSeconds');
    repeat.checked = editingRepeat ?? (seconds !== 0);
    byId('osc-repeat-row').hidden = !repeat.checked;
    byId('osc-repeat-hint').textContent = repeat.checked ?
      '15–300 seconds. The minimum time between posts also applies.' : 'Off sends once per song.';
    if (typeof seconds === 'number' && seconds > 0) repeatDraft = seconds;
    setControl(every,repeat.checked ? seconds : repeatDraft);
    const key = slotKey();
    byId('osc-custom').hidden = !key;
    form.toggleAttribute('data-custom',Boolean(key));
    if (key) setControl(template,value(key));
    const [invalid,reason] = validation();
    for (const [element,setting] of [[port,'vrchatOscPort'],[gap,'vrchatUpdateSeconds'],[every,'vrchatRepeatSeconds'],[template,key]])
      element.setAttribute('aria-invalid',String(Boolean(invalid) && invalid === setting));
    const dirty = Object.keys(draft).length > 0;
    form.toggleAttribute('data-dirty',dirty);
    const addressEdited = Object.hasOwn(draft,'vrchatOscPort') || Object.hasOwn(draft,'vrchatDestination');
    const address = destination.value + '/' + port.value;
    if (checkedAddress && address !== checkedAddress) checkMessage = '';
    check.disabled = !options || writing || checking || addressEdited;
    checkStatus.textContent = addressEdited ? 'Save your port and destination before checking.' : checkMessage;
    checkStatus.hidden = !checkStatus.textContent;
    for (const fieldset of form.querySelectorAll('fieldset')) fieldset.disabled = writing || !textEngine;
    byId('osc-discard').hidden = !dirty;
    byId('osc-discard').disabled = writing;
    byId('osc-save').disabled = writing || !options || !textEngine || !dirty || Boolean(reason);
    const unavailable = !host ? 'The Windows media helper is needed for chatbox sharing.' :
      !options ? 'Update the Windows helper to save custom chatbox settings.' : '';
    status.textContent = message || reason || unavailable || (dirty ? 'Unsaved changes.' : '');
    status.hidden = !status.textContent;
    preview();
  }
  async function commit(patch) {
    if (writing) return;
    writing = true;
    pendingMaster = patch.vrchatNowPlaying ?? null;
    message = 'Saving…';
    render();
    try { await persist(patch); } catch { /* The bridge re-reads after an uncertain write. */ }
    const confirmed = host && Object.entries(patch).every(([key,v]) => (saved[key] ?? defaults[key]) === v);
    if (confirmed) {
      for (const key of Object.keys(patch)) delete draft[key];
      if (Object.hasOwn(patch,'vrchatRepeatSeconds')) editingRepeat = null;
      message = pendingMaster === null ? 'Changes saved.' : pendingMaster ? 'Sharing is on.' : 'Sharing is off.';
    } else {
      message = 'Couldn’t confirm the save. Reopen Settings to reconnect, then try again.';
    }
    writing = false;
    pendingMaster = null;
    render();
  }
  master.addEventListener('change',() => commit({vrchatNowPlaying:master.checked}));
  layout.addEventListener('change',() => edit('vrchatCaptionFormat',layout.value));
  destination.addEventListener('change',() => edit('vrchatDestination',destination.value));
  check.addEventListener('click',async() => {
    if (check.disabled) return;
    checking = true;
    checkedAddress = destination.value + '/' + port.value;
    checkMessage = 'Checking the saved port…';
    render();
    try {
      const response = await fetch('http://127.0.0.1:41838/mix/chatbox-connection',
        {credentials:'omit',cache:'no-store',signal:AbortSignal.timeout(4500)});
      if (!response.ok) throw Error();
      const result = await response.json();
      if (result.available !== true || typeof result.listening !== 'boolean' ||
          result.destination + '/' + result.port !== checkedAddress) throw Error();
      if (result.destination === 'relay') {
        checkMessage = result.listening ? 'A local app is listening on port ' + result.port + '. Check its forwarding route to VRChat.' :
          'No local receiver found on port ' + result.port + '. Open your router and check its listening port.';
      } else {
        checkMessage = result.listening ? 'VRChat is listening on port ' + result.port + '.' :
          'VRChat isn’t listening on port ' + result.port + '. Open VRChat and check its OSC settings.';
      }
    } catch {
      checkMessage = 'Couldn’t check the saved port. Reopen Settings and try again.';
    } finally {
      checking = false;
      render();
    }
  });
  for (const [control,key] of [[note,'vrchatMusicNote'],[clear,'vrchatClearOnPause']])
    control.addEventListener('change',() => edit(key,control.checked));
  for (const [control,key] of [[port,'vrchatOscPort'],[gap,'vrchatUpdateSeconds'],[every,'vrchatRepeatSeconds']])
    control.addEventListener('input',() => edit(key,Number.isNaN(control.valueAsNumber) ? null : control.valueAsNumber));
  repeat.addEventListener('change',() => {
    editingRepeat = repeat.checked;
    edit('vrchatRepeatSeconds',repeat.checked ? (repeatDraft >= 15 && repeatDraft <= 300 ? repeatDraft : 45) : 0);
  });
  template.addEventListener('input',() => { if (slotKey()) edit(slotKey(),template.value); });
  form.querySelectorAll('[data-osc-token]').forEach(button => button.addEventListener('click',() => {
    const token = button.dataset.oscToken;
    if (template.value.length - (template.selectionEnd - template.selectionStart) + token.length <= template.maxLength) {
      template.setRangeText(token,template.selectionStart,template.selectionEnd,'end');
      edit(slotKey(),template.value);
    }
    template.focus();
  }));
  form.addEventListener('submit',event => {
    event.preventDefault();
    if (!byId('osc-save').disabled) commit({...draft});
  });
  byId('osc-discard').addEventListener('click',() => {
    for (const key of Object.keys(draft)) delete draft[key];
    editingRepeat = null;
    message = '';
    render();
  });
  function refreshVisiblePreview() {
    if (byId('settings-dialog').open && byId('settings-dialog').dataset.category === 'chatbox') preview();
  }
  document.addEventListener('lum-spotify-web-media',refreshVisiblePreview);
  document.addEventListener('lummix-settings-category',event => { if (event.detail.category === 'chatbox') preview(); });
  window.LumControls.then(({chatbox}) => {
    textEngine = chatbox;
    for (const slot of [1,2,3]) defaults['vrchatTemplate'+slot] = chatbox.defaultTemplate(slot);
    render();
  }).catch(() => {
    message = 'The message preview couldn’t load. Reopen Lummix to edit your layout.';
    render();
  });
  render();
  return {
    receive(data) {
      saved = data.settings;
      host = data.vrchatChatbox === true;
      options = host && data.vrchatChatboxOptions === true;
      if (!writing) message = '';
      render();
    },
    disconnect() { host = options = false; if (!writing) message = ''; render(); }
  };
};
