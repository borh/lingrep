//! Streaming C-XML entry parser for BCCWJ documents.
//!
//! [`parse_entry`] parses one entry's bytes into a [`BccwjDocument`] without I/O,
//! recording exact XML element ancestry on each paragraph and excluding `br` from
//! paragraph-level tags for [`Subcorpus::OY`].

use std::collections::BTreeSet;
use std::io;

use quick_xml::Reader;
use quick_xml::events::Event;

use super::metadata::Subcorpus;

/// Paragraph-level C-XML tags; [`is_paragraph_level`] excludes `br` for [`Subcorpus::OY`].
const PARAGRAPH_TAGS: &[&str] = &[
    "article",
    "blockEnd",
    "cluster",
    "titleBlock",
    "title",
    "orphanedTitle",
    "list",
    "paragraph",
    "verse",
    "br",
    "speech",
    "speaker",
    "caption",
    "citation",
    "quotation",
    "OCAnswer",
    "OCQuestion",
];

fn rename(tag: &str) -> &str {
    match tag {
        "titleBlock" | "orphanedTitle" => "title",
        other => other,
    }
}

fn is_paragraph_level(tag: &str, subcorpus: Subcorpus) -> bool {
    if tag == "br" {
        subcorpus != Subcorpus::OY
    } else {
        PARAGRAPH_TAGS.contains(&tag)
    }
}

/// One parsed paragraph with sorted unique ancestor tags and nonempty sentences in document order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BccwjParagraph {
    pub tags: Box<[String]>,
    pub sentences: Box<[String]>,
}

/// A parsed C-XML entry: nonempty paragraphs in document order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BccwjDocument {
    pub paragraphs: Box<[BccwjParagraph]>,
}

/// Zstd frame magic; canonical BCCWJ C-XML entries must be plain UTF-8 XML.
const ZSTD_MAGIC: &[u8; 4] = b"\x28\xb5\x2f\xfd";

/// Parses one C-XML entry into a [`BccwjDocument`].
///
/// # Errors
///
/// Returns an error for a zstd-compressed entry, invalid UTF-8, malformed XML,
/// or an unterminated element at end of input.
pub fn parse_entry(bytes: &[u8], subcorpus: Subcorpus) -> io::Result<BccwjDocument> {
    if bytes.starts_with(ZSTD_MAGIC) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "zstd-compressed C-XML entry: canonical BCCWJ entries are plain XML; the zstd layer in the corpus-utils reference is its own local cache, not a distribution input",
        ));
    }
    let xml = crate::text_input::decode_document(bytes)?;
    let mut reader = Reader::from_str(xml);

    let mut stack: Vec<String> = Vec::new();
    let mut paragraphs: Vec<BccwjParagraph> = Vec::new();
    let mut current = ParagraphBuilder::default();
    // Reassemble `Text` and `GeneralRef` events so entity references unescape with surrounding text.
    let mut raw_text = String::new();

    loop {
        let event = match reader.read_event() {
            Ok(event) => event,
            Err(err) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("malformed C-XML: {err}"),
                ));
            }
        };
        match event {
            Event::Start(start) => {
                flush_text(&mut raw_text, &mut current)?;
                handle_element(
                    &local_name_str(start.local_name())?,
                    &mut stack,
                    &mut paragraphs,
                    &mut current,
                    subcorpus,
                    false,
                )?;
            }
            Event::Empty(empt) => {
                flush_text(&mut raw_text, &mut current)?;
                handle_element(
                    &local_name_str(empt.local_name())?,
                    &mut stack,
                    &mut paragraphs,
                    &mut current,
                    subcorpus,
                    true,
                )?;
            }
            Event::End(end) => {
                flush_text(&mut raw_text, &mut current)?;
                let name = local_name_str(end.local_name())?;
                // `br` is never pushed onto `stack`, so `</br>` must not pop an enclosing ancestor.
                if name != "br" {
                    // `quick-xml` validates matching end-tag names by default.
                    stack.pop();
                }
            }
            Event::Text(text) => {
                raw_text.push_str(&text.decode().map_err(|err| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("malformed C-XML: {err}"),
                    )
                })?);
            }
            Event::CData(data) => {
                raw_text.push_str(&data.decode().map_err(|err| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("malformed C-XML: {err}"),
                    )
                })?);
            }
            Event::GeneralRef(reference) => {
                let name = std::str::from_utf8(reference.as_ref()).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 reference name")
                })?;
                raw_text.push_str(&format!("&{name};"));
            }
            Event::Eof => break,
            _ => {}
        }
    }
    flush_text(&mut raw_text, &mut current)?;

    if let Some(tag) = stack.last() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unterminated element <{tag}> at end of input"),
        ));
    }
    current.flush(&mut paragraphs);
    Ok(BccwjDocument {
        paragraphs: paragraphs.into_boxed_slice(),
    })
}

