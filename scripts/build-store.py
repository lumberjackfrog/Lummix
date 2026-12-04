"""Package the release runtime for Microsoft Store with the registered Lummix identity."""
import argparse
import hashlib
import os
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import sys
import tempfile
from urllib.parse import unquote
from xml.dom import minidom
from zipfile import ZipFile

from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "windows"))
from native_build import build_controls, copy_rust_notices, release_cargo_env, verify_release_paths
from release_identity import VERSION
from runtime.build_runtime import LOADER_HASH, PORTAUDIO_HASH, RESOURCE_NAMES

RUNTIME_DLLS = {"WebView2Loader.dll": LOADER_HASH, "libportaudio64bit.dll": PORTAUDIO_HASH}


def store_version(value):
    parts = value.split(".")
    if (len(parts) != 4 or not all(p.isascii() and p.isdecimal() and len(p) <= 5 for p in parts)
            or not 0 < int(parts[0]) <= 65535 or any(int(p) > 65535 for p in parts)
            or parts[3] != "0" or any(str(int(p)) != p for p in parts)):
        raise argparse.ArgumentTypeError("Use a four-part Store package version such as 1.0.11.0, with revision zero.")
    return value


def store_manifest(override=None):
    template = (ROOT / "setup/store/AppxManifest.xml").read_bytes()
    document = minidom.parseString(template)
    identity, = document.getElementsByTagNameNS(document.documentElement.namespaceURI, "Identity")
    version = store_version(identity.getAttribute("Version"))
    if override is None or override == version:
        return version, template
    version = store_version(override)
    identity.setAttribute("Version", version)
    return version, document.toxml(encoding="utf-8")


def makeappx():
    sdk = Path(os.environ["ProgramFiles(x86)"]) / "Windows Kits/10/bin"
    tools = [p for p in sdk.glob("*/x64/makeappx.exe")
             if all(t.isdecimal() for t in p.parents[1].name.split("."))]
    return max(tools, key=lambda p: tuple(map(int, p.parents[1].name.split("."))))


def stage_release(archive, dest, controls):
    allowed = {"studio", "_internal", "licenses", "Lummix.exe", "Read me.txt"}
    with ZipFile(archive) as package:
        for item in package.infolist():
            path = PurePosixPath(item.filename)
            if (len(path.parts) < 2 or path.parts[0] != "Lummix"
                    or path.parts[1] not in allowed or ".." in path.parts
                    or "\\" in item.filename or ":" in item.filename):
                raise ValueError(f"Unexpected release path: {item.filename}")
            if item.is_dir():
                continue
            if path.suffix.lower() in {".cer", ".pfx", ".sys", ".cat", ".inf", ".msi", ".zip"}:
                raise ValueError(f"Unexpected installer or driver material: {path}")
            if path.suffix.lower() == ".exe" and path.parts[1:] != ("Lummix.exe",):
                raise ValueError(f"Unexpected executable: {path}")
            # Only vendor DLLs come from the archived app. Stage first-party assets from this checkout.
            if path.parts[1] == "studio":
                continue
            if path.parts[1] == "_internal" and not (len(path.parts) == 3 and path.name in RUNTIME_DLLS):
                continue
            if path.suffix.lower() == ".dll" and path.parts[1] != "_internal":
                raise ValueError(f"Unexpected DLL: {path}")
            out = dest.joinpath(*path.parts[1:])
            out.parent.mkdir(parents=True, exist_ok=True)
            out.write_bytes(package.read(item))
    for required in ("Lummix.exe", "_internal/WebView2Loader.dll", "_internal/libportaudio64bit.dll", "licenses"):
        if not (dest / required).exists():
            raise ValueError(f"Release runtime is missing {required}")
    studio = dest / "studio"
    studio.mkdir(exist_ok=True)
    internal = dest / "_internal"
    for name, expected in RUNTIME_DLLS.items():
        if hashlib.sha256((internal / name).read_bytes()).hexdigest() != expected:
            raise ValueError(f"Release runtime has a different {name} from the pinned Windows dependency")
    shutil.copyfile(ROOT / "windows/packaging/Lummix.ico", internal / "Lummix.ico")
    shutil.copyfile(ROOT / "windows/packaging/Read me.txt", dest / "Read me.txt")
    shutil.copyfile(ROOT / "LICENSE", dest / "licenses/Lummix.txt")
    asset_list = ROOT / "windows/runtime/studio-assets.txt"
    for entry in asset_list.read_text(encoding="ascii").split():
        name = unquote(entry)
        source = controls if name == "controls.wasm" else ROOT / "studio" / name
        shutil.copyfile(source, studio / name)
    for name in RESOURCE_NAMES:
        shutil.copyfile(ROOT / "windows" / name, internal / name)
    shutil.copyfile(asset_list, internal / asset_list.name)
    for name in ("controls-bridge.js", "controls.wasm"):
        shutil.copyfile(studio / name, internal / name)


