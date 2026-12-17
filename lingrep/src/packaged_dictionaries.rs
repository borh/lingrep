pub use lingrep_cli_common::packaged_dictionaries::{
    DEFAULT, DICTIONARIES, DictionaryName, Installed, MISSING_DICTIONARY_HINT, PackagedDictionary,
    fallback_dictionary_path, install_directory,
};

pub fn install(
    dictionary: PackagedDictionary,
    directory: &std::path::Path,
    download_base: &str,
) -> Result<Installed, crate::CliError> {
    lingrep_cli_common::packaged_dictionaries::install(dictionary, directory, download_base)
        .map_err(|error| crate::CliError::Dictionary(error.to_string()))
}

pub(crate) fn installed_path(name: DictionaryName) -> Result<std::path::PathBuf, crate::CliError> {
    install_directory()
        .map(|directory| directory.join(name.0.file_name))
        .filter(|path| path.is_file())
        .ok_or_else(|| {
            crate::CliError::InvalidArgs(format!(
                "UniDic edition '{}' is unavailable locally. Run `ling dictionary install {}`.",
                name.0.name, name.0.name
            ))
        })
}
