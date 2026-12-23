//! Turns iOS paths into paths Windows accepts and that stay inside the output folder.

use std::path::{Path, PathBuf};

pub fn safe_path(domain: &str, relative: &str) -> PathBuf {
    std::iter::once(domain)
        .chain(relative.split('/').filter(|part| !part.is_empty()))
        .map(safe_name)
        .collect()
}

fn safe_name(name: &str) -> String {
    let mut safe: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    // Windows drops trailing dots and spaces. This also neutralises "." and "..".
    let kept = safe.trim_end_matches(['.', ' ']).len();
    let dropped = safe[kept..].len();
    safe.truncate(kept);
    safe.push_str(&"_".repeat(dropped));

    let stem = safe
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|port| {
            stem.strip_prefix(port)
                .is_some_and(|n| n.chars().count() == 1 && n.chars().all(|c| c.is_numeric()))
        });
    if device {
        safe.insert(0, '_');
    }
    safe
}

/// Adds part of the backup's unique file ID before the extension.
pub fn disambiguate(path: &Path, id: &str) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let short = id.get(..10).unwrap_or(id);
    path.with_file_name(match path.extension() {
        Some(ext) => format!("{stem}~{short}.{}", ext.to_string_lossy()),
        None => format!("{stem}~{short}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_inside_output_folder() {
        for bad in ["../../x", "/abs/x", "C:/x", r"..\..\x", "a/../../../x"] {
            let path = safe_path("D", bad);
            assert!(path.starts_with("D"), "{bad}");
            assert!(
                path.components()
                    .all(|c| matches!(c, std::path::Component::Normal(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn windows_names() {
        assert_eq!(safe_name("a:b?.txt"), "a_b_.txt");
        assert_eq!(safe_name("nul.txt"), "_nul.txt");
        assert_eq!(safe_name("com1"), "_com1");
        assert_eq!(safe_name("common"), "common");
        assert_eq!(safe_name("end. "), "end__");
        assert_eq!(safe_name("IMG_0001.HEIC"), "IMG_0001.HEIC");
    }
}
