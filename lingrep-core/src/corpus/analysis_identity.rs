//! Canonical semantic identity inputs shared by direct and prepared execution.

use crate::token_match::TokenSchema;

/// Structural identity digest of the Vibrato morphology schema recorded in on-disk artifacts.
///
/// Changing this digest invalidates existing Vibrato artifacts. To query the schema
/// supported by an analyzer configuration, call
/// [`declared_token_schema`](crate::analysis::declared_token_schema).
#[must_use]
pub fn token_schema_identity_digest() -> [u8; 32] {
    *TokenSchema::unidic_morphology().digest().as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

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
