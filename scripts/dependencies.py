"""List the locked crates. Optionally collect their packaged license notices."""
import argparse
import json
from pathlib import Path
import subprocess


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--notices", action="store_true")
    args = parser.parse_args()
    data = json.loads(subprocess.check_output([
        "cargo", "metadata", "--offline", "--locked", "--format-version", "1",
    ]))
    crates = sorted(
        (p for p in data["packages"] if p["source"]),
        key=lambda p: (p["name"], p["version"]),
    )
    print("# Third-party Rust dependencies\n")
    print("All registry packages in Cargo.lock, including build and platform-specific")
    print("dependencies. Each package retains the licenses declared by its authors.\n")
    if not args.notices:
        print("Generated with `python3 scripts/dependencies.py`.\n")
        print("| Package | Version | Declared license |")
        print("| --- | --- | --- |")
    for package in crates:
        name = package["name"]
        version = package["version"]
        license_id = package["license"] or "See upstream license file"
        url = f"https://crates.io/crates/{name}/{version}"
        if not args.notices:
            print(f"| [{name}]({url}) | {version} | {license_id} |")
            continue
        print(f"\n## {name} {version}\n\n{url}\n{license_id}\n")
        root = Path(package["manifest_path"]).parent
        files = sorted(p for p in root.rglob("*") if p.is_file() and
                       p.name.upper().startswith(("LICENSE", "COPYING", "NOTICE",
                                                  "UNLICENSE", "THIRDPARTYNOTICES")))
        if not files:
            print("License text is available from the upstream project.")
            print(package["repository"] or url)
        for path in files:
            print(f"\n--- {path.relative_to(root)} ---\n")
            print(path.read_text(encoding="utf-8"))


if __name__ == "__main__":
    main()
