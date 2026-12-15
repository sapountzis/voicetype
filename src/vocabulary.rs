//! The custom vocabulary in state/vocabulary.txt: one term per line, `#` starts a comment line.

use std::path::Path;

pub fn parse(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect()
}

pub fn load(path: &Path) -> Vec<String> {
    parse(&read(path))
}

pub(crate) fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(event = "vocabulary.read_failed", reason = ?e.kind());
        }
        String::new()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_term_per_line_in_order() {
        assert_eq!(parse("Tauri\nllama.cpp\nSilero\n"), ["Tauri", "llama.cpp", "Silero"]);
    }

    #[test]
    fn skips_comments_and_blank_lines_and_trims() {
        let text = "# tools\n  Tauri Runtime  \n\n   \n# models\nSilero VAD\r\n";
        assert_eq!(parse(text), ["Tauri Runtime", "Silero VAD"]);
    }

    #[test]
    fn missing_file_is_empty() {
        assert!(load(Path::new("/nonexistent/vocabulary.txt")).is_empty());
    }

    #[test]
    fn loads_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vocabulary.txt");
        std::fs::write(&path, "a\n#b\nc").unwrap();
        assert_eq!(load(&path), ["a", "c"]);
    }
}
