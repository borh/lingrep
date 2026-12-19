use std::fs::{self, File};
use std::io::{self, Cursor};
use std::path::Path;
use vibrato_rkyv::{Dictionary, Tokenizer};
use zstd::stream::read::Decoder;

use crate::error::PipelineError;

/// Load raw dictionary bytes from a path.
///
/// Trust-boundary contract: every on-disk failure (missing file, unreadable,
/// corrupt zstd stream, no usable file in a directory, unknown extension) is
/// surfaced as `Err(PipelineError::Dictionary(..))` rather than a panic. Callers on
/// the trust boundary must propagate this with `?`.
pub fn load_dictionary_data(dict_path: &str) -> Result<Vec<u8>, PipelineError> {
    let mut reader = open_dictionary_stream(dict_path)?;
    let mut bytes = Vec::new();
    io::copy(&mut reader, &mut bytes).map_err(|error| {
        PipelineError::Dictionary(format!("Failed to read dictionary {dict_path:?}: {error}"))
    })?;
    Ok(bytes)
}

pub fn create_tokenizer(dict_data: &[u8]) -> Result<Tokenizer, PipelineError> {
    let dict = Dictionary::read(Cursor::new(dict_data)).map_err(|error| {
        PipelineError::Dictionary(format!("Failed to parse dictionary: {error}"))
    })?;
    Tokenizer::new(dict)
        .ignore_space(true)
        .map_err(|error| PipelineError::Dictionary(format!("Failed to create tokenizer: {error}")))
}

/// Construct a tokenizer directly from a dictionary path.
///
/// Paths ending in `.zst` are loaded via `Dictionary::from_zstd` with
/// `CacheStrategy::GlobalCache`; all other paths are memory-mapped as
/// uncompressed dictionaries via `Dictionary::from_path` with
/// `LoadMode::TrustCache`. Directories are not searched.
///
/// Every failure returns `Err(PipelineError::Dictionary(..))` rather than
/// panicking. Unlike [`load_dictionary_data`], both branches key caches on
/// file metadata (`dev`, `ino`, `size`, `mtime`, `mtime_nsec` via
/// `vibrato_rkyv::dictionary::compute_metadata_hash`) rather than content:
///
/// - The `.zst` branch persists a decompressed copy under
///   `~/.cache/vibrato-rkyv/<metadata-hash>.dic`. Replacing a `.zst` file in
///   place with identical metadata returns the stale decompressed copy.
/// - The non-`.zst` branch writes a `<metadata-hash>.sha256` marker after
///   full rkyv validation and skips validation (`access_unchecked`) on later
///   loads when that marker is present (an upstream TOCTOU exposure).
///
/// Read-only `/nix/store` dictionary paths cannot be replaced in place while
/// live. Nix canonicalizes store mtimes to `1`, so the metadata key reduces
/// to `(dev, ino, size)` for store paths.
pub fn create_tokenizer_from_path(dict_path: &str) -> Result<Tokenizer, PipelineError> {
    let dict = if dict_path.ends_with(".zst") {
        Dictionary::from_zstd(
            dict_path,
            vibrato_rkyv::dictionary::CacheStrategy::GlobalCache,
        )
        .map_err(|error| {
            PipelineError::Dictionary(format!(
                "Failed to read compressed dictionary {dict_path:?}: {error}"
            ))
        })?
    } else {
        Dictionary::from_path(dict_path, vibrato_rkyv::dictionary::LoadMode::TrustCache).map_err(
            |error| {
                PipelineError::Dictionary(format!(
                    "Failed to read dictionary {dict_path:?}: {error}"
                ))
            },
        )?
    };
    Tokenizer::new(dict)
        .ignore_space(true)
        .map_err(|error| PipelineError::Dictionary(format!("Failed to create tokenizer: {error}")))
}

