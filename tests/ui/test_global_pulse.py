"""Exercise the real pulse renderer with controlled Spotify peaks, including a closed wrist."""
import mimetypes
import unittest
from pathlib import Path
from urllib.parse import unquote, urlsplit

from playwright.sync_api import sync_playwright


STUDIO = Path(__file__).resolve().parents[2] / "studio"
ORIGIN = "http://127.0.0.1:41835"
MEDIA = "http://127.0.0.1:41838"
WRIST = "http://localhost:46000"


class GlobalPulseTests(unittest.TestCase):
    def test_quiet_beats_move_both_desktop_accents_and_pause_goes_idle(self):
        peak = .001
        reads = []
        with sync_playwright() as pw, pw.chromium.launch() as browser:
            page = browser.new_page()

            def serve(route):
                request = route.request
                path = urlsplit(request.url).path
                if request.url.startswith(ORIGIN):
                    if path == "/":
                        return route.fulfill(content_type="text/html", body="""
                            <link rel="stylesheet" href="/global-pulse.css">
                            <main class="frame"><section class="mixer">
                              <nav class="spotify-web-nav">Library</nav>
                              <section class="channel"><div class="head">Spotify</div><input id="music"></section>
                              <label id="gentle-pulse-row" hidden><input id="gentle-pulse" type="checkbox"></label><small id="gentle-pulse-note" hidden></small>
                              <input id="global-pulse" type="checkbox"><iframe id="native-wrist"></iframe>
                            </section></main><script src="/global-pulse.js"></script>""")
                    return route.fulfill(path=STUDIO / path.lstrip("/"),
                                         content_type=mimetypes.guess_type(path)[0])
                headers = {"Access-Control-Allow-Origin": ORIGIN, "Access-Control-Allow-Headers": "X-Lum-Mix-Token"}
                if request.method == "OPTIONS":
                    return route.fulfill(status=204, headers=headers)
                if path == "/mix/preferences":
                    return route.fulfill(json={"token": "local-test"}, headers=headers)
                self.assertEqual(path, "/mix/web-peak")
                reads.append(peak)
                route.fulfill(json={"state": "ready", "peak": peak}, headers=headers)

            page.route("**/*", serve)
            page.goto(ORIGIN)
            page.locator("#global-pulse").check()
            page.evaluate("LumGlobalPulse.bind({state:'ready', playing:true, title:'Quiet song'})")
            steady = "Number(document.querySelector('.lum-pulse-layer').style.opacity)"
            page.wait_for_function(steady + " > .75")
            page.wait_for_function(steady + " > 0 && " + steady + " < .18")
            peak = .0036  # Audible transient below the previous fixed silence threshold.
            page.wait_for_function(steady + " > .76")
            for css in (".spotify-web-nav", ".channel .head"):
                style = page.locator(css).evaluate("""e => {
                    const s = getComputedStyle(e, '::before');
                    return [Number(s.opacity), s.transform, s.pointerEvents];
                }""")
                self.assertGreater(style[0], .15)
                self.assertNotEqual(style[1], "none")
                self.assertEqual(style[2], "none")
            for size in ({"width":960,"height":600},{"width":640,"height":460}):
                page.set_viewport_size(size)
                edges=page.locator(".lum-window-beat > span").evaluate_all("""items=>items.map(e=>{
                  const r=e.getBoundingClientRect(),s=getComputedStyle(e);
                  return [e.dataset.edge,r.left,r.top,r.right,r.bottom,s.pointerEvents,s.backgroundImage];
                })""")
                self.assertEqual(len(edges),4)
                for side,left,top,right,bottom,hit,gradient in edges:
                    self.assertEqual(hit,"none")
                    self.assertIn("linear-gradient",gradient)
                    if side in ("top","bottom"):
                        self.assertEqual((left,right),(0,size["width"]))
                        self.assertEqual(top if side=="top" else bottom,0 if side=="top" else size["height"])
                    else:
                        self.assertEqual((top,bottom),(0,size["height"]))
                        self.assertEqual(left if side=="left" else right,0 if side=="left" else size["width"])
            peak = .00002
            page.wait_for_function(steady + " === 0")
            page.emulate_media(reduced_motion="reduce")
            page.locator("#gentle-pulse-row").wait_for(state="visible")
            self.assertFalse(page.locator("#gentle-pulse").is_checked())
            count = len(reads)
            page.wait_for_timeout(260)
            self.assertEqual(len(reads), count)
            peak = .0036
            page.locator("#gentle-pulse").check()
            page.wait_for_function("getComputedStyle(document.querySelector('.spotify-web-nav'),'::before').opacity > 0.2")
            page.wait_for_function("getComputedStyle(document.querySelector('.lum-window-beat > span')).opacity > 0.2")
            self.assertEqual(page.locator(".spotify-web-nav").evaluate("e=>getComputedStyle(e,'::before').transform"), "none")
            self.assertEqual(page.locator(".lum-pulse-layer").evaluate("e=>getComputedStyle(e).display"),"none")
            page.locator("#gentle-pulse").uncheck()
            page.wait_for_function(steady + " === 0")
            page.emulate_media(reduced_motion="no-preference")
            page.evaluate("LumGlobalPulse.bind({state:'ready', playing:false, title:'Quiet song'})")
            count = len(reads)
            page.wait_for_timeout(260)
            self.assertEqual(len(reads), count)

    def test_wrist_reacts_to_spotify_and_suspends_when_closed(self):
        peak, reads, enabled = 0, [], True
        with sync_playwright() as pw, pw.chromium.launch() as browser:
            page = browser.new_page()

            def serve(route):
                request = route.request
                url = urlsplit(request.url)
                if request.url.startswith(WRIST):
                    return route.fulfill(content_type="text/html", body=f"""
                        <iframe src="{ORIGIN}/?view=wrist-pulse"></iframe>
                        <script>const display = show => frames[0].postMessage(
                            {{type:'lummix-pulse-display',show,accent:'#b188d2'}},'{ORIGIN}');
                        onmessage = e => {{if(e.data?.type==='lummix-pulse-ready') display(true);}};</script>""")
                if request.url.startswith(ORIGIN):
                    file = STUDIO / (unquote(url.path).lstrip("/") or "index.html")
                    return route.fulfill(path=file, content_type=mimetypes.guess_type(file.name)[0])
                self.assertTrue(request.url.startswith(MEDIA))
                headers = {"Access-Control-Allow-Origin": ORIGIN, "Access-Control-Allow-Headers": "X-Lum-Mix-Token"}
                if request.method == "OPTIONS":
                    return route.fulfill(status=204, headers=headers)
                self.assertEqual(request.method, "GET")
                if url.path == "/mix/preferences":
                    body = {"settings": {"globalPulse": enabled}, "spotifyWebPlaying": True, "token": "local-test"}
                else:
                    self.assertEqual(url.path, "/mix/web-peak")
                    self.assertEqual(request.headers.get("x-lum-mix-token"), "local-test")
                    reads.append(peak)
                    body = {"state": "ready", "peak": peak}
                route.fulfill(json=body, headers=headers)

            page.route("**/*", serve)
            page.goto(WRIST)
            surface = page.frame(url=ORIGIN + "/?view=wrist-pulse")
            self.assertIsNotNone(surface)
            layer = surface.locator(".lum-pulse-layer")
            layer.wait_for(state="attached")
            peak = .8
            surface.wait_for_function("Number(document.querySelector('.lum-pulse-layer').style.opacity) > .75")
            peak = 0
            surface.wait_for_function("getComputedStyle(document.querySelector('.lum-pulse-layer')).opacity === '0'")
            self.assertIn(.8, reads)
            page.evaluate("display(false)")
            page.wait_for_timeout(200)
            count = len(reads)
            peak = .9
            page.wait_for_timeout(330)
            self.assertEqual(len(reads), count)
            page.evaluate("display(true)")
            surface.wait_for_function("Number(document.querySelector('.lum-pulse-layer').style.opacity) > .75")
            page.emulate_media(reduced_motion="reduce")
            surface.wait_for_function("getComputedStyle(document.querySelector('.lum-pulse-layer')).display === 'none'")
            enabled = False
            with page.expect_response(lambda response: response.url.endswith("/mix/preferences")):
                page.emulate_media(reduced_motion="no-preference")
            count = len(reads)
            page.wait_for_timeout(300)
            self.assertEqual(len(reads), count)
            self.assertEqual(layer.evaluate("e => e.style.opacity"), "0")
