"""Compile the shipped wrist DLL against OVR Toolkit's official reference assembly."""
import argparse
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile
import urllib.request
import zipfile

HERE = Path(__file__).resolve().parent
SDK = ("https://ovrtoolkit.co.uk/modules/OVRToolkit.Modules.dll",
       "db92d3985859f8d1ac0a0a4829b63cba6c432ece56beccb1f821f1d2a2132463", 6656)
NET = ("https://api.nuget.org/v3-flatcontainer/microsoft.netframework.referenceassemblies.net472/"
       "1.0.3/microsoft.netframework.referenceassemblies.net472.1.0.3.nupkg",
       "ffa0a5570a39f911399164d0581ffddef99b5e3dfbaa5f220e5ce22969bcf57c", 20790130)


def pinned(path, source):
    url, sha, size = source
    if path.is_file():
        data = path.read_bytes()
    else:
        with urllib.request.urlopen(url, timeout=45) as response:
            data = response.read(size + 1)
    if len(data) != size or hashlib.sha256(data).hexdigest() != sha:
        raise ValueError("Reference assembly verification failed for " + path.name)
    if not path.exists():
        path.write_bytes(data)
    return path


def build(cache, output):
    cache.mkdir(parents=True, exist_ok=True)
    api = pinned(cache / "OVRToolkit.Modules.dll", SDK)
    reference = pinned(cache / "net472.nupkg", NET)
    vswhere = Path(os.environ["ProgramFiles(x86)"]) / "Microsoft Visual Studio/Installer/vswhere.exe"
    compiler = subprocess.check_output([str(vswhere), "-latest", "-products", "*",
                                         "-find", "MSBuild/**/Roslyn/csc.exe"], text=True).splitlines()[0]
    dependencies = ("mscorlib.dll", "System.dll", "System.Core.dll", "System.Runtime.Serialization.dll", "System.Xml.dll")
    with tempfile.TemporaryDirectory(dir=cache) as temp, zipfile.ZipFile(reference) as package:
        temp = Path(temp)
        for name in dependencies:
            (temp / name).write_bytes(package.read("build/.NETFramework/v4.7.2/" + name))
        subprocess.run([compiler, "/nologo", "/noconfig", "/nostdlib+", "/optimize+", "/deterministic+",
                        "/target:library", "/platform:anycpu", "/out:" + str(output),
                        "/reference:" + str(api), *["/reference:" + str(temp / n) for n in dependencies],
                        str(HERE / "WristModule.cs")], check=True)
    print(output.name, hashlib.sha256(output.read_bytes()).hexdigest())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cache", type=Path, default=HERE.parents[1] / ".build/ovr-sdk")
    parser.add_argument("--out", type=Path, default=HERE / "Lummix.OVRToolkit.dll")
    args = parser.parse_args()
    build(args.cache.resolve(), args.out.resolve())
