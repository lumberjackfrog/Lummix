"""Verify the native web player's album presentation in the shipped Studio UI."""
import base64
from contextlib import contextmanager
import os
import unittest
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright

from test_studio import DESKTOP, DESKTOP_BRIDGE, LocalServices, ORIGIN, TOKEN, choose_settings_category


class AlbumServices(LocalServices):
    def __init__(self):
        super().__init__()
        self.preferences.update(followTheme=True, spotifyWebBroadcast=False)
        self.palettes = []
        self.cancel_first_install = False

    def intercept(self, route):
        request = route.request
        url = urlsplit(request.url)
        if url.netloc == "127.0.0.1:41839" and url.path == "/appearance" and request.method == "POST":
            self.palettes.append(request.post_data_json)
            return route.fulfill(status=200, json={}, headers={"Access-Control-Allow-Origin": ORIGIN})
        if self.cancel_first_install and url.netloc == "127.0.0.1:41836" and url.path == "/setup-cable" and request.method == "POST":
            assert request.headers.get("x-lum-setup-token") == TOKEN
            self.cable_installs += 1
            self.cable_state = "cancelled" if self.cable_installs == 1 else "ready"
            return route.fulfill(json=dict(state=self.cable_state,ready=self.cable_state=="ready",
                captureName=self.capture_name),headers={"Access-Control-Allow-Origin": ORIGIN})
        return super().intercept(route)


def cover_jpeg(page, color):
    return page.evaluate("""color => {
        const canvas=document.createElement('canvas');canvas.width=canvas.height=18;
        const paint=canvas.getContext('2d');paint.fillStyle=color;paint.fillRect(0,0,18,18);
        return canvas.toDataURL('image/jpeg');
    }""", color)


def media(page, **values):
    payload = dict(type="spotify-web-media", state="ready", title="Evening light",
                   artist="Test artist", album="Color study", playing=True, artwork="")
    page.evaluate("data => chrome.webview.dispatchEvent(new MessageEvent('message',{data}))", payload | values)


class WebArtTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.pw = sync_playwright().start()
        cls.browser = cls.pw.chromium.launch(executable_path=os.environ.get("LUMMIX_TEST_CHROMIUM"))

    @classmethod
    def tearDownClass(cls):
        cls.browser.close()
        cls.pw.stop()

    @contextmanager
    def studio(self, services, width=1440):
        with self.browser.new_context(service_workers="block",viewport={"width":width,"height":870}) as context:
            context.add_init_script(DESKTOP_BRIDGE + """
              window.WebSocket=class extends EventTarget {close(){} send(){}};
              window.albumTints=[];window.albumSamples=0;
              document.addEventListener('lum-web-album-theme',event=>albumTints.push(event.detail));
              const draw=CanvasRenderingContext2D.prototype.drawImage;
              CanvasRenderingContext2D.prototype.drawImage=function(image,...args){
                if(image.id==='web-listening-art' && this.canvas.width===24)albumSamples++;
                return draw.call(this,image,...args);
              };""")
            context.route("**/*",services.intercept)
            page=context.new_page()
            page.goto(ORIGIN+DESKTOP)
            mixer=page.frame_locator("#canvas")
            expect(mixer.locator("#spotify-web-library")).to_be_visible()
            yield page,mixer

    def test_keyboard_album_view_and_narrow_layout(self):
        for width in (1440,390,320):
            with self.subTest(width=width), self.studio(AlbumServices(),width) as (page,mixer):
                self.assertEqual(mixer.locator("#spotify-source,#settings-spotify-source,.spotify-source-bar").count(),0)
                expect(mixer.locator("#set-up-lummix")).to_be_hidden()
                library=mixer.get_by_role("button",name="Library",exact=True)
                now=mixer.get_by_role("button",name="Now playing",exact=True)
                library.focus()
                page.keyboard.press("Tab")
                expect(now).to_be_focused()
                page.keyboard.press("Space")
                expect(now).to_have_attribute("aria-pressed","true")
                expect(mixer.locator("#spotify-web-slot")).to_be_hidden()
                media(page,title="夜の光 🎧",artist="Artist & friends",artwork=cover_jpeg(page,"#a957b8"))
                expect(mixer.locator("#web-listening-art")).to_be_visible()
                expect(mixer.locator("#web-listening-title")).to_have_text("夜の光 🎧")
                expect(mixer.locator("#web-listening-artist")).to_have_text("Artist & friends")
                expect(mixer.locator("#web-listening-album")).to_have_text("Color study")
                album=mixer.get_by_role("button",name="Browse Spotify library")
                surface=mixer.locator("#spotify-web-listening").bounding_box()
                sleeve=album.bounding_box()
                self.assertAlmostEqual(sleeve["width"],sleeve["height"],delta=1)
                self.assertGreater(sleeve["width"],90)
                for item in (album,mixer.locator("#web-listening-title"),mixer.locator("#web-transport")):
                    box=item.bounding_box()
                    self.assertGreaterEqual(box["x"],surface["x"]-1)
                    self.assertLessEqual(box["x"]+box["width"],surface["x"]+surface["width"]+1)
                    self.assertLessEqual(box["y"]+box["height"],surface["y"]+surface["height"]+1)
                page.keyboard.press("Tab")
                expect(album).to_be_focused()
                page.keyboard.press("Enter")
                expect(library).to_be_focused()
                expect(mixer.locator("#spotify-web-slot")).to_be_visible()

    def test_album_colors_follow_cover_with_manual_and_custom_opt_out(self):
        services=AlbumServices()
        with self.studio(services) as (page,mixer):
            body=mixer.locator("body")
            root=mixer.locator("html")
            red=cover_jpeg(page,"#e03c46")
            blue=cover_jpeg(page,"#236ed7")
            media(page,artwork=red)
            expect(root).to_have_attribute("data-theme-origin","xs-album")
            first=body.evaluate("()=>albumTints.at(-1)")
            self.assertEqual(first["accent"],body.evaluate("()=>getComputedStyle(document.documentElement).getPropertyValue('--lum-control-accent')"))
            count=body.evaluate("()=>[albumTints.length,albumSamples]")
            for playing in (False,True,False):
                media(page,artwork=red,playing=playing)
            self.assertEqual(body.evaluate("()=>[albumTints.length,albumSamples]"),count)
            with page.expect_response(lambda response:response.url.endswith("/appearance") and response.request.method=="POST"):
                media(page,artwork=blue,title="Blue light")
            second=body.evaluate("()=>albumTints.at(-1)")
            self.assertNotEqual(second["panel"],first["panel"])
            self.assertNotEqual(second["accent"],first["accent"])
            self.assertEqual(second["accent"],services.palettes[-1]["accent"])
            self.assertEqual(body.evaluate("()=>albumSamples"),2)

            mixer.locator("#settings").click()
            settings=choose_settings_category(mixer,"Appearance")
            tint=settings.locator("#spotify-web-tint")
            tint.uncheck()
            self.assertIsNone(body.evaluate("()=>albumTints.at(-1)"))
            self.assertEqual(body.evaluate("()=>localStorage.getItem('lum-pref-spotify-web-tint')"),"false")
            expect(root).to_have_attribute("data-theme-origin","xs-album")
            tint.check()
            self.assertEqual(body.evaluate("()=>albumTints.at(-1)"),second)
            settings.locator("#follow-theme").uncheck()
            expect(root).to_have_attribute("data-theme-origin","manual")
            expect(tint).to_be_hidden()
            self.assertIsNone(body.evaluate("()=>albumTints.at(-1)"))
            settings.locator("#follow-theme").check()
            expect(root).to_have_attribute("data-theme-origin","xs-album")
            settings.locator("#idle-style").select_option("custom")
            settings.locator("#idle-image").set_input_files(dict(name="fixture.jpg",mimeType="image/jpeg",
                buffer=base64.b64decode(red.split(",")[1])))
            expect(root).to_have_attribute("data-background","custom")
            self.assertIsNone(body.evaluate("()=>albumTints.at(-1)"))
            settings.locator("#idle-style").select_option("album")
            expect(root).to_have_attribute("data-theme-origin","xs-album")
            media(page,state="unavailable")
            expect(mixer.locator("#web-listening-art")).to_be_hidden()
            self.assertIsNone(body.evaluate("()=>albumTints.at(-1)"))
            media(page,artwork="data:image/jpeg;base64,AAAA",playing=False)
            self.assertIsNone(body.evaluate("()=>albumTints.at(-1)"))

    def test_new_track_holds_its_predecessors_palette_until_a_cover_decodes(self):
        services=AlbumServices()
        with self.studio(services) as (page,mixer):
            mixer.locator("#spotify-web-listen").click()
            body=mixer.locator("body")
            root=mixer.locator("html")
            red=cover_jpeg(page,"#de3140")
            blue=cover_jpeg(page,"#2759c7")
            def surfaces():
                return body.evaluate("""() => ['.studio-header','.spotify-web-nav','.channel','.web-art-backdrop'].map(key => {
                    const style=getComputedStyle(document.querySelector(key));
                    return [style.backgroundColor,style.backgroundImage];
                })""")
            media(page,title="First track",artwork=red)
            expect(root).to_have_attribute("data-theme-origin","xs-album")
            first=body.evaluate("() => albumTints.at(-1)")
            first_surfaces=surfaces()
            body.evaluate("() => albumTints.length=0")

            media(page,title="Second track",artwork="")
            expect(mixer.locator("#web-listening-title")).to_have_text("Second track")
            expect(mixer.locator("#web-listening-art")).to_be_hidden()
            media(page,title="Second track",playing=False)
            self.assertEqual(surfaces(),first_surfaces)
            self.assertEqual(body.evaluate("() => albumTints"),[])
            self.assertEqual(body.evaluate("() => albumSamples"),1)
            media(page,title="Second track",artwork=blue)
            expect(mixer.locator("#web-listening-art")).to_be_visible()
            second=body.evaluate("() => albumTints.at(-1)")
            self.assertIsNotNone(second)
            self.assertNotEqual(second["panel"],first["panel"])
            self.assertEqual(body.evaluate("() => albumTints"),[second])
            self.assertNotEqual(surfaces(),first_surfaces)
            self.assertEqual(body.evaluate("() => albumSamples"),2)

            media(page,title="Third track")
            mixer.locator("#settings").click()
            settings=choose_settings_category(mixer,"Appearance")
            settings.locator("#follow-theme").uncheck()
            expect(root).to_have_attribute("data-theme-origin","manual")
            self.assertIsNone(body.evaluate("() => albumTints.at(-1)"))
            settings.locator("#follow-theme").check()
            expect(root).to_have_attribute("data-theme-origin","xs-album")
            media(page,state="unavailable")
            expect(root).not_to_have_attribute("data-theme-origin","xs-album")
            self.assertIsNone(body.evaluate("() => albumTints.at(-1)"))
            media(page,title="Blank cover after reconnect")
            expect(root).not_to_have_attribute("data-theme-origin","xs-album")
            self.assertIsNone(body.evaluate("() => albumTints.at(-1)"))

    def test_audio_setup_retry_pause_and_resume_inside_settings(self):
        services=AlbumServices()
        services.cable_state="missing"
        services.cancel_first_install=True
        with self.studio(services) as (page,mixer):
            mixer.locator("#settings").click()
            audio=choose_settings_category(mixer,"Audio routing")
            setup=audio.locator("#set-up-lummix")
            expect(setup).to_be_enabled()
            with page.expect_response(lambda r:r.url.endswith("/setup-cable") and r.request.method=="POST"):
                setup.click()
            expect(audio.locator("#settings-device-details")).to_have_attribute("open","")
            retry=audio.locator("#redetect")
            expect(retry).to_have_text("Retry setup")
            with page.expect_response(lambda r:r.url.endswith("/setup-cable") and r.request.method=="POST"):
                retry.click()
            self.assertEqual(services.cable_installs,2)
            expect(audio.locator("#mic-status-title")).to_have_text("VB-CABLE is ready")
            audio.locator("#mic-recording-source").select_option("headset")
            audio.locator("#save-mic-source").click()
            action=audio.locator("#mic-live-action")
            expect(action).to_have_text("Pause mix")
            action.click()
            expect(action).to_have_text("Resume mix")
            action.click()
            expect(action).to_have_text("Pause mix")
            self.assertIs(services.auto_mix,True)
            expect(audio.get_by_role("switch",name="Send web music to VRChat")).not_to_be_checked()
            mixer.get_by_role("button",name="Close settings").click()
            shortcut=mixer.get_by_role("button",name="Open Audio settings to send web music to VRChat")
            shortcut.press("Enter")
            broadcast=audio.get_by_role("switch",name="Send web music to VRChat")
            expect(broadcast).to_be_focused()
            with page.expect_response(lambda r:r.url.endswith("/mix/preferences") and r.request.method=="POST"):
                broadcast.press("Space")
            expect(broadcast).to_be_checked()
            mixer.get_by_role("button",name="Close settings").click()
            expect(shortcut).to_be_hidden()
            self.assertFalse(mixer.locator("#music").evaluate("e=>e.closest('.strip-content').inert"))
