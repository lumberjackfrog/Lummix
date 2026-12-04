// Installed in the existing XSOverlay Wrist.html by the optional wrist integration.
(() => {
  'use strict';
  const loopback = ['127.0.0.1', 'localhost', '[::1]'].includes(location.hostname);
  if ((loopback && location.port === '41836') || !location.pathname.toLowerCase().endsWith('/wrist.html')) return;
  if (document.getElementById('lummix-live-wrist')) return;

  const origin = 'http://127.0.0.1:41839';
  const frame = document.createElement('iframe');
  frame.id = 'lummix-live-wrist';
  frame.title = 'Lummix microphone and music';
  frame.referrerPolicy = 'no-referrer';
  frame.style.cssText = 'position:absolute;border:0;background:transparent;overflow:hidden;display:none;pointer-events:none;z-index:2';
  const studio = 'http://127.0.0.1:41835';
  const proof = document.currentScript?.dataset.lummixWrist || '';
  const bridge = document.createElement('iframe');
  bridge.id='lummix-web-bridge'; bridge.tabIndex=-1; bridge.inert=true;
  bridge.setAttribute('aria-hidden','true'); bridge.referrerPolicy='no-referrer';
  bridge.style.cssText='position:fixed;left:0;top:0;width:0;height:0;border:0;pointer-events:none;visibility:hidden';
  let port, webMedia, webPalette, transportRevision=-1, webSeen=0, nextWebAttempt=0;
  let playerVolume=null, playerVolumeStep=1, volumeRevision=-1, lastPanelVolume='', panelMounted=false;
  function publishVolume() {
    if (!frame.isConnected || !panelMounted) return;
    const available=Date.now()-webSeen<10000 && Number.isInteger(playerVolume);
    const value=available?playerVolume:null;
    const stamp=volumeRevision+'/'+value+'/'+playerVolumeStep;
    if (stamp===lastPanelVolume) return;
    lastPanelVolume=stamp;
    frame.contentWindow?.postMessage({type:'lummix-wrist-volume',value,step:playerVolumeStep,revision:volumeRevision},origin);
  }
  const skin=document.createElement('style');
  skin.textContent=[
    '.media-widget[data-lummix-no-cover] .media-widget-icon{visibility:hidden}',
    '.wrist-container[data-lummix-web-tint] .background-image-container .background-image{content:var(--lummix-web-art)}',
    '.wrist-container[data-lummix-web-tint] .background-image-fader{background:linear-gradient(145deg,var(--lummix-web-surface) 20%,transparent 100%)!important}',
    '.wrist-container[data-lummix-web-tint] .battery-widget,.wrist-container[data-lummix-web-tint] .media-widget{background-color:var(--lummix-web-surface)!important}',
    '.wrist-container[data-lummix-web-tint] .media-widget-controls{background-color:color-mix(in srgb,var(--lummix-web-surface) 76%,var(--lummix-web-accent))!important}',
    '.wrist-container[data-lummix-web-tint] .media-widget-track,.wrist-container[data-lummix-web-tint] .media-widget-artist{color:var(--lummix-web-text)!important}'
  ].join('\n');
  document.head.append(skin);
  bridge.addEventListener('load',()=>{
    port?.close(); webMedia=null; webSeen=0; playerVolume=null; playerVolumeStep=1; volumeRevision=-1; publishVolume();
    const channel=new MessageChannel();
    port=channel.port1;
    port.onmessage=({data})=>{
      if (data?.type==='volume-error') {
        frame.contentWindow?.postMessage({type:'lummix-wrist-volume-error',value:data.value},origin);
        return;
      }
      if(data?.type!=='alive' && data?.type!=='media' && data?.type!=='volume') return;
      webSeen=Date.now();
      if(data.type==='volume'){
        playerVolume=Number.isInteger(data.value) && data.value>=0 && data.value<=100?data.value:null;
        playerVolumeStep=data.step??1;
        volumeRevision=data.revision;
        publishVolume();
      }else if(data.type==='media'){
        webMedia=data.media;webPalette=data.palette;transportRevision=data.transportRevision;schedule();
      }
    };
    bridge.contentWindow?.postMessage({type:'lummix-wrist-connect',proof},origin,[channel.port2]);
    schedule();
  });

  // Save the most recent XSOverlay value, even when a Windows media session changes
  // while the drawer is showing Web playback. The same original nodes are restored.
  const owned=new Map();
  const readNative=(node,field)=>{
    if(field==='source') return node.getAttribute('src');
    if(field==='playIcon') return node.classList.contains('bi-pause-fill')?'pause':'play';
    return node[field];
  };
  function writeNative(node,field,value){
    if(field==='source'){
      if(value===null)node.removeAttribute('src');else node.setAttribute('src',value);
    }else if(field==='playIcon'){
      node.classList.toggle('bi-pause-fill',value==='pause');node.classList.toggle('bi-play-fill',value==='play');
    }else node[field]=value;
  }
  function present(node,field,value,current){
    if(!node)return;
    current.add(node);
    const native=readNative(node,field), state=owned.get(node)||{field,native,last:native};
    if(native!==state.last)state.native=native;
    state.last=value;owned.set(node,state);
    if(native!==value)writeNative(node,field,value);
  }
  function restore(current){
    for(const [node,state] of owned){
      if(current.has(node))continue;
      if(readNative(node,state.field)===state.last && state.last!==state.native) writeNative(node,state.field,state.native);
      owned.delete(node);
    }
  }
  const speakers={previous:['.bi-skip-start-fill','canPrevious'],toggle:['.bi-play-fill,.bi-pause-fill','canToggle'],next:['.bi-skip-end-fill','canNext']};
  let activeDrawer, activeButtons=new Map();
  function clickMedia(event){
    const button=event.target.closest?.('button'), action=activeButtons.get(button);
    if(!action || !activeDrawer || activeDrawer.style.animationName!=='show-media-player' || !webMedia || Date.now()-webSeen>=10000)return;
    event.preventDefault();event.stopImmediatePropagation();
    if(event.isTrusted && !button.disabled && webMedia[speakers[action][1]]===true)
      port?.postMessage({type:'control',action,revision:transportRevision});
  }
  function syncWebMedia(wrist,drawer,track){
    if(!wrist || !drawer || !track)return;
    const now=Date.now();
    if(/^[A-Za-z0-9_-]{43}$/.test(proof) && (!bridge.isConnected || (now-webSeen>30000 && now>=nextWebAttempt))){
      nextWebAttempt=now+30000;webMedia=null;webSeen=0;
      bridge.src=origin+'/web-player';
      if(!bridge.isConnected)document.body.append(bridge);
    }
    const buttons=new Map();
    const controls=drawer.querySelector('.media-widget-controls');
    if(controls?.querySelectorAll('button').length===3){
      for(const [action,[selector]] of Object.entries(speakers)){
        const button=controls.querySelector(selector)?.closest('button');
        if(button && controls.contains(button))buttons.set(button,action);
      }
    }
    const open=drawer.style.animationName==='show-media-player' && !document.hidden;
    const active=open && !!webMedia && now-webSeen<10000 && buttons.size===3;
    const current=new Set();
    if(activeDrawer!==drawer){
      activeDrawer?.removeEventListener('click',clickMedia,true);
      drawer.addEventListener('click',clickMedia,true);activeDrawer=drawer;
    }
    activeButtons=active?buttons:new Map();
    drawer.toggleAttribute('data-lummix-web',active);
    drawer.toggleAttribute('data-lummix-no-cover',active && !webMedia.artwork);
    if(active){
      present(track,'textContent',webMedia.title,current);
      const subtitle=[webMedia.artist,webMedia.album].filter(Boolean).join(' - ');
      present(drawer.querySelector('.media-widget-artist'),'textContent',subtitle,current);
      present(drawer.querySelector('.media-widget-icon'),'source',webMedia.artwork||null,current);
      for(const [button,action] of buttons){
        present(button,'disabled',webMedia[speakers[action][1]]!==true,current);
        if(action==='toggle')present(button.querySelector(speakers.toggle[0]),'playIcon',webMedia.playing?'pause':'play',current);
      }
    }
    restore(current);
    const themed=!!(active && webMedia.artwork && drawer.classList.contains('glass-backdrop') && webPalette);
    wrist.toggleAttribute('data-lummix-web-tint',themed);
    if(themed){
      for(const [name,value] of [['surface',webPalette.surface],['accent',webPalette.accent],['text',webPalette.text],['art','url("'+webMedia.artwork+'")']]){
        const key='--lummix-web-'+name;
        if(wrist.style.getPropertyValue(key)!==value)wrist.style.setProperty(key,value);
      }
    }else if(wrist.style.getPropertyValue('--lummix-web-art')){
      for(const name of ['art','surface','accent','text'])wrist.style.removeProperty('--lummix-web-'+name);
    }
  }
  const pulse = document.createElement('iframe');
  pulse.id = 'lummix-music-pulse';
  pulse.title = 'Music glow';
  pulse.tabIndex = -1;
  pulse.inert = true;
  pulse.setAttribute('aria-hidden','true');
  pulse.referrerPolicy = 'no-referrer';
  pulse.style.cssText = 'position:absolute;border:0;background:transparent;display:none;pointer-events:none;z-index:3';
  let pulseReady = false, pulseState = '', pulseAttempt = 0;
  function displayPulse(show, accent = '') {
    if (!pulseReady) return;
    const key = JSON.stringify([show,accent]);
    if (key === pulseState) return;
    pulseState = key;
    pulse.style.display = show ? 'block' : 'none';
    pulse.contentWindow?.postMessage({type:'lummix-pulse-display',show,accent},studio);
  }
  let readyAt = 0, nextAttempt = 0, lastTheme = '', desktopGlow = '', pending = false;
  const swatch=document.createElement('canvas');
  swatch.width=swatch.height=1;
  const paint=swatch.getContext('2d',{willReadFrequently:true});
  function color(value) {
    if (/^(#|rgba?\()/i.test(value) || !paint || !CSS.supports('color',value)) return value;
    // Chromium can serialize an album tint as color(srgb ...). Send a concrete
    // sRGB color across the frame so CSS custom properties never leak through.
    paint.clearRect(0,0,1,1);
    paint.fillStyle=value;
    paint.fillRect(0,0,1,1);
    const [r,g,b,a]=paint.getImageData(0,0,1,1).data;
    return 'rgba('+[r,g,b,a/255].join(',')+')';
  }
  const hide = () => {
    frame.style.display = 'none';
    frame.style.pointerEvents = 'none';
    displayPulse(false);
  };

  function vacant(x, y, width, height, wrist) {
    // The native toolbar may also have its own open layouts or another add-on.
    // A covered slot stays empty. Ignore only our own frame and layout ancestors.
    for (const dx of [.05,.5,.95]) {
      for (const dy of [.05,.5,.95]) {
        if (document.elementsFromPoint(x+width*dx,y+height*dy).some(node =>
          node !== frame && !node.contains(wrist))) return false;
      }
    }
    return true;
  }

  function update() {
    pending = false;
    const container = document.querySelector('#uiContainer');
    const wrist = container?.querySelector('.wrist-container');
    const toolbar = container?.querySelector(':scope > .toolbar');
    const clock = wrist?.querySelector('.clock-container');
    const body = wrist?.querySelector('.rounded-background');
    const drawer = wrist?.querySelector('.media-widget');
    const track = drawer?.querySelector('.media-widget-track');
    const perf = container?.querySelector('.performance-background');
    syncWebMedia(wrist,drawer,track);
    publishVolume();
    if (document.hidden || !clock || !toolbar || !body || !track || !perf ||
        drawer.style.animationName !== 'show-media-player' ||
        Number(getComputedStyle(perf).opacity) > .01 || perf.style.pointerEvents === 'auto') return hide();

    const bounds = body.getBoundingClientRect(), rootBox = container.getBoundingClientRect();
    const toolbarBox = toolbar.getBoundingClientRect();
    const scale = toolbarBox.width / toolbar.offsetWidth;
    if (!(scale > 0) || getComputedStyle(drawer).visibility === 'hidden') return hide();
    const gap = 7*scale;
    const leftEdge = Math.max(0,rootBox.left);
    const rightEdge = Math.min(bounds.left-gap,innerWidth-gap);
    const width = Math.min(108*scale,rightEdge-leftEdge-gap);
    const x = rightEdge-width;
    const y = Math.max(bounds.top,toolbarBox.bottom+gap,gap);
    const height = Math.min(180*scale,bounds.bottom-y,innerHeight-gap-y);
    if (width<94*scale || height<132*scale || !vacant(x,y,width,height,wrist)) return hide();

    if (frame.parentNode !== container) container.append(frame);
    const now = Date.now();
    if (now-readyAt > 30000) {
      hide();
      if (now >= nextAttempt) {
        nextAttempt = now+30000;
        desktopGlow = '';
        panelMounted=false;lastPanelVolume='';
        frame.src = origin+'/wrist';
      }
      return;
    }
    Object.assign(frame.style, {
      left: (x-rootBox.left)/scale+'px', top: (y-rootBox.top)/scale+'px',
      width: width/scale+'px', height: height/scale+'px',
      display: 'block', pointerEvents: 'auto',
      borderRadius: getComputedStyle(drawer).borderTopLeftRadius
    });
    const palette = {
      type:'lummix-wrist-theme', surface:color(getComputedStyle(drawer).backgroundColor),
      text:color(getComputedStyle(track).color),
      accent:color(getComputedStyle(drawer).getPropertyValue('--theme-accent').trim())
    };
    const key = JSON.stringify(palette);
    if (key !== lastTheme) {
      frame.contentWindow.postMessage(palette,origin);
      lastTheme = key;
    }
    if (!pulse.isConnected || (!pulseReady && now >= pulseAttempt)) {
      pulseAttempt = now + 30000;
      pulse.src = studio+'/?view=wrist-pulse';
      if (!pulse.isConnected) container.append(pulse);
    }
    Object.assign(pulse.style,{
      left:(bounds.left-rootBox.left)/scale+'px',top:(bounds.top-rootBox.top)/scale+'px',
      width:bounds.width/scale+'px',height:bounds.height/scale+'px',borderRadius:getComputedStyle(body).borderRadius
    });
    displayPulse(true,(wrist.hasAttribute('data-lummix-web-tint') && webPalette?.accent)||desktopGlow||palette.accent);
  }
  function schedule() {
    if (!pending) { pending=true; requestAnimationFrame(update); }
  }
  window.addEventListener('message',event => {
    if (event.source === pulse.contentWindow && event.origin === studio && event.data?.type === 'lummix-pulse-ready') {
      pulseReady = true; pulseState = ''; schedule(); return;
    }
    if (event.origin !== origin || event.source !== frame.contentWindow) return;
    if(event.data?.type==='lummix-wrist-mounted'){
      panelMounted=true;lastPanelVolume='';publishVolume();
    }else if (event.data?.type === 'lummix-wrist-ready') {
      if (!readyAt || Date.now()-readyAt > 30000) lastTheme='';
      readyAt=Date.now();
      schedule();
    } else if(event.data?.type==='lummix-wrist-volume-set'){
      const {value,revision}=event.data;
      if(port && Date.now()-webSeen<10000 && playerVolume!==null && volumeRevision===revision &&
          Number.isInteger(value) && value>=0 && value<=100 && frame.style.display==='block')
        port.postMessage({type:'set-volume',value,revision});
      else frame.contentWindow?.postMessage({type:'lummix-wrist-volume-error',value},origin);
    } else if (event.data?.type === 'lummix-wrist-unavailable') {
      readyAt=0; lastTheme=''; desktopGlow=''; hide();
    } else if (event.data?.type === 'lummix-wrist-glow') {
      const glow=event.data.glow;
      if (glow === '' || (typeof glow === 'string' && /^#[\da-f]{6}$/i.test(glow))) {
        desktopGlow = glow;
        schedule();
      }
    }
  });
  const observer = new MutationObserver(records => {
    if (records.some(change => change.target !== frame && change.target !== pulse)) schedule();
  });
  observer.observe(document.documentElement,{childList:true,subtree:true,attributes:true,characterData:true,attributeFilter:['style','class','hidden','src','disabled']});
  for (const event of ['resize','animationend','transitionend']) window.addEventListener(event,schedule,true);
  document.addEventListener('visibilitychange',() => { if (document.hidden) hide(); else schedule(); });
  const heartbeat=setInterval(schedule,5000);
  window.addEventListener('pagehide',() => {hide();observer.disconnect();clearInterval(heartbeat);port?.close();restore(new Set());},{once:true});
  schedule();
})();
