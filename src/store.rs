//! Histórico e favoritos, em um SQLite próprio.

use rusqlite::{Connection, Result, params};
use std::{os::unix::fs::PermissionsExt, path::Path, time::SystemTime};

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
            "CREATE TABLE IF NOT EXISTS history(
                 url TEXT PRIMARY KEY, title TEXT NOT NULL,
                 visits INTEGER NOT NULL, last INTEGER NOT NULL) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS bookmarks(
                 url TEXT PRIMARY KEY, title TEXT NOT NULL,
                 folder TEXT NOT NULL DEFAULT '') WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS ads_allowed(
                 host TEXT PRIMARY KEY) WITHOUT ROWID;",
        )?;
        Ok(Self { db })
    }

    #[cfg(test)]
    pub fn memory() -> Self {
        Self::init(Connection::open_in_memory().unwrap()).unwrap()
    }

    pub fn visit(&self, url: &str, title: &str) -> Result<()> {
        if !is_web(url) {
            return Ok(());
        }
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        self.db.execute(
            "INSERT INTO history VALUES(?1, ?2, 1, ?3) ON CONFLICT(url) DO UPDATE SET
             title = CASE WHEN ?2 = '' THEN title ELSE ?2 END, visits = visits + 1, last = ?3",
            params![url, title, now],
        )?;
        Ok(())
    }

    /// Junta visitas de fora. Repetir a importação não infla a contagem.
    pub fn import(&mut self, history: &[Visit], bookmarks: &[Mark]) -> Result<()> {
        let tx = self.db.transaction()?;
        for v in history {
            tx.execute(
                "INSERT INTO history VALUES(?1, ?2, ?3, ?4) ON CONFLICT(url) DO UPDATE SET
                 visits = max(visits, ?3), last = max(last, ?4)",
                params![v.url, v.title, v.visits, v.last],
            )?;
        }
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

    /// Todas as palavras precisam aparecer no título ou no endereço.
    /// Favoritos primeiro, depois os mais visitados.
    pub fn suggest(&self, query: &str, limit: usize) -> Result<Vec<Entry>> {
        let words: Vec<String> = query
            .split_whitespace()
            .map(|w| {
                let w = w.replace('\\', "\\\\").replace('%', "\\%");
                format!("%{}%", w.replace('_', "\\_"))
            })
            .collect();
        let filter: String = (1..=words.len())
            .map(|i| format!(" AND (url LIKE ?{i} ESCAPE '\\' OR title LIKE ?{i} ESCAPE '\\')"))
            .collect();
        let sql = format!(
            "SELECT url, title, max(mark), max(visits), max(last) FROM (
                 SELECT url, title, 1 AS mark, 0 AS visits, 0 AS last FROM bookmarks
                 UNION ALL SELECT url, title, 0, visits, last FROM history)
             WHERE 1{filter} GROUP BY url ORDER BY 3 DESC, 4 DESC, 5 DESC LIMIT {limit}"
        );
        self.db
            .prepare(&sql)?
            .query_map(rusqlite::params_from_iter(words), |r| {
                Ok(Entry {
                    url: r.get(0)?,
                    title: r.get(1)?,
                    bookmark: r.get::<_, i64>(2)? == 1,
                })
            })?
            .collect()
    }
}

pub struct Visit {
    pub url: String,
    pub title: String,
    pub visits: i64,
    pub last: i64,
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
    fn suggestions_rank_and_escape() {
        let mut s = Store::memory();
        s.visit("https://a.com/x", "Pão caseiro").unwrap();
        s.visit("https://b.com/", "Rust").unwrap();
        s.visit("https://b.com/", "Rust").unwrap();
        s.visit("file:///segredo", "não entra").unwrap();
        s.toggle_bookmark("https://a.com/x", "Pão caseiro").unwrap();
        let urls = |q: &str| -> Vec<String> {
            s.suggest(q, 9)
                .unwrap()
                .into_iter()
                .map(|e| e.url)
                .collect()
        };
        assert_eq!(urls(""), ["https://a.com/x", "https://b.com/"]);
        assert_eq!(urls("pão A.com"), ["https://a.com/x"]);
        assert!(urls("100%").is_empty());
        let old = [Visit {
            url: "https://b.com/".into(),
            title: "velho".into(),
            visits: 5,
            last: 1,
        }];
        for _ in 0..2 {
            s.import(&old, &[]).unwrap();
        }
        let n: i64 =
            s.db.query_row(
                "SELECT visits FROM history WHERE url='https://b.com/'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 5);
    }
}
