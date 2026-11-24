/// Quotes one POSIX shell argument. Callers presenting a command must handle
/// control characters in untrusted arguments before calling this function.
pub fn quote_posix(token: &str) -> String {
    if !token.is_empty()
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&byte))
    {
        token.into()
    } else {
        format!("'{}'", token.replace('\'', "'\\''"))
    }
}
