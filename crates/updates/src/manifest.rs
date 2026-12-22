use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::{digest as hash, signature};
use serde::Deserialize;
use std::{
    fs::File,
    io::{Read, Seek},
    path::Path,
};

pub const MANIFEST: &str = "VoidReplay-update.json";
pub const MAX_MANIFEST: u64 = 16 * 1024;
pub const LATEST: &str =
    "https://github.com/kiora12/VoidReplay/releases/latest/download/VoidReplay-update.json";
const PRODUCT: &str = "kiora12/VoidReplay";
const PUBLIC: &str = include_str!("publisher.b64");
const MAX_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Kind {
    Portable,
    Installer,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Content {
    schema: u8,
    product: String,
    version: String,
    notes: String,
    portable: Asset,
    installer: Asset,
    executable: Asset,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    size: u64,
    sha256: String,
}

impl Asset {
    #[must_use]
    pub const fn size(&self) -> u64 {
        self.size
    }

    fn validate(&self) -> Result<()> {
        ensure!((1..=MAX_BYTES).contains(&self.size), "Недопустимый размер обновления");
        ensure!(
            self.sha256.len() == 64
                && self.sha256.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "Нет корректной контрольной суммы SHA-256"
        );
        Ok(())
    }

    pub fn verify(&self, file: &mut File) -> Result<()> {
        ensure!(
            file.metadata()?.len() == self.size,
            "Размер пакета не совпадает с подписанным описанием"
        );
        file.rewind()?;
        let actual = digest(file.take(self.size + 1))?;
        ensure!(
            actual == self.sha256,
            "Контрольная сумма SHA-256 не совпала. Загрузите пакет заново."
        );
        file.rewind()?;
        Ok(())
    }
}

/// Lowercase SHA-256 over bounded chunks. Never map the archive into memory.
pub fn digest(mut input: impl Read) -> Result<String> {
    use std::fmt::Write;
    let mut block = vec![0; 128 * 1024];
    let mut ctx = hash::Context::new(&hash::SHA256);
    loop {
        let n = input.read(&mut block)?;
        if n == 0 {
            break;
        }
        ctx.update(block.get(..n).context("Некорректный размер блока")?);
    }
    let mut result = String::with_capacity(64);
    for b in ctx.finish().as_ref() {
        write!(result, "{b:02x}")?;
    }
    Ok(result)
}

pub fn read_manifest(path: &Path) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    super::open_readonly(path)?.take(MAX_MANIFEST + 1).read_to_end(&mut data)?;
    ensure!(u64::try_from(data.len())? <= MAX_MANIFEST, "Описание выпуска слишком велико");
    Ok(data)
}

/// Only stable numeric versions representable by our MSI `ProductVersion`.
fn version(input: &str) -> Result<(u8, u8, u16)> {
    let mut parts = input.split('.');
    let mut next = || -> Result<&str> {
        let n = parts.next().context("Неполный номер версии")?;
        ensure!(
            !n.is_empty()
                && (n == "0" || !n.starts_with('0'))
                && n.bytes().all(|b| b.is_ascii_digit()),
            "Неверный номер версии"
        );
        Ok(n)
    };
    let result = (next()?.parse()?, next()?.parse()?, next()?.parse()?);
    ensure!(parts.next().is_none(), "Неверный номер версии");
    Ok(result)
}

/// Can only be constructed after signature, product and version validation.
#[derive(Debug)]
pub struct Release(Content);

impl Release {
    pub fn verify(data: &[u8]) -> Result<Self> {
        ensure!(u64::try_from(data.len())? <= MAX_MANIFEST, "Описание выпуска слишком велико");
        let env: Envelope =
            serde_json::from_slice(data).context("Неверный формат описания VOID")?;
        let public = STANDARD.decode(PUBLIC.trim()).context("Открытый ключ VOID повреждён")?;
        let payload = STANDARD.decode(env.payload).context("Описание выпуска повреждено")?;
        let signed = STANDARD.decode(env.signature).context("Подпись повреждена")?;
        signature::UnparsedPublicKey::new(&signature::RSA_PKCS1_2048_8192_SHA256, public)
            .verify(&payload, &signed)
            .map_err(|_| {
                anyhow::anyhow!("Подпись издателя VOID не подтверждена. Установка отменена.")
            })?;
        let parsed: Content =
            serde_json::from_slice(&payload).context("Описание выпуска не поддерживается")?;
        ensure!(parsed.product == PRODUCT && parsed.schema == 1, "Пакет не подходит для VOID");
        version(&parsed.version).context("Ошибка версии выпуска")?;
        ensure!(
            !parsed.notes.trim().is_empty()
                && parsed.notes.chars().count() <= 750
                && !parsed.notes.chars().any(char::is_control),
            "Некорректное описание изменений"
        );
        parsed.installer.validate()?;
        parsed.portable.validate()?;
        parsed.executable.validate()?;
        Ok(Self(parsed))
    }

    #[must_use]
    pub fn version(&self) -> &str {
        &self.0.version
    }

    #[must_use]
    pub fn notes(&self) -> &str {
        &self.0.notes
    }

    #[must_use]
    pub const fn asset(&self, kind: Kind) -> &Asset {
        match kind {
            Kind::Installer => &self.0.installer,
            Kind::Portable => &self.0.portable,
        }
    }

    #[must_use]
    pub const fn executable(&self) -> &Asset {
        &self.0.executable
    }

    pub fn is_newer(&self) -> Result<bool> {
        Ok(version(self.version())? > version(env!("CARGO_PKG_VERSION"))?)
    }

    #[must_use]
    pub fn folder(&self) -> String {
        format!("VoidReplay-{}-x64", self.version())
    }

    #[must_use]
    pub fn filename(&self, kind: Kind) -> String {
        let suffix = match kind {
            Kind::Installer => "Setup-x64.msi",
            Kind::Portable => "win64.zip",
        };
        format!("VoidReplay-{}-{suffix}", self.version())
    }

    #[must_use]
    pub fn url(&self, kind: Kind) -> String {
        format!(
            "https://github.com/{PRODUCT}/releases/download/v{}/{}",
            self.version(),
            self.filename(kind)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_canonical_stable_msi_numbers() -> Result<()> {
        assert!(version("0.20.0")? > version("0.19.99")?);
        assert!(version("1.0.0")? > version("0.255.65535")?);
        for bad in [
            "",
            "01.1.1",
            "1.0",
            "1..1",
            "+1.1.1",
            "1.2.3.4",
            "1.2.3-beta",
            "256.0.0",
            "1.256.0",
            "1.0.65536",
            "1.2.3/..",
        ] {
            assert!(version(bad).is_err(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn rejects_unsigned_or_malformed_envelopes() {
        for invalid in [
            b"{}".as_slice(),
            br#"{"payload":"e30=","signature":"YQ=="}"#,
            br#"{"payload":"e30=","signature":"YQ==","url":"https://example.org"}"#,
        ] {
            assert!(Release::verify(invalid).is_err());
        }
        assert!(Release::verify(&vec![0; 16_385]).is_err());
    }
}
