#!/usr/bin/env python3
"""On-demand UI Lab. Uses only Python's standard library and Cargo."""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import subprocess
import stat
import math
import sys
import time
import uuid

# Windows console/redirected streams can use a non-Cyrillic code page.
for stream in (sys.stdout, sys.stderr):
    if hasattr(stream, "reconfigure"):
        stream.reconfigure(encoding="utf-8", errors="backslashreplace")

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "target" / "ui-lab"
CASES = {entry["id"]: entry for entry in json.loads(
    (ROOT / "tools/ui-lab/cases.json").read_text(encoding="utf-8"))}
TEST = "ui::test_support::ui_lab::dispatch"


def compile_runner(profile: str) -> Path:
    start = time.monotonic()
    command = ["cargo", "test", "--locked", "--offline", "--bin", "msstudio",
               "--profile", profile, "--no-run", "--message-format=json", "-j", "2"]
    print(f"UI Lab: preparing {profile} test binary...", file=sys.stderr, flush=True)
    artifact = None
    with subprocess.Popen(command, cwd=ROOT, stdout=subprocess.PIPE,
                          text=True, encoding="utf-8", errors="replace") as process:
        assert process.stdout is not None
        for line in process.stdout:
            try:
                event = json.loads(line)
            except json.JSONDecodeError:
                print(line.rstrip(), file=sys.stderr)
                continue
            if event.get("reason") == "compiler-message":
                print(event.get("message", {}).get("rendered") or "", file=sys.stderr, end="")
            if (event.get("reason") == "compiler-artifact" and event.get("executable")
                    and event.get("target", {}).get("name") == "msstudio"
                    and "bin" in event.get("target", {}).get("kind", [])
                    and event.get("profile", {}).get("test")):
                artifact = Path(event["executable"])
        status = process.wait()
    if status or artifact is None:
        raise SystemExit("UI Lab could not prepare the test binary")
    print(f"UI Lab: binary ready in {time.monotonic()-start:.2f} s", file=sys.stderr)
    return artifact


