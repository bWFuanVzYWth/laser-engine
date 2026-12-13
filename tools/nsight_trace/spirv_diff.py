"""对照两个构建中的同名 SPIR-V。输出静态计数，不按指令增减判定性能。"""
import argparse
from collections import Counter
import csv
from pathlib import Path
import re
import subprocess
import sys


def inspect(path, dump):
    subprocess.run(["spirv-val", "--target-env", "vulkan1.3", path], check=True)
    asm = subprocess.check_output(["spirv-dis", "--raw-id", path], encoding="utf-8")
    if dump:
        dump.mkdir(parents=True, exist_ok=True)
        (dump / path.with_suffix(".spvasm").name).write_text(asm, encoding="utf-8")
    counts = Counter()
    for match in re.finditer(r"^\s*(?:%\d+ = )?(Op\w+)\b(.*)$", asm, re.M):
        op, operands = match.groups()
        if op == "OpExtInst":
            # 前两项为结果类型和指令集 ID。保留扩展名以区分 Fma、Asin 等。
            op += "." + operands.split()[2]
        counts[op] += 1
    return counts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference", type=Path, help="reference SPIR-V directory")
    parser.add_argument("candidate", type=Path, help="candidate SPIR-V directory")
    parser.add_argument("names", nargs="*", help="module file names, default: all reference modules")
    parser.add_argument("--dump", type=Path, help="write raw-id disassemblies for both sides")
    parser.add_argument("--details", action="store_true", help="include per-opcode changes")
    args = parser.parse_args()
    names = args.names or sorted(p.name for p in args.reference.glob("*.spv"))
    if not names:
        parser.error("no reference modules")
    rows = csv.writer(sys.stdout, lineterminator="\n")
    rows.writerow(["module", "metric", "reference", "candidate", "delta"])
    for name in names:
        a = inspect(args.reference / name, args.dump and args.dump / "reference")
        b = inspect(args.candidate / name, args.dump and args.dump / "candidate")
        for counts in (a, b):
            counts["total"] = sum(counts.values())
        keys = ["total", "OpBranchConditional", "OpPhi", "OpImageFetch", "OpImageSampleExplicitLod"]
        if args.details:
            keys += sorted(k for k in a.keys() | b.keys() if k not in keys and a[k] != b[k])
        for key in keys:
            rows.writerow([name, key, a[key], b[key], b[key] - a[key]])


if __name__ == "__main__":
    main()
