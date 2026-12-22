use std::fs::File;
use std::os::unix::fs::FileExt;

const HEADER_MAGIC: [u8; 6] = [0xFD, b'7', b'z', b'X', b'Z', 0x00];
const FOOTER_MAGIC: [u8; 2] = [b'Y', b'Z'];
const MAX_INDEX: u64 = 64 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct XzSummary {
    pub streams: u32,
    pub uncompressed: u64,
}

fn read_at(f: &File, off: u64, len: usize) -> Option<Vec<u8>> {
    let mut v = vec![0u8; len];
    f.read_exact_at(&mut v, off).ok()?;
    Some(v)
}

fn varint(b: &[u8], p: &mut usize) -> Option<u64> {
    let mut out = 0u64;
    for i in 0..9 {
        let byte = *b.get(*p)?;
        *p += 1;
        out |= u64::from(byte & 0x7F) << (7 * i);
        if byte & 0x80 == 0 {
            if i > 0 && byte == 0 {
                return None;
            }
            return Some(out);
        }
    }
    None
}

fn round4(v: u64) -> Option<u64> {
    v.checked_add(3).map(|x| x & !3)
}

pub(crate) fn summarize(f: &File, len: u64) -> Option<XzSummary> {
    let mut pos = len;
    let mut total = 0u64;
    let mut streams = 0u32;
    if len % 4 != 0 {
        return None;
    }
    while pos > 0 {
        loop {
            if pos < 4 {
                return None;
            }
            let pad = read_at(f, pos - 4, 4)?;
            if pad == [0, 0, 0, 0] {
                pos -= 4;
            } else {
                break;
            }
        }
        if pos < 24 {
            return None;
        }
        let footer = read_at(f, pos - 12, 12)?;
        if footer[10..12] != FOOTER_MAGIC {
            return None;
        }
        let crc = u32::from_le_bytes(footer[0..4].try_into().ok()?);
        if crc32fast::hash(&footer[4..10]) != crc {
            return None;
        }
        let backward = (u64::from(u32::from_le_bytes(footer[4..8].try_into().ok()?)) + 1) * 4;
        if backward > MAX_INDEX {
            return None;
        }
        let index_start = (pos - 12).checked_sub(backward)?;
        let index = read_at(f, index_start, backward as usize)?;
        if index.first() != Some(&0) {
            return None;
        }
        let icrc_at = index.len().checked_sub(4)?;
        let icrc = u32::from_le_bytes(index[icrc_at..].try_into().ok()?);
        if crc32fast::hash(&index[..icrc_at]) != icrc {
            return None;
        }
        let mut p = 1usize;
        let records = varint(&index, &mut p)?;
        let mut blocks = 0u64;
        let mut stream_total = 0u64;
        for _ in 0..records {
            let unpadded = varint(&index, &mut p)?;
            let uncompressed = varint(&index, &mut p)?;
            blocks = blocks.checked_add(round4(unpadded)?)?;
            stream_total = stream_total.checked_add(uncompressed)?;
        }
        let stream_start = index_start.checked_sub(blocks)?.checked_sub(12)?;
        let header = read_at(f, stream_start, 12)?;
        if header[0..6] != HEADER_MAGIC || header[6..8] != footer[8..10] {
            return None;
        }
        total = total.checked_add(stream_total)?;
        streams += 1;
        pos = stream_start;
    }
    if streams == 0 {
        return None;
    }
    Some(XzSummary { streams, uncompressed: total })
}
