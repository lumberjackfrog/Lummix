use super::*;
use crate::ovr_toolkit::{proof, tests::Fixture};
use std::{
    io::{Read, Write},
    net::TcpStream,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

fn request(port: u16, method: &str, path: &str, headers: &str, body: &str) -> (u16, String, Value) {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(4)))
        .unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nHost: {HOST}\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let (head, data) = response.split_once("\r\n\r\n").unwrap();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (
        status,
        head.to_owned(),
        serde_json::from_str(data).unwrap_or(Value::Null),
    )
}

#[test]
fn production_listener_accepts_only_the_installed_modules_signed_scoped_actions() {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let f = Fixture::new();
    let service = f.service();
    let stored = Arc::new(Mutex::new(
        json!({"micMuted":false,"musicMuted":false,"musicGain":139}),
    ));
    let values = stored.clone();
    let (_mixer, mixer_port) =
        private_http::listen_workers(Ipv4Addr::LOCALHOST, 0, 2, move |mut r| {
            assert_eq!(r.target, "/mix/gains");
            assert!(has_header(&r, "Origin", DESKTOP));
            let mut values = values.lock().unwrap();
            if r.method == Method::Post {
                assert!(has_header(&r, "X-Lum-Mix-Token", "isolated-mixer"));
                let patch = parse_body(&mut r).unwrap();
                for (k, v) in patch.as_object().unwrap() {
                    values[k] = v.clone();
                }
            }
            let mut snapshot = values.clone();
            snapshot["token"] = json!("isolated-mixer");
            private_http::send(
                r,
                200,
                snapshot.to_string().into_bytes(),
                "application/json",
                &[("Access-Control-Allow-Origin", DESKTOP)],
            );
        })
        .unwrap();
    let panel = Panel {
        root: f.root.clone(),
        studio: f.root.clone(),
        mixer_port,
        qa: false,
        mixer: Mutex::new(()),
        appearance: Mutex::new((0, None)),
        addon: Mutex::new(Box::new(|_| None)),
        token: "xs-configuration".into(),
        web_transport_token: "xs-media".into(),
        installed_wrist_token: "xs-wrist".into(),
        owns_wrist: |_| false,
        web_waiter: AtomicBool::new(false),
        ovr: Some(service),
    };
    let (_host, port) =
        private_http::listen_workers(Ipv4Addr::LOCALHOST, 0, 3, move |r| panel.handle(r)).unwrap();
    let origin = format!("Origin: {DESKTOP}\r\n");
    assert_eq!(request(port, "GET", SETTINGS, "", "").0, 403);
    let (_, _, config) = request(port, "GET", SETTINGS, &origin, "");
    assert_eq!(config["state"], "installable");
    let install = json!({"action":"install"}).to_string();
    let manager = format!(
        "{origin}{MANAGER}: {}\r\nContent-Type: application/json\r\n",
        config["manager"].as_str().unwrap()
    );
    assert_eq!(
        request(
            port,
            "POST",
            SETTINGS,
            &format!("{origin}{MANAGER}: xs-configuration\r\nContent-Type: application/json\r\n"),
            &install
        )
        .0,
        403
    );
    assert_eq!(
        request(port, "POST", SETTINGS, &manager, &install).2["state"],
        "ready"
    );
    let grant = f.key();
    assert!(!config.to_string().contains(&grant));
    let now = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    };
    let sequence = std::cell::Cell::new(0u64);
    let headers = |method: &str, body: &str, time: u64| {
        sequence.set(sequence.get() + 1);
        let nonce = format!("{time}.{:032x}", sequence.get());
        let p = proof(&grant, method, &nonce, body.as_bytes()).unwrap();
        (
            format!("{NONCE}: {nonce}\r\n{SIGNATURE}: {p}\r\nContent-Type: application/json\r\n"),
            nonce,
        )
    };
    let send = |method: &str, body: &str| {
        let (h, nonce) = headers(method, body, now());
        let (status, head, result) = request(port, method, MODULE, &h, body);
        let expected = proof(
            &grant,
            &format!("response {status}"),
            &nonce,
            result.to_string().as_bytes(),
        )
        .unwrap();
        assert!(head.contains(&format!("{SIGNATURE}: {expected}")));
        (status, result)
    };
    assert_eq!(
        request(port, "GET", MODULE, "X-Lummix-OVR-Grant: xs-wrist\r\n", "").0,
        403
    );
    assert_eq!(
        request(port, "GET", MODULE, &headers("GET", "", now() - 60).0, "").0,
        403
    );
    let (h, _) = headers("GET", "", now());
    for extra in [
        &origin,
        "Sec-Fetch-Mode: cors\r\n",
        "Referer: http://localhost/\r\n",
    ] {
        assert_eq!(
            request(port, "GET", MODULE, &format!("{extra}{h}"), "").0,
            403
        );
    }
    assert_eq!(request(port, "GET", MODULE, &h, "").0, 200);
    assert_eq!(request(port, "GET", MODULE, &h, "").0, 403);
    let mic = r#"{"micMuted":true}"#;
    assert_eq!(
        request(
            port,
            "POST",
            MODULE,
            &headers("POST", mic, now()).0,
            r#"{"musicMuted":true}"#
        )
        .0,
        403
    );
    assert_eq!(send("POST", mic).0, 200);
    assert_eq!(send("POST", r#"{"musicMuted":true}"#).0, 200);
    assert_eq!(send("GET", "").1["micMuted"], true);
    for bad in [
        r#"{"musicGain":12}"#,
        r#"{"micMuted":"true"}"#,
        r#"{"micMuted":false,"musicMuted":false}"#,
        r#"{"playerVolume":101,"volumeRevision":0}"#,
        r#"{"webTransport":"shutdown","revision":0}"#,
    ] {
        assert_eq!(send("POST", bad).0, 400);
    }
    let window = unsafe {
        CreateWindowExW(
            0,
            windows_sys::core::w!("STATIC"),
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    assert!(!window.is_null());
    struct Hidden(windows_sys::Win32::Foundation::HWND);
    impl Drop for Hidden {
        fn drop(&mut self) {
            set_web_volume(None, None, 0);
            set_web_media(None, 0);
            unsafe {
                DestroyWindow(self.0);
            }
        }
    }
    let _hidden = Hidden(window);
    set_web_media(
        Some(Arc::new(
            json!({"title":"Headless test","artist":"Fixture","playing":true,"canToggle":true,"canNext":false}),
        )),
        window as usize,
    );
    set_web_volume(Some(37), Some(10), window as usize);
    let snapshot = send("GET", "").1;
    assert_eq!(snapshot["playerVolume"], 37);
    assert_eq!(snapshot["playerVolumeStep"], 10);
    assert_eq!(
        send(
            "POST",
            &json!({"playerVolume":42,"volumeRevision":snapshot["volumeRevision"]}).to_string()
        )
        .0,
        202
    );
    assert_eq!(
        send(
            "POST",
            &json!({"webTransport":"next","revision":snapshot["revision"]}).to_string()
        )
        .0,
        409
    );
    assert_eq!(
        send(
            "POST",
            &json!({"webTransport":"toggle","revision":snapshot["revision"]}).to_string()
        )
        .0,
        202
    );
    let mut message = unsafe { std::mem::zeroed() };
    unsafe {
        assert_ne!(
            PeekMessageW(
                &mut message,
                window,
                crate::desktop::WRIST_VOLUME,
                crate::desktop::WRIST_VOLUME,
                PM_REMOVE
            ),
            0
        );
        assert_eq!(take_web_volume(message.wParam, window as usize), Some(40));
        assert_ne!(
            PeekMessageW(
                &mut message,
                window,
                crate::desktop::WRIST_TRANSPORT,
                crate::desktop::WRIST_TRANSPORT,
                PM_REMOVE
            ),
            0
        );
        assert_eq!(
            take_web_action(message.wParam, window as usize),
            Some("toggle")
        );
    }
    set_web_volume(Some(40), Some(10), window as usize);
    assert_eq!(send("GET", "").1["playerVolume"], 40);
    assert_eq!(stored.lock().unwrap()["musicGain"], 139);
    assert_eq!(
        request(port, "POST", SETTINGS, &manager, r#"{"action":"remove"}"#).2["state"],
        "installable"
    );
    assert_eq!(
        request(port, "GET", MODULE, &headers("GET", "", now()).0, "").0,
        403
    );
}
