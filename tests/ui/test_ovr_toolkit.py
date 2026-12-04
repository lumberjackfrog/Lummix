"""Render the shipped Settings page. Every request goes to an isolated test fixture."""
import os
from pathlib import Path
import unittest
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright
from test_studio import DESKTOP, DESKTOP_BRIDGE, LocalServices, ORIGIN, choose_settings_category


class ToolkitServices(LocalServices):
    def __init__(self):
        super().__init__()
        self.ovr_state = "missing"
        self.reads = 0
        self.writes = []
        self.offline = False

    def intercept(self, route):
        request = route.request
        url = urlsplit(request.url)
        if url.netloc != "127.0.0.1:41839" or url.path != "/ovr-toolkit/settings":
            return super().intercept(route)
        headers = {"Access-Control-Allow-Origin": ORIGIN, "Access-Control-Allow-Methods": "POST",
                   "Access-Control-Allow-Headers": "Content-Type, X-Lummix-OVR-Manager"}
        if self.offline:
            return route.abort()
        if request.method == "OPTIONS":
            return route.fulfill(status=204, headers=headers)
        if request.method == "POST":
            if request.headers.get("x-lummix-ovr-manager") != "isolated-ovr-manager":
                return route.fulfill(status=403, headers=headers)
            action = request.post_data_json["action"]
            self.writes.append(action)
            self.ovr_state = "ready" if action == "install" else "installable"
        else:
            self.reads += 1
        text = {"missing": "Install OVR Toolkit from your Steam Library, then choose Check again.",
                "installable": "OVR Toolkit was found in your Steam library.",
                "ready": "Installed. Open Lummix on your OVR Toolkit wristwatch.",
                "update": "The wrist module is ready to update or reconnect.",
                "conflict": "The existing plugin file could not be identified. Lummix left it in place."}
        return route.fulfill(headers=headers, json={"state": self.ovr_state, "message": text[self.ovr_state],
                             "removable": self.ovr_state in ("ready","update","conflict"), "manager": "isolated-ovr-manager"})


class ToolkitSettingsTests(unittest.TestCase):
    def test_wide_and_narrow_settings_actions_and_offline_recovery(self):
        with sync_playwright() as p, p.chromium.launch(executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM")) as browser:
            for width in (1400,390):
                with self.subTest(width=width), browser.new_context(viewport={"width": width, "height": 844},
                                                                   service_workers="block") as ctx:
                    services = ToolkitServices()
                    ctx.add_init_script(DESKTOP_BRIDGE + "window.WebSocket=class extends EventTarget{close(){}send(){}};")
                    ctx.route("**/*",services.intercept)
                    page=ctx.new_page()
                    page.goto(ORIGIN+DESKTOP)
                    frame=page.frame_locator("#canvas")
                    frame.get_by_role("button",name="Settings",exact=True).click()
                    self.assertEqual(services.reads,0)
                    panel=choose_settings_category(frame,"OVR Toolkit")
                    state=panel.get_by_role("status")
                    refresh=panel.get_by_role("button",name="Check again")
                    expect(state).to_contain_text("Install OVR Toolkit from your Steam Library")
                    expect(panel.get_by_role("button",name="Install wrist module")).to_be_hidden()
                    if directory := os.environ.get("LUMMIX_OVR_SETTINGS_EVIDENCE"):
                        page.screenshot(path=str(Path(directory) / f"ovr-settings-{width}-fixture.png"))
                    self.assertEqual(services.writes,[])
                    services.ovr_state="installable"
                    refresh.press("Enter")
                    install=panel.get_by_role("button",name="Install wrist module")
                    expect(install).to_be_visible()
                    install.press("Enter")
                    expect(state).to_contain_text("Installed")
                    expect(panel.get_by_text("Start or restart OVR Toolkit",exact=False)).to_be_visible()
                    remove=panel.get_by_role("button",name="Remove wrist module")
                    remove.press("Enter")
                    expect(install).to_be_visible()
                    services.ovr_state="update"
                    refresh.click()
                    panel.get_by_role("button",name="Update wrist module").click()
                    expect(remove).to_be_visible()
                    services.ovr_state="conflict"
                    refresh.click()
                    expect(panel.get_by_role("button",name="Disconnect wrist access")).to_be_visible()
                    services.offline=True
                    refresh.click()
                    expect(state).to_contain_text("Open the Lummix desktop app")
                    services.offline=False
                    refresh.click()
                    expect(state).to_contain_text("left it in place")
                    self.assertEqual(services.writes,["install","remove","install"])
                    self.assertFalse(services.addon_commands)
                    self.assertFalse(services.commands)
