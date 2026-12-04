"""Exercise the installed wrist add-on with isolated Web media and a different native session."""
import os
from pathlib import Path
import unittest
from urllib.parse import parse_qs, urlsplit

from playwright.sync_api import expect, sync_playwright


WINDOWS = Path(__file__).resolve().parents[2] / "windows"
WRIST = "http://localhost:43001"
PANEL = "http://127.0.0.1:41839"
# A real, two-pixel grayscale JPEG; public CDN decoding has its own native test.
COVER = ("data:image/jpeg;base64,/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8U"
         "HRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAACAAIBAREA/8QAFAABAAAAAAAAAAAA"
         "AAAAAAAABv/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8ADv/Z")
PROOF = "a" * 43
LAYOUTS = ("/_UI/Default/Wrist.html", "/UserInterface/Default/Toolbars/Wrist.html")
FIXTURE = """<!doctype html><meta charset="utf-8"><style>
.wrist-container,.rounded-background{position:relative;width:500px;height:270px}
.wrist-container{margin-left:145px}
.background-image-container{position:absolute;inset:0;pointer-events:none}.media-widget{position:absolute;bottom:0;width:480px;height:60px}
.media-widget-controls{position:absolute;right:0;top:0;width:150px}button{width:35px;height:30px}
.toolbar{position:relative;z-index:1;height:35px}.performance-background{opacity:0;pointer-events:none}
@keyframes hide-media-player{to{opacity:0}}@keyframes show-media-player{to{opacity:1}}
</style><main id="uiContainer"><div class="toolbar"><button id="music">♪</button><button id="graph">▥</button></div>
<div class="wrist-container"><div class="rounded-background"><div class="background-image-container"><img class="background-image"></div>
<div class="clock-container"></div><div class="media-widget glass-backdrop" style="animation:hide-media-player .01s forwards">
<img class="media-widget-icon"><div class="media-widget-info-container">
<div class="media-widget-track">Windows track</div><div class="media-widget-artist">Native artist</div></div>
<div class="media-widget-controls"><button><i class="bi-skip-start-fill"></i></button>
<button><i class="bi-play-fill"></i></button><button><i class="bi-skip-end-fill"></i></button></div></div></div></div>
<div class="performance-background"></div></main>
<script>
const drawer=document.querySelector('.media-widget');
window.originals=[...drawer.querySelectorAll('button')];
window.nativeClicks=[];
originals.forEach((button,i)=>button.addEventListener('click',()=>nativeClicks.push(i)));
music.addEventListener('click',()=>{
  drawer.style.animationName=drawer.style.animationName==='show-media-player'?'hide-media-player':'show-media-player';
});
graph.addEventListener('click',()=>graph.dataset.selected=String(graph.dataset.selected!=='true'));
</script>
"""


