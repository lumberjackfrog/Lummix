"""Build the pinned first-party native modules for source checks or the Windows installer."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

WINDOWS = Path(__file__).resolve().parent
ROOT = WINDOWS.parent
CRATES = {"dsp":"dsp", "host-rs":"host", "media_native":"media_native"}
HOST_TARGET = "x86_64-pc-windows-msvc"


def build_path_prefixes(target):
    home = Path.home()
    directories = (
        (home, "build-home"),
        (Path(os.environ.get("CARGO_HOME", home / ".cargo")), "cargo"),
        (Path(os.environ.get("RUSTUP_HOME", home / ".rustup")), "rustup"),
        (Path(tempfile.gettempdir()), "build-temp"),
        (ROOT, "lummix"),
        (target, "build-target"),
    )
    prefixes = {}
    for directory, replacement in directories:
        for path in (directory.absolute(), directory.resolve()):
            if path.parent != path:
                prefixes[str(path)] = replacement
                prefixes[path.as_posix()] = replacement
    # rustc applies the last matching textual prefix. Map nested directories last.
    return sorted(prefixes.items(), key=lambda item: len(item[0]))


def release_cargo_env(target, extra_flags=()):
    env = os.environ.copy()
    encoded = env.get("CARGO_ENCODED_RUSTFLAGS")
    if encoded is None:
        flags = env.get("RUSTFLAGS", "").split()
    else:
        flags = encoded.split("\x1f") if encoded else []
    flags.extend(extra_flags)
    flags.extend("--remap-path-prefix=" + path + "=" + alias for path, alias in build_path_prefixes(target))
    # Cargo's encoded form preserves paths containing whitespace as one argument.
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(flags)
    return env


def verify_release_paths(artifact, target):
    data = artifact.read_bytes().lower()
    for path, _ in build_path_prefixes(target):
        for encoding in ("utf-8", "utf-16-le"):
            if path.encode(encoding).lower() in data:
                raise ValueError(f"{artifact.name} contains an absolute build path")


def build_controls(target=None, *, stage_to_studio=True):
    target = target if target is not None else ROOT / ".build/controls"
    platform = "wasm32-unknown-unknown"
    manifest = WINDOWS / "controls-rs/Cargo.toml"
    subprocess.run(["cargo", "build", "--release", "--locked", "--target", platform,
                    "--manifest-path", str(manifest), "--target-dir", str(target)],
                   env=release_cargo_env(target), check=True)
    built = target / platform / "release/lummix_controls.wasm"
    verify_release_paths(built, target)
    if not stage_to_studio:
        return built
    output = ROOT / "studio/controls.wasm"
    with tempfile.TemporaryDirectory(dir=output.parent) as staging:
        staged = Path(staging) / output.name
        shutil.copyfile(built, staged)
        staged.replace(output)
    return output


def build_all(test=False):
    subprocess.run(["rustup","target","add","wasm32-unknown-unknown"], check=True)
    for name, directory in CRATES.items():
        manifest = WINDOWS/name/"Cargo.toml"
        target = ROOT / ".build" / directory
        common = ["--manifest-path", str(manifest), "--target-dir", str(target), "--locked"]
        # The standalone mixer must launch on a fresh Windows installation.
        options = ["--target", HOST_TARGET] if name == "host-rs" else []
        flags = ["-Ctarget-feature=+crt-static"] if name == "host-rs" else []
        subprocess.run(["cargo","build","--release",*common,*options],
                       env=release_cargo_env(target, flags), check=True)
        if test:
            subprocess.run(["cargo","test",*common],check=True)
    wasm = build_controls()
    if test:
        subprocess.run(["cargo","test","--locked","--manifest-path",str(WINDOWS/"controls-rs/Cargo.toml"),
                        "--target-dir",str(ROOT/".build/controls")], check=True)
    release = lambda directory: ROOT/".build"/directory/"release"
    host_release = ROOT/".build"/"host"/HOST_TARGET/"release"
    artifacts = {name:path.resolve(strict=True) for name,path in {
        "dsp":release("dsp")/"lummix_dsp.dll", "media":release("media_native")/"lummix_media.dll",
        "host":host_release/"lummix-host-cli.exe", "host_lib":host_release/"lummix_host.dll",
        "controls":wasm}.items()}
    for name, directory in (("dsp", "dsp"), ("media", "media_native"), ("host", "host"), ("host_lib", "host")):
        verify_release_paths(artifacts[name], ROOT / ".build" / directory)
    return artifacts


def copy_rust_notices(destination):
    """Bundle the licenses of each locked dependency used by the native components."""
    output = destination/"Rust crates"
    output.mkdir(exist_ok=True)
    copied = set()
    for name in CRATES:
        manifest = WINDOWS/name/"Cargo.toml"
        metadata = subprocess.check_output(["cargo","metadata","--locked","--offline","--format-version","1",
                    "--filter-platform","x86_64-pc-windows-msvc","--manifest-path",str(manifest)],text=True,encoding="utf-8")
        for package in json.loads(metadata)["packages"]:
            if package["source"] is None or package["id"] in copied:
                continue
            copied.add(package["id"])
            source = Path(package["manifest_path"]).parent
            files = [p for p in source.iterdir() if p.is_file() and p.name.upper().startswith(("LICENSE","LICENCE","COPYING","NOTICE"))]
            # These published crates omit their workspace's root LICENSE. Both
            # pinned upstream revisions contain the same Bill Avery MIT notice.
            webview_versions = {"webview2-com":"0.39.1", "webview2-com-sys":"0.39.1", "webview2-com-macros":"0.8.1"}
            if not files and webview_versions.get(package["name"]) == package["version"]:
                files = [WINDOWS/"packaging/webview2-rs-LICENSE.txt"]
            if not files:
                raise RuntimeError("Missing license file for " + package["id"])
            folder = output/(package["name"]+"-"+package["version"])
            folder.mkdir(exist_ok=True)
            for path in files:
                shutil.copyfile(path,folder/path.name)


if __name__ == "__main__":
    import sys
    build_all("--test" in sys.argv)

