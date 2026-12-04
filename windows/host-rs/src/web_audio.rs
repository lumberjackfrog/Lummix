//! Bounded native messages from the desktop window over this helper's inherited stdin.
use crate::{mixer_api::Mixer, vendor_signature};
use lummix_dsp::runtime::BrowserTarget;
use lummix_media::api::NowPlaying;
use serde_json::Value;
use std::{io::{self, BufRead, Read}, sync::{Arc, Mutex}};

pub(crate) type WebTrack = Arc<Mutex<Option<NowPlaying>>>;

fn label(data: &Value, key: &str) -> Option<String> {
    let value = data.get(key)?.as_str()?;
    (value.chars().count() <= 256 && !value.chars().any(char::is_control)).then(|| value.trim().to_owned())
}

fn track_fields(data: &Value) -> Option<NowPlaying> {
    let title = label(data, "title")?;
    if title.is_empty() { return None; }
    Some(NowPlaying { title, artist: label(data, "artist")?, playing: data.get("playing")?.as_bool()?,
        timeline: None, artwork_url: None })
}

fn target(pid: u32) -> Option<BrowserTarget> {
    let (image, created) = lummix_media::owned_webview_identity(pid)?;
    vendor_signature::microsoft_browser(&image).then_some(BrowserTarget { pid, created })
}

pub(crate) fn read_parent(mut input: impl BufRead, mixer: &Mixer, track: &WebTrack) -> io::Result<()> {
    let mut bytes = Vec::new();
    let result = loop {
        bytes.clear();
        let count = match input.by_ref().take(4097).read_until(b'\n', &mut bytes) {
            Ok(count) => count,
            Err(error) => break Err(error),
        };
        if count == 0 || count > 4096 || !bytes.ends_with(b"\n") { break Ok(()); }
        let Some(data) = serde_json::from_slice::<Value>(&bytes).ok().filter(Value::is_object) else { continue; };
        if let Some(browser) = data.get("browser") {
            // Revoke the former target before potentially blocking in Windows' signature check.
            mixer.set_web_target(None);
            let qualified = browser.as_u64().and_then(|n| n.try_into().ok()).and_then(target);
            if let Some(target) = qualified { mixer.set_web_target(Some(target)); }
        } else {
            let next = track_fields(&data);
            mixer.set_web_playing(next.as_ref().is_some_and(|song| song.playing));
            *track.lock().unwrap() = next;
        }
    };
    mixer.set_web_target(None);
    mixer.set_web_playing(false);
    *track.lock().unwrap() = None;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn disconnected_parent_clears_published_playback_on_io_failure() {
        struct ClosedPipe;
        impl Read for ClosedPipe {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> { Err(io::ErrorKind::BrokenPipe.into()) }
        }
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let fixture = std::env::temp_dir().join(format!("Lummix-closed-media-pipe-{}-{stamp}",std::process::id()));
        std::fs::create_dir(&fixture).unwrap();
        let mixer = Mixer::new(&fixture,&fixture,false);
        let track = WebTrack::default();
        let first = io::Cursor::new(b"{\"title\":\"Song\",\"artist\":\"Artist\",\"playing\":true}\n");
        let result = read_parent(io::BufReader::new(first.chain(ClosedPipe)),&mixer,&track);
        assert_eq!(result.unwrap_err().kind(),io::ErrorKind::BrokenPipe);
        assert!(track.lock().unwrap().is_none());
        mixer.shutdown();
        let _ = std::fs::remove_dir_all(fixture);
    }

    #[test]
    fn projects_only_bounded_web_track_fields() {
        let song = track_fields(&json!({"title":" 星 ","artist":"Quiet","playing":true,"artwork":"ignored"})).unwrap();
        assert_eq!((song.title.as_str(), song.artist.as_str(), song.playing), ("星", "Quiet", true));
        assert!(song.timeline.is_none() && song.artwork_url.is_none());
        assert!(track_fields(&json!({"title":"x".repeat(257),"artist":"a","playing":true})).is_none());
        assert!(track_fields(&json!({"title":"","artist":"a","playing":false})).is_none());
        assert!(target(std::process::id()).is_none());
    }
}
