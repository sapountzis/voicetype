pub fn join(pieces: &[String]) -> String {
    pieces.iter().map(|p| p.trim()).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::join;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn joins_pieces_with_one_space() {
        assert_eq!(join(&s(&["Send the report.", "Then call Maria."])), "Send the report. Then call Maria.");
    }

    #[test]
    fn trims_and_skips_empty_pieces() {
        assert_eq!(join(&s(&["  hello ", "", "   ", "world\n"])), "hello world");
    }

    #[test]
    fn nothing_gives_empty_text() {
        assert_eq!(join(&[]), "");
        assert_eq!(join(&s(&["  "])), "");
    }
}
