//! Canonical semantic identity inputs shared by direct and prepared execution.

use crate::token_match::TokenSchema;

/// Structural identity of the **Vibrato** morphology schema.
///
/// An identity pin, not a description of "this build's schema": every Vibrato
/// artifact on disk records this digest, so moving it invalidates all of them.
/// This digest does not determine whether a build reproduces a given analyzer's
/// tokens; query [`declared_token_schema`](crate::analysis::declared_token_schema) instead.
#[must_use]
pub fn token_schema_identity_digest() -> [u8; 32] {
    *TokenSchema::unidic_morphology().digest().as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The digest every published V6 artifact records, pinned as a literal.
    ///
    /// The recomputation test below derives its expectation from the same
    /// constants the function reads, so it follows any encoding change rather
    /// than catching one. Only a literal can say "this refactor did not
    /// invalidate artifacts that are already on disk", which is a different
    /// claim and the one a reader of a refactor commit needs.
    ///
    /// Moving this value is legitimate only with a stored-schema change. The
    /// artifact generation is independent of this schema identity; older
    /// readable schemas remain readable but are not reusable as current
    /// analysis.
    #[test]
    fn the_published_token_schema_identity_is_pinned() {
        assert_eq!(
            hex(&token_schema_identity_digest()),
            "5e2668740b0901083b99266ded2e7ee9a2bebb5f7482c0a437e0cd80f4f0e672"
        );
    }

    fn hex(bytes: &[u8; 32]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}
