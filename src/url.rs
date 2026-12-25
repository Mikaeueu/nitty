//! Do texto digitado ao endereço.

use std::{fs, net::Ipv4Addr};

pub const HOME: &str = "https://duckduckgo.com/";

/// Transforma o que foi digitado em endereço ou busca.
pub fn to_url(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return HOME.into();
    }
    if text.contains("://") || text.starts_with("about:") || text.starts_with("data:") {
        return text.into();
    }
    if let Ok(path) = fs::canonicalize(text)
        && path.is_file()
    {
        return format!("file://{}", encode(&path.to_string_lossy(), b"/"));
    }
    let host = text.split(['/', '?', '#']).next().unwrap_or("");
    let name = host.split(':').next().unwrap_or("");
    if name == "localhost" || name.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback()) {
        return format!("http://{text}");
    }
    if !text.contains(char::is_whitespace) && name.contains('.') && !name.ends_with('.') {
        return format!("https://{text}");
    }
    format!("https://duckduckgo.com/?q={}", encode(text, b""))
}

fn encode(text: &str, keep: &[u8]) -> String {
    text.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) || keep.contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        for (i, o) in [
            ("", HOME),
            ("youtube.com", "https://youtube.com"),
            ("https://a.b/c", "https://a.b/c"),
            ("localhost:3000/x", "http://localhost:3000/x"),
            (
                "receita de pão",
                "https://duckduckgo.com/?q=receita%20de%20p%C3%A3o",
            ),
            ("rust", "https://duckduckgo.com/?q=rust"),
        ] {
            assert_eq!(to_url(i), o);
        }
    }
}
