use crate::{diagnostics, media_http, mixer_api, vrchat_chatbox::Chatbox, web_audio};
use serde_json::{json, Value};
use std::{
    env,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
};

fn health(supported: bool, managed: bool) -> Value {
    let mut caps = vec!["spotify-web-player-v1"];
    if supported {
        caps.push("spotify-web-process-mix-v1");
    }
    caps.extend([
        "mixer-duck-v1",
        "mic-route-v1",
        "mix-setup-alias-v1",
        "cable-restart-v1",
        "studio-preferences-v1",
    ]);
    if managed {
        caps.push("automatic-mix-v1");
    }
    json!({"service":"lummix-media","protocol":2,"capabilities":caps,"runtime":"rust"})
}
pub(crate) fn run_mode(mode: &str, args: &[OsString], assets: &Path) -> Result<bool, String> {
    if mode == "--runtime-info" && args.is_empty() {
        println!(
            "{}",
            json!({"runtime":"rust","python":false,"protocol":2,"components":["host","dsp","media","controls-wasm"]})
        );
        return Ok(true);
    }
    if mode == "verify-audio-driver" && args.is_empty() {
        lummix_dsp::runtime::verify_driver(&assets.join("libportaudio64bit.dll"))?;
        println!(
            "{}",
            json!({"runtime":"rust","driver":"portaudio","cycles":2})
        );
        return Ok(true);
    }
    if !matches!(mode, "media" | "spotify") {
        return Ok(false);
    }
    let supported = diagnostics::windows_build() >= 20348;
    if args.iter().any(|a| a != "--parent-stdin" && a != "--desktop-mix") {
        return Err("Unexpected arguments for media".into());
    }
    let managed = args.iter().any(|a| a == "--desktop-mix")
        && args.iter().any(|a| a == "--parent-stdin");
    let data = PathBuf::from(env::var_os("LOCALAPPDATA").ok_or("Missing Windows local app data")?)
        .join("LumMix");
    std::fs::create_dir_all(&data).map_err(|e| e.to_string())?;
    let track = Arc::new(Mutex::new(None));
    let mixer = Arc::new(mixer_api::Mixer::for_host(&data, assets, supported, managed));
    let mut routes = mixer_api::ROUTES.to_vec();
    routes.push(("GET", "/lummix-health"));
    let health = health(supported, managed).to_string().into_bytes();
    let m = Arc::clone(&mixer);
    let qa = env::var_os("LUMMIX_QA_LOOPBACK").is_some_and(|q| q == "2");
    let listener = media_http::listen_native(
        &routes,
        qa,
        Box::new(move |method, path, origin, _query, headers, body| {
            if path == "/lummix-health" {
                (200, health.clone())
            } else {
                let (status, body) = m.handle(method, path, origin, headers, body);
                (status, mixer_api::response_body(status, body))
            }
        }),
    )
    .ok_or("Could not start Lummix media on the loopback address")?;
    if let Ok(chatbox) = Chatbox::new(Arc::clone(&track), qa) {
        mixer.attach_chatbox(chatbox);
    }
    mixer.attach_discord(crate::discord_presence::Presence::new(&data, Arc::clone(&track), qa));
    let (stop, wait) = mpsc::channel();
    let monitor = mixer.watch(wait, managed && !qa);
    let parent_result = if managed {
        web_audio::read_parent(io::stdin().lock(), &mixer, &track)
    } else if args.iter().any(|a| a == "--parent-stdin") {
        io::copy(&mut io::stdin().lock(), &mut io::sink()).map(|_| ())
    } else {
        loop {
            std::thread::park();
        }
    };
    mixer.stop_chatbox();
    mixer.stop_discord();
    drop(listener);
    drop(stop);
    let _ = monitor.join();
    mixer.shutdown();
    parent_result.map(|()| true).map_err(|e| e.to_string())
}
