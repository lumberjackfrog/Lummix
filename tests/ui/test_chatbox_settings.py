"""Exercise the shipped chatbox editor. All network requests end in the fixture."""
from contextlib import contextmanager
import os
import unittest
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from spotify_web_fixture import host_message
from test_studio import DESKTOP, DESKTOP_BRIDGE, LocalServices, ORIGIN, TOKEN


class ChatboxServices(LocalServices):
    def __init__(self):
        super().__init__()
        self.options = True
        self.fail_write = False
        self.writes = []
        self.checks = 0

    def intercept(self, route):
        request = route.request
        url = urlsplit(request.url)
        if url.netloc == "127.0.0.1:41838" and url.path == "/mix/chatbox-connection" and request.method == "GET":
            self.checks += 1
            return route.fulfill(headers={"Access-Control-Allow-Origin": ORIGIN}, json={
                "available": True, "listening": True, "port": self.preferences.get("vrchatOscPort", 9000),
                "destination": self.preferences.get("vrchatDestination", "vrchat")})
        if url.netloc != "127.0.0.1:41838" or url.path != "/mix/preferences" or request.method == "OPTIONS":
            return super().intercept(route)
        headers = {"Access-Control-Allow-Origin": ORIGIN}
        if request.method == "POST":
            if request.headers.get("x-lum-mix-token") != TOKEN:
                return route.fulfill(status=403, headers=headers)
            patch = request.post_data_json["settings"]
            self.writes.append(patch)
            if self.fail_write:
                return route.fulfill(status=503, headers=headers)
            self.preferences.update(patch)
        return route.fulfill(headers=headers, json={
            "token": TOKEN, "settings": self.preferences, "vrchatChatbox": True, "vrchatChatboxOptions": self.options,
        })


@contextmanager
def editor(browser, services, width=1280):
    with browser.new_context(service_workers="block", viewport={"width": width, "height": 860}) as context:
        context.add_init_script(DESKTOP_BRIDGE + """
          window.WebSocket=class extends EventTarget {close(){} send(){}};
          if (navigator.mediaDevices) navigator.mediaDevices.getUserMedia=()=>{ throw Error('Capture disabled in test'); };
        """)
        context.route("**/*", services.intercept)
        page = context.new_page()
        page.goto(ORIGIN + DESKTOP)
        frame = page.frame_locator("#canvas")
        frame.get_by_role("button", name="Settings", exact=True).click()
        if frame.locator("#settings-category").is_visible():
            frame.locator("#settings-category").select_option("chatbox")
        else:
            frame.get_by_role("tab", name="VRChat chatbox").click()
        expect(frame.locator("#vrchat-now-playing")).to_be_enabled()
        expect(frame.locator("#osc-layout")).to_be_enabled()
        yield page, frame


class ChatboxEditorTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.pw = sync_playwright().start()
        cls.browser = cls.pw.chromium.launch(executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM"))

    @classmethod
    def tearDownClass(cls):
        cls.browser.close()
        cls.pw.stop()

    def test_templates_port_timing_and_persistence(self):
        services = ChatboxServices()
        with editor(self.browser, services) as (_, frame):
            expect(frame.locator("#vrchat-now-playing")).not_to_be_checked()
            expect(frame.locator("#osc-preview-source")).to_have_text("Example track")
            expect(frame.locator("#osc-preview-text")).to_have_text("♪ Midnight Radio — Silverlight")
            frame.locator("#osc-layout").select_option("custom-1")
            frame.locator("#osc-template").fill("🎵\n")
            frame.locator("[data-osc-token='{title}']").click()
            self.assertEqual(frame.locator("#osc-template").input_value(), "🎵\n{title}")
            frame.locator("#osc-layout").select_option("custom-2")
            frame.locator("#osc-template").fill("{artist}\n💿 {title}")
            frame.locator("#osc-note").uncheck()
            self.assertEqual(frame.locator("#osc-preview-text").text_content(), "Silverlight\n💿 Midnight Radio")
            frame.locator("#osc-destination").select_option("relay")
            expect(frame.get_by_label("Router input port")).to_be_visible()
            frame.locator("#osc-port").fill("19020")
            expect(frame.locator("#osc-check")).to_be_disabled()
            frame.locator("#osc-gap").fill("12")
            frame.locator("#osc-repeat").check()
            frame.locator("#osc-repeat-every").fill("58")
            frame.locator("#osc-clear").uncheck()
            self.assertEqual(services.writes, [])
            frame.locator("#osc-save").click()
            expect(frame.locator("#vrchat-chatbox-status")).to_have_text("Changes saved.")
            expected = {"vrchatCaptionFormat": "custom-2", "vrchatTemplate1": "🎵\n{title}",
                        "vrchatTemplate2": "{artist}\n💿 {title}", "vrchatMusicNote": False,
                        "vrchatDestination": "relay", "vrchatOscPort": 19020, "vrchatUpdateSeconds": 12,
                        "vrchatRepeatSeconds": 58, "vrchatClearOnPause": False}
            self.assertEqual(services.writes, [expected])
            self.assertNotIn("vrchatNowPlaying", services.preferences)
            self.assertEqual(services.checks, 0)
            frame.locator("#osc-check").click()
            expect(frame.locator("#osc-connection-status")).to_contain_text("A local app is listening on port 19020")
            self.assertEqual(services.checks, 1)
            self.assertEqual(services.writes, [expected])
        with editor(self.browser, services, width=390) as (_, frame):
            self.assertEqual(frame.locator("#osc-layout").input_value(), "custom-2")
            self.assertEqual(frame.locator("#osc-port").input_value(), "19020")
            self.assertEqual(frame.locator("#osc-repeat-every").input_value(), "58")
            expect(frame.locator("#osc-save")).to_be_disabled()
            frame.locator("#osc-layout").select_option("custom-1")
            self.assertEqual(frame.locator("#osc-template").input_value(), "🎵\n{title}")
            frame.locator("#osc-discard").click()
            self.assertEqual(frame.locator("#osc-layout").input_value(), "custom-2")
            frame.locator("#vrchat-now-playing").check()
            expect(frame.locator("#vrchat-chatbox-status")).to_have_text("Sharing is on.")
            frame.locator("#vrchat-now-playing").uncheck()
            expect(frame.locator("#vrchat-chatbox-status")).to_have_text("Sharing is off.")
            self.assertEqual(services.writes[1:], [{"vrchatNowPlaying": True}, {"vrchatNowPlaying": False}])
        self.assertFalse(services.unexpected)

    def test_invalid_edits_and_save_failure_preserve_draft(self):
        services = ChatboxServices()
        with editor(self.browser, services) as (_, frame):
            for key, bad, good in (("osc-gap", "4", "13"), ("osc-port", "65536", "9012")):
                field = frame.locator("#" + key)
                field.fill(bad)
                expect(field).to_have_attribute("aria-invalid", "true")
                expect(frame.locator("#osc-save")).to_be_disabled()
                field.fill(good)
            frame.locator("#osc-repeat").check()
            frame.locator("#osc-repeat-every").fill("0")
            expect(frame.locator("#osc-repeat")).to_be_checked()
            expect(frame.locator("#osc-save")).to_be_disabled()
            frame.locator("#osc-repeat-every").fill("15")
            frame.locator("#osc-layout").select_option("custom-3")
            frame.locator("#osc-template").fill("\n".join(["many"] * 10))
            expect(frame.locator("#osc-template")).to_have_attribute("aria-invalid", "true")
            frame.locator("#osc-template").fill("{artist} 🎧 {title}")
            services.fail_write = True
            frame.locator("#osc-save").click()
            expect(frame.locator("#vrchat-chatbox-status")).to_contain_text("Couldn’t confirm")
            expect(frame.locator("#osc-save")).to_be_enabled()
            self.assertEqual(services.preferences, {})
            services.fail_write = False
            frame.locator("#osc-save").click()
            expect(frame.locator("#vrchat-chatbox-status")).to_have_text("Changes saved.")
            self.assertEqual(services.preferences["vrchatOscPort"], 9012)
            self.assertEqual(services.preferences["vrchatRepeatSeconds"], 15)
            self.assertNotIn("vrchatNowPlaying", services.preferences)
        self.assertFalse(services.unexpected)

    def test_preview_follows_the_web_track_and_labels_example_timing(self):
        services = ChatboxServices()
        with editor(self.browser, services, width=390) as (page, frame):
            frame.locator("#osc-layout").select_option("custom-1")
            template = frame.locator("#osc-template")
            template.fill("{title}\n")
            frame.get_by_role("button", name="Insert progress").click()
            template.press("End")
            template.press("/")
            frame.get_by_role("button", name="Insert duration").click()
            self.assertEqual(template.input_value(), "{title}\n{progress}/{duration}")
            preview = frame.locator("#osc-preview-text")
            source = frame.locator("#osc-preview-source")
            expect(source).to_have_text("Example track")
            expect(preview).to_have_text("♪ Midnight Radio 0:42/3:38")
            host_message(page, type="spotify-web-media", state="ready", title="星💿", artist="Band", playing=False)
            expect(source).to_have_text("Paused track")
            expect(preview).to_have_text("♪ 星💿 –:––/–:––")
            host_message(page, type="spotify-web-media", state="ready", title="Encore", artist="Band", playing=True)
            expect(source).to_have_text("Current track")
            expect(preview).to_have_text("♪ Encore –:––/–:––")
            host_message(page, type="spotify-web-media", state="unavailable")
            expect(source).to_have_text("Example track")
            expect(preview).to_have_text("♪ Midnight Radio 0:42/3:38")
            expect(frame.locator("#vrchat-now-playing")).not_to_be_checked()
        self.assertEqual(services.writes, [])
        self.assertFalse(services.unexpected)

    def test_legacy_helper_can_toggle_and_preview_without_saving_unsupported_fields(self):
        services = ChatboxServices()
        services.options = False
        with editor(self.browser, services) as (_, frame):
            frame.locator("#osc-layout").select_option("title")
            expect(frame.locator("#osc-preview-text")).to_have_text("♪ Midnight Radio")
            expect(frame.locator("#osc-save")).to_be_disabled()
            expect(frame.locator("#vrchat-chatbox-status")).to_contain_text("Update the Windows helper")
            frame.locator("#vrchat-now-playing").check()
            expect(frame.locator("#vrchat-chatbox-status")).to_have_text("Sharing is on.")
        self.assertEqual(services.writes, [{"vrchatNowPlaying": True}])
