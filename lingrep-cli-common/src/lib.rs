mod args;
#[cfg(unix)]
pub mod corpus_names;
pub mod external_analyzer;
mod markdown_args;
pub mod packaged_dictionaries;
pub mod protocol;
pub mod release_download;
mod safe_text;
mod shell;
mod terminal;

pub use args::{
    CorpusInputArgs, DEFAULT_DICTIONARY_FILE_NAME, DictArgs, MISSING_DICTIONARY_HINT,
    fallback_dictionary_path, install_directory,
};
pub use markdown_args::MarkdownReaderArgs;
pub use safe_text::SafeText;
pub use shell::quote_posix;
pub use terminal::{TerminalSafeText, is_terminal_safe, sanitize_terminal};
