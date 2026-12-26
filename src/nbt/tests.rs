use super::*;
use flate2::{
    Compression as Level,
    write::{GzEncoder, ZlibEncoder},
};
use std::io::Write;

fn text(bytes: &mut Vec<u8>, value: &[u8]) {
    bytes.extend_from_slice(&(value.len() as u16).to_be_bytes());
    bytes.extend_from_slice(value);
}
fn named(bytes: &mut Vec<u8>, kind: TagKind, name: &[u8], payload: &[u8]) {
    bytes.push(kind as u8);
    text(bytes, name);
    bytes.extend_from_slice(payload);
}
fn root() -> Vec<u8> {
    vec![10, 0, 0]
}
fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Level::fast());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}
fn zlib(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Level::fast());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

#[test]
fn java_tags_keep_order_duplicates_exact_types_and_lazy_arrays() {
    let mut raw = vec![10];
    text(&mut raw, b"Level");
    named(&mut raw, TagKind::Byte, b"same", &(-7i8).to_be_bytes());
    named(&mut raw, TagKind::Short, b"same", &(-123i16).to_be_bytes());
    named(&mut raw, TagKind::Int, b"int", &42i32.to_be_bytes());
    named(&mut raw, TagKind::Long, b"long", &i64::MIN.to_be_bytes());
    named(&mut raw, TagKind::Float, b"float", &1.5f32.to_be_bytes());
    named(
        &mut raw,
        TagKind::Double,
        b"double",
        &(-2.25f64).to_be_bytes(),
    );
    let mut string = Vec::new();
    text(&mut string, b"nul\xc0\x80emoji\xed\xa0\xbd\xed\xb8\x80");
    named(&mut raw, TagKind::String, b"text", &string);
    let mut compound = Vec::new();
    named(&mut compound, TagKind::Int, b"child", &123i32.to_be_bytes());
    compound.push(0);
    named(&mut raw, TagKind::Compound, b"nested", &compound);
    named(
        &mut raw,
        TagKind::List,
        b"empty",
        &[TagKind::String as u8, 0, 0, 0, 0],
    );
    named(
        &mut raw,
        TagKind::List,
        b"list",
        &[TagKind::Byte as u8, 0, 0, 0, 2, 255, 7],
    );
    named(
        &mut raw,
        TagKind::ByteArray,
        b"bytes",
        &[0, 0, 0, 2, 255, 128],
    );
    let mut ints = 2i32.to_be_bytes().to_vec();
    ints.extend_from_slice(&i32::MIN.to_be_bytes());
    ints.extend_from_slice(&5i32.to_be_bytes());
    named(&mut raw, TagKind::IntArray, b"ints", &ints);
    let mut longs = 1i32.to_be_bytes().to_vec();
    longs.extend_from_slice(&i64::MAX.to_be_bytes());
    named(&mut raw, TagKind::LongArray, b"longs", &longs);
    raw.push(0);
    for (compression, input) in [
        (Compression::Raw, raw.clone()),
        (Compression::Gzip, gzip(&raw)),
        (Compression::Zlib, zlib(&raw)),
    ] {
        let doc = decode(input).unwrap();
        assert_eq!(doc.compression(), compression);
        assert_eq!(doc.name(doc.root()).as_deref(), Some("Level"));
        assert_eq!(doc.decoded_len(), raw.len());
        let ids: Vec<_> = doc.children(doc.root()).collect();
        assert_eq!(ids.len(), 13);
        assert_eq!(doc.node_count(), 17);
        assert_eq!(doc.name(ids[0]).as_deref(), Some("same"));
        assert_eq!(doc.name(ids[1]).as_deref(), Some("same"));
        for (id, value) in ids[..7].iter().zip([
            "-7",
            "-123",
            "42",
            "-9223372036854775808",
            "1.5",
            "-2.25",
            "nul\0emoji😀",
        ]) {
            assert_eq!(doc.value(*id).as_deref(), Some(value));
        }
        let child = doc.children(ids[7]).next().unwrap();
        assert_eq!(doc.node(child).unwrap().parent, Some(ids[7]));
        assert_eq!(doc.name(child).as_deref(), Some("child"));
        assert_eq!(doc.value(child).as_deref(), Some("123"));
        assert_eq!(doc.node(ids[8]).unwrap().list_type, Some(TagKind::String));
        assert_eq!(doc.children(ids[8]).count(), 0);
        let list: Vec<_> = doc.children(ids[9]).collect();
        assert_eq!(doc.node(list[0]).unwrap().list_index, Some(0));
        assert_eq!(doc.name(list[0]), None);
        assert_eq!(doc.value(list[0]).as_deref(), Some("-1"));
        assert_eq!(doc.value(list[1]).as_deref(), Some("7"));
        assert_eq!(doc.children(ids[10]).count(), 0);
        assert_eq!(doc.array_value(ids[10], 0), Some(-1));
        assert_eq!(doc.array_value(ids[10], 1), Some(-128));
        assert_eq!(doc.array_value(ids[10], 2), None);
        assert_eq!(doc.array_value(ids[11], 0), Some(i64::from(i32::MIN)));
        assert_eq!(doc.array_value(ids[12], 0), Some(i64::MAX));
        assert_eq!(doc.search("same").ids, ids[..2]);
        assert_eq!(doc.search("emoji😀").ids, vec![ids[6]]);
        assert_eq!(doc.search("child").ids, vec![child]);
    }
}

