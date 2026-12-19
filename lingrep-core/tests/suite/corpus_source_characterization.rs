//! Characterization tests for `lingrep_core::corpus::stream_input_reader` over
//! plain-text and JSONL inputs.

use std::io::{BufReader, Cursor};

use lingrep_core::corpus::text_source::{InputFormat, stream_input_reader};

#[test]
fn plain_text_reader_splits_lines_on_japanese_sentence_delimiters() {
    let input = "一\n\n二\n";
    let sentences = stream_input_reader(
        InputFormat::Plaintext,
        BufReader::new(Cursor::new(input)),
        None,
    )
    .collect::<std::io::Result<Vec<_>>>()
    .unwrap();

    assert_eq!(sentences, ["一".to_owned(), "二".to_owned()]);

    let multi = "猫がいる。猫が寝る。\n";
    let sentences = stream_input_reader(
        InputFormat::Plaintext,
        BufReader::new(Cursor::new(multi)),
        None,
    )
    .collect::<std::io::Result<Vec<_>>>()
    .unwrap();
    assert_eq!(
        sentences,
        ["猫がいる。".to_owned(), "猫が寝る。".to_owned()]
    );
}

#[test]
fn jsonl_reader_extracts_sentence_arrays_from_each_document() {
    let input = "{\"sentences\":[\"一つ目。\",\"二つ目。\"]}\n{\"sentences\":[\"三つ目。\"]}\n";
    let sentences =
        stream_input_reader(InputFormat::Jsonl, BufReader::new(Cursor::new(input)), None)
            .collect::<std::io::Result<Vec<_>>>()
            .unwrap();

    assert_eq!(
        sentences,
        [
            "一つ目。".to_owned(),
            "二つ目。".to_owned(),
            "三つ目。".to_owned()
        ]
    );
}
