"""Exercise the Linux quickstart or Windows background installer on loopback."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import signal
import socket
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

BASE = Path(__file__).resolve().parents[1]
WINDOWS = os.name == "nt"
SCRIPT = BASE / ("install.ps1" if WINDOWS else "install.sh")
BINARY = BASE / "bin" / ("onesvd-rust.exe" if WINDOWS else "onesvd-rust")
RELEASE = "https://github.com/OneSVD/onesvd/releases/download/"
HTTP = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def port_number(preferred):
    with socket.socket() as s:
        try:
            s.bind(("127.0.0.1", preferred))
        except OSError:
            s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


@contextmanager
def mirror(binary, release):
    # Route only the test copy through localhost. Preserve the pinned release
    # digest in release mode. A local build can have a different digest.
    script = SCRIPT.read_text(encoding="utf-8")
    assert RELEASE in script
    asset = "onesvd-rust-windows-x64.exe" if WINDOWS else "onesvd-rust-linux-x64"
    pattern = r"(?<=\$releaseHash = ')[0-9a-f]{64}" if WINDOWS else r"(?<=sha=)[0-9a-f]{64}"
    digest = hashlib.sha256(binary).hexdigest()
    if release:
        assert re.findall(pattern, script) == [digest], "Local binary differs from the pinned release"
    else:
        script, count = re.subn(pattern, digest, script)
        assert count == 1
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path == "/" + SCRIPT.name:
                data, mime = script.encode(), "text/plain; charset=utf-8"
            elif self.path.endswith("/" + asset):
                requests.append(self.path)
                # First download deliberately fails the installer's integrity check.
                data, mime = (b"corrupt" if len(requests) == 1 else binary), "application/octet-stream"
            else:
                return self.send_error(404)
            self.send_response(200)
            self.send_header("Content-Type", mime)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        origin = "http://127.0.0.1:%d/" % server.server_port
        script = script.replace(RELEASE, origin).replace("--proto '=https'", "--proto '=http'")
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield origin, requests, digest
        finally:
            server.shutdown()
            thread.join()


def make_profile(tmp):
    cwd, other = tmp / "current folder", tmp / "other [1] & files"
    cwd.mkdir()
    other.mkdir()
    for folder in cwd, other:
        (folder / "sample.txt").write_bytes(folder.name.encode())
    data = tmp / "app data"
    data.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith("ONESVD_")}
    env.update(LOCALAPPDATA=str(data), XDG_DATA_HOME=str(data), ONESVD_CACHE_DIR=str(tmp / "cache"),
               ONESVD_ROOT=str(tmp / "wrong folder"), NO_PROXY="127.0.0.1", no_proxy="127.0.0.1")
    return cwd, other, data, env


def read(url, route):
    with HTTP.open(url + route, timeout=5) as response:
        return json.load(response)


def check_watcher(url, folder):
    assert Path(read(url, "/api/integrity")["watched_path"]) == folder.resolve()
    marker = folder / "new file.txt"
    marker.write_bytes(b"watcher check")
    deadline = time.monotonic() + 10
    while not any(entry["name"] == marker.name for entry in read(url, "/api/tree")["children"]):
        if time.monotonic() > deadline:
            raise AssertionError("The live watcher missed a file")
        time.sleep(.1)
    marker.unlink()
    assert list(folder.iterdir()) == [folder / "sample.txt"]


def check_service_requires_admin(run, shell, data):
    # Never pass the default installer a real executable or run it elevated.
    # Fail before any download, elevation prompt, or persistent change.
    script = r"""
        $ErrorActionPreference = 'Stop'
        $service = "Registry::HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Services\OneSVD-$env:TEST_PORT"
        $instance = "$env:ProgramFiles\OneSVD\services\$env:TEST_PORT"
        if ((Test-Path -LiteralPath $service) -or (Test-Path -LiteralPath $instance)) {
            throw 'Test port belongs to an existing service'
        }
        $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
        $principal = [Security.Principal.WindowsPrincipal]::new($identity)
        if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
            Write-Output 'Skipped non-admin guard in elevated PowerShell'
            return
        }
        function Invoke-WebRequest { throw 'Unexpected download before checking privileges' }
        function Start-Process { throw 'Unexpected process launch before checking privileges' }
        $install = [scriptblock]::Create([IO.File]::ReadAllText($env:TEST_SCRIPT))
        foreach ($options in @(@{ClearToken=$true;PromptToken=$true}, @{ClearToken=$true;SessionOnly=$true})) {
            try {
                & $install -NoPathUpdate -Port $env:TEST_PORT @options
                throw 'Installer accepted conflicting access options'
            } catch {
                if ($_.Exception.Message -notlike '*Use -ClearToken*') { throw }
            }
        }
        foreach ($options in @(@{}, @{Release=$true}, @{LAN=$true}, @{Release=$true;LAN=$true},
            @{LAN=$true;PromptToken=$true}, @{Release=$true;LAN=$true;PromptToken=$true},
            @{LAN=$true;ClearToken=$true}, @{Release=$true;LAN=$true;ClearToken=$true})) {
            try {
                & $install -NoPathUpdate -Port $env:TEST_PORT @options
                throw 'Service installation succeeded without elevation'
            } catch {
                if ($_.Exception.Message -notlike '*Run PowerShell as Administrator*') { throw }
            }
            if ((Test-Path -LiteralPath $service) -or (Test-Path -LiteralPath $instance)) {
                throw 'Unexpected service registration or files'
            }
        }
        Write-Output 'Passed non-admin service guard for local and LAN source and release'
    """
    output = run(shell, "-NoProfile", "-NonInteractive", "-Command", script)
    assert "Passed non-admin" in output or "Skipped non-admin" in output, output
    assert not (data / "OneSVD").exists(), "Default install wrote user data before checking elevation"
    print(shell, output.strip())


def run_windows(tmp, shell, binary, origin, downloads, digest):
    cwd, other, data, env = make_profile(tmp)
    exe = data / "OneSVD" / "bin" / "onesvd.exe"
    port = str(port_number(0))
    url = "http://127.0.0.1:" + port
    env.update(TEST_SCRIPT=str(SCRIPT), TEST_BINARY=str(binary.resolve(strict=True)), TEST_PORT=port,
               TEST_MIRROR=origin + SCRIPT.name)
    # Match the downloaded scriptblock syntax even on Windows PowerShell 5.1.
    # The local binary makes this a fully offline lifecycle test.
    script = """
        $ErrorActionPreference = 'Stop'
        $options = @{}
        if ($env:TEST_MIRROR) {
            $install = [scriptblock]::Create((Invoke-RestMethod $env:TEST_MIRROR))
            if ($env:TEST_GUIDED) {
                # Keep session, port and PATH fixed. Accept release, current folder,
                # unchanged sign-in and final confirmation in the actual wizard.
                $options.Interactive = $true
                $answers = [Collections.Generic.Queue[string]]::new([string[]]@('','','','y'))
                function Read-Host([string]$Prompt, [switch]$AsSecureString) {
                    if ($AsSecureString) { throw 'Unexpected token prompt' }
                    return $answers.Dequeue()
                }
            } else {
                $options.Release = $true
            }
        } else {
            $install = [scriptblock]::Create([IO.File]::ReadAllText($env:TEST_SCRIPT))
            $options.Binary = $env:TEST_BINARY
        }
        if ($env:TEST_DIR) { $options.Dir = $env:TEST_DIR }
        if ($env:TEST_ACCESS_TOKEN) {
            function Read-Host([string]$Prompt, [switch]$AsSecureString) {
                if (!$AsSecureString) { throw 'Expected a masked prompt' }
                $secret = [Security.SecureString]::new()
                foreach ($char in $env:TEST_ACCESS_TOKEN.ToCharArray()) { $secret.AppendChar($char) }
                return $secret
            }
            $options.PromptToken = $true
        }
        & $install -SessionOnly -NoPathUpdate -Port $env:TEST_PORT @options
        if ($options.Interactive -and $answers.Count) { throw 'Wizard skipped a prompt' }
        $expected = Join-Path $env:LOCALAPPDATA 'OneSVD\\bin\\onesvd.exe'
        if ((Get-Command onesvd -CommandType Application).Source -ne $expected) {
            throw 'Installed CLI missing from this shell'
        }
        onesvd status
        if ($LASTEXITCODE) { throw 'Status failed in the installer shell' }
    """

    def run(*args, directory="", success=True):
        result = subprocess.run(args, cwd=cwd, env=dict(env, TEST_DIR=directory),
                                creationflags=subprocess.CREATE_NO_WINDOW, timeout=45,
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        output = result.stdout.decode(errors="replace")
        assert (result.returncode == 0) == success, output
        return output

    def install(directory="", success=True):
        return run(shell, "-NoProfile", "-NonInteractive", "-Command", script,
                   directory=directory, success=success)

    def running():
        # Each observation is from a fresh process, after PowerShell has exited.
        status = run(exe, "status")
        pid = re.search(r"running \(PID (\d+)\)", status)
        assert pid and url in status and read(url, "/health")["ok"], status
        return pid[1]

    check_service_requires_admin(run, shell, data)
    assert list(cwd.iterdir()) == [cwd / "sample.txt"] and not (tmp / "cache").exists()
    try:
        install(directory="missing", success=False)
        assert not downloads
        assert "checksum failed" in install(success=False).lower()
        assert len(downloads) == 1 and not exe.exists()
        env["TEST_GUIDED"] = "1"
        install()
        del env["TEST_GUIDED"]
        assert hashlib.sha256(exe.read_bytes()).hexdigest() == digest
        first = running()
        check_watcher(url, cwd)
        stamp = exe.stat().st_mtime_ns
        install()
        assert running() == first and exe.stat().st_mtime_ns == stamp
        assert len(downloads) == 2
        install(directory=str(other), success=False)
        assert running() == first and Path(read(url, "/api/integrity")["watched_path"]) == cwd.resolve()
        assert first in run(exe, "list")
        assert run(exe, "logs").strip()
        run(exe, "restart")
        assert running() != first
        run(exe, "stop")
        assert "stopped" in run(exe, "status").lower()
        with socket.socket() as probe:
            probe.settimeout(2)
            assert probe.connect_ex(("127.0.0.1", int(port))) != 0, "Server still listening after stop"
        run(exe, "start", "--port", port)
        check_watcher(url, cwd)
        run(exe, "stop", "--port", port)
        del env["TEST_MIRROR"]  # Also exercise the trusted offline -Binary path.
        install(directory=os.path.relpath(other, cwd))
        check_watcher(url, other)
        run(exe, "stop")
        token = secrets.token_hex(24)
        env["TEST_ACCESS_TOKEN"] = token
        install()
        del env["TEST_ACCESS_TOKEN"]
        for attempt in range(2):
            if attempt:
                run(exe, "restart")
            try:
                read(url, "/api/tree")
            except urllib.error.HTTPError as error:
                assert error.code == 401
            else:
                raise AssertionError("Missing token allowed")
            request = urllib.request.Request(url + "/api/tree", headers={"Authorization": "Bearer " + token})
            with HTTP.open(request, timeout=5) as response:
                assert json.load(response)["children"][0]["name"] == "sample.txt"
            state = data / "OneSVD" / "instances" / (port + ".json")
            assert token not in state.read_text(encoding="utf-8") and token not in run(exe, "logs")
        assert not (tmp / "wrong folder").exists()
    finally:
        if exe.is_file():
            run(exe, "stop", "--port", port)
    print("Passed", shell, "release checksum, shell exit, CLI, repeat launch, port conflict, restart, stop, folder and token")


def run_linux(tmp, origin, downloads, digest):
    cwd, other, data, env = make_profile(tmp)
    port = port_number(7777)
    url = "http://127.0.0.1:%d" % port
    installed = data / "OneSVD" / "quickstart" / digest / BINARY.name
    args = dict(cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True,
                stdin=subprocess.DEVNULL)
    script_url = origin + SCRIPT.name

    def cmd(*flags, local=False):
        if port != 7777:
            flags += ("--port", str(port))
        if local:
            return ["sh", str(SCRIPT), *flags]
        return ["sh", "-c", 'curl -fsSL ' + script_url + ' | sh -s -- "$@"', "onesvd", *flags]

    def stop(process):
        if process.poll() is None:
            # Terminate the entire isolated curl | sh pipeline, including the server.
            os.killpg(process.pid, signal.SIGTERM)
        process.wait(timeout=10)

    def quick(command, expected):
        with subprocess.Popen(command, **args) as child:
            try:
                output = child.communicate(timeout=25)[0].decode(errors="replace")
            finally:
                stop(child)
            assert (child.returncode == 0) == expected, output
            return output.lower()

    def check_server(folder, command, repeat):
        with subprocess.Popen(command, **args) as child:
            try:
                deadline = time.monotonic() + 25
                while True:
                    if child.poll() is not None:
                        raise AssertionError(child.stdout.read().decode(errors="replace"))
                    try:
                        report = read(url, "/api/integrity")
                        break
                    except OSError:
                        if time.monotonic() > deadline:
                            raise
                        time.sleep(.1)
                assert Path(report["watched_path"]) == folder.resolve(), report["watched_path"]
                assert read(url, "/api/tree")["children"][0]["sha256"] == hashlib.sha256(folder.name.encode()).hexdigest()
                assert hashlib.sha256(installed.read_bytes()).hexdigest() == digest
                stamp = installed.stat().st_mtime_ns
                assert "already running" in quick(repeat, True)
                assert child.poll() is None and installed.stat().st_mtime_ns == stamp
                check_watcher(url, folder)
                # Same address, different folder must fail rather than retarget an active server.
                quick(cmd("--dir", str(other if folder == cwd else cwd)), False)
                assert Path(read(url, "/api/integrity")["watched_path"]) == folder.resolve()
                assert len(downloads) == 2
            finally:
                stop(child)
        print("Passed sh", url, folder.name, "and repeated launch", flush=True)

    quick(cmd("--dir", "missing"), False)
    assert not downloads
    reason = quick(cmd(), False)
    assert "checksum" in reason or "sha-256" in reason, reason
    assert len(downloads) == 1 and not installed.exists()
    check_server(cwd, cmd(), cmd())
    stamp = installed.stat().st_mtime_ns
    # Also exercise the port override on a machine with a free default port.
    port = port_number(0)
    url = "http://127.0.0.1:%d" % port
    override = ("--dir", os.path.relpath(other, cwd))
    check_server(other, cmd(*override), cmd("--dir", str(other)))
    assert stamp == installed.stat().st_mtime_ns
    check_server(cwd, cmd(local=True), cmd(local=True))
    assert not (tmp / "wrong folder").exists()
    print("Passed corrupt download, cache reuse, port conflicts and clean vaults")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    if WINDOWS:
        parser.add_argument("--powershell", default="pwsh.exe")
        parser.add_argument("--binary", type=Path, default=BINARY, help="Compiled Rust binary for offline testing")
    parser.add_argument("--release", action="store_true", help="Require the exact pinned release binary")
    opts = parser.parse_args()
    binary = opts.binary if WINDOWS else BINARY
    with tempfile.TemporaryDirectory(prefix="onesvd-quick-") as folder, mirror(binary.read_bytes(), opts.release) as settings:
        if WINDOWS:
            run_windows(Path(folder), opts.powershell, binary, *settings)
        else:
            run_linux(Path(folder), *settings)
