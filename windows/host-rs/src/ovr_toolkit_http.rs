use super::*;

const SETTINGS: &str = "/ovr-toolkit/settings";
const MODULE: &str = "/ovr-toolkit/module";
const MANAGER: &str = "X-Lummix-OVR-Manager";
const SIGNATURE: &str = "X-Lummix-OVR-Proof";
const NONCE: &str = "X-Lummix-OVR-Nonce";
#[cfg(test)]
#[path = "ovr_toolkit_http_tests.rs"]
mod tests;

fn settings_reply(request: Request, status: u16, body: Value) {
    let fields = [
        ("Access-Control-Allow-Origin", DESKTOP),
        (
            "Vary",
            "Origin, Access-Control-Request-Headers, Access-Control-Request-Method",
        ),
        ("Access-Control-Allow-Methods", "POST"),
        (
            "Access-Control-Allow-Headers",
            "Content-Type, X-Lummix-OVR-Manager",
        ),
    ];
    let bytes = if status == 204 {
        Vec::new()
    } else {
        body.to_string().into_bytes()
    };
    private_http::send(request, status, bytes, "application/json", &fields);
}

fn snapshot(panel: &Panel) -> Value {
    let gains = panel.mixer_data(false, None).unwrap_or(Value::Null);
    let mut snapshot = json!({"micMuted":gains["micMuted"],"musicMuted":gains["musicMuted"]});
    if let Ok(current) = WEB_MEDIA.lock() {
        snapshot["revision"] = json!(current.transport_revision);
        if let Some(media) = current.media.as_ref() {
            for key in ["title", "artist"] {
                snapshot[key] = json!(media[key]
                    .as_str()
                    .unwrap_or("")
                    .chars()
                    .take(256)
                    .collect::<String>());
            }
            for key in ["playing", "canPrevious", "canToggle", "canNext", "canStop"] {
                snapshot[key] = json!(media[key].as_bool().unwrap_or(false));
            }
        }
    }
    if let Ok(volume) = PLAYER_VOLUME.lock() {
        snapshot["volumeRevision"] = json!(volume.revision);
        snapshot["playerVolume"] = json!(volume.value);
        snapshot["playerVolumeStep"] = json!(volume.step);
    }
    snapshot
}

fn apply(panel: &Panel, body: &Value) -> u16 {
    if body.get("webTransport").is_some() {
        return queue_web_action(body);
    }
    if body.get("playerVolume").is_some() {
        return queue_web_volume(body);
    }
    if body.as_object().is_some_and(|obj| {
        obj.len() == 1
            && obj.iter().all(|(key, value)| {
                matches!(key.as_str(), "micMuted" | "musicMuted") && value.is_boolean()
            })
    }) {
        return if panel.mixer_data(false, Some(body.clone())).is_some() {
            200
        } else {
            503
        };
    }
    400
}

pub(super) fn handle(panel: &Panel, mut request: Request) {
    let Some(service) = panel.ovr.as_ref() else {
        return reject(request, 503, false);
    };
    if request.target == SETTINGS {
        if !has_header(&request, "Origin", DESKTOP) {
            return reject(request, 403, false);
        }
        let action = match request.method {
            Method::Options => {
                let fields: std::collections::HashSet<_> =
                    single_header(&request, "Access-Control-Request-Headers")
                        .unwrap_or("")
                        .split(',')
                        .map(|s| s.trim().to_ascii_lowercase())
                        .collect();
                if !has_header(&request, "Access-Control-Request-Method", "POST")
                    || fields.len() != 2
                    || !fields.contains("content-type")
                    || !fields.contains("x-lummix-ovr-manager")
                {
                    return reject(request, 403, false);
                }
                return settings_reply(request, 204, Value::Null);
            }
            Method::Get => "status",
            Method::Post if has_header(&request, MANAGER, &service.manager) => {
                match parse_body(&mut request) {
                    Ok(value) if value == json!({"action":"install"}) => "install",
                    Ok(value) if value == json!({"action":"remove"}) => "remove",
                    _ => return settings_reply(request, 400, Value::Null),
                }
            }
            Method::Post => return settings_reply(request, 403, Value::Null),
            _ => return settings_reply(request, 405, Value::Null),
        };
        let mut result = service.manage(action);
        result["manager"] = json!(service.manager);
        return settings_reply(request, 200, result);
    }
    if request.target != MODULE {
        return reject(request, 404, false);
    }
    let from_browser = request.headers().iter().any(|(name, _)| {
        name.eq_ignore_ascii_case("Origin")
            || name.eq_ignore_ascii_case("Referer")
            || name.to_ascii_lowercase().starts_with("sec-fetch-")
    });
    if from_browser {
        return reject(request, 403, false);
    }
    let (Some(nonce), Some(signature)) = (
        single_header(&request, NONCE).map(str::to_owned),
        single_header(&request, SIGNATURE).map(str::to_owned),
    ) else {
        return reject(request, 403, false);
    };
    if !matches!(request.method, Method::Get | Method::Post) {
        return reject(request, 405, false);
    }
    let post = request.method == Method::Post;
    let bytes = if post {
        match private_http::json_bytes(&mut request) {
            Ok(bytes) => bytes,
            Err(status) => return reject(request, status, false),
        }
    } else {
        Vec::new()
    };
    let result = service.signed(
        if post { "POST" } else { "GET" },
        &nonce,
        &signature,
        &bytes,
        || {
            if !post {
                return (200, snapshot(panel));
            }
            match serde_json::from_slice(&bytes) {
                Ok(body) => (apply(panel, &body), Value::Null),
                Err(_) => (400, Value::Null),
            }
        },
    );
    match result {
        Some((status, body, proof)) => private_http::send(
            request,
            status,
            body,
            "application/json",
            &[(SIGNATURE, &proof)],
        ),
        None => reject(request, 403, false),
    }
}
