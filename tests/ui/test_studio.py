"""Browser smoke tests against the real studio assets and in-memory Windows services."""
import faulthandler
import mimetypes
import os
from pathlib import Path
import unittest
from urllib.parse import unquote, urlsplit

from playwright.sync_api import expect, sync_playwright


STUDIO = Path(__file__).resolve().parents[2] / "studio"
ORIGIN = "http://127.0.0.1:41835"
TOKEN = "fixture-mix-token"
MIC_NAME = "Lummix (VB-Audio Virtual Cable)"
DESKTOP = "/?view=desktop&app=1"
DESKTOP_BRIDGE = """
window.chrome ||= {};
window.chrome.webview = Object.assign(new EventTarget(), {postMessage(){}});
"""


def choose_settings_category(frame, name):
    picker = frame.get_by_role("combobox", name="Settings category", exact=True)
    if picker.is_visible():
        picker.select_option(label=name)
    else:
        frame.get_by_role("tab", name=name, exact=True).click()
    panel = frame.get_by_role("tabpanel", name=name, exact=True)
    expect(panel).to_be_visible()
    return panel


def open_audio_settings(frame):
    if not frame.locator("#settings-dialog").is_visible():
        frame.locator("#settings").click()
    return choose_settings_category(frame,"Audio routing")


