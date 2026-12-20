// Module: void-core::hotkeys
// Purpose: Parser and validator for user-configured hotkey strings packed into Win32 HotkeyCode values.
// Key items: HotkeyError, parse_key, validate_keys.
// Notes: Accepts optional Ctrl/Alt/Shift modifiers plus a supported key token and rejects empty, unsupported, modifier-only, or duplicate bindings across all 5 actions.

use crate::types::HotkeyCode;

#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HotkeyError {
    #[error("Неверное сочетание клавиш")]
    InvalidCombination,
    #[error("F12 зарезервирована Windows")]
    ReservedF12,
    #[error("Недоступная клавиша {0}")]
    UnsupportedKey(String),
    #[error("Выберите клавишу")]
    MissingKey,
    #[error("Клавиша {0} уже назначена")]
    DuplicateBinding(String),
}

pub fn parse_key(k: &str) -> Result<HotkeyCode, HotkeyError> {
    let mut modifiers = 0u32;
    let mut vk = 0u32;
    for part in k.split('+') {
        match part {
            "Ctrl" => modifiers |= 2,
            "Alt" => modifiers |= 1,
            "Shift" => modifiers |= 4,
            token => {
                if vk != 0 {
                    return Err(HotkeyError::InvalidCombination);
                }
                vk = parse_token(token)?;
            }
        }
    }
    if vk == 0 {
        return Err(HotkeyError::MissingKey);
    }
    Ok(HotkeyCode::new(modifiers, vk))
}

fn parse_token(token: &str) -> Result<u32, HotkeyError> {
    let named = match token {
        "PgDn" => Some(34),
        "PgUp" => Some(33),
        "Home" => Some(36),
        "End" => Some(35),
        "Left" => Some(37),
        "Up" => Some(38),
        "Right" => Some(39),
        "Down" => Some(40),
        "Space" => Some(32),
        "Backspace" => Some(8),
        "Delete" => Some(46),
        "Insert" => Some(45),
        "Pause" => Some(19),
        _ => None,
    };
    if let Some(code) = named {
        return Ok(code);
    }
    if token.len() == 1
        && let Some(ch) = token.bytes().next()
        && ch.is_ascii_alphanumeric()
    {
        return Ok(u32::from(ch.to_ascii_uppercase()));
    }
    if let Some(rest) = token.strip_prefix('F') {
        let number = rest.parse::<u32>().map_err(|_| HotkeyError::UnsupportedKey(token.into()))?;
        if !(1..=24).contains(&number) {
            return Err(HotkeyError::UnsupportedKey(token.into()));
        }
        if number == 12 {
            return Err(HotkeyError::ReservedF12);
        }
        return Ok(111 + number);
    }
    Err(HotkeyError::UnsupportedKey(token.into()))
}

pub fn validate_keys(keys: &[String; 5]) -> Result<[HotkeyCode; 5], HotkeyError> {
    let mut parsed = [HotkeyCode::default(); 5];
    for (idx, key) in keys.iter().enumerate() {
        let code = parse_key(key)?;
        if parsed.iter().take(idx).any(|existing| *existing == code) {
            return Err(HotkeyError::DuplicateBinding(key.clone()));
        }
        if let Some(slot) = parsed.get_mut(idx) {
            *slot = code;
        }
    }
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_and_modified_keys() {
        assert_eq!(parse_key("PgDn").unwrap().raw(), 0x22);
        assert_eq!(parse_key("Alt+V").unwrap().raw(), 0x1_0056);
        assert_eq!(parse_key("Shift+PgDn").unwrap().raw(), 0x4_0022);
        assert_eq!(parse_key("Ctrl+Alt+V").unwrap().raw(), 0x3_0056);
        assert_eq!(parse_key("F9").unwrap().raw(), 120);
        assert_eq!(parse_key("F12"), Err(HotkeyError::ReservedF12));
        assert_eq!(parse_key("Shift+"), Err(HotkeyError::UnsupportedKey(String::new())));
        assert_eq!(parse_key("Shift"), Err(HotkeyError::MissingKey));
    }

    #[test]
    fn detects_duplicate_bindings() {
        let keys = ["PgDn", "F9", "PgDn", "F10", "Ctrl+Alt+V"].map(String::from);
        assert_eq!(validate_keys(&keys), Err(HotkeyError::DuplicateBinding("PgDn".into())));
    }
}
