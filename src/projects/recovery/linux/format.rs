//! Versioned private recovery records. Only the identity is JSON in v2;
//! large baseline/current payloads are exact UTF-8 bytes, not escaped copies.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::mem::size_of;

use serde::{Deserialize, Serialize};

use super::Identity;
use crate::local_metadata;
use crate::projects::artifact_stamp::FileStamp;
use crate::projects::{
    MAX_FILE_BYTES, MAX_FULL_EDIT_BYTES, ProjectError, RecoveryDraft, validate_edit_text,
    validate_text,
};

const MAGIC_PREFIX: &[u8; 7] = b"MSDRAFT";
const MAGIC: &[u8; 8] = b"MSDRAFT\x02";
const LEGACY_VERSION: u32 = 1;
const FIXED_HEADER: usize = MAGIC.len() + 3 * size_of::<u32>();
const MAX_IDENTITY: usize = 64 * 1024;
// Preserve the exact old v1 encoding/limit: two JSON-escaped 1 MiB snapshots.
const MAX_LEGACY_BYTES: usize = (12 * MAX_FILE_BYTES) as usize + MAX_IDENTITY;
const CHUNK: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Legacy {
    version: u32,
    identity: Identity,
    baseline: String,
    text: String,
}

#[derive(Serialize)]
struct LegacyRef<'a> {
    version: u32,
    identity: &'a Identity,
    baseline: &'a str,
    text: &'a str,
}

pub(super) enum Encoded<'a> {
    Legacy(Vec<u8>),
    Raw {
        header: Vec<u8>,
        baseline: &'a str,
        text: &'a str,
    },
}

impl<'a> Encoded<'a> {
    pub(super) fn new(
        identity: &Identity,
        baseline: &'a str,
        text: &'a str,
    ) -> Result<Self, ProjectError> {
        if baseline.len() as u64 <= MAX_FILE_BYTES && text.len() as u64 <= MAX_FILE_BYTES {
            let legacy = LegacyRef {
                version: LEGACY_VERSION,
                identity,
                baseline,
                text,
            };
            return Ok(Self::Legacy(
                local_metadata::encode_json(&legacy, MAX_LEGACY_BYTES).map_err(encode_error)?,
            ));
        }
        let header = raw_header(identity, baseline.len(), text.len())?;
        Ok(Self::Raw {
            header,
            baseline,
            text,
        })
    }

    pub(super) fn len(&self) -> u64 {
        match self {
            Self::Legacy(bytes) => bytes.len() as u64,
            Self::Raw {
                header,
                baseline,
                text,
            } => (header.len() + baseline.len() + text.len()) as u64,
        }
    }

    pub(super) fn write_to(&self, out: &mut File) -> io::Result<()> {
        match self {
            Self::Legacy(bytes) => out.write_all(bytes),
            Self::Raw {
                header,
                baseline,
                text,
            } => {
                out.write_all(header)?;
                out.write_all(baseline.as_bytes())?;
                out.write_all(text.as_bytes())
            }
        }
    }
}

fn encode_error(error: io::Error) -> ProjectError {
    if error.kind() == io::ErrorKind::FileTooLarge {
        ProjectError::RecoveryLimit
    } else {
        error.into()
    }
}

fn raw_header(identity: &Identity, baseline: usize, text: usize) -> Result<Vec<u8>, ProjectError> {
    if baseline > MAX_FULL_EDIT_BYTES || text > MAX_FULL_EDIT_BYTES {
        return Err(ProjectError::FileTooLarge);
    }
    // Identity is small independent of the two text buffers and bounded even
    // for a corrupted or exceptional path. Lengths are independently capped.
    let identity = local_metadata::encode_json(identity, MAX_IDENTITY).map_err(encode_error)?;
    let mut header = Vec::with_capacity(FIXED_HEADER + identity.len());
    header.extend_from_slice(MAGIC);
    for size in [identity.len(), baseline, text] {
        header.extend_from_slice(&(size as u32).to_le_bytes());
    }
    header.extend_from_slice(&identity);
    Ok(header)
}