#[test]
fn strict_lengths_depth_nodes_and_unicode() {
    for (kind, payload) in [
        (TagKind::ByteArray, vec![255; 4]),
        (TagKind::IntArray, i32::MAX.to_be_bytes().to_vec()),
        (TagKind::LongArray, 1i32.to_be_bytes().to_vec()),
        (TagKind::List, vec![0, 0, 0, 0, 1]),
        (TagKind::List, vec![1, 255, 255, 255, 255]),
        (TagKind::String, vec![0, 4, b'a']),
    ] {
        let mut bytes = root();
        named(&mut bytes, kind, b"x", &payload);
        bytes.push(0);
        assert_eq!(decode(bytes).unwrap_err(), NbtError::Invalid);
    }
    for encoded in [
        b"\xed\xa0\xbd".as_slice(),
        b"\xf0\x9f\x98\x80",
        b"\0",
        b"\xff",
    ] {
        let mut bytes = root();
        let mut string = Vec::new();
        text(&mut string, encoded);
        named(&mut bytes, TagKind::String, b"bad", &string);
        bytes.push(0);
        assert_eq!(decode(bytes).unwrap_err(), NbtError::Encoding);
    }
    let mut bytes = root();
    for _ in 0..MAX_DEPTH {
        bytes.extend_from_slice(&[10, 0, 0]);
    }
    bytes.extend(std::iter::repeat_n(0, MAX_DEPTH + 1));
    assert_eq!(decode(bytes).unwrap_err(), NbtError::StructureLimit);
    let mut bytes = root();
    bytes.extend_from_slice(&[9, 0, 0, 1]);
    bytes.extend_from_slice(&(MAX_NODES as i32).to_be_bytes());
    assert_eq!(decode(bytes).unwrap_err(), NbtError::StructureLimit);
    assert_eq!(
        decode(vec![0; MAX_INPUT_BYTES + 1]).unwrap_err(),
        NbtError::InputLimit
    );
    assert_eq!(decode(vec![10, 0, 0, 0, 0]).unwrap_err(), NbtError::Invalid);
    assert_eq!(decode(vec![10, 0, 0]).unwrap_err(), NbtError::Invalid);
    assert_eq!(decode(vec![10, 0, 0, 13]).unwrap_err(), NbtError::Invalid);
    assert_eq!(
        decode(b"\nplain text".to_vec()).unwrap_err(),
        NbtError::Invalid
    );
}

#[test]
fn streams_require_integrity_complete_input_and_bounded_output() {
    let bytes = [10, 0, 0, 0];
    let mut multi = gzip(&bytes[..2]);
    multi.extend(gzip(&bytes[2..]));
    assert_eq!(decode(multi).unwrap().node_count(), 1);
    for mut archive in [gzip(&bytes), zlib(&bytes)] {
        let len = archive.len();
        assert_eq!(decode(archive.clone()).unwrap().node_count(), 1);
        let mut trailing = archive.clone();
        trailing.push(123);
        assert_eq!(decode(trailing).unwrap_err(), NbtError::Compression);
        let mut truncated = archive.clone();
        truncated.pop();
        assert_eq!(decode(truncated).unwrap_err(), NbtError::Compression);
        archive[len - 1] ^= 1;
        assert_eq!(decode(archive).unwrap_err(), NbtError::Compression);
    }
    let oversized = vec![0; MAX_DECODED_BYTES + 1];
    assert_eq!(
        decode(gzip(&oversized)).unwrap_err(),
        NbtError::DecodedLimit
    );
    assert_eq!(
        decode(zlib(&oversized)).unwrap_err(),
        NbtError::DecodedLimit
    );
}

#[test]
fn large_primitive_array_does_not_add_nodes_and_search_is_bounded() {
    let mut raw = root();
    let count = 200_000i32;
    let mut value = count.to_be_bytes().to_vec();
    value.resize(4 + count as usize, 255);
    named(&mut raw, TagKind::ByteArray, b"big", &value);
    for _ in 0..MAX_SEARCH_RESULTS + 1 {
        named(&mut raw, TagKind::Byte, b"match", &[0]);
    }
    raw.push(0);
    let doc = decode(raw).unwrap();
    let array = doc.children(doc.root()).next().unwrap();
    assert_eq!(doc.node(array).unwrap().child_count, count as u32);
    assert_eq!(doc.node_count(), MAX_SEARCH_RESULTS + 3);
    assert_eq!(doc.array_value(array, count as u32 - 1), Some(-1));
    let hits = doc.search("match");
    assert_eq!(hits.ids.len(), MAX_SEARCH_RESULTS);
    assert!(hits.limited);
}

#[test]
fn visible_prefix_keeps_surrogate_pair_and_encoded_nul_whole() {
    let mut name = Vec::from(b"abc".as_slice());
    name.extend_from_slice(b"\xed\xa0\xbd\xed\xb8\x80\xc0\x80");
    name.extend(std::iter::repeat_n(b'z', 60_000));
    let mut payload = Vec::new();
    text(&mut payload, &name);
    let mut raw = root();
    named(&mut raw, TagKind::String, &name, &payload);
    raw.push(0);
    let doc = decode(raw).unwrap();
    let id = doc.children(doc.root()).next().unwrap();
    for (count, expected) in [
        (0, ""),
        (3, "abc"),
        (4, "abc😀"),
        (5, "abc😀\0"),
        (6, "abc😀\0z"),
    ] {
        let (actual, limited) = doc.name_preview(id, count).unwrap();
        assert_eq!(actual, expected);
        assert!(limited);
        let (value, limited) = doc.value_preview(id, count).unwrap();
        assert_eq!(value, expected);
        assert!(limited);
    }
    assert_eq!(
        doc.name_preview(id, usize::MAX).unwrap().0,
        doc.name(id).unwrap()
    );
    assert!(!doc.value_preview(id, usize::MAX).unwrap().1);
}