/// Computes a dictionary's identity digest: BLAKE3 over its decompressed bytes.
///
/// This digest is stored as `resource_manifest_digest` in a Vibrato
/// [`AnalyzerDescriptor`] and feeds every prepared artifact's analysis
/// identity, so it matches the BLAKE3 digest of the bytes returned by
/// [`load_dictionary_data`].
///
/// [`AnalyzerDescriptor`]: crate::analysis::AnalyzerDescriptor
///
/// On Unix, digests for `.dic` and `.zst` files are memoized under their
/// `(dev, ino, size, mtime, mtime_nsec)` metadata in the user cache directory.
/// Replacing bytes in place while preserving this metadata tuple can return a
/// stale digest. Missing, unreadable, or truncated memos are treated as cache
/// misses, and memo-write failures are ignored.
///
/// # Errors
///
/// Returns `Err(PipelineError::Dictionary(..))` when the dictionary cannot be
/// read or decompressed.
pub fn dictionary_identity(dict_path: &str) -> Result<[u8; 32], PipelineError> {
    let memo = identity_memo_path(Path::new(dict_path));
    if let Some(memo) = memo.as_deref()
        && let Some(digest) = read_identity_memo(memo)
    {
        File::open(dict_path).map_err(|error| {
            PipelineError::Dictionary(format!(
                "Failed to open dictionary file {dict_path:?}: {error}"
            ))
        })?;
        return Ok(digest);
    }
    let digest = digest_from_dictionary_file(dict_path)
        .map_or_else(|| hash_dictionary_stream(dict_path), Ok)?;
    if let Some(memo) = memo.as_deref() {
        write_memo(memo, &digest);
    }
    Ok(digest)
}

/// Returns the cached digest for the file's current metadata, if available.
#[must_use]
pub fn cached_dictionary_identity(path: &Path) -> Option<[u8; 32]> {
    read_identity_memo(&identity_memo_path(path)?)
}

/// Constructs a tokenizer and its dictionary identity.
///
/// Uses the metadata-keyed memo described in [`dictionary_identity`]; a hit skips
/// hashing but still loads the tokenizer.
///
/// # Errors
///
/// Returns `Err(PipelineError::Dictionary(..))` when the dictionary cannot be mapped
/// or read.
pub fn create_tokenizer_with_identity(
    dict_path: &str,
) -> Result<(Tokenizer, [u8; 32]), PipelineError> {
    let memo = identity_memo_path(Path::new(dict_path));
    if let Some(memo) = memo.as_deref()
        && let Some(identity) = read_identity_memo(memo)
    {
        return Ok((create_tokenizer_from_path(dict_path)?, identity));
    }

    let tokenizer = create_tokenizer_from_path(dict_path)?;
    let digest = digest_from_dictionary_file(dict_path)
        .map_or_else(|| hash_dictionary_stream(dict_path), Ok)?;
    if let Some(memo) = memo.as_deref() {
        write_memo(memo, &digest);
    }
    Ok((tokenizer, digest))
}

/// Hashes an uncompressed `.dic` file via parallel memory mapping.
///
/// Returns `None` for `.zst` archives (public `vibrato-rkyv` exposes no path
/// to its decompressed cache copy), non-`.dic` paths, and unreadable files so
/// the caller falls back to [`hash_dictionary_stream`].
fn digest_from_dictionary_file(dict_path: &str) -> Option<[u8; 32]> {
    if dict_path.ends_with(".dic") {
        return hash_mapped_file(Path::new(dict_path));
    }
    None
}

/// BLAKE3 over a mapped file, in parallel, or `None` if it cannot be read.
///
/// BLAKE3's tree structure lets many threads hash one file while producing the
/// same digest as a serial pass.
fn hash_mapped_file(path: &Path) -> Option<[u8; 32]> {
    let mut hasher = blake3::Hasher::new();
    hasher.update_mmap_rayon(path).ok()?;
    Some(*hasher.finalize().as_bytes())
}

