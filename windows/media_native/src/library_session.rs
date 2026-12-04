use super::{
    content_is_json, json_response, token_from, unavailable, windows_for_edition, Response, Window,
};
use crate::{capability, library};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct Session {
    token: String,
    origin: String,
    window: Window,
    last_used: Instant,
}

#[derive(Default)]
pub(super) struct LibraryApi {
    sessions: Mutex<VecDeque<Session>>,
    navigation: Mutex<()>,
}

// Only a click in the trusted local studio opens a library session. This also
// works before the player has published a track or a Windows media session.
impl LibraryApi {
    fn connect(&self, origin: &str) -> Response {
        let mut windows = Vec::new();
        for edition in ["desktop", "store"] {
            match windows_for_edition(edition) {
                Ok(mut found) => windows.append(&mut found),
                Err(_) => return unavailable(503, "window_unavailable"),
            }
        }
        let window = match windows.as_slice() {
            [window] => *window,
            [] => return unavailable(409, "player_closed"),
            _ => return unavailable(409, "ambiguous_player"),
        };
        let Ok(token) = capability::random_token() else {
            return unavailable(503, "window_unavailable");
        };
        let mut sessions = self.sessions.lock().unwrap();
        while sessions.len() >= 8 {
            sessions.pop_front();
        }
        sessions.push_back(Session {
            token: token.clone(),
            origin: origin.to_owned(),
            window,
            last_used: Instant::now(),
        });
        json_response(200, json!({"token":token}))
    }

    fn bound_window(&self, origin: &str, headers: &[(String, String)]) -> Option<Window> {
        let token = token_from(headers)?;
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|entry| entry.last_used.elapsed() < Duration::from_secs(600));
        let session = sessions
            .iter_mut()
            .find(|entry| entry.origin == origin && entry.token == token)?;
        session.last_used = Instant::now();
        Some(session.window)
    }

    pub(super) fn handle(
        &self,
        method: &str,
        origin: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> Response {
        if method == "GET" {
            return self.connect(origin);
        }
        let Some(window) = self.bound_window(origin, headers) else {
            return unavailable(403, "library_session_expired");
        };
        if !content_is_json(headers) {
            return unavailable(415, "json_required");
        }
        let Some(request) = parse_request(body) else {
            return unavailable(400, "invalid_library_action");
        };
        let Ok(_navigation) = self.navigation.try_lock() else {
            return unavailable(409, "library_busy");
        };
        if !window.current().unwrap_or(false) {
            return unavailable(409, "player_changed");
        }
        match library::browse(window.handle, window.pid, &request) {
            Ok(reply) if reply["error"].is_string() => json_response(409, reply),
            Ok(reply) => json_response(200, reply),
            Err(_) => unavailable(503, "window_unavailable"),
        }
    }
}

fn parse_request(body: &[u8]) -> Option<Value> {
    if body.len() > 256 {
        return None;
    }
    let req: Value = serde_json::from_slice(body).ok()?;
    let obj = req.as_object()?;
    let view = req["view"].as_str();
    let keys: &[&str] = match (req["action"].as_str()?, view) {
        ("list", None) => &["action"],
        ("open", None) => &["action", "id"],
        ("read" | "previous" | "next", Some("library")) => &["action", "view"],
        ("read" | "previous" | "next", Some("tracks")) => &["action", "view", "context"],
        ("play", Some("tracks")) => &["action", "view", "context", "id"],
        _ => return None,
    };
    if obj.len() != keys.len() || !keys.iter().all(|&key| obj.contains_key(key)) {
        return None;
    }
    for key in ["id", "context"] {
        if let Some(v) = obj.get(key) {
            let v = v.as_str()?;
            if v.is_empty()
                || v.len() > 96
                || !v
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b":-_.".contains(&b))
            {
                return None;
            }
        }
    }
    // No accepted string contains a comma. Reject duplicate JSON keys too.
    if body.iter().filter(|&&b| b == b',').count() + 1 != obj.len() {
        return None;
    }
    Some(req)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_expected_library_operations_and_bounded_ids_are_accepted() {
        assert!(parse_request(br#"{"action":"list"}"#).is_some());
        assert!(
            parse_request(br#"{"action":"play","view":"tracks","context":"c-34","id":"t:8"}"#)
                .is_some()
        );
        for invalid in [
            r#"{"action":"play","id":"stale"}"#,
            r#"{"action":"play","view":"library","id":"0","context":"s"}"#,
            r#"{"action":"list","path":"C:/sample"}"#,
            r#"{"action":"list","action":"list"}"#,
            r#"{"action":"open","id":"spotify://other"}"#,
            r#"{"action":"next","view":"tracks"}"#,
        ] {
            assert!(parse_request(invalid.as_bytes()).is_none(), "{invalid}");
        }
        let api = LibraryApi::default();
        assert_eq!(
            api.handle(
                "POST",
                "http://localhost:41835",
                &[],
                br#"{"action":"list"}"#
            )
            .0,
            403
        );
    }
}
