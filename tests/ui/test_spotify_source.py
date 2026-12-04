"""Web-only startup, private defaults and durable player preferences in the shipping Studio."""
from playwright.sync_api import expect

from spotify_web_fixture import WebServices, WebStudioCase, last_placement
from test_studio import choose_settings_category


def web_settings(frame):
    frame.locator("#settings").click()
    return choose_settings_category(frame, "Web player")


def saved(name, value):
    def matches(response):
        return (response.url.endswith("/mix/preferences") and response.request.method == "POST"
                and response.request.post_data_json["settings"].get(name) is value)
    return matches


class SpotifySourceTests(WebStudioCase):
    def test_previous_player_choices_open_the_web_library_with_private_audio(self):
        for old_source in ("desktop", "soloist", "web"):
            with self.subTest(old_source=old_source):
                services = WebServices()
                services.preferences.update(spotifyPlayer=old_source, snap=5)
                init = f"""localStorage.setItem('lum-spotify-player','{old_source}');
                           localStorage.setItem('lum-spotify-player-pending','{old_source}');"""
                with self.launch(services, init=init) as (page, frame):
                    last_placement(page, "show:")
                    expect(frame.locator("html")).to_have_attribute("data-spotify-player", "web")
                    self.assertEqual(frame.locator("#spotify-source,#settings-spotify-source").count(), 0)
                    expect(frame.locator("#player-music-state")).to_have_text("Microphone only")
                    expect(frame.locator("#native-wrist")).to_have_attribute("src", "http://127.0.0.1:41836/preview-theme")
                    page.reload()
                    last_placement(page, "show:")
                    expect(frame.locator("#player-music-state")).to_have_text("Microphone only")
                    wrist_title = frame.locator("#native-wrist").content_frame.locator("title")
                    self.assertEqual(wrist_title.text_content(), "Saved wrist colors")
                    self.assertEqual(services.wrist_pages, ["/preview-theme", "/preview-theme"])
                    self.assertEqual(services.retired_requests, [])
                    self.assertNotIn("spotify-web:broadcast:on", page.evaluate("window.nativeCommands"))
                    self.assertEqual(services.preferences["snap"], 5)

    def test_library_opens_during_slow_preferences_without_assuming_a_music_route(self):
        services = WebServices()
        services.hold_read = True
        with self.launch(services) as (page, frame):
            last_placement(page, "show:")
            expect(frame.locator("#player-music-state")).to_have_text("Checking route…")
            self.assertTrue(frame.locator("#music").evaluate("input => input.closest('.strip-content').inert"))
            for _ in range(100):
                if services.held:
                    break
                page.wait_for_timeout(20)
            self.assertIsNotNone(services.held)
            self.assertFalse(any(c.startswith("spotify-web:broadcast:") for c in page.evaluate("window.nativeCommands")))
            services.release()
            expect(frame.locator("#player-music-state")).to_have_text("Microphone only")
            self.assertEqual(services.retired_requests, [])

    def test_offline_start_leaves_the_broadcast_switch_unavailable_and_the_library_open(self):
        services = WebServices()
        services.offline = True
        with self.launch(services) as (page, frame):
            last_placement(page, "show:")
            frame.locator("#settings").click()
            audio = choose_settings_category(frame, "Audio routing")
            expect(audio.get_by_role("switch", name="Send web music to VRChat")).to_be_disabled()
            expect(frame.locator("#preferences-status")).to_contain_text("unavailable")
            frame.get_by_role("button", name="Close settings").click()
            last_placement(page, "show:")
            self.assertNotIn("spotify-web:broadcast:on", page.evaluate("window.nativeCommands"))
            self.assertEqual(services.retired_requests, [])

    def test_playback_memory_saver_defaults_on_and_persists_an_opt_out(self):
        services = WebServices()
        with self.launch(services) as (page, frame):
            page.wait_for_function("window.nativeCommands.includes('spotify-web:memory:on')")
            saver = web_settings(frame).get_by_role("switch", name="Use less memory while listening")
            expect(saver).to_be_checked()
            with page.expect_response(saved("spotifyWebMemorySaver", False)):
                saver.focus()
                saver.press("Space")
            expect(saver).not_to_be_checked()
            self.assertIn("spotify-web:memory:off", page.evaluate("window.nativeCommands"))
            self.assertNotIn("spotify-web:close", page.evaluate("window.nativeCommands"))
        with self.launch(services) as (page, frame):
            page.wait_for_function("window.nativeCommands.includes('spotify-web:memory:off')")
            self.assertNotIn("spotify-web:memory:on", page.evaluate("window.nativeCommands"))
            expect(web_settings(frame).get_by_role("switch", name="Use less memory while listening")).not_to_be_checked()

    def test_sleep_upgrades_old_preferences_and_restores_in_a_fresh_profile(self):
        services = WebServices()
        services.preferences.update(spotifyPlayer="desktop", snap=5, followTheme=False, dark=True)
        with self.launch(services) as (page, frame):
            page.wait_for_function("window.nativeCommands.includes('spotify-web:sleep:off')")
            toggle = web_settings(frame).get_by_role("switch", name="Sleep web player when paused")
            expect(toggle).not_to_be_checked()
            expect(toggle).to_have_accessible_description(
                "The web player sleeps to save memory after 10 minutes of paused playback while Lummix is minimized "
                "or in the tray. It wakes when you reopen Lummix. Music stays paused.")
            self.assertNotIn("spotifyWebSleep", services.preferences)
            with page.expect_response(saved("spotifyWebSleep", True)):
                toggle.focus()
                toggle.press("Space")
            self.assertEqual([c for c in page.evaluate("window.nativeCommands") if c.startswith("spotify-web:sleep:")],
                             ["spotify-web:sleep:off", "spotify-web:sleep:on"])
        with self.launch(services, width=390) as (page, frame):
            page.wait_for_function("window.nativeCommands.includes('spotify-web:sleep:on')")
            expect(web_settings(frame).get_by_role("switch", name="Sleep web player when paused")).to_be_checked()
            self.assertEqual(services.preferences["snap"], 5)
            self.assertEqual(services.retired_requests, [])

    def test_sleep_keeps_the_latest_edit_through_a_slow_save_and_stale_cache(self):
        services = WebServices()
        services.preferences["spotifyWebSleep"] = False
        with self.launch(services) as (page, frame):
            page.wait_for_function("window.nativeCommands.includes('spotify-web:sleep:off')")
            toggle = web_settings(frame).get_by_role("switch", name="Sleep web player when paused")
            services.hold_write = True
            with page.expect_request(lambda req: req.url.endswith("/mix/preferences") and req.method == "POST"
                                     and req.post_data_json["settings"].get("spotifyWebSleep") is True):
                toggle.check()
            self.assertIsNotNone(services.held)
            toggle.uncheck()
            with page.expect_response(saved("spotifyWebSleep", False)):
                services.release()
            expect(toggle).not_to_be_checked()
            self.assertIs(services.preferences["spotifyWebSleep"], False)
            self.assertEqual([c for c in page.evaluate("window.nativeCommands") if c.startswith("spotify-web:sleep:")],
                             ["spotify-web:sleep:off", "spotify-web:sleep:on", "spotify-web:sleep:off"])
            page.wait_for_function("localStorage.getItem('lum-pending-studio-preferences') === null")
            page.evaluate("localStorage.setItem('lum-pref-spotify-web-sleep','true')")
            page.reload()
            page.wait_for_function("window.nativeCommands.includes('spotify-web:sleep:off')")
            self.assertNotIn("spotify-web:sleep:on", page.evaluate("window.nativeCommands"))
            self.assertFalse(services.unexpected, services.unexpected)

    def test_offline_sleep_edit_is_applied_and_saved_after_reopen(self):
        services = WebServices()
        services.preferences["spotifyWebSleep"] = True
        with self.launch(services) as (page, frame):
            page.wait_for_function("window.nativeCommands.includes('spotify-web:sleep:on')")
            toggle = web_settings(frame).get_by_role("switch", name="Sleep web player when paused")
            services.offline = True
            toggle.uncheck()
            expect(frame.locator("#preferences-status")).to_contain_text("unavailable")
            self.assertIs(services.preferences["spotifyWebSleep"], True)
            self.assertIn("spotify-web:sleep:off", page.evaluate("window.nativeCommands"))
            page.reload()
            page.wait_for_function("window.nativeCommands.includes('spotify-web:sleep:off')")
            self.assertNotIn("spotify-web:sleep:on", page.evaluate("window.nativeCommands"))
            services.offline = False
            with page.expect_response(saved("spotifyWebSleep", False)):
                frame.locator("#settings").click()
            choose_settings_category(frame, "Web player")
            expect(toggle).not_to_be_checked()
            self.assertIs(services.preferences["spotifyWebSleep"], False)
            self.assertNotIn("spotify-web:sleep:on", page.evaluate("window.nativeCommands"))
