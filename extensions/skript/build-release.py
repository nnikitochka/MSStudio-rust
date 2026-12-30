#!/usr/bin/env python3
"""Собрать MS Studio и отдельное доверенное расширение локально и офлайн."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path)
    args = parser.parse_args()
    addon = Path(__file__).resolve().parent
    workspace = addon.parent.parent
    target = (args.target_dir or workspace / "target").resolve()
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    suffix = ".exe" if os.name == "nt" else ""
    common = ["cargo", "build", "--release", "--locked", "--offline", "-j1"]
    subprocess.run(common, cwd=addon, env=env, check=True)
    release = target / "release"
    program = release / f"msstudio-language-skript{suffix}"
    with program.open("rb") as source:
        digest = hashlib.file_digest(source, "sha256").hexdigest()
    excluded = [(["plugins", "Skript", name], subtree) for name, subtree in [
        ("config.sk", False),
        ("features.sk", False),
        ("aliases", True),
        ("aliases-*", True),
    ]]
    descriptor = [{
        "id": "skript",
        "name": "Skript",
        "sha256": digest,
        "extensions": ["sk"],
        "artifact_owner": "Skript",
        "exclusions": [
            {"components": parts, "subtree": subtree} for parts, subtree in excluded
        ],
    }]
    env["MSSTUDIO_RELEASE_LANGUAGE_PROVIDERS"] = json.dumps(descriptor, separators=(",", ":"))
    subprocess.run(common, cwd=workspace, env=env, check=True)

    directory = release / "language-providers"
    directory.mkdir(exist_ok=True)
    if directory.is_symlink() or not directory.is_dir():
        raise OSError("каталог установки языковых провайдеров недоверенный")
    destination = directory / f"msstudio-language-skript{suffix}"
    fd, temporary = tempfile.mkstemp(prefix=".skript-", dir=directory)
    os.close(fd)
    try:
        shutil.copy2(program, temporary)
        os.replace(temporary, destination)
    finally:
        Path(temporary).unlink(missing_ok=True)
    print(release / f"msstudio{suffix}")
    print(destination)


if __name__ == "__main__":
    main()