def select(args: argparse.Namespace) -> list[dict]:
    selected = list(CASES) if args.cases == "all" else args.cases.split(",")
    if len(set(selected)) != len(selected) or any(c not in CASES for c in selected):
        raise SystemExit("Unknown or duplicate case; run list")
    result = []
    for case in selected:
        variants = [args.variant] if args.variant else ["normal"]
        if args.matrix == "states":
            variants = CASES[case]["variants"]
        if any(v not in CASES[case]["variants"] for v in variants):
            raise SystemExit(f"Unknown variant for {case}: {variants}")
        for variant in variants:
            configs = [(args.dpi, args.viewport)]
            if args.matrix == "compact":
                configs = [(100, "normal"), (110, "normal"), (150, "compact")]
            for dpi, viewport in configs:
                result.append({"case": case, "variant": variant, "dpi": dpi, "viewport": viewport, "size_override": args.size})
    # Only split the built-in states matrix. Each Rust request stays bounded,
    # and reference comparisons must still refer to one run directory.
    can_split = args.matrix == "states" and not getattr(args, "against", None)
    if not result or (len(result) > 64 and not can_split):
        raise SystemExit("Batch must contain 1–64 unique scenes; split larger suites")
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    listing = commands.add_parser("list", help="list actual fixtures without compilation")
    listing.add_argument("--json", action="store_true")
    for mode in ("render", "check"):
        cmd = commands.add_parser(mode, help="PNG + geometry" if mode == "render" else "geometry only, no GPU")
        cmd.add_argument("cases", help="comma-separated case IDs, or all")
        cmd.add_argument("--variant")
        if mode == "render":
            cmd.add_argument("--against", help="explicit prior run ID for PNG diff")
        cmd.add_argument("--dpi", type=int, choices=[90,100,110,125,150], default=110)
        cmd.add_argument("--viewport", choices=["normal","compact"], default="normal")
        cmd.add_argument("--size", type=int, nargs=2, metavar=("WIDTH","HEIGHT"), help="custom physical resolution")
        if mode == "render":
            target = cmd.add_mutually_exclusive_group()
            target.add_argument("--element", help="semantic, paint:N or interactive:N ID from layout.json")
            target.add_argument("--region", type=float, nargs=4, metavar=("X","Y","W","H"), help="crop in logical points")
        cmd.add_argument("--matrix", choices=["compact","states"])
        cmd.add_argument("--profile", choices=["release","dev"], default="release",
                         help="release reuses existing cache; dev is incremental after its first build")
    args = parser.parse_args()
    if args.command == "list":
        if args.json:
            print(json.dumps(list(CASES.values()), ensure_ascii=False))
        else:
            for case, entry in CASES.items():
                print(f"{case:15} {entry['description']} ({', '.join(entry['variants'])})")
        return 0
    cases = select(args)
    if args.size and not (280 <= args.size[0] <= 2560 and 240 <= args.size[1] <= 1800 and args.size[0]*args.size[1] <= 4_000_000):
        raise SystemExit("Resolution outside bounded UI Lab range")
    if (getattr(args,"element",None) or getattr(args,"region",None)) and len(cases)!=1:
        raise SystemExit("Component cropping requires one scene")
    reference_id = getattr(args, "against", None)
    if reference_id is not None and (len(reference_id) != 32 or any(ch not in "0123456789abcdefABCDEF" for ch in reference_id)):
        raise SystemExit("Invalid reference run ID")
    element = getattr(args, "element", None)
    if element is not None and not 0 < len(element.encode("utf-8")) <= 160:
        raise SystemExit("Invalid component ID")
    region = getattr(args, "region", None)
    if region is not None and (not all(math.isfinite(n) for n in region) or region[2] <= 0 or region[3] <= 0):
        raise SystemExit("Invalid component region")
    executable = compile_runner(args.profile)
    for start in range(0, len(cases), 64):
        status = run_batch(executable, args.command, cases[start:start + 64],
                           reference_id, element, region)
        if status:
            return status
    return 0


def run_batch(executable: Path, command: str, cases: list[dict], reference_id,
              element, region) -> int:
    run = OUT / uuid.uuid4().hex
    run.mkdir(parents=True, exist_ok=False)
    run = run.resolve(strict=True)
    request = run / "request.json"
    with request.open("x", encoding="utf-8") as file:
        json.dump({"schema":1,"render":command=="render","cases":cases,
                   "against":reference_id,"element":element,
                   "region":region}, file, allow_nan=False)
    env = os.environ.copy()
    env["MSSTUDIO_UI_LAB_REQUEST"] = str(request)
    result = subprocess.run([str(executable), TEST, "--exact", "--ignored", "--nocapture",
                             "--test-threads=1"], cwd=ROOT, env=env)
    summary = run / "summary.json"
    print(f"UI Lab result: {summary}", flush=True)
    if not summary.exists() and not summary.is_symlink():
        return result.returncode or 1
    limit = 256 * 1024
    meta = summary.lstat()
    if not stat.S_ISREG(meta.st_mode) or summary.resolve(strict=True) != summary or meta.st_size > limit:
        raise SystemExit("Unsafe or oversized UI Lab summary")
    with summary.open("rb") as file:
        opened = os.fstat(file.fileno())
        if not stat.S_ISREG(opened.st_mode) or opened.st_size > limit:
            raise SystemExit("Unsafe or oversized UI Lab summary")
        payload = file.read(limit + 1)
    if len(payload) > limit:
        raise SystemExit("Oversized UI Lab summary")
    data = json.loads(payload)
    print(json.dumps(data, ensure_ascii=False, indent=2))
    return result.returncode or (2 if data["status"] == "review_required" else int(data["status"] != "pass"))


if __name__ == "__main__":
    sys.exit(main())
