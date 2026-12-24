"""Refresh the portable snapshot for clean checkouts and CI."""
from pathlib import Path
import shutil
root = Path(__file__).resolve().parents[1]
src = root.parent / "AES_Intelligence"
dest = root / "vendor" / "AES_Intelligence"
for name in ["Cargo.toml", "Cargo.lock", "LICENSE", "src/lib.rs"]:
    (dest / name).parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(src / name, dest / name)