fn local_name_str(name: quick_xml::name::LocalName<'_>) -> io::Result<String> {
    std::str::from_utf8(name.into_inner())
        .map(str::to_owned)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 element name"))
}

/// Unescapes accumulated character data and appends runs containing non-ASCII-whitespace
/// characters to `current`, preserving U+3000 and U+00A0 corpus text.
fn flush_text(raw_text: &mut String, current: &mut ParagraphBuilder) -> io::Result<()> {
    if raw_text.is_empty() {
        return Ok(());
    }
    let taken: String = std::mem::take(raw_text);
    // XML 1.0 §2.11 and §4.6 normalize literal CR/CRLF to LF before reference expansion,
    // so literal CR becomes LF while `&#xD;` decodes to CR.
    let normalized = if taken.contains('\r') {
        Some(taken.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        None
    };
    let source = normalized.as_deref().unwrap_or(&taken);
    let text = quick_xml::escape::unescape(source).map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid reference: {err}"),
        )
    })?;
    if !text
        .chars()
        .all(|character| character.is_ascii_whitespace())
    {
        current.append(&text);
    }
    Ok(())
}

fn handle_element(
    tag: &str,
    stack: &mut Vec<String>,
    paragraphs: &mut Vec<BccwjParagraph>,
    current: &mut ParagraphBuilder,
    subcorpus: Subcorpus,
    empty: bool,
) -> io::Result<()> {
    let tag = rename(tag);
    let is_br = tag == "br";
    if is_paragraph_level(tag, subcorpus) {
        current.flush(paragraphs);
        if !is_br {
            stack.push(tag.to_owned());
        }
        current.open(stack_tags(stack));
        if empty && !is_br {
            stack.pop();
        }
    } else if !is_br {
        if tag == "sentence" {
            current.new_sentence();
        }
        stack.push(tag.to_owned());
        if empty {
            stack.pop();
        }
    }
    Ok(())
}

/// Accumulates tags and sentence slots for the current paragraph.
#[derive(Debug, Default)]
struct ParagraphBuilder {
    tags: Option<Box<[String]>>,
    sentences: Vec<String>,
}

impl ParagraphBuilder {
    fn open(&mut self, tags: Box<[String]>) {
        self.sentences.clear();
        self.sentences.push(String::new());
        self.tags = Some(tags);
    }

    fn flush(&mut self, paragraphs: &mut Vec<BccwjParagraph>) {
        let Some(tags) = self.tags.take() else {
            return;
        };
        let sentences: Vec<String> = self
            .sentences
            .drain(..)
            .filter(|sentence| !sentence.is_empty())
            .collect();
        if !sentences.is_empty() {
            paragraphs.push(BccwjParagraph {
                tags,
                sentences: sentences.into_boxed_slice(),
            });
        }
    }

    fn new_sentence(&mut self) {
        if self.tags.is_none() {
            self.open(Box::new([]));
        }
        self.sentences.push(String::new());
    }

    fn append(&mut self, text: &str) {
        if self.tags.is_none() {
            self.open(Box::new([]));
        }
        self.sentences
            .last_mut()
            .expect("a sentence slot is always open")
            .push_str(text);
    }
}

