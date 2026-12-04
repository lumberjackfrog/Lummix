(async function(){
  const root=document.documentElement, follow=document.getElementById('follow-theme'), dark=document.getElementById('dark');
  const frame=document.getElementById('native-wrist'), wristOrigin='http://127.0.0.1:41836';
  const boardOrigin='http://127.0.0.1:41835';
  const inBoard=window.parent!==window && location.href==='about:srcdoc';
  const installed=inBoard && !!window.parent.chrome?.webview &&
    new URLSearchParams(window.parent.location.search).get('app')==='1';
  const queued=[];
  function waitForAppearance(event){
    const board=inBoard && event.source===window.parent && event.origin===boardOrigin;
    const companion=event.source===frame.contentWindow && event.origin===wristOrigin;
    if((board||companion)&&queued.length<32)queued.push(event);
  }
  window.addEventListener('message',waitForAppearance);
  let appearance;
  try{({appearance}=await window.LumControls);}catch{return;}
  finally{window.removeEventListener('message',waitForAppearance);}
  const roles={Dark:'--lum-bg',Mid:'--lum-panel',Hi:'--lum-raised',Contrast:'--lum-text',Accent:'--lum-accent',AccentBright:'--lum-accent-bright',Error:'--lum-error'};
  const cover=document.getElementById('web-listening-art');
  const tint=document.getElementById('spotify-web-tint');
  const tintSetting=document.getElementById('spotify-web-tint-setting');
  const tintKey='lum-pref-spotify-web-tint';
  let requestedArtwork='', sampledArtwork='', sampledPalette=null;
  let appliedTheme='', lastLibraryTint;
  let hostBase=null,hostAlbum=null,wrist=null,reference=null,socket;
  let controls;
  let latestPalette='', publishedPalette='', publishing=false;
  async function publishPalette() {
    if(!latestPalette || publishing || publishedPalette===latestPalette)return;
    const body=latestPalette;
    publishing=true;
    try {
      const response=await fetch('http://127.0.0.1:41839/appearance',{
        method:'POST',headers:{'Content-Type':'application/json'},body,credentials:'omit',
        cache:'no-store',signal:AbortSignal.timeout(3000)
      });
      if(response.ok)publishedPalette=body;
    } catch {}
    finally {
      publishing=false;
      if(body!==latestPalette)publishPalette();
    }
  }
  function sendControlColors(){
    if(controls)frame.contentWindow?.postMessage({type:'lum-control-colors',...controls},wristOrigin);
  }
  function setControlColors(colors){
    controls=colors;
    root.style.setProperty('--lum-control-accent',controls.accent);
    root.style.setProperty('--lum-control-bed',controls.bed);
    root.style.setProperty('--lum-control-ink',controls.ink);
    sendControlColors();
    if(installed){
      const style=getComputedStyle(document.querySelector('.mixer'));
      const color=name=>style.getPropertyValue(name).trim();
      latestPalette=JSON.stringify({
        surface:color('--lum-panel'),text:color('--lum-text'),accent:controls.accent,
        rail:controls.bed
      });
      publishPalette();
    }
  }
  function albumPalette(){
    // Spotify sends the new title before the cover. Keep the last complete palette
    // through that gap and while the next JPEG decodes in the artwork view.
    if(!requestedArtwork || sampledArtwork===requestedArtwork || !cover?.complete ||
      !cover.naturalWidth || cover.getAttribute('src')!==requestedArtwork)return sampledPalette;
    sampledArtwork=requestedArtwork;
    try{
      const canvas=document.createElement('canvas');
      canvas.width=canvas.height=24;
      const ctx=canvas.getContext('2d',{colorSpace:'srgb',willReadFrequently:true});
      // Preserve narrow bands of actual artwork color when sampling a dense cover.
      ctx.imageSmoothingEnabled=false;
      ctx.drawImage(cover,0,0,24,24);
      const pixels=ctx.getImageData(0,0,24,24).data, bins=new Map(), sum=[0,0,0];
      for(let i=0;i<pixels.length;i+=4){
        const r=pixels[i],g=pixels[i+1],b=pixels[i+2];
        sum[0]+=r;sum[1]+=g;sum[2]+=b;
        const key=(r>>5)*64+(g>>5)*8+(b>>5);
        const bin=bins.get(key)||{count:0,r:0,g:0,b:0};
        bin.count++;bin.r+=r;bin.g+=g;bin.b+=b;bins.set(key,bin);
      }
      let accent=null, best=-1;
      for(const bin of bins.values()){
        const rgb=[bin.r/bin.count,bin.g/bin.count,bin.b/bin.count];
        const high=Math.max(...rgb),chroma=high-Math.min(...rgb);
        const weight=Math.log2(1+bin.count)*(12+chroma)*(.22+Math.min(1,high/150))*(bin.count<3?.25:1);
        if(weight>best){best=weight;accent=rgb;}
      }
      const hex=rgb=>rgb.map(v=>Math.round(v).toString(16).padStart(2,'0')).join('');
      const tone=sum.map((v,channel)=>.7*v/(24*24)+.3*accent[channel]);
      const surface=(floor,amount)=>hex(tone.map(v=>floor+amount*v));
      const palette=appearance.palette({Dark:surface(8,.18),Mid:surface(14,.29),Hi:surface(20,.39),
        Contrast:'f6f3fa',Accent:hex(accent),AccentBright:hex(accent)});
      if(palette)sampledPalette=palette;
    }catch{}
    return sampledPalette;
  }
  function updateLibraryTint(palette){
    const key=JSON.stringify(palette);
    if(lastLibraryTint===key)return;
    lastLibraryTint=key;
    document.dispatchEvent(new CustomEvent('lum-web-album-theme',{detail:palette}));
  }
  function webMedia(media){
    if(media?.state!=='ready' || !media.title?.trim()){
      if(!requestedArtwork && !sampledPalette)return;
      requestedArtwork=sampledArtwork='';
      sampledPalette=null;
      show();
      return;
    }
    const next=typeof media.artwork==='string' && media.artwork.length<=800000 &&
      media.artwork.startsWith('data:image/jpeg;base64,') ? media.artwork : '';
    if(next===requestedArtwork)return;
    requestedArtwork=next;
    show();
  }
  function show(){
    document.getElementById('manual-appearance').hidden=follow.checked;
    const custom=root.dataset.background==='custom';
    if(tintSetting)tintSetting.hidden=!follow.checked || custom;
    const webAlbum=follow.checked && !custom ? albumPalette() : null;
    const companion=cover && !custom && (webAlbum || wrist?.album) ? null : wrist;
    const {source,theme}=appearance.paletteChoice(follow.checked,custom,companion,hostBase||reference,cover?webAlbum:hostAlbum);
    const colors=appearance.colors(source===0?appearance.manual(dark.checked):theme);
    const useAlbum=Boolean(webAlbum && theme===webAlbum && source===2);
    updateLibraryTint(tint?.checked && useAlbum ? {
      background:'#'+theme.Dark,panel:'#'+theme.Mid,text:colors.ink,accent:colors.controls.accent
    } : null);
    const key=JSON.stringify([source,theme,source===0 && dark.checked]);
    if(appliedTheme===key)return;
    appliedTheme=key;
    for(const name of [...Object.values(roles),'--lum-field','--lum-dim','--lum-contrast-on-accent'])root.style.removeProperty(name);
    if(source===0){
      document.getElementById('theme-status').textContent='Manual desktop theme';
      root.dataset.theme=dark.checked?'dark':'light';
      root.dataset.themeOrigin='manual';
      setControlColors(colors.controls);
      return;
    }
    root.dataset.themeOrigin=['manual','xs-custom','xs-album','xs-base','xs-saved'][source];
    root.dataset.theme=colors.dark?'dark':'light';
    document.getElementById('theme-status').textContent=['','Custom background','Colors from album artwork','XSOverlay colors','Saved XSOverlay colors'][source];
    for(const [key,name] of Object.entries(roles))root.style.setProperty(name,'#'+theme[key]);
    root.style.setProperty('--lum-text',colors.ink);
    root.style.setProperty('--lum-field','color-mix(in srgb,var(--lum-bg) 52%,var(--lum-panel))');
    root.style.setProperty('--lum-dim','color-mix(in srgb,var(--lum-text) 86%,var(--lum-panel))');
    root.style.setProperty('--lum-contrast-on-accent',colors.onAccent);
    setControlColors(colors.controls);
  }
  function syncWrist(){
    sendControlColors();
    frame.contentWindow?.postMessage({type:'lum-wrist-appearance-view',view:root.dataset.boardView||'combined'},wristOrigin);
    if(hostBase)frame.contentWindow?.postMessage({type:'lum-wrist-theme',theme:hostBase},wristOrigin);
  }
  function acceptHost(value){
    const type=Number(value?.ThemeType);
    if(type===0){hostAlbum=null;show();return;}
    const palette=appearance.palette(value);
    if(!palette)return;
    const theme={...palette,ThemeType:type,UseMediaTheme:value.UseMediaTheme===true};
    if(type===1){
      hostBase=theme;
      frame.contentWindow?.postMessage({type:'lum-wrist-theme',theme},wristOrigin);
    }else if(type===2&&theme.UseMediaTheme)hostAlbum=theme;
    show();
  }
  function receive(event){
    if(inBoard && event.source===window.parent && event.origin===boardOrigin){
      if(event.data?.type==='lum-board-theme')acceptHost(event.data.theme);
      if(event.data?.type==='lum-board-offline'){hostBase=null;hostAlbum=null;show();}
      return;
    }
    if(event.source!==frame.contentWindow || event.origin!==wristOrigin)return;
    if(event.data?.type==='lum-wrist-reference' && frame.src===wristOrigin+'/preview-theme'){
      reference=appearance.palette(event.data.theme);
      show();
      return;
    }
    if(event.data?.type==='lum-wrist-ready')syncWrist();
    if(event.data?.type==='lum-wrist-effective'){
      if(frame.src===wristOrigin+'/preview-theme')return;
      const theme=appearance.palette(event.data.theme);
      if(!theme)return;
      wrist={theme,album:event.data.album===true,custom:event.data.custom===true};
      show();
    }
  }
  window.addEventListener('message',receive);
  document.addEventListener('lum-wrist-document',()=>{wrist=null;show();});
  document.addEventListener('lum-view',syncWrist);
  document.addEventListener('lum-background',show);
  document.addEventListener('lum-spotify-web-media',({detail})=>webMedia(detail));
  cover?.addEventListener('load',show);
  cover?.addEventListener('error',show);
  frame.addEventListener('load',syncWrist);
  function connect(){
    if(inBoard||socket||!follow.checked)return;
    socket=new WebSocket('ws://127.0.0.1:42070/?client=lum-mix-desktop-preview');
    socket.onopen=()=>socket.send(JSON.stringify({sender:'lum-mix-desktop-preview',target:'xsoverlay',command:'SubscribeToEvents',jsonData:'["Theme"]',rawData:null}));
    socket.onmessage=e=>{
      try{const msg=JSON.parse(e.data);if(msg.command==='UpdateTheme')acceptHost(typeof msg.jsonData==='string'?JSON.parse(msg.jsonData):msg.jsonData);}catch{}
    };
    socket.onclose=()=>{socket=null;hostBase=null;hostAlbum=null;show();};
  }
  try{
    const prefs=JSON.parse(localStorage.getItem('lum-mix-appearance'));
    if(prefs){follow.checked=prefs.follow!==false;dark.checked=prefs.dark!==false;}
  }catch{}
  if(tint){
    try{tint.checked=localStorage.getItem(tintKey)!=='false';}catch{}
    tint.addEventListener('change',()=>{
      try{localStorage.setItem(tintKey,String(tint.checked));}catch{}
      show();
    });
  }
  for(const element of [follow,dark])element.addEventListener('change',()=>{
    try{localStorage.setItem('lum-mix-appearance',JSON.stringify({follow:follow.checked,dark:dark.checked}));}catch{}
    show();connect();
  });
  document.addEventListener('lum-preferences-applied',()=>{show();connect();});
  if(installed) {
    // Keep the effective colors in the desktop host even when its window is in the tray.
    setInterval(()=>{publishedPalette='';publishPalette();},15000);
    document.addEventListener('visibilitychange',()=>{if(!document.hidden){publishedPalette='';publishPalette();}});
  }
  for(const event of queued)receive(event);
  webMedia(window.LumSpotifySource?.webMedia);
  show();syncWrist();connect();if(!inBoard)setInterval(connect,15000);
})();
