"""Install a local release bundle and exercise the CLI outside the checkout."""

import os
import signal
import socket
import subprocess
import sys
import tempfile
import time
import tomllib
import urllib.request
from pathlib import Path

root = Path(__file__).resolve().parents[1]
windows = os.name == "nt"
exe = ".exe" if windows else ""
installer = (
    [str(Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"),
     "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(root / "scripts/install.ps1")]
    if windows else ["sh", str(root / "scripts/install.sh")]
)

with tempfile.TemporaryDirectory(prefix="marteko install ") as folder:
    probe = Path(folder)
    install = probe / "Marteko's SDK"
    env = dict(os.environ, MARTEKO_INSTALL_DIR=str(install), MARTEKO_NO_PATH="1")
    if windows:
        # A PowerShell 7 runner must not pass its module locations to Windows PowerShell.
        env.pop("PSModulePath", None)
    if len(sys.argv) > 1:
        env["MARTEKO_RELEASE_DIR"] = sys.argv[1]
    subprocess.run(installer, cwd=probe, env=env, check=True, timeout=300)

    cargo = Path(env.get("CARGO_HOME", Path.home() / ".cargo")) / "bin"
    env["PATH"] = os.pathsep.join((str(install / "bin"), str(cargo), env["PATH"]))
    cli = install / "bin" / f"marteko{exe}"
    subprocess.run([install / "bin" / f"mko{exe}", "--version"], env=env, check=True)
    subprocess.run([cli, "new", "pens"], cwd=probe, env=env, check=True)
    project = probe / "pens"

    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    (project / "Marteko.toml").write_text(f'port = {port}\napi_proxy = ""\n', encoding="utf-8")
    log_path = probe / "dev.log"
    with log_path.open("wb") as log:
        dev = subprocess.Popen(
            [cli, "dev"], cwd=project, env=env, stdout=log, stderr=subprocess.STDOUT,
            start_new_session=not windows,
        )
        try:
            for attempt in range(240):
                if dev.poll() is not None:
                    raise RuntimeError("The installed dev server exited")
                try:
                    with urllib.request.urlopen(f"http://127.0.0.1:{port}/app.wasm", timeout=1) as app:
                        if app.read(4) == b"\0asm":
                            break
                except OSError:
                    pass
                time.sleep(0.5)
            else:
                raise RuntimeError("The installed dev server did not build WebAssembly")
            manifests = list((project / ".marteko").rglob("Cargo.toml"))
            generated = [tomllib.loads(file.read_text(encoding="utf-8")) for file in manifests]
            dependency = next(manifest["dependencies"]["marteko"]["path"]
                              for manifest in generated if "marteko" in manifest.get("dependencies", {}))
            assert Path(dependency).resolve() == (install / "sdk/marteko").resolve(), dependency
            print("Installed CLI created and served an app using the bundled SDK.")
        except Exception:
            print(log_path.read_text(encoding="utf-8", errors="replace"), file=sys.stderr)
            raise
        finally:
            if dev.poll() is None:
                if windows:
                    subprocess.run(["taskkill", "/T", "/F", "/PID", str(dev.pid)], capture_output=True)
                else:
                    os.killpg(dev.pid, signal.SIGTERM)
                dev.wait(timeout=10)
