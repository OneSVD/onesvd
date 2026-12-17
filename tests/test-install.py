"""Exercise the real quickstart commands on loopback, with no external downloads."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import socket
import subprocess
import tempfile
import threading
import time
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
    digest = hashlib.sha256(binary).hexdigest()
    if release:
        assert digest in script, "Local binary differs from the pinned release"
    else:
        script = re.sub(r"[0-9a-f]{64}", digest, script)
    requests = []
    asset = "onesvd-rust-windows-x64.exe" if WINDOWS else "onesvd-rust-linux-x64"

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


def run_tests(tmp, shell, origin, downloads, digest):
    port = port_number(7777)
    url = "http://127.0.0.1:%d" % port
    cwd, other = tmp / "current folder", tmp / "other [1] & files"
    cwd.mkdir()
    other.mkdir()
    for folder in cwd, other:
        (folder / "sample.txt").write_bytes(folder.name.encode())
    data = tmp / "app data"
    env = {k: v for k, v in os.environ.items() if not k.startswith("ONESVD_")}
    env.update(LOCALAPPDATA=str(data), XDG_DATA_HOME=str(data), ONESVD_CACHE_DIR=str(tmp / "cache"),
               ONESVD_ROOT=str(tmp / "wrong folder"), NO_PROXY="127.0.0.1", no_proxy="127.0.0.1")
    installed = data / "OneSVD" / "quickstart" / digest / BINARY.name
    args = dict(cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=not WINDOWS,
                stdin=subprocess.DEVNULL, creationflags=subprocess.CREATE_NO_WINDOW if WINDOWS else 0)
    directory = "-Dir" if WINDOWS else "--dir"
    port_flag = "-Port" if WINDOWS else "--port"
    script_url = origin + SCRIPT.name

    def cmd(*flags, local=False):
        if port != 7777:
            flags += (port_flag, str(port))
        if WINDOWS:
            def quote(value):
                return "'" + str(value).replace("'", "''") + "'"
            start = ("& " + quote(SCRIPT) if local else
                     "& ([scriptblock]::Create((Invoke-RestMethod '" + script_url + "')))")
            return [shell, "-NoProfile", "-NonInteractive", "-Command",
                    start + " " + " ".join(quote(v) if i % 2 else v for i, v in enumerate(flags))]
        if local:
            return ["sh", str(SCRIPT), *flags]
        return ["sh", "-c", 'curl -fsSL ' + script_url + ' | sh -s -- "$@"', "onesvd", *flags]

    def stop(process):
        if process.poll() is None:
            if WINDOWS:
                # Only the new PowerShell child and the server it launched.
                subprocess.run(["taskkill.exe", "/PID", str(process.pid), "/T", "/F"],
                               check=True, stdout=subprocess.DEVNULL)
            else:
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

    def read(route):
        with HTTP.open(url + route, timeout=2) as response:
            return json.load(response)

    def check_server(folder, command, repeat):
        with subprocess.Popen(command, **args) as child:
            try:
                deadline = time.monotonic() + 25
                while True:
                    if child.poll() is not None:
                        raise AssertionError(child.stdout.read().decode(errors="replace"))
                    try:
                        report = read("/api/integrity")
                        break
                    except OSError:
                        if time.monotonic() > deadline:
                            raise
                        time.sleep(.1)
                assert Path(report["watched_path"]) == folder.resolve(), report["watched_path"]
                assert read("/api/tree")["children"][0]["sha256"] == hashlib.sha256(folder.name.encode()).hexdigest()
                assert hashlib.sha256(installed.read_bytes()).hexdigest() == digest
                stamp = installed.stat().st_mtime_ns
                assert "already running" in quick(repeat, True)
                assert child.poll() is None and installed.stat().st_mtime_ns == stamp
                marker = folder / "new file.txt"
                marker.write_bytes(b"watcher check")
                deadline = time.monotonic() + 10
                while not any(entry["name"] == marker.name for entry in read("/api/tree")["children"]):
                    if time.monotonic() > deadline:
                        raise AssertionError("The live watcher missed a file")
                    time.sleep(.1)
                marker.unlink()
                # Same address, different folder must fail rather than retarget an active server.
                quick(cmd(directory, str(other if folder == cwd else cwd)), False)
                assert Path(read("/api/integrity")["watched_path"]) == folder.resolve()
                assert len(downloads) == 2
                assert list(folder.iterdir()) == [folder / "sample.txt"]
            finally:
                stop(child)
        print("Passed", shell, url, folder.name, "and repeated launch", flush=True)

    quick(cmd(directory, "missing"), False)
    assert not downloads
    reason = quick(cmd(), False)
    assert "checksum" in reason or "sha-256" in reason, reason
    assert len(downloads) == 1 and not installed.exists()
    check_server(cwd, cmd(), cmd())
    stamp = installed.stat().st_mtime_ns
    # Also exercise the port override on a machine with a free default port.
    port = port_number(0)
    url = "http://127.0.0.1:%d" % port
    override = (directory, os.path.relpath(other, cwd))
    check_server(other, cmd(*override), cmd(directory, str(other)))
    assert stamp == installed.stat().st_mtime_ns
    if shell != "powershell.exe":
        check_server(cwd, cmd(local=True), cmd(local=True))
    assert not (tmp / "wrong folder").exists()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--release", action="store_true", help="Require the exact pinned release binary")
    parser.add_argument("--powershell", default="pwsh.exe")
    opts = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="onesvd-quick-") as folder:
        with mirror(BINARY.read_bytes(), opts.release) as settings:
            run_tests(Path(folder), opts.powershell if WINDOWS else "sh", *settings)
    print("Passed corrupt download, cache reuse, port conflicts and clean vaults")