def pack_runtime(archive, host, controls, output, package_version=None):
    version, manifest = store_manifest(package_version)
    output.mkdir(parents=True, exist_ok=True)
    final = output.resolve() / f"Lummix-{version}-x64.msix"
    with tempfile.TemporaryDirectory(dir=output, prefix="stage-") as scratch:
        scratch = Path(scratch).resolve()
        payload = scratch / "payload"
        stage_release(archive, payload, controls)
        copy_rust_notices(payload / "licenses")
        shutil.copyfile(host, payload / "Lummix.exe")
        (payload / "AppxManifest.xml").write_bytes(manifest)
        assets = payload / "Assets"
        assets.mkdir()
        with Image.open(ROOT / "windows/packaging/Lummix.ico") as icon:
            original = icon.ico.getimage(max(icon.ico.sizes())).convert("RGBA")
            for name, size in (("StoreLogo", 50), ("Square44x44Logo", 44), ("Square150x150Logo", 150)):
                original.resize((size, size), Image.Resampling.LANCZOS).save(assets / (name + ".png"))
        artifact = scratch / final.name
        subprocess.run([str(makeappx()), "pack", "/d", str(payload), "/p", str(artifact), "/o"], check=True)
        with ZipFile(artifact) as packed:
            names = {unquote(entry.filename): entry for entry in packed.infolist()}
            if len(names) != len(packed.infolist()):
                raise ValueError("Package contains duplicate decoded file names")
            for source in payload.rglob("*"):
                if source.is_file() and packed.read(names[source.relative_to(payload).as_posix()]) != source.read_bytes():
                    raise ValueError(f"Packaged file differs: {source.name}")
        os.replace(artifact, final)
    return final


def main():
    parser = argparse.ArgumentParser(description=f"Build the Store package for Lummix {VERSION}.")
    parser.add_argument("runtime_zip", type=Path)
    parser.add_argument("--output", type=Path, default=ROOT / "dist/store")
    parser.add_argument("--target-dir", type=Path, default=ROOT / ".build/store-host")
    parser.add_argument("--package-version", type=store_version,
                        help="Override the package identity version from setup/store/AppxManifest.xml")
    args = parser.parse_args()
    target = args.target_dir.resolve()
    controls = build_controls(target / "wasm", stage_to_studio=False)
    subprocess.run(["cargo", "build", "--locked", "--release", "--features", "microsoft-store",
                    "--manifest-path", str(ROOT / "windows/host-rs/Cargo.toml"),
                    "--target-dir", str(target), "--bin", "lummix-host-cli"],
                   env=release_cargo_env(target), check=True)
    host = target / "release/lummix-host-cli.exe"
    verify_release_paths(host, target)
    final = pack_runtime(args.runtime_zip, host, controls, args.output, args.package_version)
    print(final)


if __name__ == "__main__":
    main()
