"""Store identity and payload regressions, independent of a local Windows installation."""
import argparse
import hashlib
from importlib.util import module_from_spec, spec_from_file_location
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch
from xml.etree import ElementTree as ET
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
spec = spec_from_file_location("build_store", ROOT / "scripts/build-store.py")
store = module_from_spec(spec)
spec.loader.exec_module(store)


class StorePackageTests(unittest.TestCase):
    def test_release_workflow_selects_the_first_player_supported_by_each_version(self):
        shell = shutil.which("pwsh") or shutil.which("powershell")
        if not shell:
            self.skipTest("The Windows installer release workflow runs in PowerShell")
        workflow = (ROOT / ".github/workflows/release-smoke.yml").read_text(encoding="utf-8")
        selector, = [line.lstrip() for line in workflow.splitlines() if line.lstrip().startswith("$playerSmoke =")]
        versions = {"1.0.5": "none", "1.0.8": "none", "1.0.9": "desktop", "1.0.10": "desktop",
                    "1.0.15": "desktop", "1.0.16": "web", "1.0.17": "web", "2.0.0": "web"}
        values = ",".join("'" + version + "'" for version in versions)
        command = f"foreach ($version in [version[]]@({values})) {{\n{selector}\n$playerSmoke\n}}"
        result = subprocess.check_output([shell, "-NoProfile", "-NonInteractive", "-Command", command], text=True)
        self.assertEqual(result.splitlines(), list(versions.values()))
        self.assertIn("inputs.first_driver && steps.package.outputs.playerSmoke == 'desktop'", workflow)

    def test_rust_flags_preserve_spaces_and_remap_nested_directories_last(self):
        with tempfile.TemporaryDirectory(prefix="Lummix build ") as tmp:
            cache = Path(tmp) / "Cargo cache"
            target = cache / "Windows target"
            caller_flags = "-Cdebuginfo=0\x1f-Clink-arg=link with spaces"
            with patch.dict(os.environ, {"CARGO_HOME": str(cache), "CARGO_ENCODED_RUSTFLAGS": caller_flags}):
                env = store.release_cargo_env(target, ["-Ctarget-feature=+crt-static"])
            flags = env["CARGO_ENCODED_RUSTFLAGS"].split("\x1f")
            self.assertEqual(flags[:3], [*caller_flags.split("\x1f"), "-Ctarget-feature=+crt-static"])
            self.assertLess(flags.index(f"--remap-path-prefix={cache}=cargo"),
                            flags.index(f"--remap-path-prefix={target}=build-target"))

    def test_release_artifacts_reject_embedded_build_paths_in_utf8_or_utf16(self):
        with tempfile.TemporaryDirectory() as tmp:
            target = Path(tmp) / "build target"
            artifact = Path(tmp) / "compiled"
            for prefix in (str(target), target.as_posix()):
                for encoding in ("utf-8", "utf-16-le"):
                    artifact.write_bytes(b"header" + (prefix + "/src/lib.rs").encode(encoding))
                    with self.subTest(prefix=prefix, encoding=encoding), self.assertRaisesRegex(ValueError, "build path"):
                        store.verify_release_paths(artifact, target)
            artifact.write_bytes(b"header/cargo/registry/src/lib.rs")
            store.verify_release_paths(artifact, target)

    def test_default_uses_committed_upgrade_identity(self):
        version, manifest = store.store_manifest()
        self.assertEqual(manifest, (ROOT / "setup/store/AppxManifest.xml").read_bytes())
        identity = ET.fromstring(manifest).find("{*}Identity")
        self.assertEqual(identity.get("Version"), version)
        self.assertEqual(identity.get("Name"), "Lummix.Lummix")
        # Windows must accept an upgrade from the previous 1.0.14 preview.
        self.assertGreater(tuple(map(int, version.split("."))), (1, 0, 15, 0))

    def test_explicit_override_changes_only_identity_version(self):
        _, original = store.store_manifest()
        version, rendered = store.store_manifest("2.3.45.0")
        expected = ET.fromstring(original)
        expected.find("{*}Identity").set("Version", version)
        self.assertEqual(ET.tostring(ET.fromstring(rendered)), ET.tostring(expected))
        for invalid in ("2.3.45", "2.3.45.1", "2.3.045.0", "0.1.2.0", "1.0.65536.0"):
            with self.subTest(invalid=invalid), self.assertRaises(argparse.ArgumentTypeError):
                store.store_manifest(invalid)

    def make_older_runtime(self, folder):
        archive = folder / "older.zip"
        with ZipFile(archive, "w") as payload:
            for name in store.RUNTIME_DLLS:
                payload.writestr("Lummix/_internal/" + name, name.encode("ascii"))
            for name in ("Lummix.exe", "licenses/vendor.txt", "studio/index.html",
                         "studio/controls.wasm", "_internal/controls.wasm",
                         "_internal/xsoverlay-panel.html", "_internal/obsolete.ps1"):
                payload.writestr("Lummix/" + name, b"older release")
        controls = folder / "built.wasm"
        controls.write_bytes(b"current test module")
        return archive, controls

    def test_old_runtime_gets_the_complete_current_desktop_and_wrist(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            archive, controls = self.make_older_runtime(folder)
            pins = {name: hashlib.sha256(name.encode("ascii")).hexdigest() for name in store.RUNTIME_DLLS}
            staged = folder / "stage"
            with patch.dict(store.RUNTIME_DLLS, pins):
                store.stage_release(archive, staged, controls)
            entries = (ROOT / "windows/runtime/studio-assets.txt").read_text(encoding="ascii").split()
            expected = {store.unquote(entry) for entry in entries}
            self.assertEqual({p.name for p in (staged / "studio").iterdir()}, expected)
            for name in store.RESOURCE_NAMES:
                self.assertEqual((staged / "_internal" / name).read_bytes(), (ROOT / "windows" / name).read_bytes())
            for location in ("_internal", "studio"):
                self.assertEqual((staged / location / "controls.wasm").read_bytes(), controls.read_bytes())
            self.assertFalse((staged / "_internal/obsolete.ps1").exists())
            self.assertEqual((staged / "licenses/vendor.txt").read_bytes(), b"older release")

    def test_unrecognized_vendor_binary_stops_packaging(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            archive, controls = self.make_older_runtime(folder)
            with self.assertRaisesRegex(ValueError, "pinned Windows dependency"):
                store.stage_release(archive, folder / "stage", controls)


if __name__ == "__main__":
    unittest.main()
