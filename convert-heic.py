"""Makes JPEG copies of the HEIC photos in an extracted notes folder.

    .venv\\Scripts\\python convert-heic.py FOLDER

Originals are left alone. Copies go to FOLDER/notes-photos, and finished ones are
skipped, so it can be run again after an interruption.
"""

import os
import re
import sys
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

from PIL import Image, ImageOps
from pillow_heif import register_heif_opener

MAX_SIDE = 2560
UUID = re.compile(r"^[0-9A-Fa-f]{8}(-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}$")


def convert(job):
    source, target = job
    partial = target.with_suffix(".partial")
    try:
        register_heif_opener()
        with Image.open(source) as image:
            image = ImageOps.exif_transpose(image)
            image.thumbnail((MAX_SIDE, MAX_SIDE))
            image.convert("RGB").save(
                partial, "JPEG", quality=85, icc_profile=image.info.get("icc_profile")
            )
        os.replace(partial, target)
        return None
    except Exception as error:  # one bad photo shouldn't stop the rest
        partial.unlink(missing_ok=True)
        return f"{source}: {error}"


def main():
    if len(sys.argv) != 2 or not Path(sys.argv[1]).is_dir():
        sys.exit(__doc__)
    root = Path(sys.argv[1])
    out = root / "notes-photos"
    out.mkdir(exist_ok=True)
    jobs = {}
    for source in sorted(root.glob("AppDomainGroup-group.com.apple.notes/**/Media/**/*")):
        if source.suffix.lower() in (".heic", ".heif") and source.is_file():
            # .../Media/<media id>/<generation>/<name>
            parts = source.relative_to(root).parts
            media = parts[parts.index("Media") + 1]
            target = out / f"{media}.jpg"
            if UUID.match(media) and not target.exists():
                jobs[target] = source
    print(f"Converting {len(jobs)} photos...")
    with ProcessPoolExecutor(max(1, min(8, (os.cpu_count() or 2) // 2))) as pool:
        failures = [e for e in pool.map(convert, [(s, t) for t, s in jobs.items()], chunksize=4) if e]
    print(f"Converted {len(jobs) - len(failures)} photos into {out}")
    for failure in failures:
        print("  failed:", failure)
    sys.exit(bool(failures))


if __name__ == "__main__":
    main()
