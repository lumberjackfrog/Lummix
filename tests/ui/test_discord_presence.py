"""Discord settings use the shipping panel and a private media-service fixture."""
import os
import unittest
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright
from test_studio import DESKTOP, DESKTOP_BRIDGE, LocalServices, ORIGIN, TOKEN, choose_settings_category


class DiscordServices(LocalServices):
    def __init__(self):
        super().__init__()
        self.presence = {"enabled":False, "applicationId":"", "state":"off", "token":TOKEN}
        self.reads = 0
        self.writes = []
        self.fail_save = False
        self.legacy = False

    def intercept(self, route):
        request = route.request
        target = urlsplit(request.url)
        if target.port != 41838 or target.path != "/mix/discord-presence":
            return super().intercept(route)
        headers = {"Access-Control-Allow-Origin":ORIGIN, "Access-Control-Allow-Methods":"GET, POST, OPTIONS",
                   "Access-Control-Allow-Headers":"Content-Type, X-Lum-Mix-Token"}
        if request.method == "OPTIONS":
            return route.fulfill(status=204, headers=headers)
        if self.legacy:
            return route.fulfill(status=404,json={},headers=headers)
        if request.method == "POST":
            assert request.headers["x-lum-mix-token"] == TOKEN
            body = request.post_data_json
            if self.fail_save:
                return route.fulfill(status=503,json={"error":"discord_settings_unavailable"},headers=headers)
            self.writes.append(body)
            self.presence.update(**body,state="waiting_discord" if body["enabled"] else "off")
        else:
            self.reads += 1
        return route.fulfill(json=self.presence, headers=headers)


class DiscordPresenceTests(unittest.TestCase):
    def test_only_explicit_consent_starts_sharing_and_failed_writes_keep_saved_state(self):
        with sync_playwright() as pw, pw.chromium.launch(
            executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM")
        ) as browser:
            for width in (1450,390):
                with self.subTest(width=width), browser.new_context(
                    viewport={"width":width,"height":844}, service_workers="block"
                ) as ctx:
                    service = DiscordServices()
                    ctx.add_init_script(DESKTOP_BRIDGE+"window.WebSocket=class extends EventTarget { close(){} send(){} };")
                    ctx.route("**/*",service.intercept)
                    page = ctx.new_page()
                    page.goto(ORIGIN+DESKTOP)
                    frame = page.frame_locator("#canvas")
                    settings = frame.get_by_role("button",name="Settings",exact=True)
                    settings.click()
                    self.assertEqual(service.reads,0)
                    panel = choose_settings_category(frame,"Discord activity")
                    switch = panel.get_by_role("switch",name="Share my Spotify activity")
                    status = panel.get_by_role("status")
                    expect(switch).to_be_hidden()
                    expect(panel.get_by_label("Application ID",exact=True)).to_have_count(0)
                    expect(panel.get_by_role("link", name="Discord’s Spotify setup guide")).to_have_attribute(
                        "href", "https://support.discord.com/hc/en-us/articles/360000167212-Discord-Spotify-Connection")
                    self.assertEqual(service.writes, [])
                    expect(status).to_be_hidden()
                    service.presence["applicationId"] = "123456789012345678"
                    frame.get_by_role("button",name="Close settings").click()
                    settings.click()
                    expect(switch).to_be_enabled()
                    expect(switch).not_to_be_checked()
                    self.assertEqual(service.writes, [])
                    switch.check()
                    expect(status).to_contain_text("Waiting for Discord desktop")
                    expect(switch).to_be_checked()
                    service.fail_save=True
                    switch.press("Space")
                    expect(status).to_contain_text("could not confirm")
                    expect(switch).to_be_checked()
                    service.fail_save=False
                    if width==1450:
                        service.presence["state"]="paused"
                    else:
                        service.presence["state"]="sharing"
                    frame.get_by_role("button",name="Close settings").click()
                    settings.click()
                    expect(status).to_contain_text("paused song" if width==1450 else "current song")
                    switch.uncheck()
                    expect(status).to_have_text("Sharing is off.")
                    expect(switch).not_to_be_checked()
                    self.assertEqual([write["enabled"] for write in service.writes],[True,False])
                    service.legacy=True
                    frame.get_by_role("button",name="Close settings").click()
                    settings.click()
                    expect(status).to_contain_text("Update Lummix")
                    expect(switch).to_be_disabled()
                    self.assertFalse(service.unexpected)
