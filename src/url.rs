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

/// O que foi pesquisado, se o endereço é uma busca do DuckDuckGo.
pub fn search_query(url: &str) -> Option<String> {
    let (page, query) = url.split_once('?')?;
    if page != HOME {
        return None;
    }
    let query = query.split('#').next()?;
    let raw = query.split('&').find_map(|p| p.strip_prefix("q="))?;
    let text = decode(raw).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).filter(|_| bytes[i] == b'%');
        let byte = hex
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(match (byte, bytes[i]) {
            (Some(b), _) => b,
            (None, b'+') => b' ',
            (None, b) => b,
        });
        i += if byte.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn encode(text: &str, keep: &[u8]) -> String {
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
    fn search_round_trip() {
        for q in ["receita de pão", "c++ 100% & a=b #x", "日本"] {
            assert_eq!(search_query(&to_url(q)).as_deref(), Some(q));
        }
        let q = search_query("https://duckduckgo.com/?t=h_&q=a+b&ia=web");
        assert_eq!(q.as_deref(), Some("a b"));
        assert_eq!(decode("%zz%"), "%zz%");
        for no in [HOME, "https://duckduckgo.com/?q=", "https://mau.test/?q=a"] {
            assert_eq!(search_query(no), None);
        }
    }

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
