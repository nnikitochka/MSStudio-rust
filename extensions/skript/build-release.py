#!/usr/bin/env python3
"""Сборка и подпись независимого пакета языкового расширения Skript (офлайн)."""

import argparse
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import shutil
import subprocess
import tempfile
import tomllib
import zipfile


MAX_CATALOG_MANIFEST = 128 * 1024
MAX_CATALOGS = 512
MAX_CATALOG_BYTES = 4 * 1024 * 1024
MAX_NOTICE_BYTES = 512 * 1024
MAX_COVERAGE_BYTES = 2 * 1024 * 1024
MAX_PACKAGE_ENTRIES = 2048
MAX_PACKAGE_MANIFEST = 512 * 1024
MAX_ENTRY_BYTES = 32 * 1024 * 1024
MAX_PACKAGE_BYTES = 256 * 1024 * 1024
MAX_ARCHIVE_BYTES = 128 * 1024 * 1024
SIGNATURE_DOMAIN = b"MSStudio language extension v1\0"
ED25519_SPKI_PREFIX = bytes.fromhex("302a300506032b6570032100")
ASCII_ID = re.compile(r"[A-Za-z0-9._+\-]{1,128}\Z")
ASCII_PATH = re.compile(r"[A-Za-z0-9._+@\-]{1,255}\Z")
SHA256_ID = re.compile(r"[a-f0-9]{64}\Z")
SEMVER = re.compile(
    r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)"
    r"(?:-([A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*))?(?:\+[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*)?\Z"
)


def valid_semver(version):
    match = SEMVER.fullmatch(version) if isinstance(version, str) else None
    return match is not None and (match[1] is None or all(
        not (part.isdigit() and len(part) > 1 and part.startswith("0"))
        for part in match[1].split(".")
    ))


def digest(data):
    return hashlib.sha256(data).hexdigest()