/// Hashes the decompressed dictionary without materializing it.
fn hash_dictionary_stream(dict_path: &str) -> Result<[u8; 32], PipelineError> {
    struct HashingSink(blake3::Hasher);
    impl io::Write for HashingSink {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            self.0.update(buffer);
            Ok(buffer.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut reader = open_dictionary_stream(dict_path)?;
    let mut sink = HashingSink(blake3::Hasher::new());
    io::copy(&mut reader, &mut sink).map_err(|error| {
        PipelineError::Dictionary(format!("Failed to read dictionary {dict_path:?}: {error}"))
    })?;
    Ok(*sink.0.finalize().as_bytes())
}

/// Opens the decompressed byte stream for a `.zst` file, `.dic` file, or
/// directory containing `system.dic.zst` or `system.dic`.
fn open_dictionary_stream(dict_path: &str) -> Result<Box<dyn io::Read>, PipelineError> {
    let path = Path::new(dict_path);
    let resolved = if dict_path.ends_with(".zst") || dict_path.ends_with(".dic") {
        path.to_path_buf()
    } else if path.is_dir() {
        let compressed = path.join("system.dic.zst");
        let plain = path.join("system.dic");
        if compressed.exists() {
            compressed
        } else if plain.exists() {
            plain
        } else {
            return Err(PipelineError::Dictionary(format!(
                "No valid dictionary file found in directory {dict_path:?}"
            )));
        }
    } else {
        return Err(PipelineError::Dictionary(format!(
            "Invalid dictionary path: {dict_path:?}"
        )));
    };
    let file = File::open(&resolved).map_err(|error| {
        PipelineError::Dictionary(format!(
            "Failed to open dictionary file {resolved:?}: {error}"
        ))
    })?;
    if resolved.as_os_str().as_encoded_bytes().ends_with(b".zst") {
        let decoder = Decoder::new(file).map_err(|error| {
            PipelineError::Dictionary(format!(
                "Failed to create zstd decoder for {resolved:?}: {error}"
            ))
        })?;
        Ok(Box::new(decoder))
    } else {
        Ok(Box::new(io::BufReader::with_capacity(1 << 20, file)))
    }
}

/// Returns the cache path for a `.zst` or `.dic` file's identity memo, or
/// `None` when the path is not memoizable, has no readable metadata, or has no
/// user cache directory.
fn identity_memo_path(dict_path: &Path) -> Option<std::path::PathBuf> {
    let memoizable = dict_path
        .extension()
        .is_some_and(|suffix| suffix == "zst" || suffix == "dic");
    if !memoizable {
        return None;
    }
    let key = metadata_key(dict_path)?;
    Some(memo_directory("dictionary-identity")?.join(key))
}

pub(crate) fn memo_directory(kind: &str) -> Option<std::path::PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| std::path::PathBuf::from(home).join(".cache"))
        })?;
    Some(base.join("lingrep").join(kind))
}

/// Computes a hex key from the dictionary file's Unix metadata tuple.
fn metadata_key(dict_path: &Path) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = fs::metadata(dict_path).ok()?;
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"lingrep.dictionary-identity/v1");
        hasher.update(&metadata.dev().to_le_bytes());
        hasher.update(&metadata.ino().to_le_bytes());
        hasher.update(&metadata.size().to_le_bytes());
        hasher.update(&metadata.mtime().to_le_bytes());
        hasher.update(&metadata.mtime_nsec().to_le_bytes());
        Some(hasher.finalize().to_hex().to_string())
    }
    #[cfg(not(unix))]
    {
        let _ = dict_path;
        None
    }
}

/// Reads a memoized digest, treating every defect as a miss.
fn read_identity_memo(memo: &Path) -> Option<[u8; 32]> {
    let recorded = fs::read(memo).ok()?;
    if recorded.len() != 32 {
        return None;
    }
    let mut digest = [0_u8; 32];
    digest.copy_from_slice(&recorded);
    Some(digest)
}

