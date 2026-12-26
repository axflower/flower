"""Stage only the pinned offline AI bundle for the Windows packaging job."""

import hashlib
from pathlib import Path
import sys
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
from scripts import package_ai_assets


# Pin the archive independently of its download URL. Update these values and
# the workflow URL together when data/ai/manifest.json changes.
ARCHIVE_SHA256 = "d72617769a6517086e97956e197283bcc1b69d837af90150f1f71144b0900965"
PREFIX = "flower-0.7.21-windows-x64/ai/"


def stage(archive: Path, destination: Path) -> None:
    with archive.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != ARCHIVE_SHA256:
            raise ValueError("Unexpected AI source archive digest")
        stream.seek(0)
        with ZipFile(stream) as source:
            payload = {
                name: source.read(PREFIX + name)
                for name in package_ai_assets.BUNDLE_FILES
            }
    # Trust the current checkout's manifest, never one supplied by a download.
    package_ai_assets.verify_payload(payload, ROOT)
    destination.mkdir()
    for name, contents in payload.items():
        with (destination / name).open("xb") as file:
            file.write(contents)
    print(f"Verified and staged {len(payload)} offline AI files")


if __name__ == "__main__":
    stage(Path(sys.argv[1]), Path(sys.argv[2]))
