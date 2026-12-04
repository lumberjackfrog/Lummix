"""Per-Windows-user app preferences. Never starts an audio device or changes system settings."""
import asyncio
import base64
import hmac
import profile_save
import unicodedata

from aiohttp import web

from mix_gains_http import load_json


SWITCHES = {"sounds", "followTheme", "dark", "companion", "globalPulse", "reducedMotionBeatGlow", "closeToTray", "spotifyWebSleep", "spotifyWebMemorySaver", "spotifyWebBroadcast",
            "vrchatNowPlaying", "vrchatMusicNote", "vrchatClearOnPause"}
CHATBOX_LAYOUTS = ("title-artist", "artist-title", "title", "custom-1", "custom-2", "custom-3")
JPEG_PREFIX = "data:image/jpeg;base64,"


def valid_chatbox_template(value):
    if not isinstance(value, str) or not value.strip():
        return False
    try:
        if len(value.encode("utf-16-le")) > 600:
            return False
    except UnicodeEncodeError:
        return False
    lines = value.replace("\r\n", "\n").replace("\r", "\n").replace("\u2028", "\n").replace("\u2029", "\n")
    return lines.count("\n") < 9 and all(
        char == "\n" or (unicodedata.category(char) != "Cc"
        and ord(char) not in {0x061c, 0x200e, 0x200f}
        and not (0x202a <= ord(char) <= 0x202e or 0x2066 <= ord(char) <= 0x2069))
        for char in lines)


def checked(settings):
    if not isinstance(settings, dict):
        raise ValueError()
    for key, value in settings.items():
        if key in SWITCHES:
            valid = type(value) is bool
        elif key == "snap":
            valid = type(value) is int and value in (0, 5, 10, 20)
        elif key == "spotifyLibraryReturnSeconds":
            valid = type(value) is int and value in (0, 30, 60, 120, 300)
        elif key == "vrchatCaptionFormat":
            valid = value in CHATBOX_LAYOUTS
        elif key == "vrchatDestination":
            valid = value in ("vrchat", "relay")
        elif key == "vrchatOscPort":
            valid = type(value) is int and 1 <= value <= 65535
        elif key == "vrchatUpdateSeconds":
            valid = type(value) is int and 5 <= value <= 120
        elif key == "vrchatRepeatSeconds":
            valid = type(value) is int and (value == 0 or 15 <= value <= 300)
        elif key in ("vrchatTemplate1", "vrchatTemplate2", "vrchatTemplate3"):
            valid = valid_chatbox_template(value)
        elif key == "spotifyPlayer":
            valid = value == "web"
        elif key == "background":
            valid = value in ("album", "custom")
        elif key == "image":
            if not isinstance(value, str) or len(value) >= 400000 or not value.startswith(JPEG_PREFIX):
                raise ValueError()
            data = base64.b64decode(value[len(JPEG_PREFIX):], validate=True)
            valid = data.startswith(b"\xff\xd8\xff") and data.endswith(b"\xff\xd9")
        else:
            raise ValueError()
        if not valid:
            raise ValueError()
    return settings


class StudioPreferences:
    def __init__(self, output):
        self.output = output
        self.path = output.path.with_name("studio-preferences.json")
        self.lock = asyncio.Lock()

    def read(self):
        try:
            return profile_save.load(self.path, lambda row: checked(row["settings"]))["settings"]
        except FileNotFoundError:
            return {"spotifyPlayer": "web"}

    def save(self, settings):
        profile_save.save(self.path, {"settings": settings})

    async def handle(self, request):
        if request.headers.getall("Cookie", []):
            return web.json_response({"error":"cookie_free_request_required"}, status=403)
        token = self.output.token_for(request.headers["Origin"])
        patch, migrate = {}, False
        if request.method == "POST":
            provided = request.headers.getall("X-Lum-Mix-Token", [])
            if len(provided) != 1 or not provided[0].isascii() or not hmac.compare_digest(provided[0], token):
                return web.json_response({"error":"refresh_settings"}, status=403)
            if request.content_type != "application/json":
                return web.Response(status=415)
            try:
                # This route alone allows one resized JPEG; retain the smaller cap on audio controls.
                data = await request.clone(client_max_size=401000).json(loads=load_json)
                if not isinstance(data, dict) or set(data) - {"settings", "migrate"}:
                    raise ValueError()
                patch = checked(data["settings"])
                migrate = data.get("migrate", False)
                if type(migrate) is not bool or not patch or (migrate and
                        {"vrchatNowPlaying", "vrchatDestination", "vrchatOscPort", "spotifyWebBroadcast"}.intersection(patch)):
                    raise ValueError()
            except (KeyError, ValueError, UnicodeError):
                return web.json_response({"error":"invalid_preferences"}, status=400)
        async with self.lock:
            try:
                # No await between reading and replacing, so cancellation cannot interleave writes.
                existing = self.read()
                settings = patch | existing if migrate else existing | patch
                if settings != existing:
                    self.save(settings)
            except (TypeError, ValueError, OSError, KeyError):
                return web.json_response({"error":"preferences_unavailable"}, status=503)
        return web.json_response({"settings": settings, "token": token})

    def install(self, app):
        app.router.add_get("/mix/preferences", self.handle, allow_head=False)
        app.router.add_post("/mix/preferences", self.handle)
