"""The real Studio lays out and parks the official library through the trusted native bridge."""
from playwright.sync_api import expect

from spotify_web_fixture import WebServices, WebStudioCase, host_message, last_placement
from test_studio import DESKTOP, ORIGIN


class SpotifyLibraryTests(WebStudioCase):
    def assert_projection(self, page, frame):
        last_placement(page, "show:")
        command = page.evaluate("window.nativeCommands.filter(c => c.startsWith('spotify-web:show:')).at(-1)")
        bounds, clip = command.rsplit(":", 1)[1].split(";")
        left, top, width, height = map(int, bounds.split(","))
        rx, ry, cut_left, cut_right, cut_bottom = map(int, clip.split(","))
        self.assertTrue(0 <= left < left + width <= 10000 and 0 <= top < top + height <= 10000)
        viewport = page.viewport_size
        body=frame.locator(".lum-viz-body")
        css_radius,local_width,local_height=body.evaluate("e=>[parseFloat(getComputedStyle(e).borderBottomRightRadius),e.offsetWidth,e.offsetHeight]")
        body_box=body.bounding_box()
        self.assertAlmostEqual(rx*viewport["width"]/10000,css_radius*body_box["width"]/local_width,delta=1)
        self.assertAlmostEqual(ry*viewport["height"]/10000,css_radius*body_box["height"]/local_height,delta=1)
        self.assertTrue(0 <= cut_left <= rx and 0 <= cut_right <= rx and 0 <= cut_bottom <= ry)
        box = [left * viewport["width"] / 10000, top * viewport["height"] / 10000,
               width * viewport["width"] / 10000, height * viewport["height"] / 10000]
        slot = frame.locator("#spotify-web-slot").bounding_box()
        for measured, name in zip(box, ("x", "y", "width", "height")):
            self.assertAlmostEqual(measured, slot[name], delta=2, msg=name)
        self.assertGreater(box[2], 200)
        self.assertGreater(box[3], 150)
        for selector in ("#music", "#mic", ".spotify-web-nav"):
            other = frame.locator(selector).bounding_box()
            self.assertTrue(box[0] + box[2] <= other["x"] + 1 or other["x"] + other["width"] <= box[0] + 1
                            or box[1] + box[3] <= other["y"] + 1 or other["y"] + other["height"] <= box[1] + 1,
                            selector)

    def test_library_history_uses_only_native_events_and_commands(self):
        for width in (390, 1450):
            with self.subTest(width=width), self.launch(WebServices(), width) as (page, frame):
                self.assert_projection(page, frame)
                host_message(page, type="spotify-web", state="loading")
                status = frame.locator("#spotify-web-status")
                expect(status).to_have_text("Loading Spotify…")
                back = frame.get_by_role("button", name="Go back")
                forward = frame.get_by_role("button", name="Go forward")
                frame.locator("body").evaluate("""() => window.dispatchEvent(new MessageEvent('message', {data:{
                    type:'spotify-web', state:'ready', canBack:true, canForward:true}}))""")
                page.evaluate("postMessage({type:'spotify-web', state:'ready', canBack:true}, location.origin)")
                expect(status).to_have_text("Loading Spotify…")
                expect(back).to_be_disabled()
                expect(forward).to_be_disabled()
                host_message(page, type="spotify-web", state="ready", canBack=True)
                expect(status).to_be_empty()
                expect(forward).to_be_disabled()
                back.click()
                host_message(page, type="spotify-web", state="blocked", canForward=True)
                expect(status).to_contain_text("Choose email on Spotify")
                expect(back).to_be_disabled()
                frame.get_by_role("button", name="Retry", exact=True).click()
                forward.click()
                host_message(page, type="spotify-web", state="error")
                expect(status).to_contain_text("couldn’t load")
                host_message(page, type="spotify-web", state="ready")
                expect(frame.get_by_role("button", name="Reload", exact=True)).to_be_visible()
                history = {"spotify-web:back", "spotify-web:reload", "spotify-web:forward"}
                self.assertEqual([c for c in page.evaluate("window.nativeCommands") if c in history],
                                 ["spotify-web:back", "spotify-web:reload", "spotify-web:forward"])

    def test_settings_and_now_playing_park_the_same_session_until_the_mixer_unloads(self):
        services = WebServices()
        with self.launch(services) as (page, frame):
            self.assert_projection(page, frame)
            frame.get_by_role("button", name="Now playing", exact=True).click()
            last_placement(page, "park")
            host_message(page, type="spotify-web-media", state="ready", title="Still playing", artist="Library fixture",
                         playing=True)
            expect(frame.locator("#web-listening-title")).to_have_text("Still playing")
            frame.locator("#settings").click()
            frame.get_by_role("button", name="Close settings").click()
            expect(frame.locator("#web-listening-title")).to_have_text("Still playing")
            frame.get_by_role("button", name="Browse Spotify library").press("Enter")
            expect(frame.get_by_role("button", name="Library", exact=True)).to_be_focused()
            self.assert_projection(page, frame)
            frame.locator("#settings").click()
            last_placement(page, "park")
            frame.get_by_role("button", name="Close settings").click()
            self.assert_projection(page, frame)
            self.assertNotIn("spotify-web:close", page.evaluate("window.nativeCommands"))
            self.assertEqual(services.retired_requests, [])
            page.reload()
            last_placement(page, "show:")
            self.assertEqual(page.evaluate("sessionStorage.getItem('fixture-closed-player')"), "yes")

    def test_projection_tracks_a_scaled_offset_frame_and_offscreen_scroll(self):
        with self.launch(WebServices()) as (page, frame):
            self.assert_projection(page, frame)
            first = page.evaluate("window.nativeCommands.filter(c => c.startsWith('spotify-web:show:')).at(-1)")
            page.evaluate("""() => {
              const frame=document.querySelector('#canvas');
              Object.assign(frame.style, {position:'absolute', left:'45px', top:'24px', width:'1150px',
                height:'875px', transformOrigin:'0 0', transform:'scale(.8)', border:'2px solid'});
              dispatchEvent(new Event('resize'));
            }""")
            page.wait_for_function("first => window.nativeCommands.filter(c => c.startsWith('spotify-web:show:')).at(-1) !== first",
                                   arg=first)
            self.assert_projection(page, frame)
            frame.locator("body").evaluate("b => {b.style.minHeight='4000px'; scrollTo(0,3000)}")
            last_placement(page, "park")
            frame.locator("body").evaluate("() => scrollTo(0,0)")
            self.assert_projection(page, frame)

    def test_only_the_installed_mixer_origin_and_shell_can_open_the_guest(self):
        for url, native in ((ORIGIN + DESKTOP, False), (ORIGIN + "/?view=desktop", True),
                            (ORIGIN + "/other.html?view=desktop&app=1", True),
                            ("http://localhost:41835" + DESKTOP, True)):
            with self.subTest(url=url, native=native), self.launch(WebServices(), native=native, url=url) as (page, frame):
                link = frame.get_by_role("link", name="Open Spotify Web Player")
                expect(link).to_be_visible()
                expect(link).to_have_attribute("href", "https://open.spotify.com/collection/tracks")
                expect(link).to_have_attribute("rel", "noopener noreferrer")
                expect(frame.locator(".spotify-web-nav")).to_be_hidden()
                expect(frame.locator("#spotify-web-sleep-setting")).to_be_hidden()
                if native:
                    host_message(page, type="spotify-web-media", state="ready", title="Untrusted")
                    self.assertEqual(frame.locator("body").evaluate("() => window.LumSpotifySource.webMedia.title"), "")
                    self.assertFalse(any(c.startswith("spotify-web:") for c in page.evaluate("nativeCommands")))
        services = WebServices()
        with self.launch(services, url=ORIGIN + "/?view=wrist&app=1") as (page, frame):
            expect(frame.locator("#wrist-preview")).to_be_visible()
            expect(frame.locator("#native-wrist")).to_have_attribute("src", "http://127.0.0.1:41836/preview")
            self.assertFalse(any(c.startswith("spotify-web:") for c in page.evaluate("nativeCommands")))
            self.assertEqual(services.retired_requests, [])
