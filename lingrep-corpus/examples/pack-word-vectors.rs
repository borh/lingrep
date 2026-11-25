use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [source, destination] = paths.as_slice() else {
        return Err("usage: pack-word-vectors TEXT_BUNDLE PACKED_BUNDLE".into());
    };
    lingrep_corpus::word_vectors::pack_word_vectors(source, destination)?;
    Ok(())
}
