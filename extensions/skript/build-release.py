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


def sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def read_catalogs(manifest):
    if manifest is None:
        return [], []
    if manifest.stat().st_size > 128 * 1024:
        raise ValueError("список справочников слишком большой")
    items = json.loads(manifest.read_text(encoding="utf-8"))
    if not isinstance(items, list) or len(items) > 512:
        raise ValueError("ожидается ограниченный список версионных справочников")
    files = []
    used_names = set()
    for item in items:
        if not isinstance(item, dict) or set(item) - {"name", "version", "file", "sha256", "reference"}:
            raise ValueError("в списке справочников неизвестные поля")
        name, version, file, digest = (item[key] for key in ("name", "version", "file", "sha256"))
        for part in (name, version):
            if not isinstance(part, str) or not 1 <= len(part) <= 128 or not part.isascii() or any(
                not ch.isalnum() and ch not in ".+_-"
                for ch in part
            ):
                raise ValueError("неподдерживаемое имя или версия справочника")
        if file != f"{name}@{version}.json" or file.casefold() in used_names:
            raise ValueError("неканоническое или повторное имя файла справочника")
        used_names.add(file.casefold())
        path = manifest.parent / file
        if path.is_symlink() or not path.is_file() or path.stat().st_size > 4 * 1024 * 1024:
            raise ValueError("недопустимый файл справочника")
        if digest != sha256(path):
            raise ValueError(f"не совпадает SHA-256 справочника {file}")
        files.append(path)
    return items, files


def copy_atomic(source, destination):
    fd, temporary = tempfile.mkstemp(prefix=".skript-", dir=destination.parent)
    os.close(fd)
    try:
        shutil.copy2(source, temporary)
        os.replace(temporary, destination)
    finally:
        Path(temporary).unlink(missing_ok=True)


def read_notices(manifest, entries):
    if manifest is None:
        return [], None
    directory = manifest.parent / "notices"
    if directory.is_symlink():
        raise ValueError("каталог сведений об источниках недоверенный")
    notices = []
    for item in entries:
        path = directory / (Path(item["file"]).stem + ".txt")
        if not path.exists() and not item.get("reference"):
            continue
        if path.is_symlink() or not path.is_file() or path.stat().st_size > 512 * 1024:
            raise ValueError(f"нет допустимых сведений об источнике {item['file']}")
        notices.append(path)
    coverage = manifest.parent / "coverage.json"
    if not coverage.is_file() or coverage.is_symlink() or coverage.stat().st_size > 2 * 1024 * 1024:
        coverage = None
    return notices, coverage


def copy_notices(catalog_dir, notices, coverage):
    if notices:
        output = catalog_dir / "notices"
        output.mkdir(exist_ok=True)
        if output.is_symlink() or not output.is_dir():
            raise OSError("каталог установки сведений об источниках недоверенный")
        for path in notices:
            copy_atomic(path, output / path.name)
    if coverage is not None:
        copy_atomic(coverage, catalog_dir / coverage.name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path)
    parser.add_argument("--catalog-manifest", type=Path, help="явный список проверенных локальных справочников")
    args = parser.parse_args()
    addon = Path(__file__).resolve().parent
    workspace = addon.parent.parent
    target = (args.target_dir or workspace / "target").resolve()
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    suffix = ".exe" if os.name == "nt" else ""
    manifest_digest = sha256(args.catalog_manifest) if args.catalog_manifest is not None else None
    catalogs, files = read_catalogs(args.catalog_manifest)
    notices, coverage = read_notices(args.catalog_manifest, catalogs)
    env.pop("MSSTUDIO_SKRIPT_RELEASE_CATALOG_FILE", None)
    if args.catalog_manifest is not None:
        env["MSSTUDIO_SKRIPT_RELEASE_CATALOG_FILE"] = str(args.catalog_manifest.resolve())
    common = ["cargo", "build", "--release", "--locked", "--offline", "-j1"]
    subprocess.run(common, cwd=addon, env=env, check=True)
    release = target / "release"
    program = release / f"msstudio-language-skript{suffix}"
    digest = sha256(program)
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
    if args.catalog_manifest is not None and sha256(args.catalog_manifest) != manifest_digest:
        raise ValueError("список справочников изменился во время сборки")
    if files:
        catalog_dir = directory / "skript-catalogs"
        catalog_dir.mkdir(exist_ok=True)
        if catalog_dir.is_symlink() or not catalog_dir.is_dir():
            raise OSError("каталог установки справочников недоверенный")
        for path, catalog in zip(files, catalogs):
            asset = catalog_dir / path.name
            copy_atomic(path, asset)
            if sha256(asset) != catalog["sha256"]:
                raise ValueError(f"изменился справочник {path.name} при копировании")
        copy_notices(catalog_dir, notices, coverage)
        copy_atomic(args.catalog_manifest, catalog_dir / "manifest.json")
    copy_atomic(program, destination)
    print(release / f"msstudio{suffix}")
    print(destination)


if __name__ == "__main__":
    main()
