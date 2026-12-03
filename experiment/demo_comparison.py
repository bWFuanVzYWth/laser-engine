"""从实际 demo 采集三组质量序列和交错计时。"""
from pathlib import Path
import re
import sys

from tune import run
from sampling import save

ROOT = Path("target/experiment/demo-comparison")
METHODS = {
    "conditional": ("cornell_box_restir", ["--conditional-paired"]),
    "restir": ("cornell_box_restir", []),
    "pt": ("cornell_box", []),
}
SEEDS = (39133, 981241)


def demo(name, width, height, *args):
    exe, flags = METHODS[name]
    return run(Path("target/release") / (exe + ".exe"), "--headless", *flags,
               "--bounces", 10, "--width", width, "--height", height, *args)


def capture():
    ROOT.mkdir(parents=True, exist_ok=False)
    demo("pt", 128, 128, "--frames", 16384, "--seed", 9123456, "--output", ROOT / "aa-ref.pfm")
    for name in METHODS:
        for seed in SEEDS:
            demo(name, 128, 128, "--frames", 256, "--frames-dir", ROOT / f"{name}-{seed}", "--seed", seed)
    rows = []
    for w, h, n in [(128, 128, 512), (1920, 1080, 80)]:
        names = list(METHODS)
        for i in range(5):
            for k in range(3):
                name = names[(i+k)%3]
                output = demo(name, w, h, "--frames", n, "--seed", SEEDS[0])
                ms = float(re.search(r"steady frame mean ([0-9.]+) ms", output)[1])
                rows.append([name, w, h, i+1, ms])
    save(ROOT/"timings.csv", ["method","width","height","round","ms"], rows)


if __name__=="__main__":
    if "--analyze" in sys.argv:
        from demo_report import analyze
        analyze()
    else:
        capture()