class LocalServices:
    """All HTTP is fulfilled here, even when a real Lummix instance is running."""
    def __init__(self):
        self.gains = dict(micGain=102, musicGain=157, micMuted=False, musicMuted=False)
        self.devices = [dict(id="desk", name="Desk microphone", defaultInput=True),
                        dict(id="headset", name="Headset microphone", headset=True)]
        self.preferences = {}
        self.duck = dict(configured=True, enabled=True, depthDb=12, reductionDb=0)
        self.saved_mic = None
        self.auto_mix = None
        self.mix_revision = 0
        self.spotify_ready = True
        self.started = False
        self.cable_state = "ready"
        self.capture_name = MIC_NAME
        self.windows_defaults = None
        self.restore_available = False
        self.restore_result = dict(available=False, restored=2, remaining=0, displaced=0, verified=True)
        self.private_test = dict(state="idle")
        self.resume_state = "none"
        self.resume_at_signin = True
        self.cable_installs = 0
        self.device_scans = 0
        self.addon_state = "installable"
        self.addon_reads = 0
        self.addon_commands = []
        self.commands = []
        self.unexpected = []

    def mic(self):
        inputs = {device["id"] for device in self.devices}
        selected = self.saved_mic if self.saved_mic else "desk"
        if selected not in inputs:
            selected = None
        ready = self.cable_state == "ready"
        self.started = self.auto_mix is True and ready and selected is not None and self.spotify_ready
        phase = ("choose_mic" if self.auto_mix is None else "paused" if not self.auto_mix
                 else "waiting_cable" if not ready else "waiting_mic" if not selected
                 else "waiting_spotify" if not self.spotify_ready else "live")
        return dict(inputs=self.devices, mode="manual" if self.saved_mic else "auto",
                    savedId=self.saved_mic, recommendedId="desk", selectedId=selected,
                    activeId=selected if self.started else None, routeActive=self.started,
                    cableReady=ready, captureName=self.capture_name if ready else None,
                    captureAlias="ready" if self.capture_name == MIC_NAME else "original", token=TOKEN,
                    autoMix=dict(status=phase, revision=str(self.mix_revision)),
                    error="cable_restart_needed" if self.cable_state=="restart-needed" else None,
                    spotifyCapture="waiting_spotify" if self.started else "off")

    def intercept(self, route):
        request = route.request
        url = urlsplit(request.url)
        path = unquote(url.path)
        headers = {"Access-Control-Allow-Origin": ORIGIN, "Access-Control-Allow-Methods":"GET, POST, OPTIONS",
                   "Access-Control-Allow-Headers":"Content-Type, X-Lum-Mix-Token, X-Lummix-Addon-Token, X-Lum-Setup-Token"}
        if url.hostname != "127.0.0.1":
            self.unexpected.append((request.method, url.hostname, path))
            return route.abort()
        if request.method == "OPTIONS":
            return route.fulfill(status=204, headers=headers)
        if url.port == 41835 and request.method == "GET":
            asset = STUDIO / (path.lstrip("/") or "index.html")
            if asset.parent == STUDIO and asset.is_file():
                return route.fulfill(path=asset, content_type=mimetypes.guess_type(asset.name)[0] or "text/plain")
        if url.port == 41839 and path == "/appearance" and request.method == "POST":
            return route.fulfill(status=204, headers=headers)
        if url.port == 41839 and path == "/lummix-addon":
            if request.method == "GET":
                self.addon_reads += 1
            if request.method == "POST":
                if request.headers.get("x-lummix-addon-token") != TOKEN:
                    return route.fulfill(status=403, headers=headers)
                action = request.post_data_json["action"]
                self.addon_commands.append(action)
                self.addon_state = "installable" if action=="remove" else "ready"
            installed = self.addon_state=="ready"
            return route.fulfill(json=dict(state=self.addon_state,name="Lummix wrist add-on",
                message="Installed in XSOverlay." if installed else "Ready to install in XSOverlay.",
                canInstall=self.addon_state=="installable",canRemove=installed,canUpdate=self.addon_state=="update",
                token=TOKEN),headers=headers)
        if url.port == 41836 and request.method == "GET":
            if path == "/setup-resume":
                return route.fulfill(json=dict(state=self.resume_state, captureName=self.capture_name), headers=headers)
            if path == "/preview":
                return route.fulfill(content_type="text/html",body="<title>Wrist fixture</title>")
            if path == "/preview-theme":
                return route.fulfill(content_type="text/html",body="<title>Saved wrist colors</title>")
            if path == "/setup-status":
                ready = self.cable_state == "ready"
                return route.fulfill(json=dict(state=self.cable_state, ready=ready,
                    resumeAtSignIn=self.resume_at_signin,
                    endpoints={"capture":self.capture_name,"windowsDefaults":self.windows_defaults} if ready else None,
                    deviceRestore={"available":self.restore_available},
                    token=TOKEN), headers=headers)
            if path == "/detect-devices":
                self.device_scans += 1
                return route.fulfill(json=dict(connected=[], saved=[], runtimes=[]), headers=headers)
        if url.port == 41836 and path == "/restore-audio-devices" and request.method == "POST":
            assert self.restore_available and request.headers.get("x-lum-setup-token") == TOKEN
            assert request.post_data_json == {}
            self.restore_available = self.restore_result["available"]
            self.windows_defaults = dict(playback=False, recording=bool(self.restore_result["displaced"]))
            return route.fulfill(json=dict(state="ready", ready=True, endpoints={"capture":self.capture_name},
                deviceRestore=self.restore_result), headers=headers)
        if url.port == 41836 and path == "/setup-cable" and request.method == "POST":
            if request.headers.get("x-lum-setup-token") != TOKEN or self.cable_state != "missing":
                self.unexpected.append((request.method, path))
                return route.fulfill(status=403, headers=headers)
            self.cable_installs += 1
            self.cable_state = "restart-needed"
            return route.fulfill(json=dict(state=self.cable_state, ready=False,
                resumeAtSignIn=self.resume_at_signin), headers=headers)
        if url.port == 41838:
            if request.method == "POST":
                body = request.post_data_json
                if request.headers.get("x-lum-mix-token") != TOKEN:
                    return route.fulfill(status=403, headers=headers)
                self.commands.append((path, body))
                if path == "/mix/gains":
                    self.gains.update(body)
                elif path == "/mix/preferences":
                    self.preferences.update(body["settings"])
                elif path == "/mix/duck":
                    self.duck.update(body)
                elif path == "/mix/test":
                    if body == {"action":"start"}:
                        self.private_test = dict(state="running", id="test-run", mic=.12, music=.25, mix=.32, secondsLeft=8)
                    elif body == {"action":"stop","id":"test-run"}:
                        self.private_test["state"] = "stopped"
                    else:
                        self.unexpected.append(("test action",body))
                elif path == "/mix/mic":
                    action = body["action"]
                    if body.get("revision") != str(self.mix_revision):
                        return route.fulfill(status=409, json={"error":"refresh_mix_settings"}, headers=headers)
                    if action == "choose" and body["id"] in {device["id"] for device in self.devices}:
                        self.saved_mic = body["id"]
                        if self.auto_mix is None:
                            self.auto_mix = True
                    elif action == "pause":
                        self.auto_mix = False
                    elif action == "resume":
                        self.auto_mix = True
                    else:
                        self.unexpected.append((action,path))
                    self.mix_revision += 1
                else:
                    self.unexpected.append(("POST",path))
            data = {
                "/mix/test":self.private_test | {"token":TOKEN},
                "/mix/mic":self.mic(), "/mix/gains":self.gains | {"token":TOKEN,"revision":len(self.commands)},
                "/mix/preferences":{"token":TOKEN,"settings":self.preferences,"vrchatChatbox":True,"vrchatChatboxOptions":True},
                "/mix/duck":self.duck | dict(token=TOKEN,
                    state="off" if not self.duck["enabled"] else "waiting_music" if self.started else "waiting_mic",
                    spotifyCapture="waiting_spotify" if self.started else "off"),
                "/spotify/status":dict(state="no_session", installations=[], installationKnown=True),
                "/spotify/changes":dict(events=False, revision="fixture"),
                "/spotify/volume":dict(state="unavailable", volume=None, muted=False),
            }
            if path in data:
                return route.fulfill(json=data[path], headers=headers)
        self.unexpected.append((request.method,url.port,path))
        return route.abort()