/// Writes a best-effort cache entry and ignores I/O failures.
///
/// Writes a uniquely named temporary beside the memo and renames it into
/// place, so a concurrent reader observes either no memo or a complete one.
pub(crate) fn write_memo(memo: &Path, bytes: &[u8]) {
    let Some(directory) = memo.parent() else {
        return;
    };
    if fs::create_dir_all(directory).is_err() {
        return;
    }
    let temporary = directory.join(format!(
        "{}.{}.tmp",
        memo.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(""),
        std::process::id()
    ));
    if fs::write(&temporary, bytes).is_err() {
        let _ = fs::remove_file(&temporary);
        return;
    }
    if fs::rename(&temporary, memo).is_err() {
        let _ = fs::remove_file(&temporary);
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;

    #[test]
    fn buffered_and_streamed_reads_preserve_bytes_and_directory_precedence() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let payload: Vec<u8> = (0..(3 * 1024 * 1024_u32))
            .map(|index| (index % 251) as u8)
            .collect();
        let plain = directory.path().join("system.dic");
        fs::write(&plain, &payload).expect("write plain dictionary");
        let directory_path = directory.path().to_str().expect("utf-8 path");
        for path in [plain.to_str().unwrap(), directory_path] {
            assert_eq!(load_dictionary_data(path).unwrap(), payload);
            assert_eq!(
                hash_dictionary_stream(path).unwrap(),
                *blake3::hash(&payload).as_bytes()
            );
        }

        let compressed_payload = b"compressed wins over the plain dictionary";
        let compressed = directory.path().join("system.dic.zst");
        fs::write(
            &compressed,
            zstd::encode_all(&compressed_payload[..], 3).expect("compress"),
        )
        .expect("write compressed dictionary");
        for path in [compressed.to_str().unwrap(), directory_path] {
            assert_eq!(load_dictionary_data(path).unwrap(), compressed_payload);
            assert_eq!(
                hash_dictionary_stream(path).unwrap(),
                *blake3::hash(compressed_payload).as_bytes()
            );
        }

        fs::write(&compressed, b"corrupt zstd").unwrap();
        for path in [compressed.to_str().unwrap(), directory_path] {
            assert!(matches!(
                load_dictionary_data(path),
                Err(PipelineError::Dictionary(_))
            ));
            assert!(matches!(
                hash_dictionary_stream(path),
                Err(PipelineError::Dictionary(_))
            ));
        }
        fs::remove_file(&compressed).unwrap();
        fs::remove_file(&plain).unwrap();
        let unsupported = directory.path().join("system.bin");
        fs::write(&unsupported, b"unsupported").unwrap();
        for path in [
            plain.to_str().unwrap(),
            unsupported.to_str().unwrap(),
            directory_path,
        ] {
            assert!(matches!(
                load_dictionary_data(path),
                Err(PipelineError::Dictionary(_))
            ));
            assert!(matches!(
                hash_dictionary_stream(path),
                Err(PipelineError::Dictionary(_))
            ));
        }
    }

    #[test]
    fn a_dot_zst_filename_uses_the_compressed_encoding() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(".zst");
        let payload = b"compressed dictionary bytes";
        fs::write(&path, zstd::encode_all(&payload[..], 3).unwrap()).unwrap();
        let path = path.to_str().unwrap();
        assert_eq!(load_dictionary_data(path).unwrap(), payload);
        assert_eq!(
            hash_dictionary_stream(path).unwrap(),
            *blake3::hash(payload).as_bytes()
        );
    }

    #[test]
    fn both_dictionary_encodings_are_memoized_and_nothing_else_is() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let compressed = directory.path().join("system.dic.zst");
        let plain = directory.path().join("system.dic");
        let stray = directory.path().join("system.bin");
        fs::write(
            &compressed,
            zstd::encode_all(&b"bytes"[..], 3).expect("compress"),
        )
        .expect("write compressed");
        fs::write(&plain, b"bytes").expect("write plain");
        fs::write(&stray, b"bytes").expect("write stray");

        assert!(
            identity_memo_path(&compressed).is_some(),
            "a compressed dictionary is memoized: its decompressed copy is cached on the same key"
        );
        assert!(
            identity_memo_path(&plain).is_some(),
            "an uncompressed dictionary is memoized on the same metadata key the loader \
             already trusts to skip validation"
        );
        assert_ne!(
            identity_memo_path(&compressed),
            identity_memo_path(&plain),
            "two different files must key two different memos"
        );
        assert_eq!(
            identity_memo_path(&stray),
            None,
            "an extension neither loader reads keys no memo"
        );
        assert_eq!(
            identity_memo_path(directory.path()),
            None,
            "a directory is not the path either loader caches on"
        );
    }

    #[test]
    fn the_memo_round_trips_and_treats_every_defect_as_a_miss() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let memo = directory.path().join("nested").join("key");
        let digest = *blake3::hash(b"dictionary bytes").as_bytes();

        assert_eq!(read_identity_memo(&memo), None, "absent memo is a miss");
        write_memo(&memo, &digest);
        assert_eq!(read_identity_memo(&memo), Some(digest));

        fs::write(&memo, b"short").expect("truncate memo");
        assert_eq!(
            read_identity_memo(&memo),
            None,
            "a memo of the wrong length is a miss, not a digest"
        );
        assert!(
            fs::read_dir(memo.parent().expect("parent"))
                .expect("read directory")
                .filter_map(Result::ok)
                .all(|entry| !entry.file_name().to_string_lossy().ends_with(".tmp")),
            "no temporary survives a completed write"
        );
    }

    #[test]
    fn compressed_identity_equals_the_streamed_digest() {
        let mini = crate::testing::MiniDictionary::new();
        let compressed = mini
            .compressed_path()
            .to_str()
            .expect("miniature dictionary path is UTF-8");

        // Use `hash_dictionary_stream` instead of `dictionary_identity` so the
        // memo stays cold for the first `create_tokenizer_with_identity` call.
        let reference = hash_dictionary_stream(compressed).expect("serial digest");

        let (_tokenizer, cold) = create_tokenizer_with_identity(compressed).expect("cold load");
        assert_eq!(
            cold, reference,
            "a compressed dictionary must hash to its own streamed digest"
        );

        let (_tokenizer, memoized) = create_tokenizer_with_identity(compressed).expect("warm load");
        assert_eq!(
            memoized, reference,
            "the memoized load must return the same digest as the cold one"
        );
    }

    #[test]
    fn only_an_uncompressed_dictionary_is_answered_from_a_mapped_file() {
        let mini = crate::testing::MiniDictionary::new();
        let compressed = mini
            .compressed_path()
            .to_str()
            .expect("miniature dictionary path is UTF-8");
        let plain = mini
            .path()
            .to_str()
            .expect("miniature dictionary path is UTF-8");

        // Populate the loader's cache before calling `digest_from_dictionary_file`.
        let _ = create_tokenizer_from_path(compressed).expect("load the compressed dictionary");

        assert_eq!(
            digest_from_dictionary_file(compressed),
            None,
            "a `.zst` archive does not hold decompressed bytes and must return None"
        );
        assert_eq!(
            digest_from_dictionary_file(plain),
            Some(hash_dictionary_stream(plain).expect("serial digest")),
            "an uncompressed dictionary is its own decompressed copy and maps directly"
        );

        assert_eq!(
            dictionary_identity(compressed).expect("compressed identity"),
            dictionary_identity(plain).expect("uncompressed identity"),
            "the encoding must not change the identity"
        );

        let directory = tempfile::tempdir().expect("temporary directory");
        let stray = directory.path().join("dictionary.bin");
        fs::write(&stray, b"not a dictionary").expect("write");
        assert_eq!(
            digest_from_dictionary_file(stray.to_str().expect("utf-8 path")),
            None,
            "an extension that `load_dictionary_data` does not read must return None"
        );
    }

    #[test]
    fn the_memo_key_follows_the_file_and_is_absent_for_an_unreadable_path() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let first = directory.path().join("first.dic.zst");
        let second = directory.path().join("second.dic.zst");
        fs::write(&first, b"one").expect("write");
        fs::write(&second, b"two longer").expect("write");

        let first_memo = identity_memo_path(&first).expect("a memo path exists");
        let second_memo = identity_memo_path(&second).expect("a memo path exists");
        assert_ne!(first_memo, second_memo);
        assert_eq!(identity_memo_path(&first).as_ref(), Some(&first_memo));
        assert_eq!(
            identity_memo_path(&directory.path().join("absent.dic.zst")),
            None
        );
    }
}
