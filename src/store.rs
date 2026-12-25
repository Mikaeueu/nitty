//! Favoritos, em um SQLite próprio. As páginas visitadas não são guardadas.

use rusqlite::{Connection, Result, params};
use std::{os::unix::fs::PermissionsExt, path::Path};

pub struct Store {
    db: Connection,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub url: String,
    pub title: String,
    pub bookmark: bool,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        db.busy_timeout(std::time::Duration::from_secs(2))?;
        Self::init(db)
    }

    fn init(db: Connection) -> Result<Self> {
        db.execute_batch(
            "PRAGMA secure_delete = on;
             CREATE TABLE IF NOT EXISTS bookmarks(
                 url TEXT PRIMARY KEY, title TEXT NOT NULL,
                 folder TEXT NOT NULL DEFAULT '') WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS ads_allowed(
                 host TEXT PRIMARY KEY) WITHOUT ROWID;",
        )?;
        // Versões antigas guardavam histórico: apaga sem deixar restos no arquivo.
        if db.prepare("SELECT 1 FROM history").is_ok() {
            db.execute_batch("DROP TABLE history; VACUUM;")?;
        }
        Ok(Self { db })
    }

    #[cfg(test)]
    pub fn memory() -> Self {
        Self::init(Connection::open_in_memory().unwrap()).unwrap()
    }

    /// Junta favoritos de fora.
    pub fn import(&mut self, bookmarks: &[Mark]) -> Result<()> {
        let tx = self.db.transaction()?;
        for m in bookmarks {
            tx.execute(
                "INSERT INTO bookmarks VALUES(?1, ?2, ?3) ON CONFLICT(url) DO NOTHING",
                params![m.url, m.title, m.folder],
            )?;
        }
        tx.commit()
    }

    pub fn is_bookmark(&self, url: &str) -> bool {
        self.db
            .query_row("SELECT 1 FROM bookmarks WHERE url = ?1", [url], |_| Ok(()))
            .is_ok()
    }

    /// Devolve `true` se a página passou a ser favorita.
    pub fn toggle_bookmark(&self, url: &str, title: &str) -> Result<bool> {
        if self
            .db
            .execute("DELETE FROM bookmarks WHERE url = ?1", [url])?
            > 0
        {
            return Ok(false);
        }
        self.db.execute(
            "INSERT INTO bookmarks(url, title) VALUES(?1, ?2)",
            [url, title],
        )?;
        Ok(true)
    }

    /// Sites em que o bloqueio de anúncios está desligado.
    pub fn ads_allowed(&self) -> Result<Vec<String>> {
        self.db
            .prepare("SELECT host FROM ads_allowed")?
            .query_map([], |r| r.get(0))?
            .collect()
    }

    pub fn set_ads_allowed(&self, host: &str, allow: bool) -> Result<()> {
        let sql = if allow {
            "INSERT OR IGNORE INTO ads_allowed VALUES(?1)"
        } else {
            "DELETE FROM ads_allowed WHERE host = ?1"
        };
        self.db.execute(sql, [host]).map(|_| ())
    }

    /// Favoritos em que todas as palavras aparecem no título ou no endereço.
    /// Primeiro os sites que começam com o que foi digitado.
    pub fn suggest(&self, query: &str, limit: usize) -> Result<Vec<Entry>> {
        let query = query.trim().to_lowercase();
        let typed = short(&query);
        let words: Vec<&str> = typed.split_whitespace().collect();
        let mut found: Vec<Entry> = self
            .db
            .prepare("SELECT url, title FROM bookmarks ORDER BY url")?
            .query_map([], |r| {
                Ok(Entry {
                    url: r.get(0)?,
                    title: r.get(1)?,
                    bookmark: true,
                })
            })?
            .collect::<Result<_>>()?;
        found.retain(|e| {
            let text = format!("{} {}", e.url, e.title).to_lowercase();
            words.iter().all(|w| text.contains(w))
        });
        found.sort_by_key(|e| !short(&e.url.to_lowercase()).starts_with(typed));
        found.truncate(limit);
        Ok(found)
    }
}

/// Endereço como as pessoas digitam: sem protocolo nem "www.".
fn short(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.strip_prefix("www.").unwrap_or(rest)
}

pub struct Mark {
    pub url: String,
    pub title: String,
    pub folder: String,
}

pub fn is_web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_come_from_bookmarks() {
        let s = Store::memory();
        for (url, title) in [
            ("https://a.com/iglu", "Pão caseiro"),
            ("https://www.igloo.test/jogos", "igloo.test/jogos"),
            ("https://rust-lang.org/", "Rust 100%"),
        ] {
            assert!(s.toggle_bookmark(url, title).unwrap());
        }
        let urls = |q: &str| -> Vec<String> {
            let found = s.suggest(q, 9).unwrap();
            found.into_iter().map(|e| e.url).collect()
        };
        assert_eq!(urls("i")[0], "https://www.igloo.test/jogos");
        assert_eq!(urls("https://igloo"), ["https://www.igloo.test/jogos"]);
        assert_eq!(urls("PÃO a.com"), ["https://a.com/iglu"]);
        assert_eq!(urls("100%"), ["https://rust-lang.org/"]);
        assert_eq!((urls("").len(), urls("nada").len()), (3, 0));
        assert_eq!(s.suggest("", 2).unwrap().len(), 2);
    }

    #[test]
    fn old_history_is_erased() {
        let path = std::env::temp_dir().join(format!("nitty-privado-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            "CREATE TABLE history(url TEXT PRIMARY KEY, title TEXT) WITHOUT ROWID;
             INSERT INTO history VALUES('https://segredo.test/', 'x');",
        )
        .unwrap();
        drop(old);
        let s = Store::open(&path).unwrap();
        s.toggle_bookmark("https://favorito.test/", "Fica").unwrap();
        drop(s);
        let raw = std::fs::read(&path).unwrap();
        let raw = String::from_utf8_lossy(&raw);
        assert!(raw.contains("favorito.test") && !raw.contains("segredo.test"));
        assert_eq!(Store::open(&path).unwrap().suggest("", 9).unwrap().len(), 1);
        std::fs::remove_file(path).unwrap();
    }
}