def sha256(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def regular_bytes(path, limit):
    # Проверяем тип и фактически прочитанный размер, а не только имя пути.
    before = path.lstat()
    if not stat.S_ISREG(before.st_mode) or before.st_size > limit:
        raise ValueError(f"недопустимый файл: {path.name}")
    fd = os.open(path, os.O_RDONLY | getattr(os, "O_BINARY", 0) | getattr(os, "O_NOFOLLOW", 0))
    with os.fdopen(fd, "rb") as source:
        opened = os.fstat(source.fileno())
        if not stat.S_ISREG(opened.st_mode) or not os.path.samestat(before, opened):
            raise ValueError(f"файл изменился перед чтением: {path.name}")
        data = source.read(limit + 1)
        after = os.fstat(source.fileno())
    if len(data) > limit or len(data) != opened.st_size or (
        after.st_size, after.st_mtime_ns, after.st_ctime_ns
    ) != (opened.st_size, opened.st_mtime_ns, opened.st_ctime_ns):
        raise ValueError(f"файл изменился во время чтения: {path.name}")
    return data


def unique_fields(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("повторное поле JSON")
        result[key] = value
    return result


def strict_json(data):
    return json.loads(data.decode("utf-8"), object_pairs_hook=unique_fields)


def canonical_json(value):
    return json.dumps(value, ensure_ascii=True, sort_keys=True, separators=(",", ":")).encode("ascii")


@dataclass(frozen=True)
class Asset:
    path: str
    size: int
    sha256: str

    def as_record(self):
        return {"path": self.path, "size": self.size, "sha256": self.sha256}


class Payload:
    def __init__(self, directory):
        self.directory = directory
        self.files = {}
        self.line_dialects = {}
        self.total = 0

    def add(self, path, data, expected=None):
        # Только канонические имена полезной нагрузки, без ссылок/обхода каталогов.
        if not path or any(
            not ASCII_PATH.fullmatch(part) or part in (".", "..") or part.endswith(".")
            for part in path.split("/")
        ) or path.casefold() in self.files:
            raise ValueError("повторный или недопустимый путь полезной нагрузки")
        if path.casefold() in ("provider.json", "provider.sig"):
            raise ValueError("зарезервированное имя пакета")
        if len(data) > MAX_ENTRY_BYTES or len(self.files) >= MAX_PACKAGE_ENTRIES or self.total + len(data) > MAX_PACKAGE_BYTES:
            raise ValueError("превышен бюджет полезной нагрузки пакета")
        actual = digest(data)
        if expected is not None and actual != expected:
            raise ValueError(f"не совпадает SHA-256 файла {path}")
        destination = self.directory.joinpath(*path.split("/"))
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_bytes(data)
        self.files[path.casefold()] = Asset(path, len(data), actual)
        self.total += len(data)

    def entries(self):
        return sorted(self.files.values(), key=lambda entry: entry.path)


def release_line_dialect(data, version):
    # Берём только факт из того же закреплённого релиза, который принимает
    # CatalogDocumentation. Содержимое исходников/шаблоны в таблицу не входят.
    catalog = strict_json(data)
    if not isinstance(catalog, dict) or catalog.get("schema") != "msstudio.skript.catalog.v1" or "version" in catalog:
        return None
    source = catalog.get("source")
    if not isinstance(source, dict) or source.get("name") != "Skript" or source.get("version") != version or source.get("revision_only") is True:
        return None
    if not all(isinstance(source.get(key), str) and source[key].strip() for key in ("tag", "license")):
        return None
    dialect = source.get("line_dialect")
    return dialect if dialect in ("legacy_hash", "quoted_hash") else None


def read_catalogs(manifest, payload, expected_manifest_sha=None):
    if manifest.parent.is_symlink() or not manifest.parent.is_dir():
        raise ValueError("недопустимый каталог исходных справочников")
    manifest_bytes = regular_bytes(manifest, MAX_CATALOG_MANIFEST)
    if expected_manifest_sha is not None and digest(manifest_bytes) != expected_manifest_sha:
        raise ValueError("не совпадает закреплённый SHA-256 списка справочников")
    items = strict_json(manifest_bytes)
    if not isinstance(items, list) or len(items) > MAX_CATALOGS:
        raise ValueError("ожидается ограниченный список версионных справочников")
    used_names = set()
    notices = manifest.parent / "notices"
    if notices.is_symlink() or (items and not notices.is_dir()):
        raise ValueError("требуется каталог сведений об источниках")
    for item in items:
        if not isinstance(item, dict) or set(item) - {"name", "version", "file", "sha256", "reference"} or not {"name", "version", "file", "sha256"} <= item.keys():
            raise ValueError("недопустимые поля списка справочников")
        name, version, file, checksum = (item[key] for key in ("name", "version", "file", "sha256"))
        for part in (name, version):
            if not isinstance(part, str) or not ASCII_ID.fullmatch(part) or part in (".", ".."):
                raise ValueError("неподдерживаемое имя или версия справочника")
        if not isinstance(file, str) or file != f"{name}@{version}.json" or file.casefold() in used_names:
            raise ValueError("неканоническое или повторное имя файла справочника")
        if not isinstance(checksum, str) or not SHA256_ID.fullmatch(checksum):
            raise ValueError("неканонический SHA-256 справочника")
        reference = item.get("reference")
        if not isinstance(reference, str) or not reference.strip() or len(reference) > 2048 or any(ord(ch) < 32 for ch in reference):
            raise ValueError("не указан источник справочника")
        used_names.add(file.casefold())
        data = regular_bytes(manifest.parent / file, MAX_CATALOG_BYTES)
        payload.add(f"skript-catalogs/{file}", data, checksum)
        if name == "Skript":
            dialect = release_line_dialect(data, version)
            if dialect is not None:
                payload.line_dialects[version] = dialect
        notice = Path(file).stem + ".txt"
        information = regular_bytes(notices / notice, MAX_NOTICE_BYTES)
        if not information.strip() or reference.encode("utf-8") not in information:
            raise ValueError(f"пустые сведения об источнике {file}")
        payload.add(f"skript-catalogs/notices/{notice}", information)
    if items:
        coverage = regular_bytes(manifest.parent / "coverage.json", MAX_COVERAGE_BYTES)
        report = strict_json(coverage)
        if not isinstance(report, dict) or not isinstance(report.get("ready"), list):
            raise ValueError("неверная ведомость покрытия справочников")
        ready = report["ready"]
        if len(ready) != len(items) or any(not isinstance(record, dict) for record in ready):
            raise ValueError("ведомость покрытия не совпадает с манифестом")
        def identity(record):
            return tuple(record.get(key) for key in ("name", "version", "file", "sha256", "reference"))
        reported = [identity(record) for record in ready]
        if any(not isinstance(value, str) for row in reported for value in row) or sorted(reported) != sorted(map(identity, items)):
            raise ValueError("ведомость покрытия не совпадает с манифестом")
        payload.add("skript-catalogs/coverage.json", coverage)
    # Именно этот снимок закрепит build.rs; исходный манифест больше не читается.
    payload.add("skript-catalogs/manifest.json", manifest_bytes)
    return payload.directory / "skript-catalogs/manifest.json"


def target_info():
    output = subprocess.check_output(["rustc", "-vV"], text=True)
    host = next(line.split(": ", 1)[1] for line in output.splitlines() if line.startswith("host: "))
    cfg = subprocess.check_output(["rustc", "--print", "cfg", "--target", host], text=True)
    properties = dict(line.split("=", 1) for line in cfg.splitlines() if "=" in line)
    target = {key: json.loads(properties[f"target_{key}"]) for key in ("os", "arch")}
    if target["os"] not in ("linux", "windows", "macos"):
        raise ValueError("эта ОС не поддерживается упаковщиком")
    return host, target


def build_provider(addon, target_dir, manifest, line_dialects):
    host, target = target_info()
    env = dict(os.environ, MSSTUDIO_SKRIPT_RELEASE_CATALOG_FILE=str(manifest))
    env["MSSTUDIO_SKRIPT_RELEASE_DIALECTS"] = canonical_json(line_dialects).decode("ascii")
    env.pop("MSSTUDIO_RELEASE_LANGUAGE_PROVIDERS", None)
    suffix = ".exe" if target["os"] == "windows" else ""
    program = f"msstudio-language-skript{suffix}"
    # Cargo собирает только собственный workspace расширения; цель явно нативная.
    subprocess.run([
        "cargo", "build", "--release", "--locked", "--offline", "-j1",
        "--target", host, "--target-dir", str(target_dir),
    ], cwd=addon, env=env, check=True)
    executable = target_dir / host / "release" / program
    return program, regular_bytes(executable, MAX_ENTRY_BYTES), target


def release_descriptor(version, target, program, payload, publisher_key_id):
    if not valid_semver(version):
        raise ValueError("неверная версия расширения")
    expected_program = "msstudio-language-skript" + (".exe" if target["os"] == "windows" else "")
    if program != expected_program:
        raise ValueError("неверное имя исполняемого файла Skript")
    files = payload.entries()
    executable = next((file for file in files if file.path == program), None)
    if executable is None or any(
        file.path != program and not (
            file.path.startswith("skript-catalogs/") and file.path.endswith(".json")
            or file.path.startswith("skript-catalogs/notices/") and file.path.endswith(".txt")
        )
        for file in files
    ):
        raise ValueError("недопустимый состав полезной нагрузки Skript")
    exclusions = [
        {"components": ["plugins", "Skript", name], "subtree": subtree}
        for name, subtree in [("config.sk", False), ("features.sk", False), ("aliases", True), ("aliases-*", True)]
    ]
    descriptor = {
        "schema": 1,
        "version": version,
        "api_version": 1,
        "target": target,
        "publisher_key_id": publisher_key_id,
        "descriptor": {
            "id": "skript",
            "name": "Skript",
            "sha256": executable.sha256,
            "extensions": ["sk"],
            "artifact_owner": "Skript",
            "workspace_symbols": True,
            "exclusions": exclusions,
        },
        "files": [file.as_record() for file in files],
    }
    encoded = canonical_json(descriptor)
    if len(encoded) > MAX_PACKAGE_MANIFEST:
        raise ValueError("манифест пакета слишком большой")
    return encoded


class ReleaseSigner:
    def __init__(self, key, openssl, expected_key_id):
        # Используется явно предоставленный закрытый ключ; не создаём и не копируем его.
        info = key.lstat()
        if not stat.S_ISREG(info.st_mode) or info.st_size > 64 * 1024:
            raise ValueError("недопустимый файл ключа подписи")
        if os.name == "posix" and info.st_mode & 0o077:
            raise ValueError("закрытый ключ должен быть доступен только владельцу")
        self.key = key.absolute()
        self.openssl = str(openssl.resolve(strict=True))
        self.public_der = subprocess.check_output([
            self.openssl, "pkey", "-in", str(self.key), "-pubout", "-outform", "DER",
        ], stdin=subprocess.DEVNULL)
        if len(self.public_der) != len(ED25519_SPKI_PREFIX) + 32 or not self.public_der.startswith(ED25519_SPKI_PREFIX):
            raise ValueError("ожидается закрытый ключ Ed25519")
        self.key_id = digest(self.public_der[len(ED25519_SPKI_PREFIX):])
        if self.key_id != expected_key_id:
            raise ValueError("отпечаток ключа не совпадает с указанным подписантом")

    def sign(self, manifest, directory):
        message = directory / "signing-message.bin"
        signature = directory / "signing-signature.bin"
        public_key = directory / "signing-public.der"
        message.write_bytes(SIGNATURE_DOMAIN + manifest)
        public_key.write_bytes(self.public_der)
        subprocess.run([
            self.openssl, "pkeyutl", "-sign", "-rawin", "-inkey", str(self.key),
            "-in", str(message), "-out", str(signature),
        ], stdin=subprocess.DEVNULL, check=True)
        proof = regular_bytes(signature, 64)
        if len(proof) != 64:
            raise ValueError("неверный размер подписи Ed25519")
        # Самопроверка выявляет подмену ключа между получением отпечатка и подписью.
        self.verify(manifest, proof, directory)
        return proof

    def verify(self, manifest, signature, directory):
        message = directory / "signing-message.bin"
        proof = directory / "signing-signature.bin"
        public_key = directory / "signing-public.der"
        message.write_bytes(SIGNATURE_DOMAIN + manifest)
        proof.write_bytes(signature)
        public_key.write_bytes(self.public_der)
        subprocess.run([
            self.openssl, "pkeyutl", "-verify", "-rawin", "-pubin", "-keyform", "DER",
            "-inkey", str(public_key), "-in", str(message), "-sigfile", str(proof),
        ], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, check=True)


def zip_entry(archive, path, content, executable=False):
    info = zipfile.ZipInfo(path, date_time=(1980, 1, 1, 0, 0, 0))
    info.create_system = 3
    info.external_attr = (stat.S_IFREG | (0o755 if executable else 0o644)) << 16
    info.compress_type = zipfile.ZIP_DEFLATED
    archive.writestr(info, content, compresslevel=9)


def verify_archive(archive_path, payload, manifest, signature, signer, staging):
    if archive_path.stat().st_size > MAX_ARCHIVE_BYTES:
        raise ValueError("сжатый пакет слишком большой")
    records = {file.path: file for file in payload.entries()}
    expected = {"provider.json", "provider.sig", *records}
    with zipfile.ZipFile(archive_path, "r") as archive:
        entries = archive.infolist()
        if archive.comment or len(entries) != len(expected) or {entry.filename for entry in entries} != expected:
            raise ValueError("состав записанного пакета изменился")
        for entry in entries:
            if entry.extra or entry.comment or entry.flag_bits != 0 or entry.is_dir() or stat.S_IFMT(entry.external_attr >> 16) != stat.S_IFREG:
                raise ValueError("неканоническая ZIP-запись")
            if entry.filename in records:
                record = records[entry.filename]
                if entry.file_size != record.size or digest(archive.read(entry)) != record.sha256:
                    raise ValueError(f"содержимое записанного пакета изменилось: {record.path}")
        if archive.read("provider.json") != manifest or archive.read("provider.sig") != signature:
            raise ValueError("манифест или подпись записанного пакета изменились")
    signer.verify(manifest, signature, staging)


def write_package(output, payload, version, target, program, signer, staging):
    if output.suffix != ".msse":
        raise ValueError("имя пакета должно оканчиваться на .msse")
    if output.exists() or output.is_symlink():
        raise FileExistsError("выходной пакет уже существует")
    manifest = release_descriptor(version, target, program, payload, signer.key_id)
    if payload.total + len(manifest) + 64 > MAX_PACKAGE_BYTES:
        raise ValueError("содержимое пакета слишком большое")
    signature = signer.sign(manifest, staging)
    candidate = staging / "package.msse"
    with zipfile.ZipFile(candidate, "x", allowZip64=False) as archive:
        zip_entry(archive, "provider.json", manifest)
        zip_entry(archive, "provider.sig", signature)
        for file in payload.entries():
            data = regular_bytes(payload.directory.joinpath(*file.path.split("/")), MAX_ENTRY_BYTES)
            if len(data) != file.size or digest(data) != file.sha256:
                raise ValueError(f"полезная нагрузка изменилась: {file.path}")
            zip_entry(archive, file.path, data, executable=file.path == program)
    verify_archive(candidate, payload, manifest, signature, signer, staging)
    # Публикуем готовый файл атомарно, не заменяя существующее имя.
    os.link(candidate, output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path)
    parser.add_argument("--catalog-manifest", type=Path, required=True, help="явный список проверенных локальных справочников")
    parser.add_argument("--catalog-manifest-sha256", help="ожидаемый SHA-256 этого списка")
    parser.add_argument("--signing-key", type=Path, required=True, help="существующий локальный закрытый ключ Ed25519 (PEM)")
    parser.add_argument("--output", type=Path, required=True, help="новый самостоятельный пакет .msse")
    parser.add_argument("--package-version", help="SemVer самой поставки; по умолчанию версия Cargo-пакета")
    parser.add_argument("--publisher-key-id", required=True, help="ожидаемый SHA-256 открытого ключа Ed25519")
    parser.add_argument("--openssl", type=Path, help="путь к локальной утилите OpenSSL")
    args = parser.parse_args()
    addon = Path(__file__).resolve().parent
    target_dir = (args.target_dir or addon / "target").resolve()
    output = args.output.absolute()
    if output.suffix != ".msse" or output.exists() or output.is_symlink():
        parser.error("требуется новое имя пакета .msse")
    if not output.parent.is_dir() or output.parent.is_symlink():
        parser.error("требуется существующий каталог назначения")
    openssl = args.openssl or shutil.which("openssl")
    if openssl is None or not SHA256_ID.fullmatch(args.publisher_key_id):
        parser.error("требуется OpenSSL и ожидаемый отпечаток подписанта")
    if args.catalog_manifest_sha256 is not None and not SHA256_ID.fullmatch(args.catalog_manifest_sha256):
        parser.error("неверный ожидаемый SHA-256 списка справочников")
    with (addon / "Cargo.toml").open("rb") as source:
        version = args.package_version or tomllib.load(source)["package"]["version"]
    if not valid_semver(version):
        parser.error("неверная версия расширения")
    signer = ReleaseSigner(args.signing_key, Path(openssl), args.publisher_key_id)
    with tempfile.TemporaryDirectory(prefix=".skript-release-", dir=output.parent) as directory:
        staging = Path(directory)
        payload = Payload(staging / "payload")
        snapshot = read_catalogs(args.catalog_manifest.absolute(), payload, args.catalog_manifest_sha256)
        program, executable, target = build_provider(addon, target_dir, snapshot, payload.line_dialects)
        payload.add(program, executable)
        write_package(output, payload, version, target, program, signer, staging)
    print(output)
    print(f"SHA-256: {sha256(output)}")
    print(f"Подписант: {signer.key_id}")


if __name__ == "__main__":
    main()