/// Advisory upper bound for a prospective edit, not a reservation. For a small
/// document that may also produce v1 JSON, conservatively allow escaping.
pub(super) fn projected_size(
    identity: &Identity,
    baseline: usize,
    text_limit: usize,
) -> Result<u64, ProjectError> {
    let header = raw_header(identity, baseline, text_limit)?;
    let raw = (header.len() + baseline + text_limit) as u64;
    if baseline as u64 <= MAX_FILE_BYTES {
        let legacy = 6 * (baseline as u64 + (text_limit as u64).min(MAX_FILE_BYTES))
            + MAX_IDENTITY as u64
            + 128;
        Ok(raw.max(legacy))
    } else {
        Ok(raw)
    }
}

pub(super) struct DraftFile {
    pub(super) identity: Identity,
    payload: Payload,
}

enum Payload {
    Legacy(RecoveryDraft),
    Raw(Raw),
}

struct Raw {
    file: File,
    stamp: FileStamp,
    baseline_len: usize,
    text_len: usize,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct Comparison {
    pub(super) baseline: bool,
    pub(super) text: bool,
    pub(super) previous: bool,
}

fn exact(reader: &mut impl Read, bytes: &mut [u8]) -> Result<(), ProjectError> {
    reader.read_exact(bytes).map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            ProjectError::InvalidMetadata
        } else {
            error.into()
        }
    })
}

impl DraftFile {
    /// V2 reads only the bounded identity/length metadata initially. Enumeration
    /// therefore protects the draft location even if the body is malformed,
    /// without materializing either snapshot. Consumers validate the body before
    /// a recovery, comparison, or replacement; malformed data is never removed.
    pub(super) fn open(mut file: File) -> Result<Self, ProjectError> {
        let stamp = FileStamp::for_file(&file)?;
        let mut magic = [0; MAGIC.len()];
        exact(&mut file, &mut magic)?;
        if &magic == MAGIC {
            let mut lengths = [0; 3 * size_of::<u32>()];
            exact(&mut file, &mut lengths)?;
            let read_len = |offset: usize| {
                u32::from_le_bytes(
                    lengths[offset..offset + 4]
                        .try_into()
                        .expect("fixed length"),
                ) as usize
            };
            let identity_len = read_len(0);
            let baseline_len = read_len(4);
            let text_len = read_len(8);
            if identity_len == 0
                || identity_len > MAX_IDENTITY
                || baseline_len > MAX_FULL_EDIT_BYTES
                || text_len > MAX_FULL_EDIT_BYTES
            {
                return Err(ProjectError::RecoveryLimit);
            }
            // Checked/capped independently before addition or allocation.
            let size = (FIXED_HEADER + identity_len + baseline_len + text_len) as u64;
            if stamp.len() != size {
                return Err(ProjectError::InvalidMetadata);
            }
            let mut bytes = vec![0; identity_len];
            exact(&mut file, &mut bytes)?;
            let identity =
                serde_json::from_slice(&bytes).map_err(|_| ProjectError::InvalidMetadata)?;
            if FileStamp::for_file(&file)? != stamp {
                return Err(ProjectError::InvalidMetadata);
            }
            Ok(Self {
                identity,
                payload: Payload::Raw(Raw {
                    file,
                    stamp,
                    baseline_len,
                    text_len,
                }),
            })
        } else {
            if magic.starts_with(MAGIC_PREFIX) {
                return Err(ProjectError::InvalidMetadata);
            }
            if stamp.len() > MAX_LEGACY_BYTES as u64 {
                return Err(ProjectError::RecoveryLimit);
            }
            file.seek(SeekFrom::Start(0))?;
            let legacy: Legacy = serde_json::from_reader(BufReader::new(
                (&mut file).take(MAX_LEGACY_BYTES as u64 + 1),
            ))
            .map_err(|_| ProjectError::InvalidMetadata)?;
            if legacy.version != LEGACY_VERSION || FileStamp::for_file(&file)? != stamp {
                return Err(ProjectError::InvalidMetadata);
            }
            validate_text(&legacy.baseline)?;
            validate_text(&legacy.text)?;
            Ok(Self {
                identity: legacy.identity,
                payload: Payload::Legacy(RecoveryDraft {
                    baseline: legacy.baseline,
                    text: legacy.text,
                }),
            })
        }
    }

    pub(super) fn lengths(&self) -> (usize, usize) {
        match &self.payload {
            Payload::Legacy(draft) => (draft.baseline.len(), draft.text.len()),
            Payload::Raw(raw) => (raw.baseline_len, raw.text_len),
        }
    }

