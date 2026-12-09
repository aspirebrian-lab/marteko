"""Package a native CLI with the SDK needed by its generated Cargo projects."""

import hashlib
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
from pathlib import Path

root = Path(__file__).resolve().parents[1]
platform, arch, tag = sys.argv[1:]
manifest = (root / "Cargo.toml").read_text(encoding="utf-8")
version = tomllib.loads(manifest)["workspace"]["package"]["version"]
if tag != f"v{version}":
    raise SystemExit(f"Tag {tag} must match Cargo version v{version}")

crates = ("marteko", "marteko-lang", "marteko-server", "martekodb")
sdk_manifest, count = re.subn(
    r"^members = \[.*?^\]", "members = [" + ", ".join(f'"{c}"' for c in crates) + "]",
    manifest, flags=re.MULTILINE | re.DOTALL,
)
if count != 1:
    raise SystemExit("Cannot find workspace members in Cargo.toml")

out = root / "target" / "release-bundles"
out.mkdir(parents=True, exist_ok=True)
name = f"marteko-{platform}-{arch}"
windows = platform == "windows"
suffix = ".exe" if windows else ""
archive = out / (name + (".zip" if windows else ".tar.gz"))
with tempfile.TemporaryDirectory() as stage:
    bundle = Path(stage)
    sdk = bundle / "sdk"
    sdk.mkdir()
    (sdk / "Cargo.toml").write_text(sdk_manifest, encoding="utf-8")
    for path in ("LICENSE", "Cargo.lock"):
        shutil.copyfile(root / path, sdk / path)

    sdk_paths = [f"{crate}/{path}" for crate in crates for path in ("Cargo.toml", "src", "assets")]
    tracked = subprocess.check_output(["git", "ls-files", "-z", "--", *sdk_paths], cwd=root)
    for path in filter(None, tracked.decode("utf-8").split("\0")):
        destination = sdk / path
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(root / path, destination)

    (bundle / "bin").mkdir()
    for binary in ("marteko", "mko"):
        executable = binary + suffix
        shutil.copy2(root / "target" / "release" / executable, bundle / "bin" / executable)

    if windows:
        shutil.make_archive(str(out / name), "zip", bundle)
    else:
        with tarfile.open(archive, "w:gz") as packed:
            for entry in ("bin", "sdk"):
                packed.add(bundle / entry, arcname=entry)

with archive.open("rb") as asset:
    checksum = hashlib.file_digest(asset, "sha256").hexdigest()
archive.with_name(archive.name + ".sha256").write_text(checksum + "\n", encoding="ascii")
print(archive)
