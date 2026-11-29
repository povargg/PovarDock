/// Modifier flags for the global desktop shortcuts. The digit is always 1–9.
pub fn desktop_modifiers(value: &str) -> Result<u32, String> {
    if value.trim().is_empty() {
        return Ok(0);
    }
    let flags = value.split('+').try_fold(0, |flags, modifier| {
        let flag = match modifier.trim().to_ascii_lowercase().as_str() {
            "alt" => 1,
            "ctrl" | "control" => 2,
            // Old configs may include Shift. It is now reserved for moving windows.
            "shift" => 0,
            "win" | "super" | "meta" => 8,
            _ => return Err(String::from("Use Alt, Ctrl or Win before the desktop number.")),
        };
        Ok(flags | flag)
    })?;
    Ok(if flags == 0 { 1 } else { flags })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_shortcuts_require_modifiers_and_allow_disabling() {
        assert_eq!(desktop_modifiers("Alt"), Ok(1));
        assert_eq!(desktop_modifiers(" shift + CONTROL "), Ok(2));
        assert_eq!(desktop_modifiers("Shift"), Ok(1));
        assert_eq!(desktop_modifiers("Alt+Win"), Ok(9));
        assert_eq!(desktop_modifiers(""), Ok(0));
        assert!(desktop_modifiers("1").is_err());
        assert!(desktop_modifiers("Alt+1").is_err());
        assert!(desktop_modifiers("Alt+").is_err());
    }
}
