use std::collections::HashSet;

const MAX_SHEET_CHARS: usize = 31;
const FORBIDDEN: [char; 7] = [':', '\\', '/', '?', '*', '[', ']'];

fn sanitize_one(raw: &str, index: usize) -> String {
    let cleaned: String = raw.chars().filter(|c| !FORBIDDEN.contains(c)).collect();
    let trimmed = cleaned.trim().trim_matches('\'').trim();
    let truncated: String = trimmed.chars().take(MAX_SHEET_CHARS).collect();
    if truncated.is_empty() {
        format!("pattern-{index}")
    } else {
        truncated
    }
}

#[derive(Default)]
pub(super) struct SheetNames {
    used: HashSet<String>,
}

impl SheetNames {
    pub(super) fn assign(&mut self, raw: &str) -> String {
        let base = sanitize_one(raw, self.used.len());
        let mut candidate = base.clone();
        let mut suffix = 2;
        while candidate.eq_ignore_ascii_case("About") || !self.used.insert(candidate.to_lowercase())
        {
            let tag = format!("~{suffix}");
            let keep = MAX_SHEET_CHARS.saturating_sub(tag.chars().count());
            let stem: String = base.chars().take(keep).collect();
            candidate = format!("{stem}{tag}");
            suffix += 1;
        }
        candidate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_forbidden_chars_and_trims() {
        let mut names = SheetNames::default();
        assert_eq!(names.assign("a/b:c?"), "abc");
        assert_eq!(names.assign("  'x'  "), "x");
    }

    #[test]
    fn truncates_to_31_characters_not_bytes() {
        assert_eq!(
            SheetNames::default().assign(&"あ".repeat(40)),
            "あ".repeat(31)
        );
    }

    #[test]
    fn blank_name_falls_back_to_index() {
        assert_eq!(SheetNames::default().assign("***"), "pattern-0");
    }

    #[test]
    fn dedups_case_insensitively_and_reserves_about() {
        let mut names = SheetNames::default();
        assert_eq!(names.assign("verb"), "verb");
        assert_eq!(names.assign("VERB"), "VERB~2");
        assert_eq!(names.assign("About"), "About~2");
    }
}