class WristWebMedia(unittest.TestCase):
    def test_native_buttons_and_tab_ownership_on_both_layouts(self):
        for path in LAYOUTS:
            with self.subTest(path=path):
                self.exercise(path, PROOF)

    def test_unrecognized_embed_receives_no_media_or_controls(self):
        self.exercise(LAYOUTS[0], "b" * 43)

    def exercise(self, path, key):
        value = dict(revision=1, colorRevision=0, appearance=None, playerVolume=41, volumeRevision=7, media=dict(state="ready",
                     title="<First & Song>", artist="Web artist", album="An album", playing=True,
                     artwork=COVER, canPrevious=True, canNext=True, canToggle=True))
        reads, actions, grants, errors = [], [], [], []

        def route_request(route):
            url = urlsplit(route.request.url)
            if route.request.url == WRIST + path:
                return route.fulfill(content_type="text/html", body=FIXTURE +
                                     f'<script data-lummix-wrist="{key}">' +
                                     (WINDOWS / "xsoverlay-live.js").read_text(encoding="utf-8") + '</script>')
            if route.request.url.startswith(PANEL) and url.path == "/web-player":
                return route.fulfill(content_type="text/html; charset=utf-8", body=(WINDOWS / "xsoverlay-web-media.html").read_bytes())
            if route.request.url==PANEL+"/wrist":
                return route.fulfill(content_type="text/html; charset=utf-8",body=(WINDOWS/"xsoverlay-panel.html").read_bytes())
            if url.netloc=="127.0.0.1:41839" and url.path in ("/controls-bridge.js","/controls.wasm"):
                return route.fulfill(content_type="application/wasm" if url.path.endswith("wasm") else "text/javascript",
                                     body=(WINDOWS.parent/"studio"/url.path[1:]).read_bytes())
            if route.request.url==PANEL+"/controls" and route.request.method=="GET":
                return route.fulfill(json={"micMuted":False,"musicMuted":False,"musicGain":157})
            if route.request.url == PANEL+"/controls?web-transport=1":
                self.assertEqual(route.request.headers.get("x-lummix-panel"), "1")
                grants.append(route.request.headers.get("x-lummix-wrist-proof") == PROOF)
                return route.fulfill(status=200 if grants[-1] else 403, json={"token":"isolated","installedWrist":grants[-1]})
            if route.request.url.startswith(PANEL) and url.path == "/web-media":
                self.assertEqual(route.request.headers.get("x-lummix-panel"), "1")
                reads.append(url.query)
                query = parse_qs(url.query)
                same_track = query.get("since") == [str(value["revision"])]
                if same_track and query.get("palette") == [str(value["colorRevision"])] and query.get("volume")==[str(value["volumeRevision"])]:
                    return route.fulfill(status=204)
                return route.fulfill(json={k:v for k,v in value.items() if k!="media" or not same_track})
            if route.request.url == PANEL+"/controls" and route.request.method=="POST":
                self.assertEqual(route.request.headers.get("x-lummix-web-transport"), "isolated")
                actions.append(route.request.post_data_json)
                return route.fulfill(status=202, json={"queued":True})
            return route.abort()

        with sync_playwright() as driver, driver.chromium.launch(
            executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM")
        ) as browser, browser.new_context(service_workers="block") as context:
            context.route("**/*", route_request)
            page=context.new_page()
            page.on("pageerror", lambda error: errors.append(str(error)))
            with page.expect_response(lambda res: "/controls?web-transport=1" in res.url):
                page.goto(WRIST+path)
            drawer=page.locator(".media-widget")
            title=drawer.locator(".media-widget-track")
            buttons=drawer.locator(".media-widget-controls button")
            wrist=page.locator(".wrist-container")
            expect(title).to_have_text("Windows track")
            expect(buttons).to_have_count(3)
            expect(drawer.locator("iframe,svg")).to_have_count(0)
            overlay = page.locator("#lummix-web-bridge")
            self.assertEqual(overlay.bounding_box()["width"],0)
            page.locator("#music").click()
            if key != PROOF:
                page.wait_for_timeout(250)
                expect(title).to_have_text("Windows track")
                self.assertEqual((reads,actions,grants),([],[],[False]))
                return
            expect(title).to_have_text("<First & Song>")
            expect(drawer.locator(".media-widget-artist")).to_have_text("Web artist - An album")
            expect(drawer.locator(".media-widget-icon")).to_have_attribute("src",COVER)
            expect(wrist).to_have_attribute("data-lummix-web-tint","")
            expect(buttons.nth(1).locator(".bi-pause-fill")).to_have_count(1)
            self.assertTrue(page.evaluate("originals.every((b,i)=>b===drawer.querySelectorAll('button')[i])"))
            for i, action in enumerate(("previous", "toggle", "next")):
                expected = {"webTransport": action, "revision": 1}
                with page.expect_response(lambda res: res.url == PANEL + "/controls"
                                          and res.request.method == "POST"
                                          and res.request.post_data_json == expected) as control:
                    buttons.nth(i).click()
                self.assertEqual(control.value.status, 202)
                control.value.finished()
            self.assertEqual(actions,[dict(webTransport=a,revision=1) for a in ("previous","toggle","next")])
            panel=page.frame_locator("#lummix-live-wrist")
            slider=panel.get_by_role("slider",name="Spotify Web volume")
            expect(slider).to_have_attribute("aria-valuenow","41")
            with page.expect_response(lambda res:res.url==PANEL+"/controls" and res.request.method=="POST"):
                slider.press("End")
            self.assertEqual(actions[-1],{"playerVolume":100,"volumeRevision":7})
            expect(panel.locator("output")).to_have_text("41%")
            value.update(playerVolume=76,playerVolumeStep=10,volumeRevision=8)
            expect(panel.locator("output")).to_have_text("76%")
            expect(panel.locator("#volume-help")).to_contain_text("10 percentage points")
            with page.expect_response(lambda res:res.url==PANEL+"/controls" and res.request.method=="POST"):
                slider.press("ArrowDown")
            self.assertEqual(actions[-1],{"playerVolume":70,"volumeRevision":8})
            expect(panel.locator("output")).to_have_text("76%")
            buttons.nth(1).evaluate("(b)=>b.click()")
            self.assertEqual(page.evaluate("nativeClicks"),[])
            title.evaluate("(el)=>el.textContent='Newer Windows song'")
            expect(title).to_have_text("<First & Song>")
            page.locator("#music").click()
            expect(title).to_have_text("Newer Windows song")
            self.assertFalse(wrist.evaluate("(e)=>e.hasAttribute('data-lummix-web-tint')"))
            page.locator("#graph").click()
            expect(page.locator("#graph")).to_have_attribute("data-selected","true")
            page.locator("#music").click()
            expect(title).to_have_text("<First & Song>")
            value["media"]["playing"]=False
            value["revision"]+=1
            expect(buttons.nth(1).locator(".bi-play-fill")).to_have_count(1)
            value.update(colorRevision=1,appearance=dict(surface="#633414",text="#ffffff",accent="#ffcd88",rail="#332211"))
            expect(wrist).to_have_css("--lummix-web-surface","#633414")
            expect(wrist).to_have_css("--lummix-web-accent","#ffcd88")
            value["media"].update(title="Second",artwork="",canNext=False)
            value["revision"]+=1
            expect(title).to_have_text("Second")
            expect(drawer.locator(".media-widget-icon")).to_be_hidden()
            expect(buttons.nth(2)).to_be_disabled()
            value["media"]=None
            value["revision"]+=1
            expect(title).to_have_text("Newer Windows song")
            expect(drawer.locator(".media-widget-artist")).to_have_text("Native artist")
            expect(buttons.nth(2)).to_be_enabled()
            expect(slider).to_have_attribute("aria-valuenow","76")
            value.update(playerVolume=None,volumeRevision=9)
            expect(slider).to_have_attribute("aria-disabled","true")
            buttons.nth(2).click()
            self.assertEqual(page.evaluate("nativeClicks"),[2])
            self.assertTrue(page.evaluate("originals.every((b,i)=>b===drawer.querySelectorAll('button')[i])"))
            self.assertEqual(errors,[])


if __name__ == "__main__":
    unittest.main()