    /// On a restart after a successful disk rename, validate both snapshots
    /// and compare the current one without allocating either large buffer.
    /// A mismatch rewinds the reader for explicit recovery of the original
    /// bytes, rather than returning a partial or mixed revision.
    pub(super) fn same_current(&mut self, disk: &str) -> Result<bool, ProjectError> {
        if self.lengths().1 != disk.len() {
            return Ok(false);
        }
        match &mut self.payload {
            Payload::Legacy(draft) => Ok(draft.text == disk),
            Payload::Raw(raw) => {
                let offset = raw.file.stream_position()?;
                raw.compare_text(raw.baseline_len, [None, None])?;
                let [same, _] = raw.compare_text(raw.text_len, [Some(disk), None])?;
                raw.finish()?;
                if !same {
                    raw.file.seek(SeekFrom::Start(offset))?;
                }
                Ok(same)
            }
        }
    }

    pub(super) fn recover(self) -> Result<RecoveryDraft, ProjectError> {
        match self.payload {
            Payload::Legacy(draft) => Ok(draft),
            Payload::Raw(mut raw) => {
                let baseline = raw.read_text(raw.baseline_len)?;
                let text = raw.read_text(raw.text_len)?;
                raw.finish()?;
                Ok(RecoveryDraft { baseline, text })
            }
        }
    }

    pub(super) fn compare(
        self,
        baseline: &str,
        text: &str,
        previous: Option<&str>,
    ) -> Result<Comparison, ProjectError> {
        match self.payload {
            Payload::Legacy(draft) => Ok(Comparison {
                baseline: draft.baseline == baseline,
                text: draft.text == text,
                previous: previous == Some(draft.text.as_str()),
            }),
            Payload::Raw(mut raw) => {
                let [baseline, _] = raw.compare_text(raw.baseline_len, [Some(baseline), None])?;
                let [text, previous] = raw.compare_text(raw.text_len, [Some(text), previous])?;
                raw.finish()?;
                Ok(Comparison {
                    baseline,
                    text,
                    previous,
                })
            }
        }
    }
}

impl Raw {
    fn read_text(&mut self, len: usize) -> Result<String, ProjectError> {
        let mut bytes = vec![0; len];
        exact(&mut self.file, &mut bytes)?;
        let text = String::from_utf8(bytes).map_err(|_| ProjectError::InvalidText)?;
        validate_edit_text(&text)?;
        Ok(text)
    }

    /// Compare against the caller's snapshots while UTF-8/control-validating the
    /// stored bytes in one pass; keep at most a partial scalar across chunks.
    fn compare_text(
        &mut self,
        len: usize,
        expected: [Option<&str>; 2],
    ) -> Result<[bool; 2], ProjectError> {
        let mut matches = expected.map(|value| value.is_some_and(|text| text.len() == len));
        let mut buffer = [0u8; CHUNK + 3];
        let mut carry = 0;
        let mut offset = 0;
        while offset < len {
            let n = (len - offset).min(CHUNK);
            exact(&mut self.file, &mut buffer[carry..carry + n])?;
            for (matched, expected) in matches.iter_mut().zip(expected) {
                if *matched {
                    *matched = expected.is_some_and(|value| {
                        value.as_bytes()[offset..offset + n] == buffer[carry..carry + n]
                    });
                }
            }
            let end = carry + n;
            carry = match std::str::from_utf8(&buffer[..end]) {
                Ok(text) => {
                    validate_edit_text(text)?;
                    0
                }
                Err(error) if error.error_len().is_none() => {
                    let valid = error.valid_up_to();
                    let text = std::str::from_utf8(&buffer[..valid])
                        .map_err(|_| ProjectError::InvalidText)?;
                    validate_edit_text(text)?;
                    buffer.copy_within(valid..end, 0);
                    end - valid
                }
                Err(_) => return Err(ProjectError::InvalidText),
            };
            offset += n;
        }
        if carry != 0 {
            return Err(ProjectError::InvalidText);
        }
        Ok(matches)
    }

    fn finish(&mut self) -> Result<(), ProjectError> {
        if self.file.read(&mut [0])? != 0 || FileStamp::for_file(&self.file)? != self.stamp {
            return Err(ProjectError::InvalidMetadata);
        }
        Ok(())
    }
}
