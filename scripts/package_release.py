"""Create the platform ZIP and its SHA-256 sidecar after cargo build --release."""

import argparse
import hashlib
from pathlib import Path
import plistlib
import shutil
import subprocess
import tempfile
import zipfile


def package(target, platform, arch, version):
    output = Path("dist")
    output.mkdir(exist_ok=True)
    archive_path = output / f"GCA-Launcher-{platform}-{arch}.zip"
    executable = "gca-launcher.exe" if platform == "windows" else "gca-launcher"
    binary = Path("target") / target / "release" / executable

    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        if platform == "macos":
            bundle = root / "GCA Launcher.app"
            contents = bundle / "Contents"
            destination = contents / "MacOS" / executable
            destination.parent.mkdir(parents=True)
            resources = contents / "Resources"
            resources.mkdir()
            shutil.copy2("assets/AppIcon.icns", resources / "AppIcon.icns")
            with (contents / "Info.plist").open("wb") as file:
                plistlib.dump(
                    {
                        "CFBundleIdentifier": "com.GermanCGArtist.GCA-Launcher",
                        "CFBundleName": "GCA Launcher",
                        "CFBundleDisplayName": "GCA Launcher",
                        "CFBundleExecutable": executable,
                        "CFBundlePackageType": "APPL",
                        "CFBundleIconFile": "AppIcon.icns",
                        "CFBundleShortVersionString": version,
                        "CFBundleVersion": version,
                        "NSHighResolutionCapable": True,
                    },
                    file,
                )
        else:
            destination = root / executable

        shutil.copy2(binary, destination)
        shutil.copy2("LICENSE", root / "LICENSE")
        if platform == "macos":
            subprocess.run(["codesign", "--force", "--sign", "-", bundle], check=True)
            subprocess.run(["codesign", "--verify", "--strict", bundle], check=True)

        with zipfile.ZipFile(archive_path, "w", zipfile.ZIP_DEFLATED) as archive:
            for path in sorted(root.rglob("*")):
                if path.is_file():
                    archive.write(path, path.relative_to(root))

    with archive_path.open("rb") as file:
        digest = hashlib.file_digest(file, "sha256").hexdigest()
    archive_path.with_suffix(".zip.sha256").write_text(
        f"{digest}  {archive_path.name}\n", encoding="utf-8", newline="\n"
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target")
    parser.add_argument("platform", choices=("macos", "windows", "linux"))
    parser.add_argument("arch")
    parser.add_argument("version")
    package(**vars(parser.parse_args()))
