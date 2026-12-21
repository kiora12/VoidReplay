//! Manual, entirely local export. Only the diagnostic text shown in the UI is included.
use anyhow::{Result, ensure};
use std::{
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

fn archive(content: &str) -> Result<Vec<u8>> {
    ensure!(content.len() < 16_384, "Отчёт слишком большой");
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(
        "VOID.txt",
        SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
    )?;
    zip.write_all(content.as_bytes())?;
    Ok(zip.finish()?.into_inner())
}
pub(super) fn save(root: &Path, content: &str) -> Result<PathBuf> {
    let bytes = archive(content)?;
    fs::create_dir_all(root)?;
    let path = root.join(format!("VOID-{}.zip", chrono::Local::now().format("%Y%m%d-%H%M%S-%3f")));
    let mut file = fs::File::create_new(&path)?;
    if let Err(e) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(e.into());
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    #[test]
    fn report_only_contains_previewed_text() {
        use std::io::Read;
        let sample = "VOID · Проверка";
        let data = super::archive(sample).unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(data)).unwrap();
        assert_eq!(zip.len(), 1);
        let mut text = String::new();
        zip.by_name("VOID.txt").unwrap().read_to_string(&mut text).unwrap();
        assert_eq!(text, sample);
    }
}
