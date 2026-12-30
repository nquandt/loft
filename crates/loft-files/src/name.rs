const MAX_CHARACTERS: usize = 100;

/// A name from someone else, safe to show and to save under: one part of a path, without signs
/// that hide its real ending. It keeps the ending when it is shortened.
pub fn safe_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let good = last.chars().map(|c| if r#"<>:"|?*"#.contains(c) { '_' } else { c });
    let good: String = good.filter(|c| !c.is_control() && !hides(*c)).collect();
    // Windows drops dots and spaces at the end, and a dot in front hides a file elsewhere.
    let good = good.trim_start_matches(['.', ' ']).trim_end_matches(['.', ' ']);
    let (stem, end) = match good.rsplit_once('.') {
        Some((stem, end)) if end.len() <= 12 && !stem.is_empty() => (stem, format!(".{end}")),
        _ => (good, String::new()),
    };
    let stem: String = stem.chars().take(MAX_CHARACTERS).collect();
    match stem.trim() {
        "" => format!("file{end}"),
        // Names of devices on Windows, also with an ending.
        stem if reserved(stem) => format!("_{stem}{end}"),
        stem => format!("{stem}{end}"),
    }
}

/// Marks that turn the direction of a text or take no space.
fn hides(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

fn reserved(stem: &str) -> bool {
    let first = stem.split('.').next().unwrap_or_default().trim().to_ascii_uppercase();
    let port = |start| {
        first
            .strip_prefix(start)
            .is_some_and(|n: &str| n.len() == 1 && n != "0" && n.parse::<u8>().is_ok())
    };
    matches!(first.as_str(), "CON" | "PRN" | "AUX" | "NUL") || port("COM") || port("LPT")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_names_become_harmless() {
        for (name, safe) in [
            ("photo.jpg", "photo.jpg"),
            ("Übersicht 2026 – 写真.pdf", "Übersicht 2026 – 写真.pdf"),
            ("../../etc/passwd", "passwd"),
            (r"C:\Windows\evil.exe", "evil.exe"),
            ("..", "file"),
            ("", "file"),
            ("/", "file"),
            (".bashrc", "bashrc"),
            ("bill\u{202e}gpj.exe", "billgpj.exe"),
            ("a\nb\0.txt", "ab.txt"),
            ("con.txt", "_con.txt"),
            ("LPT1", "_LPT1"),
            ("company.txt", "company.txt"),
            ("what?.txt", "what_.txt"),
            ("end. . .", "end"),
        ] {
            assert_eq!(safe_name(name), safe, "{name:?}");
        }
        let long = safe_name(&format!("{}.jpeg", "é".repeat(500)));
        assert!(long.chars().count() == MAX_CHARACTERS + 5 && long.ends_with("é.jpeg"));
    }
}
