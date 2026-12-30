#!/usr/bin/env python3
"""Обновить набор точных офлайн-снимков из готовых релизных источников."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import runpy
import tempfile
from types import SimpleNamespace
from urllib.parse import urlparse
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parent
GENERATOR = ROOT / "source-pack.py"
GENERATOR_BUILD = runpy.run_path(str(GENERATOR))["build"]
MAX_SNAPSHOTS = 512
MAX_METADATA_BYTES = 64 * 1024
MAX_PACK_BYTES = 4 * 1024 * 1024
VERSION = re.compile(r"v?(\d+(?:\.\d+){1,2}(?:[-+][A-Za-z0-9._-]+)?)\Z")
SHA256 = re.compile(r"[a-f0-9]{64}\Z")
COMMIT = re.compile(r"[a-f0-9]{40}\Z")
PROJECTS = {
    "SkriptLang--Skript": ("Skript", "GPL-3.0"),
    "TPGamesNL--skript-reflect": ("skript-reflect", "MIT"),
    "ShaneBeee--SkBee": ("SkBee", "GPL-3.0"),
    "APickledWalrus--skript-placeholders": ("skript-placeholders", "GPL-3.0"),
    "Pikachu920--Ersatz": ("Ersatz", "GPL-3.0"),
}


def read_small(path, limit=MAX_METADATA_BYTES):
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"не обычный файл: {path.name}")
    with path.open("rb") as file:
        data = file.read(limit + 1)
    if len(data) > limit:
        raise ValueError(f"размер файла превышен: {path.name}")
    return data


def atomic_bytes(path, data):
    if path.is_symlink():
        raise ValueError(f"ссылка вместо файла: {path.name}")
    with tempfile.NamedTemporaryFile(dir=path.parent, mode="wb", delete=False) as file:
        temp = Path(file.name)
        file.write(data)
    try:
        temp.replace(path)
    finally:
        temp.unlink(missing_ok=True)


def canonical_source(root, snapshot):
    repo = snapshot["repository"].rstrip("/").removesuffix(".git")
    url = urlparse(repo)
    key = "--".join(url.path.strip("/").split("/"))
    if url.scheme != "https" or url.netloc != "github.com" or key != root.name:
        raise ValueError("источник не соответствует каталогу официального проекта")
    sha = snapshot["commit"]
    archive_sha = snapshot["archive_sha256"]
    if not COMMIT.fullmatch(sha) or not SHA256.fullmatch(archive_sha):
        raise ValueError("не подтверждена идентичность архива")
    return f"{repo}/tree/{sha}"


def sources_root(snapshot):
    candidates = [snapshot / "src/main/java", snapshot / "src"]
    for path in candidates:
        if path.is_dir() and not path.is_symlink() and next(path.rglob("*.java"), None):
            return path.resolve()
    raise ValueError("не найден корень релизных Java-исходников")


def descriptor_identity(snapshot_dir):
    for relative in ("src/main/resources/plugin.yml", "src/plugin.yml"):
        path = snapshot_dir / relative
        if not path.is_file() or path.is_symlink():
            continue
        text = read_small(path).decode().replace("\r\n", "\n")
        values = {}
        for key in ("name", "version"):
            fields = re.findall(rf"^{key}:[ \t]*([A-Za-z0-9._+-]+)[ \t]*$", text, re.MULTILINE)
            if len(fields) != 1:
                return None
            values[key] = fields[0]
        deps = re.findall(r"^depend:[ \t]*\[([^\[\]\n]*)\][ \t]*$", text, re.MULTILINE)
        values["requirements"] = [
            value for value in (x.strip() for x in deps[0].split(","))
            if re.fullmatch(r"[A-Za-z0-9._+-]+", value)
        ] if len(deps) == 1 else []
        return values
    return None


def declared_version(snapshot_dir):
    if identity := descriptor_identity(snapshot_dir):
        return identity["version"]
    pom = snapshot_dir / "pom.xml"
    if pom.is_file() and not pom.is_symlink():
        data = read_small(pom)
        if b"<!DOCTYPE" not in data and b"<!ENTITY" not in data:
            try:
                document = ET.fromstring(data)
            except ET.ParseError:
                document = None
            if document is not None:
                value = document.findtext("{*}version", "")
                if VERSION.fullmatch(value):
                    return value
    properties = snapshot_dir / "gradle.properties"
    if properties.is_file() and not properties.is_symlink():
        text = read_small(properties).decode().replace("\r\n", "\n")
        values = re.findall(r"^version[ \t]*=[ \t]*([A-Za-z0-9._+-]+)[ \t]*$", text, re.MULTILINE)
        if len(values) == 1 and VERSION.fullmatch(values[0]):
            return values[0]
    return None


def exact_identity(root, snapshot_dir, snapshot, name, allowed_revisions):
    tag = snapshot["tag"]
    matched = VERSION.fullmatch(tag) if isinstance(tag, str) else None
    if matched is None:
        if tag is not None or snapshot["commit"] not in allowed_revisions:
            raise ValueError("тег не задаёт точное имя версии; нужен подтверждённый манифест")
        identity = descriptor_identity(snapshot_dir)
        if identity is None or identity["name"] != name or not VERSION.fullmatch(identity["version"]):
            raise ValueError("не подтверждена объявленная версия исходного плагина")
        return name, identity["version"], identity["requirements"]
    version = matched.group(1)
    if root.name == "TPGamesNL--skript-reflect" and not version.startswith(("2.", "3.")):
        # Старые теги относятся к проекту до переименования.
        raise ValueError("не подтверждено имя расширения для старого тега")
    return name, version, []

def license_notice(snapshot_dir, metadata, fallback):
    notices = []
    for path in metadata.get("licenses", [])[:8]:
        candidate = Path(path)
        if candidate.is_absolute() or ".." in candidate.parts:
            raise ValueError("недопустимый путь файла лицензии")
        license_path = snapshot_dir / candidate
        if not license_path.resolve().is_relative_to(snapshot_dir.resolve()):
            raise ValueError("лицензия вне снимка")
        text = read_small(license_path).decode("utf-8")
        notices.append(f"{candidate.as_posix()}\n{text}")
    if not notices:
        raise ValueError("нет сохранённого файла лицензии; не публикуем снимок")
    notice = "\n\n".join(notices)
    if fallback == "MIT" and "MIT License" not in notice and "Permission is hereby granted" not in notice:
        raise ValueError("лицензия исходников не подтверждает MIT")
    if fallback.startswith("GPL-3.0") and not (
        ("GENERAL PUBLIC LICENSE" in notice and "Version 3" in notice)
        or ("GNU General Public License v3.0" in notice
            and any((snapshot_dir / path).is_file() for path in ("GPL.txt", "LICENSE-GPL.txt")))
    ):
        raise ValueError("лицензия исходников не подтверждает GPLv3")
    return notice


def declared_helper_snapshot(project, snapshot_dir):
    if project.name == "SkriptLang--Skript":
        return None
    versions = set()
    pom = snapshot_dir / "pom.xml"
    if pom.is_file() and not pom.is_symlink():
        data = read_small(pom)
        if b"<!DOCTYPE" not in data and b"<!ENTITY" not in data:
            try:
                document = ET.fromstring(data)
            except ET.ParseError:
                document = None
            if document is not None:
                for dependency in document.findall(".//{*}dependency"):
                    group = dependency.findtext("{*}groupId", "")
                    artifact = dependency.findtext("{*}artifactId", "")
                    if group == "com.github.SkriptLang" and artifact == "Skript":
                        versions.add(dependency.findtext("{*}version", ""))
    for build in ("build.gradle", "build.gradle.kts"):
        path = snapshot_dir / build
        if path.is_file() and not path.is_symlink():
            text = read_small(path).decode()
            versions.update(re.findall(r"com\.github\.SkriptLang:Skript:([0-9][A-Za-z0-9+._-]*)", text))
    if len(versions) != 1:
        return None
    version = next(iter(versions))
    if not VERSION.fullmatch(version):
        return None
    repo = project.parent / "SkriptLang--Skript"
    snapshot = repo / version
    if not (snapshot / "SNAPSHOT.json").is_file() or snapshot.is_symlink():
        return None
    metadata = json.loads(read_small(snapshot / "SNAPSHOT.json"))
    if metadata["tag"] != version or not metadata.get("complete_text_snapshot"):
        return None
    return sources_root(snapshot), canonical_source(repo, metadata), metadata["archive_sha256"]


def counts_for(document):
    return {key: sum(len(entry["patterns"]) for entry in values)
            for key, values in document.items() if isinstance(values, list)}


def load_index(output):
    file = output / "coverage.json"
    if not file.exists():
        return {}
    prior = json.loads(read_small(file, 8 * MAX_METADATA_BYTES))
    return {row["file"]: row for row in prior["ready"]}


def update(project, snapshot_dir, input_hash, output, previous, allowed_revisions):
    metadata = json.loads(read_small(snapshot_dir / "SNAPSHOT.json"))
    if not metadata.get("complete_text_snapshot"):
        raise ValueError("неполный исходный снимок")
    name, license = PROJECTS[project.name]
    name, version, requirements = exact_identity(project, snapshot_dir, metadata, name, allowed_revisions)
    revision_only = metadata["tag"] is None
    reference = canonical_source(project, metadata)
    license_text = license_notice(snapshot_dir, metadata, license)
    helper = declared_helper_snapshot(project, snapshot_dir)
    helper_digest = helper[2] if helper else ""
    docs = project / f"official-docs-{version}" / "docs.json"
    docs = docs if docs.is_file() and not docs.is_symlink() else None
    docs_digest = hashlib.sha256(read_small(docs, MAX_PACK_BYTES)).hexdigest() if docs else ""
    stamp = hashlib.sha256(
        (input_hash + metadata["archive_sha256"] + helper_digest + docs_digest + name + version
         + license + license_text).encode()
    ).hexdigest()
    filename = f"{name}@{version}.json"
    destination = output / filename
    prior = previous.get(filename)
    if prior and prior.get("generation") == stamp and destination.is_file() and not destination.is_symlink():
        if hashlib.sha256(read_small(destination, MAX_PACK_BYTES)).hexdigest() == prior["sha256"]:
            return prior

    source = sources_root(snapshot_dir)
    args = SimpleNamespace(core_source=helper[0] if helper else None, name=name,
                           version=version, tag=reference, license=license, artifact_sha256=None,
                           documentation_json=docs)
    document, files, skipped = GENERATOR_BUILD(source, args)
    document["source"]["tag_label"] = metadata["tag"]
    if version_hint := declared_version(snapshot_dir):
        document["source"]["declared_version"] = version_hint
    if helper:
        document["source"]["helper_source"] = helper[1]
    if revision_only:
        document["source"]["revision_only"] = True
        for rows in document.values():
            if isinstance(rows, list):
                for entry in rows:
                    entry["requirements"] = sorted(set(entry.get("requirements", [])) | set(requirements))
    counts = counts_for(document)
    if not counts or sum(counts.values()) == 0:
        raise ValueError("нет поддерживаемых деклараций в снимке")
    payload = (json.dumps(document, ensure_ascii=False, sort_keys=True, separators=(",", ":")) + "\n").encode()
    if len(payload) > MAX_PACK_BYTES:
        raise ValueError("пакет превысил лимит чтения расширения")
    notice = (
        f"{name} {version}\n"
        f"Официальные исходники: {reference}\n"
        + ("Закреплённая исходная ревизия, тождество релизному JAR не проверено.\n" if revision_only else "")
        + f"SHA-256 архива исходников: {metadata['archive_sha256']}\n"
        "Снимок документации и синтаксиса, не исполняемый плагин.\n\n"
        f"{license_text}"
    )
    atomic_bytes(output / "notices" / f"{name}@{version}.txt", notice.encode())
    atomic_bytes(destination, payload)
    return {
        "name": name, "version": version, "file": filename, "reference": reference,
        "sha256": hashlib.sha256(payload).hexdigest(),
        "archive_sha256": metadata["archive_sha256"], "generation": stamp, "license": license,
        "bytes": len(payload), "files": files, "skipped_source_files": skipped, "patterns": counts,
        "revision_only": revision_only,
        "enriched_entries": sum("documentation_id" in entry for key, values in document.items()
                                if isinstance(values, list) for entry in values),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--snapshots", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--only-from-manifest", type=Path,
                        help="ограничить регенерацию источниками существующей закреплённой поставки")
    parser.add_argument("--include-source-revision", action="append", default=[],
                        help="явно включить проверенный untagged commit с версией из plugin.yml")
    args = parser.parse_args()
    if any(not COMMIT.fullmatch(value) for value in args.include_source_revision):
        parser.error("--include-source-revision требует полный SHA исходного commit")
    allowed_revisions = set(args.include_source_revision)
    only = None
    if args.only_from_manifest is not None:
        requested = json.loads(read_small(args.only_from_manifest, 128 * 1024))
        if not isinstance(requested, list) or len(requested) > MAX_SNAPSHOTS:
            parser.error("слишком большой список ограничений")
        only = {(item["name"], item["version"]) for item in requested}
    root = args.snapshots.resolve(strict=True)
    output = args.output
    if output.is_symlink() or (output / "notices").is_symlink():
        parser.error("каталог вывода не должен быть ссылкой")
    output.mkdir(exist_ok=True)
    (output / "notices").mkdir(exist_ok=True)
    previous = load_index(output)
    input_hash = hashlib.sha256(GENERATOR.read_bytes() + Path(__file__).read_bytes()).hexdigest()
    ready = {}
    failed = []
    attempted = 0
    ambiguous = set()
    for repo in sorted(PROJECTS):
        project = root / repo
        if not project.is_dir() or project.is_symlink():
            continue
        for snapshot in sorted(project.iterdir()):
            if snapshot.is_symlink() or not snapshot.is_dir() or not (snapshot / "SNAPSHOT.json").is_file():
                continue
            if only is not None:
                try:
                    metadata = json.loads(read_small(snapshot / "SNAPSHOT.json"))
                    name, version, _ = exact_identity(
                        project, snapshot, metadata, PROJECTS[repo][0], allowed_revisions
                    )
                except (OSError, ValueError, UnicodeError, KeyError):
                    continue
                if (name, version) not in only:
                    continue
            attempted += 1
            if attempted > MAX_SNAPSHOTS:
                parser.error("превышен лимит снимков за один запуск")
            try:
                entry = update(project, snapshot, input_hash, output, previous, allowed_revisions)
            except (OSError, ValueError, UnicodeError, KeyError) as error:
                item = {"repository": repo, "tag": snapshot.name, "reason": str(error)}
                try:
                    if version_hint := declared_version(snapshot):
                        item["declared_version"] = version_hint
                except (OSError, ValueError, UnicodeError):
                    pass
                failed.append(item)
                continue
            filename = entry["file"]
            if filename in ready and ready[filename]["sha256"] != entry["sha256"]:
                ambiguous.add(filename)
            ready[filename] = entry
    rows = [entry for filename, entry in sorted(ready.items()) if filename not in ambiguous]
    if only is not None:
        missing = only - {(entry["name"], entry["version"]) for entry in rows}
        if missing:
            parser.error(f"не удалось воспроизвести точные источники: {sorted(missing)}")
    coverage = {"ready": rows, "excluded": failed, "ambiguous": sorted(ambiguous)}
    manifest = [{key: row[key] for key in ("name", "version", "file", "sha256", "reference")}
                for row in rows]
    atomic_bytes(output / "coverage.json", (json.dumps(coverage, ensure_ascii=False, indent=2) + "\n").encode())
    atomic_bytes(output / "manifest.json", (json.dumps(manifest, ensure_ascii=False, indent=2) + "\n").encode())
    print(json.dumps({"attempted": attempted, "ready": len(rows), "excluded": len(failed),
                      "ambiguous": len(ambiguous), "manifest": str(output / "manifest.json")},
                     ensure_ascii=False, sort_keys=True))


if __name__ == "__main__":
    main()
