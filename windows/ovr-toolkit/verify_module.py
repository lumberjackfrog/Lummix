"""Exercise the compiled .NET Framework module against a private, signed test server."""
import argparse
import hashlib
import hmac
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import secrets
import subprocess
import threading
import time

from build_module import HERE, SDK


def signature(key, direction, nonce, body):
    prefix = f"Lummix OVR Toolkit v1\n{direction}\n{nonce}\n".encode()
    return hmac.new(key.encode(), prefix + body, hashlib.sha256).hexdigest()


def verify(sdk, dll):
    if hashlib.sha256(sdk.read_bytes()).hexdigest() != SDK[1]:
        raise ValueError("OVR Toolkit SDK digest mismatch")
    key = secrets.token_urlsafe(32)
    calls, nonces, errors = [], set(), []

    class Server(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def exchange(self):
            try:
                assert self.path == "/ovr-toolkit/module"
                nonce = self.headers["X-Lummix-OVR-Nonce"]
                assert re.fullmatch(r"\d+\.[0-9a-f]{32}", nonce)
                assert abs(time.time() - int(nonce.split(".")[0])) < 16 and nonce not in nonces
                nonces.add(nonce)
                assert "Expect" not in self.headers and "Origin" not in self.headers
                body = self.rfile.read(int(self.headers.get("Content-Length","0")))
                assert all(key not in value for _,value in self.headers.items()) and key.encode() not in body
                assert hmac.compare_digest(signature(key,self.command,nonce,body),self.headers["X-Lummix-OVR-Proof"])
                calls.append((self.command, json.loads(body) if body else None))
                reply = json.dumps({"micMuted":False,"musicMuted":True,"title":"Signed track","artist":"Fixture",
                                    "revision":4,"playerVolume":32,"playerVolumeStep":10,"volumeRevision":6,"canToggle":True}).encode()
                signed = signature(key,"response 200",nonce,reply)
                if len(calls) == 7:
                    signed = "0" * 64
                self.send_response(200)
                self.send_header("Content-Length",str(len(reply)))
                self.send_header("Content-Type","application/json")
                self.send_header("X-Lummix-OVR-Proof",signed)
                self.end_headers()
                self.wfile.write(reply)
            except Exception as exc:
                errors.append(type(exc).__name__)
                self.send_error(400)

        do_GET = do_POST = exchange

    harness = r"""
$ErrorActionPreference = 'Stop'
$api = [Reflection.Assembly]::LoadFrom($env:LUMMIX_TEST_OVR_SDK)
$assembly = [Reflection.Assembly]::LoadFrom($env:LUMMIX_TEST_OVR_DLL)
$module = $assembly.GetType('Lummix.OVRToolkit.WristModule')
if ($module.BaseType -ne $api.GetType('OVRToolkit.Modules.Module')) { throw 'SDK inheritance failed' }
foreach ($name in @('Start','Update')) {
  if ($module.GetMethod($name).GetBaseDefinition().DeclaringType -ne $module.BaseType) { throw 'SDK override failed' }
}
$framework = $assembly.GetCustomAttributes([Runtime.Versioning.TargetFrameworkAttribute],$false)[0].FrameworkName
if ($framework -ne '.NETFramework,Version=v4.7.2') { throw 'Unexpected target' }
$method = $assembly.GetType('Lummix.OVRToolkit.Client').GetMethod('ExchangeAt', [Reflection.BindingFlags]'NonPublic,Static')
$uri = [Uri]$env:LUMMIX_TEST_OVR_ENDPOINT
$grant = $env:LUMMIX_TEST_OVR_KEY
$frame = $method.Invoke($null,[object[]]@($uri,$grant,$null))
if ($frame.title -ne 'Signed track' -or $frame.playerVolume -ne 32 -or !$frame.musicMuted -or !$frame.canToggle) { throw 'Signed CLR readback failed' }
$instance = [Activator]::CreateInstance($module)
$instanceFlags = [Reflection.BindingFlags]'NonPublic,Instance'
$factory = $module.GetMethod('Contents',$instanceFlags)
$rows = $factory.Invoke($instance,[object[]]@($frame))
$expectedHeader = 'Signed track ' + [char]0xb7 + ' Fixture'
if ($rows.Text -notcontains $expectedHeader) { throw 'Title and artist header failed' }
$module.GetField('displayed',$instanceFlags).SetValue($instance,$frame)
$module.GetField('received',$instanceFlags).SetValue($instance,$frame)
$queued = $module.GetField('queued',$instanceFlags)
foreach ($label in @('Mute microphone','Unmute outgoing music','Quieter','Louder','Play')) {
  $button = $rows | Where-Object { $_.Text -eq $label }
  if ($button.GetType() -ne $api.GetType('OVRToolkit.Modules.Button')) { throw 'Missing native SDK control' }
  $button.Action.Invoke()
  [byte[]]$bytes = $queued.GetValue($instance)
  if (!$bytes) { throw 'Module did not queue a button action' }
  $null = $method.Invoke($null,[object[]]@($uri,$grant,[object]$bytes))
  $queued.SetValue($instance,$null)
}
$frame.playerVolume = 0
$edges = $factory.Invoke($instance,[object[]]@($frame))
if ($edges.Text -contains 'Quieter' -or $edges.Text -notcontains 'Spotify is silent in the VRChat mix.') { throw 'Incorrect minimum' }
$frame.playerVolume = 100
$edges = $factory.Invoke($instance,[object[]]@($frame))
if ($edges.Text -contains 'Louder' -or $edges.Text -notcontains 'Quieter') { throw 'Incorrect maximum' }
$frame.playerVolume = $null
$edges = $factory.Invoke($instance,[object[]]@($frame))
if ($edges.Text -contains 'Quieter' -or $edges.Text -contains 'Louder') { throw 'Unavailable volume controls offered' }
if ($null -ne $method.Invoke($null,[object[]]@($uri,$grant,$null))) { throw 'Untrusted response was displayed' }
"""
    with ThreadingHTTPServer(("127.0.0.1",0),Server) as server:
        thread = threading.Thread(target=server.serve_forever,daemon=True)
        thread.start()
        env={**os.environ,"LUMMIX_TEST_OVR_SDK":str(sdk.resolve()),"LUMMIX_TEST_OVR_DLL":str(dll.resolve()),
             "LUMMIX_TEST_OVR_KEY":key,"LUMMIX_TEST_OVR_ENDPOINT":f"http://127.0.0.1:{server.server_port}/ovr-toolkit/module"}
        powershell=Path(os.environ["SystemRoot"])/"System32/WindowsPowerShell/v1.0/powershell.exe"
        try:
            subprocess.run([str(powershell),"-NoProfile","-NonInteractive","-Command",harness],env=env,check=True,timeout=15)
        finally:
            server.shutdown()
            thread.join()
    assert not errors
    assert calls == [("GET",None),("POST",{"micMuted":True}),("POST",{"musicMuted":False}),
                     ("POST",{"playerVolume":30,"volumeRevision":6}),("POST",{"playerVolume":40,"volumeRevision":6}),
                     ("POST",{"webTransport":"toggle","revision":4}),("GET",None)]
    print("Compiled .NET 4.7.2 module used official SDK wrist buttons for signed mic, outgoing music, Spotify transport and provider-step volume. Confirmed bounds, unavailable state and forged-response rejection.")


if __name__ == "__main__":
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--sdk",type=Path,default=HERE.parents[1]/".build/ovr-sdk/OVRToolkit.Modules.dll")
    parser.add_argument("--dll",type=Path,default=HERE/"Lummix.OVRToolkit.dll")
    args=parser.parse_args()
    verify(args.sdk,args.dll)
