//! Факты хранятся непрозрачными блоками: чтобы сравнить штампы, не требуется
//! десериализовать ни один документ. В памяти только один ограниченный сегмент.
use super::{FileIdentity, FileStamp, Key, MAX_FACT_BYTES, MAX_SHARD_BYTES};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{borrow::Cow, collections::BTreeMap, io, mem::size_of};

const SIGNATURE: &[u8] = b"MSST:HOCON:1\n";
const MAX_STAMP: usize = 512;
const MAX_RECORDS: usize = 2048;

#[derive(Debug)]
pub(super) struct Record<'a> {
    pub stamp: FileStamp,
    // Пустой блок — неподдерживаемый/слишком большой документ, не «пустой конфиг».
    pub facts: Cow<'a, [u8]>,
}

pub(super) type Records<'a> = BTreeMap<Key, Record<'a>>;

#[derive(Serialize, Deserialize)]
struct Schema {
    root: FileIdentity,
    facts_version: u32,
}

fn take<'a>(input: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (value, rest) = input.split_at_checked(n)?;
    *input = rest;
    Some(value)
}

fn number(input: &mut &[u8]) -> Option<usize> {
    Some(u32::from_le_bytes(take(input, size_of::<u32>())?.try_into().ok()?) as usize)
}

fn frame<'a>(input: &mut &'a [u8], limit: usize) -> Option<&'a [u8]> {
    let len = number(input)?;
    (len <= limit).then_some(())?;
    take(input, len)
}

pub(super) fn decode(mut input: &[u8], root: FileIdentity, version: u32) -> Option<Records<'_>> {
    let (body, checksum) = input.split_at_checked(input.len().checked_sub(32)?)?;
    if &Sha256::digest(body)[..] != checksum {
        return None;
    }
    input = body.strip_prefix(SIGNATURE)?;
    let schema: Schema = serde_json::from_slice(frame(&mut input, MAX_STAMP)?).ok()?;
    if schema.root != root || schema.facts_version != version {
        return None;
    }
    let mut records = Records::new();
    while !input.is_empty() {
        let key = take(&mut input, 32)?.try_into().ok()?;
        let stamp = serde_json::from_slice(frame(&mut input, MAX_STAMP)?).ok()?;
        let facts = Cow::Borrowed(frame(&mut input, MAX_FACT_BYTES)?);
        if records.len() == MAX_RECORDS || records.insert(key, Record { stamp, facts }).is_some() {
            return None;
        }
    }
    Some(records)
}

fn append(bytes: &mut Vec<u8>, value: &[u8]) -> io::Result<()> {
    if bytes.len() + 4 + value.len() > MAX_SHARD_BYTES - 32 {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    bytes.extend_from_slice(&(value.len() as u32).to_le_bytes());
    bytes.extend_from_slice(value);
    Ok(())
}

pub(super) fn encode(
    records: &Records<'_>,
    root: FileIdentity,
    facts_version: u32,
) -> io::Result<Vec<u8>> {
    if records.len() > MAX_RECORDS {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let mut bytes = SIGNATURE.to_vec();
    append(
        &mut bytes,
        &serde_json::to_vec(&Schema {
            root,
            facts_version,
        })?,
    )?;
    for (key, record) in records {
        bytes.extend_from_slice(key);
        append(&mut bytes, &serde_json::to_vec(&record.stamp)?)?;
        append(&mut bytes, &record.facts)?;
    }
    let checksum = Sha256::digest(&bytes);
    bytes.extend_from_slice(&checksum);
    Ok(bytes)
}
