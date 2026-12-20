// Module: void-core::mp4
// Purpose: Fragmented MP4 box scanner locating the end of the last complete readable moof+mdat fragment.
// Key items: Mp4PrefixError, readable_prefix.
// Notes: Supports 64-bit extended box sizes (largesize) so recovery can salvage valid prefixes from interrupted .partial.mp4 recordings without modifying the source.

use std::io::{self, Read, Seek, SeekFrom};

#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum Mp4PrefixError {
    #[error("Ошибка чтения MP4: {0}")]
    Io(#[from] io::Error),
    #[error("Нет полностью записанных фрагментов")]
    NoCompleteFragments,
}

pub fn readable_prefix(
    reader: &mut (impl Read + Seek),
    file_len: u64,
) -> Result<Option<u64>, Mp4PrefixError> {
    let mut pos = 0_u64;
    let mut last_complete_end = 0_u64;
    let mut has_moof = false;

    for _ in 0..1_000_000_u32 {
        if file_len.saturating_sub(pos) < 8 {
            break;
        }
        reader.seek(SeekFrom::Start(pos))?;
        let mut header = [0_u8; 8];
        reader.read_exact(&mut header)?;
        let [b0, b1, b2, b3, t0, t1, t2, t3] = header;
        let box_type = [t0, t1, t2, t3];
        let mut size = u64::from(u32::from_be_bytes([b0, b1, b2, b3]));
        if size == 1 {
            if file_len.saturating_sub(pos) < 16 {
                break;
            }
            let mut large = [0_u8; 8];
            reader.read_exact(&mut large)?;
            size = u64::from_be_bytes(large);
            if size < 16 {
                break;
            }
        }
        if size < 8 || size > file_len.saturating_sub(pos) {
            break;
        }
        pos += size;
        if &box_type == b"moof" {
            has_moof = true;
        }
        if has_moof && &box_type == b"mdat" {
            last_complete_end = pos;
        }
    }

    if last_complete_end > 0 && pos < file_len {
        return Ok(Some(last_complete_end));
    }
    if pos == file_len || !has_moof {
        return Ok(None);
    }
    Err(Mp4PrefixError::NoCompleteFragments)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn push_box(out: &mut Vec<u8>, kind: [u8; 4], payload: &[u8]) {
        let total = u32::try_from(8 + payload.len()).unwrap();
        out.extend_from_slice(&total.to_be_bytes());
        out.extend_from_slice(&kind);
        out.extend_from_slice(payload);
    }

    #[test]
    fn clean_fragmented_file_returns_none() {
        let mut data = Vec::new();
        push_box(&mut data, *b"ftyp", &[1, 2, 3, 4]);
        push_box(&mut data, *b"moov", &[5, 6]);
        push_box(&mut data, *b"moof", &[7]);
        push_box(&mut data, *b"mdat", &[8, 9, 10]);
        let len = data.len() as u64;
        assert_eq!(readable_prefix(&mut Cursor::new(data), len).unwrap(), None);
    }

    #[test]
    fn truncated_second_fragment_returns_first_end() {
        let mut data = Vec::new();
        push_box(&mut data, *b"ftyp", &[1, 2, 3, 4]);
        push_box(&mut data, *b"moof", &[7]);
        push_box(&mut data, *b"mdat", &[8, 9]);
        let first_end = data.len() as u64;
        push_box(&mut data, *b"moof", &[10]);
        data.extend_from_slice(&108_u32.to_be_bytes());
        data.extend_from_slice(b"mdat");
        data.extend_from_slice(&[1, 2, 3]);
        let len = data.len() as u64;
        assert_eq!(readable_prefix(&mut Cursor::new(data), len).unwrap(), Some(first_end));
    }

    #[test]
    fn truncated_first_fragment_errors() {
        let mut data = Vec::new();
        push_box(&mut data, *b"moof", &[1, 2]);
        data.extend_from_slice(&50_u32.to_be_bytes());
        data.extend_from_slice(b"mdat");
        data.extend_from_slice(&[0; 4]);
        let len = data.len() as u64;
        assert!(matches!(
            readable_prefix(&mut Cursor::new(data), len),
            Err(Mp4PrefixError::NoCompleteFragments)
        ));
    }

    #[test]
    fn extended_64bit_box_size_is_parsed() {
        let mut data = Vec::new();
        push_box(&mut data, *b"moof", &[1]);
        data.extend_from_slice(&1_u32.to_be_bytes());
        data.extend_from_slice(b"mdat");
        data.extend_from_slice(&20_u64.to_be_bytes());
        data.extend_from_slice(&[9, 9, 9, 9]);
        let len = data.len() as u64;
        assert_eq!(readable_prefix(&mut Cursor::new(data), len).unwrap(), None);
    }
}
