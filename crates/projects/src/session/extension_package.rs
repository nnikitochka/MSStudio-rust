//! Единственный установочный формат декларативного расширения — .msse.
//! Читаем один ZIP-объект в память; никакого извлечения, JVM или выполнения.
use std::{
    io::{self, Cursor, Read},
    path::Path,
};

use zip::{
    CompressionMethod, ZipArchive, ZipReadOptions,
    read::{ArchiveOffset, Config},
    unstable::read::ZipIterable,
};

use crate::local_metadata;

const MAX_PACKAGE_BYTES: u64 = 1024 * 1024;
const DESCRIPTOR: &[u8] = b"extension.json";
const LOCAL_HEADER: usize = 30;
const CENTRAL_HEADER: usize = 46;
const END_RECORD: usize = 22;

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

pub(super) fn read(folder: &Path, name: &str) -> io::Result<Vec<u8>> {
    let bytes = local_metadata::read_bytes_registered(folder, name, MAX_PACKAGE_BYTES, |_| Ok(()))?
        .ok_or(io::ErrorKind::NotFound)?;
    descriptor(&bytes)
}

pub(super) fn descriptor(bytes: &[u8]) -> io::Result<Vec<u8>> {
    if bytes.len() as u64 > MAX_PACKAGE_BYTES {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    if !bytes.starts_with(b"PK\x03\x04") {
        return Err(invalid());
    }
    let config = Config {
        archive_offset: ArchiveOffset::Known(0),
    };
    // ZipArchive строит индекс имён. Дешёвый счётчик ZipIterable до этого
    // исключает большие/дублированные каталоги без выделения их массива.
    let preflight = ZipIterable::try_new(Cursor::new(bytes), config)?;
    if preflight.len() != 1 {
        return Err(invalid());
    }
    let mut archive = ZipArchive::with_config(config, Cursor::new(bytes))?;
    if archive.len() != 1 || archive.offset() != 0 {
        return Err(invalid());
    }
    // Библиотека проверяет совпадение заголовков, дубли, пересечение
    // диапазонов и скрытые локальные записи.
    archive.validate_header_consistency()?;
    let central = usize::try_from(archive.central_directory_start()).map_err(|_| invalid())?;
    validate_directory(bytes, central, archive.comment())?;

    let entry =
        archive.by_index_with_options(0, ZipReadOptions::new().enforce_header_consistency(true))?;
    let limit = msstudio_extensions::MAX_MANIFEST_BYTES as u64;
    if entry.name_raw() != DESCRIPTOR
        || entry.header_start() != 0
        || entry.central_header_start() != central as u64
        || !entry.is_file()
        || entry.encrypted()
        || !matches!(entry.unix_mode().unwrap_or(0) & 0o170000, 0 | 0o100000)
        || !matches!(
            entry.compression(),
            CompressionMethod::Stored | CompressionMethod::Deflated
        )
    {
        return Err(invalid());
    }
    let size = entry.size();
    let compressed = entry.compressed_size();
    if size == 0 || compressed == 0 {
        return Err(invalid());
    }
    if size > limit || compressed > MAX_PACKAGE_BYTES {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    if entry.compression() == CompressionMethod::Stored && compressed != size {
        return Err(invalid());
    }
    let data_start =
        usize::try_from(entry.data_start().ok_or_else(invalid)?).map_err(|_| invalid())?;
    validate_payload(
        bytes,
        central,
        data_start,
        compressed,
        size,
        entry.crc32(),
        entry.flags().is_using_data_descriptor(),
    )?;
    // Читаем до настоящего EOF: zip проверяет CRC и согласованность размера.
    // take(limit + 1) ограничивает память даже при ложном заявленном размере.
    let mut json = Vec::new();
    entry.take(limit + 1).read_to_end(&mut json)?;
    if json.len() as u64 > limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    if json.len() as u64 != size {
        return Err(invalid());
    }
    Ok(json)
}

fn u16_at(bytes: &[u8], offset: usize) -> io::Result<u16> {
    Ok(u16::from_le_bytes(
        bytes
            .get(offset..offset + 2)
            .ok_or_else(invalid)?
            .try_into()
            .map_err(|_| invalid())?,
    ))
}

fn u32_at(bytes: &[u8], offset: usize) -> io::Result<u32> {
    Ok(u32::from_le_bytes(
        bytes
            .get(offset..offset + 4)
            .ok_or_else(invalid)?
            .try_into()
            .map_err(|_| invalid())?,
    ))
}

/// ZipArchive использует объявленное число центральных записей, а не
/// требует, чтобы весь конверт совпадал с их длиной. Для однофайлового
/// .msse дополнительно проверяем физические границы ZIP32, не разбирая
/// или распаковывая неизвестные записи. Комментарии и обычные extras
/// допустимы только внутри их заявленных полей, а не после конца ZIP.
fn validate_directory(bytes: &[u8], central: usize, comment: &[u8]) -> io::Result<()> {
    let end = bytes
        .len()
        .checked_sub(END_RECORD + comment.len())
        .ok_or_else(invalid)?;
    let footer = bytes.get(end..end + END_RECORD).ok_or_else(invalid)?;
    if !footer.starts_with(b"PK\x05\x06")
        || u16_at(footer, 4)? != 0
        || u16_at(footer, 6)? != 0
        || u16_at(footer, 8)? != 1
        || u16_at(footer, 10)? != 1
        || u16_at(footer, 20)? as usize != comment.len()
        || bytes.get(end + END_RECORD..) != Some(comment)
        || u32_at(footer, 16)? as usize != central
        || central.checked_add(u32_at(footer, 12)? as usize) != Some(end)
    {
        return Err(invalid());
    }
    let header = bytes
        .get(central..central.checked_add(CENTRAL_HEADER).ok_or_else(invalid)?)
        .ok_or_else(invalid)?;
    if !header.starts_with(b"PK\x01\x02") || u16_at(header, 34)? != 0 {
        return Err(invalid());
    }
    let name = u16_at(header, 28)? as usize;
    let extra = u16_at(header, 30)? as usize;
    let entry_comment = u16_at(header, 32)? as usize;
    if name != DESCRIPTOR.len()
        || bytes.get(central + CENTRAL_HEADER..central + CENTRAL_HEADER + name) != Some(DESCRIPTOR)
        || central.checked_add(CENTRAL_HEADER + name + extra + entry_comment) != Some(end)
    {
        return Err(invalid());
    }
    Ok(())
}

fn validate_payload(
    bytes: &[u8],
    central: usize,
    start: usize,
    compressed: u64,
    size: u64,
    crc: u32,
    has_descriptor: bool,
) -> io::Result<()> {
    let name = u16_at(bytes, 26)? as usize;
    let extra = u16_at(bytes, 28)? as usize;
    if name != DESCRIPTOR.len()
        || bytes.get(LOCAL_HEADER..LOCAL_HEADER + name) != Some(DESCRIPTOR)
        || LOCAL_HEADER + name + extra != start
    {
        return Err(invalid());
    }
    let end = start
        .checked_add(usize::try_from(compressed).map_err(|_| invalid())?)
        .ok_or_else(invalid)?;
    let tail = bytes.get(end..central).ok_or_else(invalid)?;
    if !has_descriptor {
        return if tail.is_empty() {
            Ok(())
        } else {
            Err(invalid())
        };
    }
    // Обычный ZIP32 data descriptor с необязательной сигнатурой. Его
    // данные должны совпадать с уже проверенной центральной записью.
    let tail = match tail.len() {
        12 => tail,
        16 if tail.starts_with(b"PK\x07\x08") => &tail[4..],
        _ => return Err(invalid()),
    };
    if u32_at(tail, 0)? != crc
        || u64::from(u32_at(tail, 4)?) != compressed
        || u64::from(u32_at(tail, 8)?) != size
    {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    const EXAMPLE: &[u8] = include_bytes!("../../../../extensions/example/extension.json");

    fn archive(entries: &[(&str, &[u8])], compression: CompressionMethod) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in entries {
            writer
                .start_file(
                    *name,
                    SimpleFileOptions::default().compression_method(compression),
                )
                .unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn valid() -> Vec<u8> {
        archive(&[("extension.json", EXAMPLE)], CompressionMethod::Stored)
    }

    fn central(bytes: &[u8]) -> usize {
        let footer = bytes.len() - END_RECORD;
        u32_at(bytes, footer + 16).unwrap() as usize
    }

    fn set_u16(bytes: &mut [u8], offset: usize, value: u16) {
        bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn set_u32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    #[test]
    fn standard_deflated_stored_and_descriptor_archives_keep_exact_manifest() {
        for compression in [CompressionMethod::Stored, CompressionMethod::Deflated] {
            let package = archive(&[("extension.json", EXAMPLE)], compression);
            let json = descriptor(&package).unwrap();
            assert_eq!(json, EXAMPLE);
            assert!(msstudio_extensions::Manifest::parse(&json).is_ok());
        }
        // ZIP, записанный потоком, хранит CRC и размеры после содержимого.
        // Это обычный формат в дополнение к seekable ZipWriter/Gradle.
        for signed in [false, true] {
            let mut package = valid();
            let cd = central(&package);
            let crc = u32_at(&package, cd + 16).unwrap();
            let compressed = u32_at(&package, cd + 20).unwrap();
            let size = u32_at(&package, cd + 24).unwrap();
            let local_flags = u16_at(&package, 6).unwrap();
            let central_flags = u16_at(&package, cd + 8).unwrap();
            set_u16(&mut package, 6, local_flags | 8);
            set_u16(&mut package, cd + 8, central_flags | 8);
            package[14..26].fill(0);
            let mut trailer = Vec::new();
            if signed {
                trailer.extend_from_slice(b"PK\x07\x08");
            }
            for field in [crc, compressed, size] {
                trailer.extend_from_slice(&field.to_le_bytes());
            }
            let new_cd = cd + trailer.len();
            package.splice(cd..cd, trailer);
            let footer = package.len() - END_RECORD;
            set_u32(&mut package, footer + 16, new_cd as u32);
            assert_eq!(descriptor(&package).unwrap(), EXAMPLE);
            // Подмена служебного CRC в descriptor не должна пройти.
            package[cd + if signed { 4 } else { 0 }] ^= 1;
            assert!(descriptor(&package).is_err());
        }
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer.set_comment("обычный комментарий").unwrap();
        writer
            .start_file("extension.json", SimpleFileOptions::default())
            .unwrap();
        writer.write_all(EXAMPLE).unwrap();
        assert_eq!(
            descriptor(&writer.finish().unwrap().into_inner()).unwrap(),
            EXAMPLE
        );
    }

    #[test]
    fn rejects_wrong_names_extra_members_duplicate_and_symlink() {
        for name in [
            "../extension.json",
            "/extension.json",
            "dir/extension.json",
            "META-INF/msstudio-extension.json",
            "Extension.json",
            "extension.json/",
        ] {
            assert!(
                descriptor(&archive(&[(name, EXAMPLE)], CompressionMethod::Stored)).is_err(),
                "{name}"
            );
        }
        assert!(
            descriptor(&archive(
                &[("extension.json", EXAMPLE), ("other.txt", b"extra")],
                CompressionMethod::Stored
            ))
            .is_err()
        );
        let mut duplicate = archive(
            &[("extension.json", EXAMPLE), ("extension.jsox", EXAMPLE)],
            CompressionMethod::Stored,
        );
        // ZIP writer не допускает дубликаты. Подменяем имя равной длины в
        // обоих заголовках второй синтетической записи.
        let second_name = b"extension.jsox";
        for index in 0..=duplicate.len() - second_name.len() {
            if duplicate[index..index + second_name.len()] == *second_name {
                duplicate[index..index + second_name.len()].copy_from_slice(DESCRIPTOR);
            }
        }
        assert!(descriptor(&duplicate).is_err());
        // Поддельный счётчик каталога не скрывает вторую запись.
        let footer = duplicate.len() - END_RECORD;
        set_u16(&mut duplicate, footer + 8, 1);
        set_u16(&mut duplicate, footer + 10, 1);
        assert!(descriptor(&duplicate).is_err());
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .add_symlink("extension.json", "elsewhere", SimpleFileOptions::default())
            .unwrap();
        assert!(descriptor(&writer.finish().unwrap().into_inner()).is_err());
    }

    #[test]
    fn rejects_oversized_encrypted_corrupt_and_hidden_zip_records() {
        let limit = msstudio_extensions::MAX_MANIFEST_BYTES;
        let exact = vec![b'x'; limit];
        assert_eq!(
            descriptor(&archive(
                &[("extension.json", &exact)],
                CompressionMethod::Deflated
            ))
            .unwrap()
            .len(),
            limit
        );
        let excess = vec![b'x'; limit + 1];
        assert!(
            descriptor(&archive(
                &[("extension.json", &excess)],
                CompressionMethod::Deflated
            ))
            .is_err()
        );
        assert!(descriptor(&vec![0; MAX_PACKAGE_BYTES as usize + 1]).is_err());
        assert!(descriptor(EXAMPLE).is_err());
        assert!(descriptor(&[]).is_err());

        let mut encrypted = valid();
        let cd = central(&encrypted);
        let flags = u16_at(&encrypted, 6).unwrap();
        let central_flags = u16_at(&encrypted, cd + 8).unwrap();
        set_u16(&mut encrypted, 6, flags | 1);
        set_u16(&mut encrypted, cd + 8, central_flags | 1);
        assert!(descriptor(&encrypted).is_err());

        let mut crc_bad = valid();
        crc_bad[LOCAL_HEADER + DESCRIPTOR.len()] ^= 1;
        assert!(descriptor(&crc_bad).is_err());
        let mut mismatched = valid();
        mismatched[LOCAL_HEADER] = b'X';
        assert!(descriptor(&mismatched).is_err());
        let package = valid();
        assert!(descriptor(&package[..package.len() - 1]).is_err());
        let mut prefix = b"not an extension header".to_vec();
        prefix.extend_from_slice(&package);
        assert!(descriptor(&prefix).is_err());
        let mut trailing = package.clone();
        trailing.extend_from_slice(b"unlisted bytes after EOCD");
        assert!(descriptor(&trailing).is_err());

        // Незаявленная в центральном каталоге локальная запись/пустой
        // зазор не могут скрываться после манифеста.
        let mut hidden = package.clone();
        let cd = central(&hidden);
        let second = archive(
            &[("hidden.txt", b"not a manifest")],
            CompressionMethod::Stored,
        );
        let hidden_local = &second[..central(&second)];
        hidden.splice(cd..cd, hidden_local.iter().copied());
        let footer = hidden.len() - END_RECORD;
        set_u32(&mut hidden, footer + 16, (cd + hidden_local.len()) as u32);
        assert!(descriptor(&hidden).is_err());
        let mut gap = package.clone();
        let cd = central(&gap);
        gap.splice(cd..cd, b"neither file nor descriptor".iter().copied());
        let footer = gap.len() - END_RECORD;
        set_u32(
            &mut gap,
            footer + 16,
            (cd + b"neither file nor descriptor".len()) as u32,
        );
        assert!(descriptor(&gap).is_err());
    }

    #[test]
    fn loader_only_accepts_msse_case_insensitive_and_reports_invalid_siblings() {
        let temp = tempfile::tempdir().unwrap();
        let repo = super::super::SessionRepository::new(temp.path().to_path_buf());
        let dir = temp.path().join("extensions");
        fs::create_dir(&dir).unwrap();
        let first = archive(
            &[("extension.json", b"first descriptor")],
            CompressionMethod::Deflated,
        );
        let second = archive(
            &[("extension.json", b"second descriptor")],
            CompressionMethod::Stored,
        );
        fs::write(dir.join("A.MSSE"), first).unwrap();
        fs::write(dir.join("b.msse"), second).unwrap();
        fs::write(dir.join("raw.json"), EXAMPLE).unwrap();
        fs::write(
            dir.join("old.jar"),
            archive(
                &[("META-INF/msstudio-extension.json", EXAMPLE)],
                CompressionMethod::Stored,
            ),
        )
        .unwrap();
        fs::write(dir.join("plain.zip"), valid()).unwrap();
        let (descriptions, failed) = repo.extension_descriptions();
        assert!(!failed);
        assert_eq!(
            descriptions,
            [b"first descriptor".to_vec(), b"second descriptor".to_vec()]
        );
        fs::write(dir.join("c.msse"), EXAMPLE).unwrap();
        fs::write(
            dir.join("large.msse"),
            vec![0; MAX_PACKAGE_BYTES as usize + 1],
        )
        .unwrap();
        fs::create_dir(dir.join("directory.msse")).unwrap();
        let (after, failed) = repo.extension_descriptions();
        assert!(failed);
        assert_eq!(after, descriptions);
    }

    #[cfg(unix)]
    #[test]
    fn extension_folder_and_package_symlinks_are_not_followed() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let outside = temp.path().join("outside");
        let profile = temp.path().join("profile");
        fs::create_dir(&outside).unwrap();
        fs::create_dir(&profile).unwrap();
        let package = outside.join("data.msse");
        let original = valid();
        fs::write(&package, &original).unwrap();
        symlink(&outside, profile.join("extensions")).unwrap();
        let repo = super::super::SessionRepository::new(profile.clone());
        let (descriptions, failed) = repo.extension_descriptions();
        assert!(failed && descriptions.is_empty());
        fs::remove_file(profile.join("extensions")).unwrap();
        fs::create_dir(profile.join("extensions")).unwrap();
        symlink(&package, profile.join("extensions/link.msse")).unwrap();
        fs::write(profile.join("extensions/valid.msse"), valid()).unwrap();
        let (descriptions, failed) = repo.extension_descriptions();
        assert!(failed);
        assert_eq!(descriptions, [EXAMPLE.to_vec()]);
        assert_eq!(fs::read(package).unwrap(), original);
    }
}
