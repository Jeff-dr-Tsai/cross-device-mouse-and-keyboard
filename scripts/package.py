"""Package a tested binary without including the local workspace or profiles."""
import argparse
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import tempfile
import zipfile

APP = "cross-device-mouse-and-keyboard"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=["windows", "linux"])
    parser.add_argument("binary", type=Path)
    parser.add_argument("tag")
    args = parser.parse_args()
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", args.tag):
        parser.error("Expected a release tag such as v0.3.0")
    windows = args.platform == "windows"
    filename = APP + (".exe" if windows else "")
    if args.binary.name != filename or not args.binary.is_file():
        parser.error(f"Expected the built {filename}")
    if not windows or sys.platform == "win32":
        version = subprocess.check_output([args.binary.resolve(), "--version"], text=True)
        if version.strip() != f"{APP} {args.tag[1:]}":
            parser.error("Tag does not match the compiled version")

    target = Path("dist")
    target.mkdir(exist_ok=True)
    suffix = ".zip" if windows else ".tar.gz"
    name = f"{APP}-{args.platform}-x64-{args.tag}{suffix}"
    with tempfile.TemporaryDirectory(dir=target) as work:
        stage = Path(work)
        notices = stage / "THIRD_PARTY_NOTICES.txt"
        with notices.open("wb") as output:
            subprocess.run([sys.executable, "-X", "utf8", "scripts/dependencies.py",
                            "--notices"], stdout=output, check=True)
        files = {
            filename: args.binary,
            "START-HERE.txt" if windows else "quick-start.md": Path("docs/quick-start.md"),
            notices.name: notices,
        }
        for path in ("LICENSE", "SECURITY.md", "settings.example.toml"):
            files[path] = Path(path)
        archive = stage / name
        if windows:
            with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as out:
                for dest, source in files.items():
                    out.write(source, dest)
            with zipfile.ZipFile(archive) as check:
                if check.testzip() or set(check.namelist()) != set(files):
                    raise RuntimeError("Invalid Windows archive")
        else:
            with tarfile.open(archive, "w:gz") as out:
                for dest, source in files.items():
                    out.add(source, arcname=dest, recursive=False)
            with tarfile.open(archive) as check:
                if set(check.getnames()) != set(files) or not check.getmember(APP).mode & 0o111:
                    raise RuntimeError("Invalid Linux archive or missing execute permission")
        archive.replace(target / name)
    print(target / name)


if __name__ == "__main__":
    main()
