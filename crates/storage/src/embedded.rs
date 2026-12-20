//! VOID metadata lives in a top-level ISO BMFF UUID box. Never search media
//! bytes for magic strings or rewrite chunk offsets in the movie index.
use super::{StorageError, folders};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
};

const ID: [u8; 16] = 0x297b_96b8_6464_4af0_bfdc_aefa_3b4c_ceaa_u128.to_be_bytes();
pub(super) const MAX_JSON: usize = 2_000_000;
const MAX_BOXES: usize = 100_000;

fn open(path: &Path, write: bool) -> Result<File, StorageError> {
    folders::check_file(path)?;
    let mut options = OpenOptions::new();
    options.read(true).write(write);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(OPEN_REPARSE_POINT);
        if write {
            options.share_mode(0);
        }
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(StorageError::msg("Нельзя использовать ссылку вместо файла MP4"));
        }
    }
    if !meta.is_file() {
        return Err(StorageError::msg("Нужен обычный файл MP4"));
    }
    Ok(file)
}

fn bytes<const N: usize>(input: &mut impl Read) -> Result<[u8; N], StorageError> {
    let mut value = [0; N];
    input.read_exact(&mut value)?;
    Ok(value)
}

fn scan(
    file: &mut (impl Read + Seek),
    len: u64,
    writing: bool,
) -> Result<Option<Vec<u8>>, StorageError> {
    let mut pos = 0;
    let mut found = None;
    let (mut brand, mut movie, mut media) = (false, false, false);
    let mut count = 0;
    while pos < len {
        count += 1;
        if count > MAX_BOXES || (writing && count == MAX_BOXES) {
            return Err(StorageError::msg("Слишком много блоков MP4"));
        }
        file.seek(SeekFrom::Start(pos))?;
        let short = u32::from_be_bytes(bytes(file)?);
        let kind: [u8; 4] = bytes(file)?;
        let (size, header) = match short {
            0 if writing => return Err(StorageError::msg("Блок MP4 без явного размера")),
            0 => (len - pos, 8),
            1 => (u64::from_be_bytes(bytes(file)?), 16),
            n => (u64::from(n), 8),
        };
        if size < header || size > len - pos {
            return Err(StorageError::msg("Неверный размер блока MP4"));
        }
        pos += size;
        let body = size - header;
        match &kind {
            b"ftyp" => brand = true,
            b"moov" => movie = true,
            b"mdat" => media = true,
            b"mfra" if writing && pos == len => {
                return Err(StorageError::msg("Нельзя дописать данные после индекса mfra"));
            }
            b"uuid" => {
                let n =
                    body.checked_sub(16).ok_or_else(|| StorageError::msg("Неполный UUID MP4"))?;
                if bytes::<16>(file)? != ID {
                    continue;
                }
                if writing || found.is_some() {
                    return Err(StorageError::msg("В файле уже есть метаданные VOID"));
                }
                let n = usize::try_from(n)
                    .ok()
                    .filter(|n| (1..=MAX_JSON).contains(n))
                    .ok_or_else(|| StorageError::msg("Неверный размер метаданных VOID"))?;
                let mut payload = vec![0; n];
                file.read_exact(&mut payload)?;
                found = Some(payload);
            }
            _ => {}
        }
    }
    if writing && !(brand && movie && media) {
        return Err(StorageError::msg("В MP4 отсутствует ftyp, moov или mdat"));
    }
    Ok(found)
}

pub(super) fn read(path: &Path) -> Result<Option<Vec<u8>>, StorageError> {
    let mut file = open(path, false)?;
    let len = file.metadata()?.len();
    scan(&mut file, len, false)
}

/// Only call on a disposable working copy or an unpublished export.
pub(super) fn append(path: &Path, payload: &[u8]) -> Result<(), StorageError> {
    if payload.len() > MAX_JSON
        || !serde_json::from_slice::<serde_json::Value>(payload)?.is_object()
    {
        return Err(StorageError::msg("Некорректные метаданные VOID"));
    }
    let size = u32::try_from(24 + payload.len())
        .map_err(|_| StorageError::msg("Слишком большой блок метаданных VOID"))?;
    let mut file = open(path, true)?;
    let len = file.metadata()?.len();
    scan(&mut file, len, true)?;
    if file.seek(SeekFrom::End(0))? != len {
        return Err(StorageError::msg("Файл MP4 изменился при проверке"));
    }
    let result = (|| {
        file.write_all(&size.to_be_bytes())?;
        file.write_all(b"uuid")?;
        file.write_all(&ID)?;
        file.write_all(payload)?;
        file.sync_all()
    })();
    if let Err(e) = result {
        let _ = file.set_len(len).and_then(|()| file.sync_all());
        return Err(e.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Cursor};

    const BASE: &[u8] = b"\0\0\0\x10ftypisom\0\0\0\0\0\0\0\x09moovX\0\0\0\x0cmdatuuid";

    #[test]
    fn appends_once_and_preserves_original_json() -> Result<(), StorageError> {
        let path = super::super::tmp(&std::env::temp_dir(), "EmbeddedTest")?;
        fs::write(&path, BASE)?;
        assert_eq!(read(&path)?, None);
        let data = " { \"game\": \"Игра\" }\n".as_bytes();
        append(&path, data)?;
        assert_eq!(read(&path)?.as_deref(), Some(data));
        let once = fs::read(&path)?;
        assert!(once.starts_with(BASE) && once.ends_with(data));
        assert!(append(&path, data).is_err());
        assert_eq!(fs::read(&path)?, once);
        fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn extended_size_and_foreign_uuid() -> Result<(), StorageError> {
        let mut data = BASE.to_vec();
        data.extend_from_slice(b"\0\0\0\x18uuid0123456789abcdef");
        data.extend_from_slice(b"\0\0\0\x01uuid");
        data.extend_from_slice(&34_u64.to_be_bytes());
        data.extend_from_slice(&ID);
        data.extend_from_slice(b"{}");
        let mut file = Cursor::new(data);
        let len = file.seek(SeekFrom::End(0))?;
        assert_eq!(scan(&mut file, len, false)?, Some(b"{}".to_vec()));
        Ok(())
    }

    #[test]
    fn rejects_unsafe_trailers_before_writing() -> Result<(), StorageError> {
        for tail in [
            &b"\0\0\0\x08mfra"[..],
            b"\0\0\0\0mdat",
            b"\0\0\0\x08uuid",
            b"\0\0\0\x01free\xff\xff\xff\xff\xff\xff\xff\xff",
            b"tail",
        ] {
            let mut file = Cursor::new([BASE, tail].concat());
            let len = file.seek(SeekFrom::End(0))?;
            assert!(scan(&mut file, len, true).is_err());
        }
        assert!(scan(&mut Cursor::new(b""), 0, true).is_err());
        Ok(())
    }
}
