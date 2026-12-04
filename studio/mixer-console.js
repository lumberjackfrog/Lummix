(() => {
  'use strict';
  const el = id => document.getElementById(id);
  const svgNS='http://www.w3.org/2000/svg';
  const shapes={
    headset:'<path d="M3 12a9 9 0 0 1 18 0v5a2 2 0 0 1-2 2h-2v-7h4M3 12h4v7H5a2 2 0 0 1-2-2z"/>',
    arrow:'<path d="m9 5 7 7-7 7"/>', mic:'<rect x="9" y="2.5" width="6" height="12" rx="3"/><path d="M5.5 11.5a6.5 6.5 0 0 0 13 0M12 18v3M8.5 21h7"/>',
    music:'<path d="M9 17V5l11-2v12M9 8l11-2"/><ellipse cx="6.1" cy="17.8" rx="2.9" ry="2.3"/><ellipse cx="17.1" cy="15.8" rx="2.9" ry="2.3"/>',
    play:'<path d="m7 4 13 8-13 8z" fill="currentColor" stroke="none"/>',pause:'<path d="M8 5v14m8-14v14" stroke-width="4"/>',
    stop:'<rect x="5.5" y="5.5" width="13" height="13" rx="2" fill="currentColor" stroke="none"/>',
    settings:'<path d="M3 6h7m6 0h5M3 12h2m6 0h10M3 18h11m6 0h1"/><circle cx="13" cy="6" r="2.5"/><circle cx="8" cy="12" r="2.5"/><circle cx="17" cy="18" r="2.5"/>',
    chatbox:'<path d="M20 14a3 3 0 0 1-3 3h-7l-5 4v-5a3 3 0 0 1-2-3V7a3 3 0 0 1 3-3h11a3 3 0 0 1 3 3zM7.5 9h8M7.5 12h5"/>',
    wrist:'<rect x="5" y="6" width="14" height="12" rx="3"/><path d="m8 6 1-4h6l1 4m-8 12 1 4h6l1-4M12 9v3l2 1"/>',
    appearance:'<circle cx="12" cy="12" r="8.5"/><path d="M12 3.5a8.5 8.5 0 0 1 0 17z" fill="currentColor" stroke="none"/>',
    window:'<rect x="3" y="4.5" width="18" height="15" rx="2.5"/><path d="M3 9h18"/>',
    previous:'<path d="M5 5v14m14-14L8 12l11 7z" fill="currentColor"/>',
    next:'<path d="M19 5v14M5 5l11 7-11 7z" fill="currentColor"/>',
    back15:'<path d="M5 8a8 8 0 1 1-1 7M4 3v5h5"/><text x="12" y="15.5" text-anchor="middle" font-size="8.1" font-weight="700" font-family="system-ui" fill="currentColor" stroke="none">15</text>',
    forward15:'<path d="M19 8a8 8 0 1 0 1 7m0-12v5h-5"/><text x="12" y="15.5" text-anchor="middle" font-size="8.1" font-weight="700" font-family="system-ui" fill="currentColor" stroke="none">15</text>',
    background:'<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M8 15h8"/>'
  };
  function icon(holder,key){
    const svg=document.createElementNS(svgNS,'svg');svg.setAttribute('viewBox','0 0 24 24');
    svg.setAttribute('fill','none');svg.setAttribute('stroke','currentColor');svg.setAttribute('stroke-width','1.8');
    svg.setAttribute('stroke-linecap','round');svg.setAttribute('stroke-linejoin','round');svg.setAttribute('aria-hidden','true');
    svg.innerHTML=shapes[key];holder.replaceChildren(svg);holder.setAttribute('aria-hidden','true');
  }
  document.querySelectorAll('[data-glyph]').forEach(node=>icon(node,node.dataset.glyph));
  document.querySelectorAll('dialog.studio-sheet').forEach(sheet=>{
    sheet.addEventListener('toggle',event=>{
      if(event.newState==='open')sheet.querySelector('.sheet-scroll').scrollTop=0;
    });
  });
  for(const [id,key] of Object.entries({'mic-mute':'mic','personal-volume':'music','settings':'settings'})){
    const b=el(id),mark=document.createElement('i'),label=document.createElement('span');
    label.className='button-label';label.textContent=b.textContent;mark.className='glyph';icon(mark,key);b.replaceChildren(mark,label);
  }
  const setupBridge=(()=>{
    try {return new URL(top.location.href).searchParams.get('app')==='1'?top.chrome?.webview:null;}
    catch {return null;}
  })();
  let actions;
  const loadActions=window.LumControls.then(controls=>{actions=controls.actions;return actions;}).catch(()=>null);
  async function query(url,options={}){
    const result=await fetch(url,{cache:'no-store',credentials:'omit',signal:AbortSignal.timeout(12000),...options});
    if(!result.ok)throw new Error(String(result.status));
    return result.json();
  }
  function busy(button,yes){button.disabled=yes;button.setAttribute('aria-busy',String(yes));}
  function listEntry(parent,heading,items){
    if(!items.length)return;
    const title=document.createElement('strong'),list=document.createElement('ul');title.textContent=heading;
    for(const name of items){const li=document.createElement('li');li.textContent=String(name);list.append(li);}parent.append(title,list);
  }
  const setupHost='http://127.0.0.1:41836';
  const setupBusy=new Set(['checking','preparing','awaiting-windows']);
  const retryable=new Set(['missing','failed','cancelled']);
  const cableStates={
    checking:['Checking VB-CABLE…',''],
    missing:['VB-CABLE needs to be installed','First-time setup needs Windows administrator approval and a restart.'],
    preparing:['Preparing VB-CABLE','Verifying the original VB-Audio installer.'],
    'awaiting-windows':['Waiting for Windows','Approve the Windows administrator prompt for the signed VB-Audio installer.'],
    cancelled:['Setup was cancelled','Choose Retry setup when you’re ready to approve the Windows prompt.'],
    failed:['Setup could not finish','Choose Retry setup to run the verified installer again.'],
    partial:['The cable is only partly available','If you just installed VB-CABLE, restart Windows. Otherwise, check that both VB-CABLE endpoints are enabled in Windows Sound.'],
    unavailable:['Couldn’t check VB-CABLE','Reopen Lummix or check again.'],
    'restart-needed':['Restart Windows to finish','Lummix will finish checking the virtual microphone when you sign in.']
  };
  const settingsDialog=el('settings-dialog');
  const audioSettingsOpen=()=>settingsDialog.open && settingsDialog.dataset.category==='audio';
  const micPanelOpen=audioSettingsOpen;
  const currentScan=version=>actions?.setup.current(version) && micPanelOpen();
  const micSource=el('mic-recording-source'),micSave=el('save-mic-source'),micButton=el('mic-live-action');
  const mixOrigin='http://127.0.0.1:41838';
  const micURL=mixOrigin+'/mix/mic';
  const captureStates={
    off:['Mix off',''],
    web_unavailable:['Mic only','Open the Spotify library in Lummix to connect its audio.'],
    waiting_spotify:['Waiting for Spotify','Your mic is live. Play a song in the Lummix library to add music.'],
    connecting:['Connecting','Your mic is live. Connecting to Spotify audio…'],
    waiting_audio:['Waiting for audio','Your mic is live. Waiting for sound from Spotify on this PC.'],
    receiving:['In the mix','Spotify audio is reaching the mix.'],
    unsupported:['Mic only','Your mic is live. This Windows installation does not support Spotify audio capture.'],
    unavailable:['Mic only','Your mic is live. Spotify audio capture is unavailable.'],
    personal_only:['Mic-only mix','Only your microphone is being sent to VRChat.'],
    ambiguous:['Choose one player','Your mic is live. Close the extra Spotify player so Lummix can select one.'],
    direct_to_cable:['Direct to cable','Spotify is routed directly to VB-CABLE. Choose your headphones for Spotify in Windows Settings → System → Sound → Volume mixer.']
  };
  function showCapture(value){
    const item=captureStates[value]||['Status unknown','Spotify audio routing could not be confirmed.'];
    state.spotifyRouteLabel=item[0];
    const status=el('mix-spotify-status');
    if(status.textContent!==item[1])status.textContent=item[1];
    if(value==='off')state.nativeMixActive=false;
    else if(captureStates[value])state.nativeMixActive=true;
    el('music-state').textContent=state.spotifyMuted?'Output muted':item[0];
    window.LumSpotifySource.capture(value);
  }
  window.addEventListener('lum-mix-capture',({detail})=>{
    showCapture(detail?.state);
    if(captureStates[detail?.state])quickState(detail.state!=='off',quickBusy);
  });
  let micSnapshot=null,micNotice='',micPoll=0,draftMicId=null;
  const checkURL=mixOrigin+'/mix/test';
  let checkInfo=null,checkBusy=false,checkTimer=0,checkVersion=0,ownedCheck=null,checkMessage='';
  let quickBusy=false, quickLive=false;
  const autoStatus={
    choose_mic:'Choose your microphone',
    paused:'Mix paused',
    pause_not_saved:'Mix paused for this session',
    checking:'Checking mix readiness…',
    waiting_cable:'Waiting for VB-CABLE',
    waiting_mic:'Waiting for your saved microphone',
    waiting_spotify:'Waiting for Spotify audio. Play a track to connect.',
    ambiguous_spotify:'Close the extra Spotify player',
    spotify_unsupported:'This Windows version cannot capture Spotify.',
    retrying:'Audio route unavailable. Lummix will retry.',
    restart_audio_helper:'Windows is refreshing the audio devices. Lummix will retry.',
    route_start_failed:'Windows could not open the microphone and cable. Retrying…',
    audio_driver_unavailable:'Lummix could not initialize Windows audio. Retrying…',
    route_unavailable:'Waiting for Windows recording devices…',
    saved_settings_unreadable:'Lummix could not read your audio settings.'
  };
  function quickState(live,working=false){
    quickLive=live;
    const phase=micSnapshot?.autoMix?.status;
    const label=working?'Setting up…':live || (phase && phase!=='choose_mic')?'Mix controls':'Set up Lummix';
    el('quick-mix-label').textContent=label;
    el('set-up-lummix').setAttribute('aria-label',label);
    el('set-up-lummix').setAttribute('aria-describedby','headset-summary');
    el('set-up-lummix').disabled=working;
    el('set-up-lummix').title=live?'Open controls for the live mix':'Set up or manage the virtual microphone';
  }
  const micErrors={
    audio_driver_unavailable:'Lummix could not initialize the Windows audio driver.',
    stop_before_select:'Stop the live mic before changing its recording device.',
    refresh_mix_settings:'Check the mic again before continuing.',
    cable_unavailable:'Finish virtual microphone setup before starting.',
    cable_restart_needed:'Restart Windows to finish virtual microphone setup.',
    no_input:'Connect a recording device, then check again.',
    selected_input_unavailable:'Reconnect your saved mic or choose another input.',
    input_disconnected:'The recording device disconnected. Lummix will retry with the same device.',
    route_interrupted:'The audio route was interrupted. Lummix will check the saved devices again.',
    restart_audio_helper:'Reopen Lummix to refresh Windows recording devices.',
    settings_not_saved:'The input choice could not be saved. Check again before starting.',
    saved_settings_unreadable:'The audio host could not read your saved input. Reopen Lummix and check again.',
    route_already_active:'A mic route is already live.',
    route_unavailable:'Windows could not open the local audio route. Check the devices and try again.',
    selection_changed:'The recording device changed. Check the selected input and try again.',
    route_start_failed:'Windows could not start this route. Check microphone access and the selected input.',
    test_in_progress:'Finish the private check before changing the live mix.',
    pause_not_saved:'The mix stopped for this session. Save the pause again so it stays paused after reopening Lummix.',
  };
  function describeMicError(code,fallback){return micErrors[code]||fallback;}
  function paintInput(){
    const s=micSnapshot, devices=s?.inputs||[];
    const active=Boolean(s?.routeActive),selected=devices.find(d=>d.id===s?.selectedId);
    const live=devices.find(d=>d.id===s?.activeId);
    const saved=s?.mode==='manual'?s.savedId:null;
    const phase=s?.autoMix?.status;
    const canManage=Boolean(setupBridge && s?.autoMix?.revision);
    const choices=[['','Choose a microphone',true]];
    for(const d of devices){
      const hint=d.id===s.recommendedId?' · Recommended':d.kind==='headsetBridge'?' · Headset link':'';
      choices.push([d.id,d.name+hint,false]);
    }
    if(saved && !devices.some(d=>d.id===saved))choices.push([saved,'Saved microphone (disconnected)',true]);
    const draftMissing=Boolean(draftMicId && draftMicId!==saved && !devices.some(d=>d.id===draftMicId));
    if(draftMissing)choices.push([draftMicId,'Selected microphone (disconnected)',true]);
    const signature=JSON.stringify(choices);
    if(micSource.dataset.choices!==signature){
      micSource.replaceChildren(...choices.map(([id,name,disabled])=>{
        const option=new Option(name,id);option.disabled=disabled;return option;
      }));
      micSource.dataset.choices=signature;
    }
    micSource.value=draftMicId??saved??'';
    const dirty=draftMicId!==null && draftMicId!==(saved||'');
    const testing=checkBusy || checkInfo?.state==='running';
    micSource.disabled=!canManage || testing || actions?.mic.writing() || !devices.length;
    const choice=draftMicId??saved;
    micSave.disabled=micSource.disabled || !choice || !devices.some(d=>d.id===choice) ||
      (!dirty && phase!=='choose_mic') || draftMissing;
    let note='';
    if(!setupBridge)note='Open the Lummix desktop app to use your microphone.';
    else if(s){
      if(draftMissing)note='Reconnect the selected microphone or choose another.';
      else if(saved && !selected)note='Reconnect your saved mic or choose another recording device.';
      else if(!devices.length)note='Connect a recording device.';
      else if(phase==='choose_mic')note='Saving lets Lummix send this microphone to the virtual mic, including while Lummix is in the tray.';
      else if(dirty)note='Save to switch to this microphone.';
      else if(saved)note='Saved on this PC.';
    }
    el('mic-source-note').textContent=note;
    const paused=phase==='paused', pauseFailed=phase==='pause_not_saved';
    micButton.textContent=paused?'Resume mix':pauseFailed?'Save pause':'Pause mix';
    micButton.title=paused?'Allow Lummix to mix automatically':'Pause automatic mixing, including after reopening Lummix';
    micButton.hidden=!canManage || !phase || phase==='choose_mic';
    micButton.disabled=micButton.hidden || actions?.mic.writing() || (paused && (dirty || !selected || testing));
    paintCheck(active || (canManage && Boolean(phase) && !paused && !pauseFailed && phase!=='choose_mic'),dirty,saved?selected:null);
    const status=el('mic-live-status');
    status.dataset.active=String(active);
    const liveLabel=(state.micMuted?'Mix live · Mic muted':'Mic live')+(live?' · '+live.name:'');
    const routeLabel=!s?'Route status unavailable':active?liveLabel:autoStatus[phase]||'Mix off';
    if(status.textContent!==routeLabel)status.textContent=routeLabel;
    if(s){
      showCapture(s.spotifyCapture ?? (active?'unknown':'off'));state.nativeMixActive=active;
      quickState(active,quickBusy);
      const captureKnown=s.cableReady && typeof s.captureName==='string' && s.captureName.trim();
      el('mic-route').hidden=!captureKnown;
      el('mic-endpoint').textContent=captureKnown?s.captureName:'';
    }
    if(s && (phase || active))el('headset-summary').textContent=status.textContent;
    const message=micNotice||describeMicError(s?.error,'');
    el('mic-live-error').hidden=!message;el('mic-live-error').textContent=message;
  }
  function paintCheck(live,dirty,selected){
    const running=checkInfo?.state==='running';
    el('private-check').hidden=!setupBridge || !checkInfo;
    const button=el('test-mix');
    button.textContent=running?'Stop test':'Test my mix';
    button.disabled=checkBusy || quickBusy || (!running && (live || dirty || !selected || !micSnapshot?.token));
    const levels=el('test-levels');
    levels.hidden=!checkInfo || !['running','complete','stopped','interrupted'].includes(checkInfo.state);
    if(!levels.hidden){
      for(const key of ['mic','music','mix']){
        const meter=el('test-level-'+key),peak=Number(checkInfo[key])||0;
        const db=peak>0?20*Math.log10(peak):-Infinity;
        meter.value=Math.max(0,Math.min(1,(db+60)/60));
        const reading=db>=-60?Math.round(db)+' dBFS':'Silent';
        meter.setAttribute('aria-valuetext',reading);meter.nextElementSibling.textContent=reading;
      }
    }
    let message='Speak and play Spotify for an 8-second private check.';
    if(!el('spotify-web-broadcast').checked)message='Speak into your microphone for an 8-second private check.';
    if(live)message='Pause the mix to run a private check.';
    else if(dirty)message='Save your microphone choice before testing.';
    else if(running)message='Checking peak levels · '+checkInfo.secondsLeft+' s left';
    else if(checkInfo?.state==='stopped')message='Test stopped.';
    else if(checkInfo?.state==='interrupted')message='Microphone disconnected. Reconnect it and try again.';
    else if(checkInfo?.state==='complete'){
      const hints=[];
      if(checkInfo.mic<.001)hints.push('Speak into the selected mic and try again.');
      if(checkInfo.source==='personal_only'){
        if(!hints.length)hints.push(checkInfo.mix<.001?'Microphone received. Check the mic mute button and gain.':'Your microphone reached the private mix.');
      }else if(checkInfo.music<.001)hints.push(({
        direct_to_cable:'Choose headphones for Spotify in Windows Volume mixer.',
        ambiguous:'Close the extra Spotify player and try again.',
        cable_unavailable:'Finish VB-CABLE setup to test Spotify.',
        unsupported:'This Windows version supports microphone testing only.',
        unavailable:'Spotify capture was unavailable. Reopen Spotify and try again.'
      })[checkInfo.source]||'Play a track in Spotify and try again.');
      if(!hints.length && checkInfo.mix<.001)hints.push('Both inputs arrived. Check your mute buttons and output gains.');
      message=hints.join(' ')||'Mic and Spotify both reached your private mix.';
    }
    el('test-mix-status').textContent=checkMessage||message;
  }
  async function checkRequest(body,token,keepalive=false){
    const response=await fetch(checkURL,body?{method:'POST',credentials:'omit',cache:'no-store',keepalive,
      headers:{'Content-Type':'application/json','X-Lum-Mix-Token':token},body:JSON.stringify(body)}:
      {credentials:'omit',cache:'no-store'});
    const info=await response.json();
    if(!response.ok)throw Error(info?.error||'test_unavailable');
    return info;
  }
  function acceptCheck(info,version){
    if(version!==checkVersion || !micPanelOpen())return;
    clearTimeout(checkTimer);checkInfo=info;checkMessage='';paintInput();
    if(info.state==='running')checkTimer=setTimeout(()=>readCheck(version),400);
    else ownedCheck=null;
  }
  async function readCheck(version=checkVersion){
    try{acceptCheck(await checkRequest(),version);}
    catch{
      if(version!==checkVersion || !micPanelOpen())return;
      // A missing endpoint is normal when a newer UI is used with an older helper.
      if(checkInfo?.state==='running'){
        checkMessage='Connection lost. The private check stops automatically.';
        checkInfo=null;endCheck();checkInfo={state:'idle'};paintInput();
      }
    }
  }
  function stopOwned(test){
    return checkRequest({action:'stop',id:test.id},test.token,true).catch(()=>{});
  }
  function endCheck(){
    ++checkVersion;clearTimeout(checkTimer);
    if(ownedCheck)stopOwned(ownedCheck);
    ownedCheck=null;checkBusy=false;checkInfo=null;
  }
  window.addEventListener('pagehide',endCheck);
  el('test-mix').onclick=async event=>{
    if(!event.isTrusted || !setupBridge || checkBusy || !micSnapshot?.token)return;
    const token=micSnapshot.token, stop=checkInfo?.state==='running',version=++checkVersion;
    checkBusy=true;checkMessage='';clearTimeout(checkTimer);paintInput();
    try{
      const info=await checkRequest(stop?{action:'stop',id:checkInfo.id}:{action:'start'},token);
      if(version!==checkVersion || !micPanelOpen()){
        if(!stop && info.state==='running')await stopOwned({id:info.id,token});
        return;
      }
      if(!stop && info.state==='running')ownedCheck={id:info.id,token};
      acceptCheck(info,version);
    }catch(error){
      if(version===checkVersion)checkMessage=describeMicError(error.message,'Couldn’t run the private check. Try again.');
    }finally{
      if(version===checkVersion){checkBusy=false;paintInput();if(stop && checkInfo?.state==='running')readCheck(version);}
    }
  };
  window.addEventListener('pagehide',endCheck);
  document.addEventListener('visibilitychange',()=>{
    if(document.hidden)endCheck();
    else if(micPanelOpen())readCheck();
  });
  async function readInput(){
    const gate=(actions||await loadActions)?.mic;
    if(!micPanelOpen() && !setupBridge)return;
    const version=gate?.read();
    if(!version)return;
    try{
      const s=await query(micURL);
      if(!gate.current(version))return;
      micSnapshot=Array.isArray(s.inputs) && typeof s.token==='string'?s:null;
    }catch{if(!gate.current(version))return;micSnapshot=null;}
    finally{gate.finishRead(version);}
    paintInput();
  }
  async function changeInput(action,id){
    const gate=actions?.mic;
    const revision=micSnapshot?.autoMix?.revision;
    if(!setupBridge || !revision || !micSnapshot?.token || !gate?.write())return;
    const body=action==='choose'?{action,id,revision}:{action,revision};
    const token=micSnapshot.token;
    micNotice='';paintInput();
    el('mic-live-status').textContent={choose:'Saving microphone…',pause:'Pausing mix…',resume:'Resuming automatic mixing…'}[action];
    try{
      const response=await fetch(micURL,{method:'POST',cache:'no-store',credentials:'omit',
        headers:{'Content-Type':'application/json','X-Lum-Mix-Token':token},
        body:JSON.stringify(body),signal:AbortSignal.timeout(18000)});
      const s=await response.json();
      micSnapshot=Array.isArray(s.inputs) && typeof s.token==='string'?s:null;
      if(response.ok && action==='choose'){
        if(micSnapshot && s.mode==='manual' && s.savedId===id){
          draftMicId=null;
        }else micNotice='Couldn’t confirm the saved microphone. Check again.';
      }
      if(s.aliasError)micNotice='Windows kept the current microphone name. Choose the name shown below in VRChat.';
      if(!response.ok)micNotice=describeMicError(s.error,'The audio host could not complete that action. Check again.');
    }catch{
      micSnapshot=null;micNotice='Couldn’t confirm the route change. Check again to see its current state.';
    }finally{
      gate.finishWrite();paintInput();
      if(!micSnapshot)readInput();
    }
  }
  micSource.addEventListener('change',()=>{
    draftMicId=micSource.value;micNotice='';paintInput();
  });
  micSave.addEventListener('click',event=>{
    if(event.isTrusted)changeInput('choose',draftMicId??micSnapshot?.savedId);
  });
  micButton.addEventListener('click',event=>{
    if(event.isTrusted)changeInput(micSnapshot?.autoMix?.status==='paused'?'resume':'pause');
  });
  function showCable(info){
    const ready=info.ready===true;
    const capture=info.captureName||info.endpoints?.capture||micSnapshot?.captureName;
    const knownName=typeof capture==='string' && capture.trim().length>0;
    const [title,note]=ready
      ? ['VB-CABLE is ready',knownName?'':'Windows verified the driver. Check again to read the microphone’s exact name.']
      : info.state==='restart-needed' && info.resumeAtSignIn!==true
        ? ['Restart Windows to finish','After you sign in, open Lummix from Start. It will check the virtual microphone.']
        : cableStates[info.state]||cableStates.unavailable;
    el('mic-status-title').textContent=title;
    el('cable-status').textContent=note || (ready?info.message||'':'');
    el('cable-status').hidden=!note;
    const defaults=ready && info.endpoints?.windowsDefaults;
    const playback=defaults?.playback===true, recording=defaults?.recording===true;
    const soundNote=el('windows-sound-note');
    if(playback||recording){
      let devices='speakers and microphone';
      if(!recording)devices='speakers or headphones';
      else if(!playback)devices='microphone';
      soundNote.textContent='Windows is using VB-CABLE as a default. For everyday apps and calls, choose your usual '+devices+' in Windows Sound.';
    }else soundNote.textContent='';
    soundNote.hidden=!(playback||recording);
    el('restore-audio').hidden=info.deviceRestore?.available!==true;
    el('mic-route').hidden=!(ready && knownName);
    el('mic-endpoint').textContent=ready && knownName?capture:'';
    el('cable-panel').dataset.ready=String(ready);
    if(!micSnapshot?.autoMix && !micSnapshot?.routeActive)el('headset-summary').textContent=ready?'Virtual microphone ready':title;
    const button=el('redetect');
    button.dataset.intent=retryable.has(info.state)?'retry':'check';
    button.textContent=info.state==='missing'?'Install VB-CABLE':button.dataset.intent==='retry'?'Retry setup':'Check again';
  }
  el('restore-audio').onclick=async()=>{
    const button=el('restore-audio'),status=el('restore-audio-status');
    busy(button,true);status.hidden=false;status.textContent='Restoring your Windows sound devices…';
    try{
      const fresh=await query(setupHost+'/setup-status');
      if(!fresh.token)throw Error();
      const result=await query(setupHost+'/restore-audio-devices',{method:'POST',
        headers:{'Content-Type':'application/json','X-Lum-Setup-Token':fresh.token},body:'{}'});
      showCable(result);
      const restore=result.deviceRestore;
      if(restore?.verified && restore.displaced===0 && restore.restored>0)status.textContent='Your Windows sound devices are restored.';
      else if(restore?.verified && restore.displaced===0)status.textContent='Windows is already using your everyday devices.';
      else status.textContent='Check your connected devices in Windows Sound. Some defaults could not be restored.';
    }catch{status.textContent='Windows could not confirm the change. Open Windows Sound to choose your devices.';}
    finally{busy(button,false);}
  };
  async function setUpCable(version,intent){
    try{
      let info=await query(setupHost+'/setup-status');
      if(!currentScan(version))return;
      showCable(info);
      let attempted=false;
      const deadline=Date.now()+300000;
      while(Date.now()<deadline){
        if(setupBridge && !attempted && ['setup','retry'].includes(intent) && retryable.has(info.state)){
          if(!info.token)throw Error('Missing local permission');
          attempted=true;
          info=await query(setupHost+'/setup-cable',{method:'POST',headers:{'Content-Type':'application/json','X-Lum-Setup-Token':info.token},body:'{}'});
          if(!currentScan(version))return;
          showCable(info);
          continue;
        }
        if(!setupBusy.has(info.state))break;
        await new Promise(resolve=>setTimeout(resolve,1600));
        if(!currentScan(version))return;
        info=await query(setupHost+'/setup-status');
        if(!currentScan(version))return;
        showCable(info);
      }
      if(setupBusy.has(info.state)){
        el('cable-status').hidden=false;
        el('cable-status').textContent='Windows setup is still pending. Check again for the result.';
      }
      return info;
    }catch{
      if(currentScan(version))showCable({state:'unavailable'});
    }
  }
  // The detector returns present devices, running software, available Windows audio
  // endpoints and saved SteamVR profiles separately. Only real HMD names belong here.
  const isHeadset=name=>/^(PICO |Meta Quest|Oculus Rift|Valve Index(?: ×\d+)?$|VIVE (?:Pro|Focus|Cosmos)|HTC VIVE|Bigscreen Beyond|HP Reverb|Varjo Aero|Pimax Crystal|SteamVR headset)/i.test(name);
  async function scanDevices(version){
    el('detect-result').textContent='Checking for a connected headset…';
    el('device-list').replaceChildren();el('device-details').replaceChildren();el('headset-context').textContent='';
    try{
      const r=await query(setupHost+'/detect-devices');
      if(!currentScan(version))return;
      const connected=r.connected||[], headsets=connected.filter(isHeadset), saved=r.saved||[];
      const uncertain=(r.warnings||[]).some(text=>/hardware and runtime|tracked-device status/i.test(text));
      el('detect-result').textContent=headsets.length?headsets.join(' · '):uncertain?'Headset connection unknown':'No connected headset detected';
      const past=saved.filter(isHeadset).filter(name=>!headsets.includes(name));
      if(past.length)listEntry(el('device-list'),'Saved in SteamVR',past);
      el('headset-context').textContent=headsets.length?'Detected by Windows or SteamVR. Auto detect can use the connected headset to choose its microphone.':'You can use a Windows recording device in VRChat’s Desktop mode without a headset.';
      listEntry(el('device-details'),'Connected headsets',headsets);
      listEntry(el('device-details'),'Connected accessories',connected.filter(name=>!isHeadset(name)));
      listEntry(el('device-details'),'Running VR software',r.runtimes||[]);
      listEntry(el('device-details'),'Available Windows audio ports',r.audio||[]);
      listEntry(el('device-details'),'Saved SteamVR profiles',saved);
      listEntry(el('device-details'),'Scan notes',r.warnings||[]);
      el('device-evidence').hidden=!el('device-details').childElementCount;
    }catch{
      if(!currentScan(version))return;
      el('detect-result').textContent='Headset connection unknown';
      el('headset-context').textContent='Windows could not complete the headset check. Virtual mic setup works independently.';
      el('device-evidence').hidden=true;
    }
  }
  async function detect(intent){
    const gate=(actions||await loadActions)?.setup;
    if(!micPanelOpen())return;
    const version=gate?.read();
    if(!version)return;
    busy(el('redetect'),true);
    micNotice='';
    const start=setupBridge && ['setup','retry'].includes(intent);
    if(start){quickBusy=true;quickState(quickLive,true);paintInput();}
    const scan=scanDevices(version);
    try{
      await Promise.all([setUpCable(version,intent),readInput()]);
      await scan;
    }
    finally{
      if(gate.current(version)){
        quickBusy=false;quickState(!!micSnapshot?.routeActive);busy(el('redetect'),false);paintInput();
      }
      gate.finishRead(version);
    }
  }
  function closeMicPanel(){
    if(micPanelOpen())return;
    endCheck();
    el('restore-audio-status').hidden=true;
    if(!settingsDialog.open)draftMicId=null;
    if(!setupBridge){clearInterval(micPoll);actions?.mic.cancelRead();}
    actions?.setup.cancelRead();quickBusy=false;quickState(!!micSnapshot?.routeActive);busy(el('redetect'),false);
  }
  settingsDialog.addEventListener('close',closeMicPanel);
  const deviceDetails=el('settings-device-details');
  let openDeviceIntent='inspect';
  function pollMic(){
    clearInterval(micPoll);micPoll=setInterval(()=>{if(!document.hidden && !actions?.setup.reading())readInput();},5000);
  }
  el('set-up-lummix').onclick=event=>{
    const phase=micSnapshot?.autoMix?.status;
    const intent=event.isTrusted && setupBridge && !quickLive && (!phase || phase==='choose_mic')?'setup':'inspect';
    if(deviceDetails.open)detect(intent);
    else {openDeviceIntent=intent;deviceDetails.open=true;}
  };
  async function readSetupContinuation(){
    if(!setupBridge)return;
    const until=Date.now()+75000;
    let failures=0;
    while(Date.now()<until){
      try{
        const info=await query(setupHost+'/setup-resume');
        failures=0;
        if(info.state==='ready'){
          if(!quickLive && !micSnapshot?.autoMix)el('headset-summary').textContent=info.captureName||'Virtual microphone ready';
        }else if(info.state==='attention' && !quickLive && !micSnapshot?.autoMix){
          el('headset-summary').textContent='Check the virtual microphone';
        }
        if(info.state!=='checking')return;
      }catch{ if(++failures>=3)return; }
      await new Promise(resolve=>setTimeout(resolve,1500));
    }
  }
  readSetupContinuation();
  if(setupBridge){
    readInput();
    pollMic();
    document.addEventListener('visibilitychange',()=>{if(!document.hidden)readInput();});
  }
  function presentMicSettings(){
    micNotice='';readInput();pollMic();
    checkMessage='';readCheck();
    if(deviceDetails.open)detect('inspect');
  }
  settingsDialog.addEventListener('lummix-settings-category',({detail})=>{
    if(detail.category==='audio')presentMicSettings();
    else if(detail.previous==='audio' && !detail.opening)closeMicPanel();
  });
  if(audioSettingsOpen())presentMicSettings();
  deviceDetails.addEventListener('toggle',()=>{
    const intent=openDeviceIntent;
    openDeviceIntent='inspect';
    if(deviceDetails.open && audioSettingsOpen())detect(intent);
  });
  el('redetect').onclick=event=>detect(event.isTrusted?el('redetect').dataset.intent:'inspect',event.isTrusted);
  function publishWristMedia(){
    el('native-wrist').contentWindow?.postMessage({type:'lum-spotify-media',media:window.LumSpotifyMedia||{state:'unavailable'}},setupHost);
  }
  function publishMedia(media){
    const old=window.LumSpotifyMedia;
    if(old && Object.keys(media).length === Object.keys(old).length && Object.keys(media).every(key=>media[key]===old[key]))return;
    window.LumSpotifyMedia=media;
    document.dispatchEvent(new CustomEvent('lum-spotify-media',{detail:media}));
    publishWristMedia();
  }
  function syncWebMedia(media){
    publishMedia(media);
    window.LumGlobalPulse?.bind(media);
  }
  document.addEventListener('lum-spotify-web-media',({detail})=>syncWebMedia(detail));
  syncWebMedia(window.LumSpotifySource.webMedia);
  el('native-wrist').addEventListener('load',publishWristMedia);
  window.addEventListener('message',event=>{
    if(event.origin!==setupHost || event.source!==el('native-wrist').contentWindow)return;
    if(event.data?.type==='lum-wrist-ready')publishWristMedia();
    if(event.data?.type==='lum-wrist-spotify-action' && state.linked){
      window.LumSpotifySource.transport(event.data.action);
    }
  });
  document.addEventListener('lum-view',render);
  render();
})();
