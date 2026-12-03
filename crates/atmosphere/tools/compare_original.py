"""在两个独立 Vulkan 设备上对照原始 WGSL 与引擎 Slang 的完整求解表。"""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--original", type=Path, required=True, help="Sky Tracer repository")
parser.add_argument("--target-dir", type=Path, help="Reusable Cargo target directory")
args = parser.parse_args()
crate = Path(__file__).resolve().parents[1]
quote = lambda path: json.dumps(path.resolve().as_posix())
with tempfile.TemporaryDirectory(prefix="sky-original-compare-") as temporary:
    project = Path(temporary)
    (project / "src").mkdir()
    (project / "src/main.rs").write_text(
        (crate / "tools/compare_original.rs").read_text(encoding="utf-8"), encoding="utf-8"
    )
    manifest = '\n'.join([
        '[package]', 'name="sky-original-compare"', 'version="0.1.0"', 'edition="2024"',
        '[dependencies]',
        'sky-realtime={path=' + quote(args.original / 'crates/sky-realtime') + '}',
        'atmosphere={path=' + quote(crate) + ',features=["vulkan"]}',
        'laser_compute={path=' + quote(crate.parent / 'laser_compute') + '}',
        'wgpu29={package="wgpu",version="=29.0.4"}', 'pollster="0.4"', 'half="2"',
    ])
    (project / "Cargo.toml").write_text(manifest, encoding="utf-8")
    command = ["cargo", "run", "--release", "--manifest-path", str(project / "Cargo.toml")]
    if args.target_dir:
        command.extend(["--target-dir", str(args.target_dir.resolve())])
    subprocess.run(command, check=True)
