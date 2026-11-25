//! Labels for a corpus document taken from its stored source name.

/// The final path component of a stored source name. Splits on both path
/// separators and never returns the original string when no component is usable.
pub(crate) fn basename(source_name: &str) -> String {
    source_name
        .rsplit(['/', '\\'])
        .find(|component| !component.is_empty() && *component != "." && *component != "..")
        .map_or_else(|| "(unknown source)".to_owned(), str::to_owned)
}

/// `title`, or when it is empty the source file name without a corpus
/// extension, as the question page's `documentTitle` names a row.
pub(crate) fn document_title(title: String, source_name: &str) -> String {
    if !title.is_empty() {
        return title;
    }
    source_name
        .rsplit_once('.')
        .filter(|(_, extension)| {
            ["conllu", "jsonl", "txt", "md", "xml"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
        .map_or(source_name, |(stem, _)| stem)
        .to_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_source_path_is_labelled_by_its_last_component_under_either_separator() {
        assert_eq!(super::basename("C:\\corpus\\01.md"), "01.md");
        assert_eq!(super::basename("/corpus/00042.md"), "00042.md");
    }

    #[test]
    fn an_untitled_document_is_named_by_its_source_file() {
        assert_eq!(
            super::document_title(String::new(), "Mori_O_Abeichizoku.conllu"),
            "Mori_O_Abeichizoku"
        );
        assert_eq!(super::document_title(String::new(), "notes.MD"), "notes");
        assert_eq!(super::document_title(String::new(), "a.b.tei"), "a.b.tei");
        assert_eq!(
            super::document_title("阿部一族".into(), "x.conllu"),
            "阿部一族"
        );
    }
}
