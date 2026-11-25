/// Quotes one POSIX shell argument. Before displaying a command, callers
/// must check untrusted arguments for control characters.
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