class StudioTests(unittest.TestCase):
    def setUp(self):
        # A stalled browser driver can block before Playwright's action timeout starts.
        # Give each smoke test its own deadline and leave a traceback in the test log.
        faulthandler.dump_traceback_later(120, exit=True)
        self.addCleanup(faulthandler.cancel_dump_traceback_later)

    def test_restore_and_private_mix_controls(self):
        services = LocalServices()
        services.saved_mic, services.auto_mix = "desk", False
        services.windows_defaults = dict(playback=False, recording=True)
        services.restore_available = True
        with sync_playwright() as pw, pw.chromium.launch(
            executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM")
        ) as browser, browser.new_context(service_workers="block") as context:
            context.route("**/*", services.intercept)
            context.add_init_script(DESKTOP_BRIDGE)
            page = context.new_page()
            page.goto(ORIGIN + DESKTOP)
            frame = page.frame_locator("#canvas")
            frame.locator("#settings").click()
            test = frame.get_by_role("button", name="Test my mix")
            test.click()
            expect(frame.locator("#test-levels")).to_be_visible()
            expect(frame.locator("#test-level-music")).to_have_attribute("aria-valuetext","-12 dBFS")
            expect(frame.locator("#mic-live-action")).to_be_disabled()
            services.private_test.update(state="complete",secondsLeft=0)
            expect(frame.locator("#test-mix-status")).to_have_text("Mic and Spotify both reached your private mix.")
            frame.locator("#settings-device-details > summary").click()
            frame.get_by_role("button", name="Restore my audio devices").click()
            expect(frame.locator("#restore-audio-status")).to_contain_text("are restored")
            expect(frame.locator("#restore-audio")).to_be_hidden()
            test.click()
            page.keyboard.press("Escape")
            page.wait_for_function("() => !document.querySelector('#canvas').contentDocument.querySelector('#settings-dialog').open")
            frame.locator("#settings").click()
            expect(frame.locator("#test-mix-status")).to_have_text("Test stopped.")
            self.assertIn(("/mix/test",{"action":"stop","id":"test-run"}), services.commands)
            choose_settings_category(frame, "Appearance")
            expect(frame.locator("#settings-device-details")).to_be_hidden()
            scans = services.device_scans
            self.assertGreater(scans, 0)
            frame.get_by_role("button", name="Close settings").click()
            frame.locator("#settings").click()
            expect(frame.get_by_role("tabpanel", name="Appearance")).to_be_visible()
            choose_settings_category(frame, "Mixer controls")
            self.assertEqual(services.device_scans, scans)
            self.assertFalse(services.started)
            self.assertFalse(services.unexpected)

    def test_private_check_and_restore_explain_missing_inputs(self):
        services = LocalServices()
        services.saved_mic, services.auto_mix = "desk", False
        services.restore_available = True
        services.restore_result.update(restored=1, displaced=1)
        with sync_playwright() as pw, pw.chromium.launch(
            executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM")
        ) as browser, browser.new_context(service_workers="block") as context:
            context.route("**/*", services.intercept)
            context.add_init_script(DESKTOP_BRIDGE)
            page = context.new_page()
            page.goto(ORIGIN + DESKTOP)
            frame = page.frame_locator("#canvas")
            frame.locator("#settings").click()
            frame.get_by_role("button", name="Test my mix").click()
            expect(frame.locator("#test-levels")).to_be_visible()
            services.private_test.update(state="complete", secondsLeft=0, mic=0, music=0, mix=0, source="cable_unavailable")
            status = frame.locator("#test-mix-status")
            expect(status).to_contain_text("Speak into the selected mic")
            expect(status).to_contain_text("Finish VB-CABLE setup")
            expect(frame.locator("#test-level-mic")).to_have_attribute("aria-valuetext", "Silent")
            frame.locator("#settings-device-details > summary").click()
            frame.get_by_role("button", name="Restore my audio devices").click()
            expect(frame.locator("#restore-audio-status")).to_contain_text("Some defaults could not be restored")
            self.assertFalse(services.started)
            self.assertFalse(services.unexpected)

    def test_setup_distinguishes_windows_defaults_from_the_vrchat_microphone(self):
        services = LocalServices()
        services.capture_name = "CABLE Output (2- VB-Audio Virtual Cable)"
        services.windows_defaults = {"playback": True, "recording": True}
        with sync_playwright() as pw, pw.chromium.launch(
            executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM")
        ) as browser, browser.new_context(service_workers="block") as context:
            context.route("**/*", services.intercept)
            page = context.new_page()
            page.goto(ORIGIN + "/?view=desktop")
            frame = page.frame_locator("#canvas")
            frame.locator("#settings").click()
            frame.locator("#settings-device-details > summary").click()
            note = frame.locator("#windows-sound-note")
            expect(note).to_contain_text("usual speakers and microphone")
            expect(frame.locator("#mic-endpoint")).to_have_text(services.capture_name)

            for playback, recording, text in (
                (True, False, "usual speakers or headphones"),
                (False, True, "usual microphone"),
                (False, False, None),
                (None, None, None),
            ):
                with self.subTest(playback=playback, recording=recording):
                    services.windows_defaults = {"playback": playback, "recording": recording}
                    frame.locator("#redetect").click()
                    expect(frame.locator("#redetect")).to_be_enabled()
                    if text:
                        expect(note).to_contain_text(text)
                    else:
                        expect(note).to_be_hidden()
                    expect(frame.locator("#mic-endpoint")).to_have_text(services.capture_name)
            self.assertFalse(services.started)
            self.assertFalse(services.cable_installs)
    def test_ducking_writes_use_saved_snap_preference(self):
        services = LocalServices()
        with sync_playwright() as playwright, playwright.chromium.launch(
            executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM")
        ) as browser, browser.new_context(service_workers="block") as context:
            context.route("**/*", services.intercept)
            context.add_init_script("window.WebSocket=class extends EventTarget {close(){} send(){}};")
            page = context.new_page()
            page.goto(ORIGIN + "/?view=desktop")
            frame = page.frame_locator("#canvas")
            frame.locator("#settings").click()
            duck = frame.locator("#duck-live")
            expect(duck).to_have_attribute("aria-pressed", "true")
            choose_settings_category(frame, "Mixer controls")
            frame.locator("#slider-snapping").select_option("20")
            choose_settings_category(frame, "Audio routing")

            def is_duck_write(response):
                return response.url.endswith("/mix/duck") and response.request.method == "POST"

            with page.expect_response(is_duck_write):
                duck.press("Space")
            expect(duck).to_have_attribute("aria-pressed", "false")
            frame.get_by_role("button", name="Close settings").click()
            depth = frame.locator("#duck")
            expect(depth).to_have_value("12")
            with page.expect_response(is_duck_write):
                depth.press("ArrowUp")
            expect(depth).to_have_value("15")
            self.assertEqual(services.duck["depthDb"], 15)
            self.assertFalse(services.duck["enabled"])
            self.assertFalse(services.unexpected)

    def test_first_cable_setup_waits_for_windows_restart(self):
        services = LocalServices()
        services.cable_state = "missing"
        with sync_playwright() as playwright, playwright.chromium.launch(
            executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM")
        ) as browser, browser.new_context(service_workers="block") as context:
            context.route("**/*", services.intercept)
            context.add_init_script(DESKTOP_BRIDGE)
            context.add_init_script("window.WebSocket=class extends EventTarget {close(){} send(){}};")
            page = context.new_page()
            page.goto(ORIGIN + DESKTOP)
            frame = page.frame_locator("#canvas")
            open_audio_settings(frame)
            frame.locator("#set-up-lummix").click()
            expect(frame.locator("#mic-status-title")).to_have_text("Restart Windows to finish")
            expect(frame.locator("#cable-status")).to_contain_text("when you sign in")
            expect(frame.locator("#mic-live-action")).to_be_disabled()
            self.assertEqual(services.cable_installs, 1)
            self.assertFalse([body for path,body in services.commands if path=="/mix/mic"])
            services.resume_at_signin = False
            page.reload()
            open_audio_settings(frame)
            frame.locator("#set-up-lummix").click()
            expect(frame.locator("#mic-status-title")).to_have_text("Restart Windows to finish")
            expect(frame.locator("#cable-status")).to_contain_text("open Lummix from Start")
            self.assertEqual(services.cable_installs, 1)
            self.assertFalse([body for path,body in services.commands if path=="/mix/mic"])

            services.cable_state = "ready"
            page.reload()
            open_audio_settings(frame)
            frame.locator("#set-up-lummix").click()
            expect(frame.locator("#mic-live-action")).to_be_hidden()
            expect(frame.locator("#mic-endpoint")).to_have_text(MIC_NAME)
            self.assertEqual(services.cable_installs, 1)
            self.assertFalse([body for path, body in services.commands if path == "/mix/mic"])
            self.assertFalse(services.unexpected)

    def test_confirmed_microphone_connects_without_start_and_preserves_pause(self):
        services = LocalServices()
        services.resume_state = "ready"
        services.spotify_ready = False
        with sync_playwright() as pw, pw.chromium.launch(executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM")) as browser, browser.new_context(service_workers="block") as context:
            context.route("**/*", services.intercept)
            context.add_init_script("""
              window.WebSocket=class extends EventTarget {close(){} send(){}};
              window.chrome ||= {};
              window.chrome.webview = Object.assign(new EventTarget(), {postMessage(){}});
            """)
            page = context.new_page()
            page.goto(ORIGIN + "/?view=desktop&app=1")
            frame = page.frame_locator("#canvas")
            open_audio_settings(frame)
            expect(frame.locator("#set-up-lummix")).to_have_accessible_name("Set up Lummix")
            self.assertFalse(services.started)
            self.assertEqual(services.cable_installs, 0)
            self.assertFalse([body for path, body in services.commands if path == "/mix/mic"])
            open_audio_settings(frame)
            frame.locator("#set-up-lummix").click()
            expect(frame.locator("#mic-source-note")).to_contain_text("including while Lummix is in the tray")
            mic = frame.locator("#mic-recording-source")
            mic.select_option("headset")
            frame.get_by_role("button", name="Save microphone choice").press("Enter")
            expect(frame.locator("#mic-live-status")).to_contain_text("Waiting for Spotify audio")
            self.assertFalse(services.started)
            services.spotify_ready = True
            expect(frame.locator("#mic-live-status")).to_have_text("Mic live · Headset microphone", timeout=10_000)
            self.assertTrue(services.started)
            page.reload()
            open_audio_settings(frame)
            expect(frame.locator("#set-up-lummix")).to_have_accessible_name("Mix controls")
            open_audio_settings(frame)
            frame.locator("#set-up-lummix").click()
            services.devices = services.devices[:1]
            expect(frame.locator("#mic-live-status")).to_have_text("Waiting for your saved microphone", timeout=10_000)
            self.assertFalse(services.started)
            services.devices.append(dict(id="headset", name="Headset microphone"))
            expect(frame.locator("#mic-live-status")).to_have_text("Mic live · Headset microphone", timeout=10_000)
            frame.get_by_role("button", name="Pause mix").click()
            expect(frame.locator("#mic-live-status")).to_have_text("Mix paused")
            page.reload()
            open_audio_settings(frame)
            frame.get_by_role("button", name="Mix controls").click()
            expect(frame.get_by_role("button", name="Resume mix")).to_be_enabled()
            self.assertFalse(services.started)
            self.assertEqual([body["action"] for path, body in services.commands if path == "/mix/mic"], ["choose", "pause"])

    def test_browser_preview_keeps_microphone_controls_inactive(self):
        services = LocalServices()
        with sync_playwright() as pw, pw.chromium.launch(executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM")) as browser, browser.new_context(service_workers="block") as context:
            context.route("**/*", services.intercept)
            page = context.new_page()
            page.goto(ORIGIN + "/?view=desktop")
            frame = page.frame_locator("#canvas")
            expect(frame.locator(".mixer")).to_have_css("border-top-width", "1px")
            self.assertGreater(frame.locator(".mixer").bounding_box()["x"], 0)
            open_audio_settings(frame)
            frame.locator("#set-up-lummix").click()
            expect(frame.locator("#mic-source-note")).to_contain_text("desktop app")
            expect(frame.locator("#mic-recording-source")).to_be_disabled()
            expect(frame.locator("#mic-live-action")).to_be_hidden()
            expect(frame.locator("#private-check")).to_be_hidden()
            self.assertFalse([body for path, body in services.commands if path in ("/mix/mic", "/mix/test")])

    def test_native_audio_setup_reaches_cable_only_after_click(self):
        services = LocalServices()
        services.cable_state = "missing"
        with sync_playwright() as pw, pw.chromium.launch(executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM")) as browser, browser.new_context(service_workers="block") as context:
            context.route("**/*", services.intercept)
            context.add_init_script("""
              window.WebSocket=class extends EventTarget {close(){} send(){}};
              const bridge=new EventTarget(); window.chrome ||= {}; window.chrome.webview=bridge;
              window.installClicks=0;
              bridge.postMessage=command=>{
                if(command!=='spotify-setup')return;
                ++window.installClicks;
                bridge.dispatchEvent(new MessageEvent('message',{data:{type:'lummix-spotify-setup',phase:'downloading'}}));
              };
            """)
            page = context.new_page()
            page.goto(ORIGIN + "/?view=desktop&app=1")
            frame = page.frame_locator("#canvas")
            frame.locator("#settings").click()
            frame.get_by_role("button",name="Close settings").click()
            self.assertEqual(page.evaluate("window.installClicks"), 0)
            self.assertEqual(services.cable_installs, 0)
            open_audio_settings(frame)
            frame.locator("#set-up-lummix").click()
            expect(frame.locator("#mic-status-title")).to_have_text("Restart Windows to finish")
            self.assertEqual(page.evaluate("window.installClicks"), 0)
            self.assertEqual(services.cable_installs, 1)
            self.assertFalse(services.started)

    def test_studio(self):
        with sync_playwright() as pw:
            browser = pw.chromium.launch(executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM"))
            try:
                for width,height in [(1507,920),(390,844)]:
                    with self.subTest(width=width):
                        self.run_at_size(browser,width,height)
            finally:
                browser.close()

    def run_at_size(self,browser,width,height):
        services = LocalServices()
        context = browser.new_context(viewport={"width":width,"height":height}, service_workers="block")
        try:
            context.route("**/*",services.intercept)
            context.add_init_script(DESKTOP_BRIDGE)
            # The optional XSOverlay integration may open a local WebSocket; keep it isolated too.
            context.add_init_script("""
                window.WebSocket=class extends EventTarget {close(){} send(){}};
                if(navigator.mediaDevices)navigator.mediaDevices.getUserMedia=()=>{throw Error('Fixture refuses microphone capture');};
            """)
            page=context.new_page()
            page.goto(ORIGIN+DESKTOP)
            frame=page.frame_locator("#canvas")
            settings=frame.get_by_role("button",name="Settings",exact=True)
            setup=frame.locator("#set-up-lummix")
            mic=frame.locator("#mic")
            music=frame.locator("#music")
            expect(setup).to_be_hidden()
            mixer=frame.locator(".mixer")
            expect(mixer).to_have_css("border-top-width","0px")
            self.assertEqual(mixer.bounding_box()["x"],0)
            expect(frame.get_by_role("button",name="Library",exact=True)).to_be_visible()
            expect(frame.get_by_role("button",name="Now playing",exact=True)).to_be_visible()
            expect(frame.locator(".mixer #set-up-lummix")).to_have_count(0)
            expect(mic).to_have_value("102")
            expect(music).to_have_value("157")
            self.assertFalse(services.commands)
            settings.focus()
            settings.press("Enter")
            audio_panel = frame.get_by_role("tabpanel", name="Audio routing")
            expect(audio_panel).to_be_visible()
            expect(setup).to_have_accessible_name("Set up Lummix")
            self.assertGreaterEqual(setup.bounding_box()["height"],44)
            options=frame.get_by_role("combobox",name="Microphone input")
            expect(options).to_have_value("")
            expect(options.locator("option")).to_have_count(3)
            self.assertFalse(services.commands)
            self.assertFalse(services.addon_commands)
            self.assertEqual(services.addon_reads, 0)
            if width < 760:
                picker = frame.get_by_role("combobox", name="Settings category")
                expect(picker).to_be_focused()
                picker.press("ArrowDown")
                expect(frame.get_by_role("tabpanel", name="Web player")).to_be_visible()
                picker.press("ArrowDown")
            else:
                audio_tab = frame.get_by_role("tab", name="Audio routing")
                chat_tab = frame.get_by_role("tab", name="VRChat chatbox")
                expect(audio_tab).to_be_focused()
                audio_tab.press("ArrowDown")
                player_tab = frame.get_by_role("tab", name="Web player")
                expect(player_tab).to_be_focused()
                player_tab.press("ArrowDown")
                expect(chat_tab).to_be_focused()
                expect(audio_panel).to_be_visible()
                chat_tab.press("Enter")
            chat_panel = frame.get_by_role("tabpanel", name="VRChat chatbox")
            expect(chat_panel).to_be_visible()
            page.keyboard.press("Tab")
            expect(chat_panel).to_be_focused()
            page.keyboard.press("Tab")
            sharing=frame.get_by_role("switch",name="Share now playing")
            expect(sharing).to_be_enabled()
            expect(sharing).not_to_be_checked()
            expect(sharing).to_be_focused()
            panel=choose_settings_category(frame, "XSOverlay")
            expect(panel.get_by_role("button",name="Install add-on")).to_be_visible()
            self.assertEqual(services.addon_reads, 1)
            panel.get_by_role("button",name="Install add-on").click()
            expect(panel.get_by_role("status")).to_have_text("Installed in XSOverlay.")
            expect(panel.get_by_text("Restart XSOverlay",exact=False)).to_be_visible()
            panel.get_by_role("button",name="Remove add-on").click()
            expect(panel.get_by_role("button",name="Install add-on")).to_be_visible()
            services.addon_state="update"
            panel.get_by_role("button",name="Check again").click()
            panel.get_by_role("button",name="Update add-on").click()
            expect(panel.get_by_role("status")).to_have_text("Installed in XSOverlay.")
            self.assertEqual(services.addon_commands,["install","remove","install"])
            self.assertEqual(services.device_scans, 0)
            choose_settings_category(frame, "Audio routing")
            options.select_option("headset")
            choose_settings_category(frame, "Appearance")
            choose_settings_category(frame, "Audio routing")
            expect(options).to_have_value("headset")
            save = frame.get_by_role("button", name="Save microphone choice")
            expect(save).to_be_enabled()
            self.assertIsNone(services.saved_mic)
            expect(frame.locator("#mic-live-action")).to_be_disabled()
            with page.expect_response(lambda r:r.url.endswith("/mix/mic") and r.request.method=="GET"):
                pass
            expect(options).to_have_value("headset")
            save.click()
            expect(frame.locator("#mic-source-note")).to_contain_text("Saved on this PC")
            expect(save).to_be_disabled()
            options.select_option("desk")
            self.assertEqual(services.saved_mic,"headset")
            save.click()
            expect(frame.locator("#mic-live-status")).to_contain_text("Desk microphone")
            self.assertEqual(services.saved_mic,"desk")
            options.select_option("headset")
            save.click()
            expect(frame.locator("#mic-source-note")).to_contain_text("Saved on this PC")
            frame.get_by_role("switch",name="Send web music to VRChat").check()
            choose_settings_category(frame, "Mixer controls")
            snap=frame.locator("#slider-snapping")
            snap.select_option("5")
            page.keyboard.press("Escape")
            with page.expect_response(lambda r:r.url.endswith("/mix/gains") and r.request.method=="POST"):
                mic.press("ArrowDown")
            expect(mic).to_have_value("100")
            self.assertEqual(services.gains["micGain"],100)
            self.assertEqual(services.gains["musicGain"],157)
            with page.expect_response(lambda r:r.url.endswith("/mix/gains") and r.request.method=="POST"):
                music.press("ArrowUp")
            expect(music).to_have_value("160")
            self.assertEqual(services.gains["micGain"],100)
            self.assertEqual(services.gains["musicGain"],160)
            page.reload()
            settings.click()
            expect(frame.get_by_role("tabpanel",name="Mixer controls")).to_be_visible()
            expect(snap).to_have_value("5")
            choose_settings_category(frame, "Audio routing")
            expect(options).to_have_value("headset")
            setup.focus()
            setup.press("Enter")
            expect(frame.locator("#mic-live-action")).to_have_text("Pause mix")
            expect(frame.locator("#mic-endpoint")).to_have_text(MIC_NAME)
            page.keyboard.press("Escape")
            open_audio_settings(frame)
            expect(setup).to_have_accessible_name("Mix controls")
            setup.click()
            frame.get_by_role("button", name="Pause mix").click()
            expect(frame.locator("#mic-live-status")).to_have_text("Mix paused")
            self.assertFalse(services.started)
            self.assertEqual(services.unexpected,[])
        finally:
            context.close()

    def test_web_transport_uses_the_embedded_player_at_narrow_width(self):
        services=LocalServices()
        with sync_playwright() as pw, pw.chromium.launch(
            executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM")
        ) as browser, browser.new_context(viewport={"width":320,"height":865},service_workers="block") as context:
            context.route("**/*",services.intercept)
            context.add_init_script("""
                window.WebSocket=class extends EventTarget {close(){} send(){}};
                window.chrome ||= {};window.webCommands=[];
                window.chrome.webview=Object.assign(new EventTarget(),{postMessage(x){window.webCommands.push(x)}});
            """)
            page=context.new_page()
            page.goto(ORIGIN+DESKTOP)
            frame=page.frame_locator("#canvas")
            frame.get_by_role("button",name="Now playing",exact=True).click()
            group=frame.get_by_role("group",name="Spotify playback")
            expect(group).to_be_hidden()
            def send(data):
                page.evaluate("data=>chrome.webview.dispatchEvent(new MessageEvent('message',{data}))",data)
            send(dict(type="spotify-web-media",state="ready",title="Studio fixture",artist="Local artist",playing=True))
            expect(group).to_be_visible()
            for name in ["Previous track","Pause","Next track","Stop"]:
                button=group.get_by_role("button",name=name,exact=True)
                expect(button).to_be_enabled()
                button.press("Space")
            commands=page.evaluate("webCommands.filter(x=>x.startsWith('spotify-web:transport:'))")
            self.assertEqual(commands,["spotify-web:transport:"+name for name in ["previous","toggle","next","stop"]])
            send(dict(type="spotify-web-control",ok=False))
            feedback=frame.locator("#web-transport-feedback")
            expect(feedback).to_be_visible()
            expect(feedback).to_contain_text("Spotify could not complete")
            send(dict(type="spotify-web-media",state="ready",title="Studio fixture",playing=False))
            play=group.get_by_role("button",name="Play",exact=True)
            expect(play).to_be_enabled()
            play.press("Enter")
            expect(feedback).to_be_empty()
            send(dict(type="spotify-web-media",state="unavailable"))
            expect(group).to_be_hidden()
            expect(frame.locator("#web-listening-title")).to_have_text("No track details yet")

    def test_native_window_controls(self):
        with sync_playwright() as pw:
            browser = pw.chromium.launch(executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM"))
            try:
                for width in (1450,390,320):
                    with self.subTest(width=width):
                        self.verify_chrome(browser,width)
            finally:
                browser.close()

    def verify_chrome(self,browser,width):
        # Exercise the one-time migration of a legacy appearance into an empty native store.
        legacy_storage={"origins":[{"origin":ORIGIN,"localStorage":[
            {"name":"lum-mix-appearance","value":'{"follow":false,"dark":true}'}]}],"cookies":[]}
        context=browser.new_context(viewport={"width":width,"height":865},has_touch=width<500,
                                    service_workers="block",storage_state=legacy_storage)
        try:
            services=LocalServices()
            context.route("**/*",services.intercept)
            context.add_init_script("""
              window.WebSocket=class extends EventTarget {close(){} send(){}};
              const bridge=new EventTarget(); window.chrome ||= {}; window.chrome.webview=bridge;
              window.commands=[]; let maximized=false, fullscreen=false, startup=false, update='idle';
              bridge.postMessage=command=>{
                window.commands.push(command);
                if(command.startsWith('update-')){
                  if(command==='update-check')update='available';
                  if(command==='update-download')update='ready';
                  if(command==='update-install')update='installing';
                  bridge.dispatchEvent(new MessageEvent('message',{data:{type:'lummix-update',phase:update,current:'1.0.8',version:'1.0.9',message:''}}));
                  return;
                }
                if(command==='logs-clear'){
                  bridge.dispatchEvent(new MessageEvent('message',{data:{type:'lummix-diagnostics',message:'Local logs cleared.'}}));
                  return;
                }
                if(command.startsWith('startup-')){
                  if(command!=='startup-state')startup=command==='startup-on';
                  bridge.dispatchEvent(new MessageEvent('message',{data:{type:'lummix-startup-state',enabled:startup,editable:true,message:''}}));
                  return;
                }
                if(command==='maximize')maximized=!maximized;
                if(command==='fullscreen')fullscreen=!fullscreen;
                bridge.dispatchEvent(new MessageEvent('message',{data:{type:'lummix-window-state',maximized,fullscreen}}));
              };
            """)
            page=context.new_page()
            with page.expect_response(lambda r:r.url.endswith("/mix/preferences") and r.request.method=="POST"):
                page.goto(ORIGIN+"/?view=desktop&app=1")
            frame=page.frame_locator("#canvas")
            group=frame.get_by_role("group",name="Window controls")
            expect(group).to_be_visible()
            mixer=frame.locator(".mixer")
            expect(mixer).to_have_css("border-top-width","0px")
            expect(mixer).to_have_css("border-top-left-radius","0px")
            expect(mixer).to_have_css("box-shadow","none")
            bounds=mixer.bounding_box()
            self.assertEqual((bounds["x"],bounds["y"],bounds["width"]),(0,0,width))
            self.assertGreaterEqual(bounds["height"],865)
            album=frame.locator("#lum-visualizer")
            expect(album).to_be_visible()
            self.assertGreater(album.bounding_box()["x"],0)
            self.assertEqual(group.get_by_role("button").count(),4)
            settings=frame.get_by_role("button",name="Settings",exact=True)
            expect(settings).to_be_visible()
            gear=settings.bounding_box()
            first=group.get_by_role("button",name="Minimize window")
            self.assertGreaterEqual(first.bounding_box()["x"],gear["x"]+gear["width"])
            for button in group.get_by_role("button").all():
                box=button.bounding_box()
                self.assertGreaterEqual(box["width"],44 if width<500 else 34)
                self.assertLessEqual(box["x"]+box["width"],width)
                self.assertEqual(box["y"],first.bounding_box()["y"])
            settings.focus()
            page.keyboard.press("Tab")
            expect(first).to_be_focused()
            first.press("Enter")
            group.get_by_role("button",name="Maximize window").click()
            group.get_by_role("button",name="Restore window").press("Space")
            group.get_by_role("button",name="Enter fullscreen").click()
            group.get_by_role("button",name="Leave fullscreen").click()
            group.get_by_role("button",name="Close window").click()
            drag=frame.locator("#window-drag")
            drag.dblclick()
            rect=drag.bounding_box()
            self.assertGreaterEqual(rect["width"],14)
            x,y=rect["x"]+rect["width"]/2,rect["y"]+rect["height"]/2
            page.mouse.move(x,y);page.mouse.down();page.mouse.move(x+7,y);page.mouse.up()
            self.assertEqual([c for c in page.evaluate("window.commands") if not c.startswith("spotify-web:")],
                             ["update-state","window-state","minimize","maximize","maximize","fullscreen","fullscreen","close","maximize","drag"])
            settings.click()
            choose_settings_category(frame, "Application")
            expect(frame.get_by_text("Preview tools", exact=True)).to_be_hidden()
            startup=frame.get_by_role("switch",name="Start with Windows")
            expect(startup).to_be_enabled()
            expect(startup).not_to_be_checked()
            startup.check()
            expect(startup).to_be_checked()
            frame.get_by_role("button",name="Close settings").click()
            settings.click()
            expect(startup).to_be_checked()
            startup.uncheck()
            expect(startup).not_to_be_checked()
            self.assertIn("startup-off",page.evaluate("window.commands"))
            frame.get_by_role("button",name="Check for updates").click()
            expect(frame.locator("#settings")).to_have_attribute("data-update", "")
            choose_settings_category(frame, "Appearance")
            frame.get_by_role("button", name="Close settings").click()
            settings.click()
            expect(frame.get_by_role("tabpanel", name="Application")).to_be_visible()
            frame.get_by_role("button",name="Download 1.0.9").click()
            expect(frame.locator("#update-status")).to_have_text("Verified and ready to install.")
            frame.get_by_role("button",name="Install and reopen").click()
            expect(frame.locator("#app-update")).to_be_disabled()
            frame.locator("#app-diagnostics > summary").click()
            frame.get_by_role("button",name="Clear logs").click()
            expect(frame.locator("#logs-status")).to_have_text("Local logs cleared.")
            with page.expect_response(lambda r:r.url.endswith("/mix/preferences") and r.request.method=="GET"):
                page.goto(ORIGIN+"/?view=wrist&app=1")
            expect(frame.locator("#close-to-tray")).to_be_enabled()
            expect(frame.locator("#window-controls")).to_be_hidden()
            self.assertEqual(services.commands,[
                ("/mix/preferences",{"settings":{"followTheme":False,"dark":True},"migrate":True})])
            self.assertEqual(services.addon_commands,[])
            self.assertFalse(services.unexpected)
        finally:
            context.close()


if __name__ == "__main__":
    unittest.main()
