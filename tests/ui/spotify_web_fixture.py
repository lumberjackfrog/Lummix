"""Isolated Spotify WebView host and Windows services for the shipping Studio."""
from contextlib import contextmanager
import mimetypes
import os
import unittest
from urllib.parse import unquote, urlsplit

from playwright.sync_api import sync_playwright

from test_studio import DESKTOP, ORIGIN, STUDIO, LocalServices


BRIDGE = """
window.chrome ||= {};
window.nativeCommands = [];
window.chrome.webview = Object.assign(new EventTarget(), {
  postMessage(value) {
    window.nativeCommands.push(value);
    if (value === 'spotify-web:close') sessionStorage.setItem('fixture-closed-player', 'yes');
  }
});
"""


class WebServices(LocalServices):
    def __init__(self):
        super().__init__()
        self.hold_read = False
        self.hold_write = False
        self.held = None
        self.offline = False
        self.retired_requests = []
        self.wrist_pages = []

    def intercept(self, route):
        request = route.request
        url = urlsplit(request.url)
        if url.port == 41836 and url.path in ("/preview", "/preview-theme"):
            self.wrist_pages.append(url.path)
        if url.port in (41836, 41838) and (url.path.startswith(("/spotify/", "/mix/soloist"))
                                           or url.path == "/setup-spotify"):
            self.retired_requests.append((request.method, url.path))
        if url.port == 41838 and url.path == "/mix/preferences" and request.method != "OPTIONS":
            if self.offline:
                return route.fulfill(status=503, headers={"Access-Control-Allow-Origin": ORIGIN})
            if self.hold_read and request.method == "GET":
                self.held, self.hold_read = route, False
                return
            if self.hold_write and request.method == "POST":
                self.held, self.hold_write = route, False
                return
        # Serve identical Studio assets at the two deliberately untrusted addresses.
        # The document itself must keep the player bridge closed there.
        if url.port == 41835 and (url.hostname == "localhost" or url.path == "/other.html"):
            path = unquote(url.path).lstrip("/")
            asset = STUDIO / ("index.html" if path in ("", "other.html") else path)
            if asset.parent == STUDIO and asset.is_file():
                return route.fulfill(path=asset, content_type=mimetypes.guess_type(asset.name)[0] or "text/plain")
        return super().intercept(route)

    def release(self):
        route, self.held = self.held, None
        super().intercept(route)


class WebStudioCase(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.pw = sync_playwright().start()
        cls.browser = cls.pw.chromium.launch(executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM"))

    @classmethod
    def tearDownClass(cls):
        cls.browser.close()
        cls.pw.stop()

    @contextmanager
    def launch(self, services, width=1450, native=True, url=ORIGIN + DESKTOP, init=""):
        with self.browser.new_context(service_workers="block", viewport={"width": width, "height": 890}) as context:
            context.add_init_script("window.WebSocket=class extends EventTarget {close(){} send(){}};")
            if native:
                context.add_init_script(BRIDGE)
            if init:
                context.add_init_script(init)
            context.route("**/*", services.intercept)
            page = context.new_page()
            page.goto(url)
            frame = page.frame_locator("#canvas")
            frame.locator("#spotify-web-pane").wait_for(state="attached")
            yield page, frame


def host_message(page, **data):
    page.evaluate("data => chrome.webview.dispatchEvent(new MessageEvent('message', {data}))", data)


def last_placement(page, kind):
    page.wait_for_function("""kind => {
      const command = window.nativeCommands.filter(c => /^spotify-web:(show:|park$|close$)/.test(c)).at(-1);
      return command && command.startsWith('spotify-web:' + kind);
    }""", arg=kind)
