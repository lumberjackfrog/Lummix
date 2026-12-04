"""The embedded Spotify session and its outgoing VRChat mix have independent controls."""
from playwright.sync_api import expect

from spotify_web_fixture import WebServices, WebStudioCase, host_message
from test_studio import choose_settings_category


class SpotifyPlayerTests(WebStudioCase):
    def test_music_and_mic_mutes_change_only_their_own_outgoing_channel(self):
        services = WebServices()
        services.preferences["spotifyWebBroadcast"] = True
        services.auto_mix = True
        services.saved_mic = "desk"
        with self.launch(services) as (page, frame):
            page.wait_for_function("nativeCommands.includes('spotify-web:broadcast:on')")
            frame.get_by_role("button", name="Now playing", exact=True).click()
            host_message(page, type="spotify-web-media", state="ready", title="Music fixture", playing=True)
            expect(frame.get_by_role("button", name="Pause", exact=True)).to_be_enabled()
            for control, key in (("#personal-volume", "musicMuted"), ("#mic-mute", "micMuted")):
                control = frame.locator(control)
                expect(control).to_be_enabled()
                with page.expect_response(lambda res: res.url.endswith("/mix/gains") and res.request.method == "POST"):
                    control.click()
                expect(control).to_have_attribute("aria-pressed", "true")
                self.assertEqual([body for path, body in services.commands if path == "/mix/gains"][-1], {key: True})
            self.assertEqual(services.gains, {"micGain": 102, "musicGain": 157, "micMuted": True, "musicMuted": True})
            expect(frame.locator("#web-listening-state")).to_have_text("Playing")
            self.assertFalse(any(c.startswith("spotify-web:transport:") for c in page.evaluate("nativeCommands")))
            self.assertEqual(services.retired_requests, [])

    def test_privacy_requires_a_saved_opt_in_and_can_be_switched_off(self):
        services = WebServices()
        with self.launch(services) as (page, frame):
            expect(frame.locator("#player-music-state")).to_have_text("Microphone only")
            self.assertTrue(frame.locator("#music").evaluate("input => input.closest('.strip-content').inert"))
            frame.locator("#web-mix-settings").press("Enter")
            switch = frame.get_by_role("switch", name="Send web music to VRChat")
            expect(switch).to_be_focused()
            expect(switch).not_to_be_checked()
            with page.expect_response(lambda res: res.url.endswith("/mix/preferences") and res.request.method == "POST"
                                      and res.request.post_data_json["settings"].get("spotifyWebBroadcast") is True):
                switch.check()
            page.wait_for_function("nativeCommands.includes('spotify-web:broadcast:on')")
            frame.get_by_role("button", name="Close settings").click()
            self.assertFalse(frame.locator("#music").evaluate("input => input.closest('.strip-content').inert"))
        with self.launch(services, width=390) as (page, frame):
            page.wait_for_function("nativeCommands.includes('spotify-web:broadcast:on')")
            frame.locator("#settings").click()
            panel = choose_settings_category(frame, "Audio routing")
            switch = panel.get_by_role("switch", name="Send web music to VRChat")
            expect(switch).to_be_checked()
            with page.expect_response(lambda res: res.url.endswith("/mix/preferences") and res.request.method == "POST"
                                      and res.request.post_data_json["settings"].get("spotifyWebBroadcast") is False):
                switch.uncheck()
            frame.get_by_role("button", name="Close settings").click()
            expect(frame.locator("#player-music-state")).to_have_text("Microphone only")
            self.assertTrue(frame.locator("#music").evaluate("input => input.closest('.strip-content').inert"))
            self.assertEqual(services.retired_requests, [])

    def test_transport_obeys_per_track_capabilities_and_shows_native_stop_result(self):
        with self.launch(WebServices()) as (page, frame):
            frame.get_by_role("button", name="Now playing", exact=True).click()
            group = frame.get_by_role("group", name="Spotify playback")
            expect(group).to_be_hidden()
            host_message(page, type="spotify-web-media", state="ready", title="Live programme",
                         playing=True, canPrevious=False, canNext=False, canStop=True, canToggle=True)
            expect(group.get_by_role("button", name="Previous track")).to_be_disabled()
            expect(group.get_by_role("button", name="Next track")).to_be_disabled()
            stop = group.get_by_role("button", name="Stop", exact=True)
            stop.press("Space")
            expect(stop).to_have_attribute("aria-busy", "true")
            host_message(page, type="spotify-web-control", action="stop", ok=False, paused=True)
            expect(stop).not_to_have_attribute("aria-busy", "true")
            expect(frame.locator("#web-transport-feedback")).to_contain_text("did not confirm a rewind")
            host_message(page, type="spotify-web-media", state="ready", title="Next programme",
                         playing=False, canStop=False)
            expect(frame.locator("#web-transport-feedback")).to_be_empty()
            expect(stop).to_be_disabled()
            expect(group.get_by_role("button", name="Play", exact=True)).to_be_enabled()
            self.assertFalse(frame.locator("body").evaluate("() => window.LumSpotifySource.transport('stop')"))
            host_message(page, type="spotify-web-media", state="unavailable")
            expect(group).to_be_hidden()
            self.assertEqual([c for c in page.evaluate("nativeCommands") if c.startswith("spotify-web:transport:")],
                             ["spotify-web:transport:stop"])