fn stack_tags(stack: &[String]) -> Box<[String]> {
    let set: BTreeSet<&str> = stack.iter().map(String::as_str).collect();
    set.into_iter().map(String::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIMPLE: &str = r#"<article>
  <titleBlock>
    <title><sentence><orth>仮題の</orth><orth>一行</orth></sentence></title>
  </titleBlock>
  <paragraph><sentence><orth>最初の</orth><orth>文。</orth></sentence><sentence><orth>二つ目の</orth><orth>文。</orth></sentence></paragraph>
  <paragraph><sentence><orth>二段落目。</orth></sentence></paragraph>
</article>"#;

    fn document(xml: &str, subcorpus: Subcorpus) -> BccwjDocument {
        parse_entry(xml.as_bytes(), subcorpus).expect("parse")
    }

    fn tags(paragraph: &BccwjParagraph) -> Vec<&str> {
        paragraph.tags.iter().map(String::as_str).collect()
    }

    fn sentences(paragraph: &BccwjParagraph) -> Vec<&str> {
        paragraph.sentences.iter().map(String::as_str).collect()
    }

    #[test]
    fn paragraphs_sentences_and_text_compose() {
        let doc = document(SIMPLE, Subcorpus::LB);
        assert_eq!(doc.paragraphs.len(), 3);
        assert_eq!(tags(&doc.paragraphs[0]), ["article", "title"]);
        assert_eq!(sentences(&doc.paragraphs[0]), ["仮題の一行"]);
        assert_eq!(
            sentences(&doc.paragraphs[1]),
            ["最初の文。", "二つ目の文。"]
        );
        assert_eq!(tags(&doc.paragraphs[1]), ["article", "paragraph"]);
        assert_eq!(sentences(&doc.paragraphs[2]), ["二段落目。"]);
    }

    #[test]
    fn nested_coded_tags_carry_the_full_ancestry() {
        let xml = "<article><speech><quotation><paragraph><sentence><orth>引用文。</orth></sentence></paragraph></quotation></speech></article>";
        let doc = document(xml, Subcorpus::LB);
        assert_eq!(doc.paragraphs.len(), 1);
        assert_eq!(
            tags(&doc.paragraphs[0]),
            ["article", "paragraph", "quotation", "speech"]
        );
    }

    #[test]
    fn br_opens_a_paragraph_outside_oy() {
        let xml = "<article><paragraph><sentence><orth>改行前。</orth></sentence></paragraph><br/><paragraph><sentence><orth>改行後。</orth></sentence></paragraph></article>";
        let doc = document(xml, Subcorpus::LB);
        assert_eq!(doc.paragraphs.len(), 2);
        assert_eq!(sentences(&doc.paragraphs[0]), ["改行前。"]);
        assert_eq!(sentences(&doc.paragraphs[1]), ["改行後。"]);

        let xml = "<article><br/><orth>冒頭の</orth><orth>テキスト。</orth></article>";
        let doc = document(xml, Subcorpus::LB);
        assert_eq!(doc.paragraphs.len(), 1);
        assert_eq!(tags(&doc.paragraphs[0]), ["article"]);
        assert_eq!(sentences(&doc.paragraphs[0]), ["冒頭のテキスト。"]);
    }

    #[test]
    fn oy_does_not_break_paragraphs_on_br() {
        let xml = "<article><paragraph><sentence><orth>一。</orth></sentence><br/><sentence><orth>二。</orth></sentence></paragraph></article>";
        let doc = document(xml, Subcorpus::OY);
        assert_eq!(doc.paragraphs.len(), 1);
        assert_eq!(sentences(&doc.paragraphs[0]), ["一。", "二。"]);

        let doc = document(xml, Subcorpus::LB);
        assert_eq!(doc.paragraphs.len(), 2);
        assert_eq!(sentences(&doc.paragraphs[1]), ["二。"]);
    }

    #[test]
    fn self_closing_paragraph_level_tags_are_dropped() {
        let xml = "<article><blockEnd/><paragraph><sentence><orth>文。</orth></sentence></paragraph><blockEnd/></article>";
        let doc = document(xml, Subcorpus::LB);
        assert_eq!(doc.paragraphs.len(), 1);
        assert_eq!(sentences(&doc.paragraphs[0]), ["文。"]);
    }

    #[test]
    fn empty_sentences_and_paragraphs_are_dropped() {
        let xml = "<article><paragraph><sentence/><sentence><orth>文。</orth></sentence></paragraph><paragraph><sentence></sentence></paragraph></article>";
        let doc = document(xml, Subcorpus::LB);
        assert_eq!(doc.paragraphs.len(), 1);
        assert_eq!(sentences(&doc.paragraphs[0]), ["文。"]);
    }

    #[test]
    fn entities_are_unescaped_and_whitespace_is_kept() {
        let xml = "<article><paragraph><sentence><orth>A &amp; B &lt;C&gt;</orth></sentence></paragraph></article>";
        let doc = document(xml, Subcorpus::LB);
        assert_eq!(sentences(&doc.paragraphs[0]), ["A & B <C>"]);
    }

    #[test]
    fn carriage_returns_are_normalized_to_line_feeds() {
        let xml = "<article><paragraph><sentence>前\r\n後</sentence><sentence>孤\r立</sentence></paragraph></article>";
        let doc = document(xml, Subcorpus::LB);
        assert_eq!(sentences(&doc.paragraphs[0]), ["前\n後", "孤\n立"]);
    }

    #[test]
    fn a_numeric_carriage_return_reference_survives_normalization() {
        let xml = "<article><paragraph><sentence>前&#13;後</sentence></paragraph></article>";
        let doc = document(xml, Subcorpus::LB);
        assert_eq!(sentences(&doc.paragraphs[0]), ["前\r後"]);
    }

    #[test]
    fn non_ascii_whitespace_runs_are_corpus_text_and_are_kept() {
        let xml = "<article><paragraph>\n  <sentence>\u{3000}<orth>本文。</orth></sentence>\n  <sentence><orth>甲</orth>\u{a0}<orth>乙</orth></sentence>\n</paragraph></article>";
        let doc = document(xml, Subcorpus::LB);
        assert_eq!(
            sentences(&doc.paragraphs[0]),
            ["\u{3000}本文。", "甲\u{a0}乙"]
        );

        let xml = "<article><paragraph>\n  <sentence>\n    <orth>本文。</orth>\n  </sentence>\n</paragraph></article>";
        let doc = document(xml, Subcorpus::LB);
        assert_eq!(sentences(&doc.paragraphs[0]), ["本文。"]);
    }

    #[test]
    fn a_paired_br_never_pops_the_tag_stack() {
        let xml = "<article><speech><paragraph><br></br><sentence><orth>甲。</orth></sentence></paragraph><paragraph><sentence><orth>乙。</orth></sentence></paragraph></speech></article>";
        for subcorpus in [Subcorpus::OY, Subcorpus::LB] {
            let doc = document(xml, subcorpus);
            let last = doc.paragraphs.last().expect("a paragraph");
            assert_eq!(sentences(last), ["乙。"], "{subcorpus:?}");
            assert_eq!(
                tags(last),
                ["article", "paragraph", "speech"],
                "{subcorpus:?}"
            );
        }
    }

    #[test]
    fn unterminated_elements_fail_with_the_tag_named() {
        let error = parse_entry(b"<article><paragraph><sentence/>", Subcorpus::LB)
            .expect_err("unterminated");
        let message = error.to_string();
        assert!(message.contains("<paragraph>"), "{message}");
    }

    #[test]
    fn malformed_xml_fails() {
        assert!(parse_entry(b"<article></wrong>", Subcorpus::LB).is_err());
        assert!(parse_entry(b"\xff\xfe\x00<nul>", Subcorpus::LB).is_err());
    }

    #[test]
    fn zstd_compressed_entries_are_rejected_not_decoded() {
        let compressed =
            zstd::encode_all(std::io::Cursor::new(SIMPLE.as_bytes()), 3).expect("compress");
        let error = parse_entry(&compressed, Subcorpus::LB).expect_err("zstd rejected");
        let message = error.to_string();
        assert!(message.contains("zstd"), "{message}");
        assert!(message.contains("plain XML"), "{message}");
    }
}
