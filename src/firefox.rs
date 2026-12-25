//! Leitura do perfil do Firefox. Nunca escreve nele: copia os bancos para uma
//! pasta privada temporária, lê a cópia e a apaga.

use crate::store::{Mark, Visit, is_web};
use rusqlite::Connection;
use std::{
    error::Error,
    fs,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    time::SystemTime,
};

pub struct Cookie {
    pub name: String,
    pub value: String,
    pub host: String,
    pub path: String,
    /// Segundos desde 1970.
    pub expiry: i64,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: i64,
}

#[derive(Default)]
pub struct Data {
    pub history: Vec<Visit>,
    pub bookmarks: Vec<Mark>,
    pub cookies: Vec<Cookie>,
    /// Cookies de contêineres ou particionados, que não têm equivalente aqui.
    pub skipped: i64,
}

/// O perfil usado mais recentemente.
pub fn find_profile(home: &Path) -> Option<PathBuf> {
    [
        ".config/mozilla/firefox",
        ".mozilla/firefox",
        ".var/app/org.mozilla.firefox/.mozilla/firefox",
        "snap/firefox/common/.mozilla/firefox",
    ]
    .iter()
    .filter_map(|d| fs::read_dir(home.join(d)).ok())
    .flatten()
    .flatten()
    .map(|e| e.path())
    .filter_map(|p| Some((used_at(&p)?, p)))
    .max()
    .map(|(_, p)| p)
}

fn used_at(profile: &Path) -> Option<SystemTime> {
    let db = fs::metadata(profile.join("places.sqlite")).ok()?.modified();
    let wal = fs::metadata(profile.join("places.sqlite-wal")).and_then(|m| m.modified());
    db.ok().max(wal.ok())
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn read(profile: &Path) -> Result<Data, Box<dyn Error>> {
    // XDG_RUNTIME_DIR fica em memória e só o próprio usuário acessa.
    let base = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
    let dir = base.join(format!("nitty-importar-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    let dir = TempDir(dir);

    let open = |name: &str| -> Result<Connection, Box<dyn Error>> {
        // O -wal traz as mudanças que o Firefox aberto ainda não consolidou.
        for suffix in ["", "-wal"] {
            let file = format!("{name}{suffix}");
            let from = profile.join(&file);
            if suffix.is_empty() || from.exists() {
                fs::copy(from, dir.0.join(file))?;
            }
        }
        Ok(Connection::open(dir.0.join(name))?)
    };

    let mut data = Data::default();
    let places = open("places.sqlite")?;
    data.history = places
        .prepare(
            "SELECT url, coalesce(title, ''), visit_count, coalesce(last_visit_date, 0) / 1000000
             FROM moz_places WHERE visit_count > 0 AND hidden = 0",
        )?
        .query_map([], |r| {
            Ok(Visit {
                url: r.get(0)?,
                title: r.get(1)?,
                visits: r.get(2)?,
                last: r.get(3)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    data.bookmarks = places
        .prepare(
            "SELECT p.url, coalesce(b.title, p.title, ''), coalesce(f.title, '')
             FROM moz_bookmarks b JOIN moz_places p ON p.id = b.fk
             LEFT JOIN moz_bookmarks f ON f.id = b.parent WHERE b.type = 1",
        )?
        .query_map([], |r| {
            Ok(Mark {
                url: r.get(0)?,
                title: r.get(1)?,
                folder: r.get(2)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    data.history.retain(|v| is_web(&v.url));
    data.bookmarks.retain(|m| is_web(&m.url));

    let cookies = open("cookies.sqlite")?;
    data.cookies = cookies
        .prepare(
            "SELECT name, value, host, path, expiry, isSecure, isHttpOnly, sameSite
             FROM moz_cookies WHERE originAttributes = ''",
        )?
        .query_map([], |r| {
            Ok(Cookie {
                name: r.get(0)?,
                value: r.get(1)?,
                host: r.get(2)?,
                path: r.get(3)?,
                expiry: to_seconds(r.get(4)?),
                secure: r.get(5)?,
                http_only: r.get(6)?,
                same_site: r.get(7)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    data.skipped = cookies.query_row(
        "SELECT count(*) FROM moz_cookies WHERE originAttributes != ''",
        [],
        |r| r.get(0),
    )?;
    Ok(data)
}

/// O Firefox passou de segundos para milissegundos; aceita os dois.
fn to_seconds(expiry: i64) -> i64 {
    if expiry > 100_000_000_000 {
        expiry / 1000
    } else {
        expiry
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_units() {
        assert_eq!(to_seconds(1_800_000_000), 1_800_000_000);
        assert_eq!(to_seconds(1_800_000_000_123), 1_800_000_000);
    }

    #[test]
    fn reads_a_profile() {
        let dir = std::env::temp_dir().join(format!("nitty-teste-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dir = TempDir(dir);
        Connection::open(dir.0.join("places.sqlite")).unwrap().execute_batch(
            "CREATE TABLE moz_places(id, url, title, visit_count, hidden, last_visit_date);
             CREATE TABLE moz_bookmarks(id, type, fk, parent, title);
             INSERT INTO moz_places VALUES(1,'https://a.b/','A',3,0,1700000000000000),(2,'about:config','x',1,0,1);
             INSERT INTO moz_bookmarks VALUES(9,2,NULL,0,'Pasta'),(10,1,1,9,'Fav');").unwrap();
        Connection::open(dir.0.join("cookies.sqlite")).unwrap().execute_batch(
            "CREATE TABLE moz_cookies(name,value,host,path,expiry,isSecure,isHttpOnly,sameSite,originAttributes);
             INSERT INTO moz_cookies VALUES('n','v','.a.b','/',1800000000123,1,0,1,''),('p','v','a.b','/',1,1,0,1,'^x');").unwrap();
        let d = read(&dir.0).unwrap();
        assert_eq!((d.history.len(), d.history[0].last), (1, 1_700_000_000));
        assert_eq!(
            (
                d.bookmarks[0].title.as_str(),
                d.bookmarks[0].folder.as_str()
            ),
            ("Fav", "Pasta")
        );
        assert_eq!(
            (d.cookies.len(), d.skipped, d.cookies[0].expiry),
            (1, 1, 1_800_000_000)
        );
    }
}
