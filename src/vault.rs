//! Cofre de senhas: um arquivo cifrado com AES-256-GCM, cuja chave sai da
//! senha mestra por Argon2id. A senha mestra nunca é gravada.

use aes_gcm::{
    Aes256Gcm, KeyInit,
    aead::{Aead, Payload},
};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::{Engine as _, prelude::BASE64_STANDARD as B64};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use zeroize::{Zeroize, Zeroizing};

type Result<T> = std::result::Result<T, String>;

pub const MIN_MASTER: usize = 8;
const AUTO_LOCK: Duration = Duration::from_secs(15 * 60);
const MEMORY_KIB: u32 = 64 * 1024;
const PASSES: u32 = 3;

#[derive(Clone, PartialEq, Debug)]
pub struct Login {
    pub origin: String,
    pub user: String,
    pub password: String,
}

impl Drop for Login {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

/// O arquivo do cofre, ainda cifrado.
struct Sealed {
    salt: [u8; 16],
    memory: u32,
    passes: u32,
    nonce: [u8; 12],
    data: Vec<u8>,
}

impl Sealed {
    fn read(path: &Path) -> Result<Self> {
        const BAD: &str = "cofre corrompido";
        let text = fs::read(path).map_err(|e| format!("cofre: {e}"))?;
        let file: Value = serde_json::from_slice(&text).map_err(|_| BAD)?;
        let bytes = |name: &str| {
            let text = file[name].as_str();
            text.and_then(|s| B64.decode(s).ok()).ok_or(BAD)
        };
        let number = |name: &str| file[name].as_u64().and_then(|n| u32::try_from(n).ok());
        let this = Self {
            salt: bytes("sal")?.try_into().map_err(|_| BAD)?,
            memory: number("memoria_kib").ok_or(BAD)?,
            passes: number("passadas").ok_or(BAD)?,
            nonce: bytes("nonce")?.try_into().map_err(|_| BAD)?,
            data: bytes("dados")?,
        };
        // Um arquivo adulterado não pode enfraquecer nem travar a derivação.
        if !(MEMORY_KIB..=1 << 20).contains(&this.memory) || !(PASSES..=20).contains(&this.passes) {
            return Err(BAD.into());
        }
        Ok(this)
    }

    fn open(&self, key: &[u8; 32]) -> Option<Vec<Login>> {
        let payload = Payload {
            msg: &self.data,
            aad: &self.salt,
        };
        let cipher = Aes256Gcm::new(key.into());
        let plain = Zeroizing::new(cipher.decrypt((&self.nonce).into(), payload).ok()?);
        let list: Vec<[String; 3]> = serde_json::from_slice(&plain).ok()?;
        let login = |[origin, user, password]: [String; 3]| Login {
            origin,
            user,
            password,
        };
        Some(list.into_iter().map(login).collect())
    }
}

struct Open {
    key: Zeroizing<[u8; 32]>,
    salt: [u8; 16],
    memory: u32,
    passes: u32,
    logins: Vec<Login>,
    used: Instant,
}

pub struct Vault {
    path: PathBuf,
    open: Option<Open>,
}

impl Vault {
    pub fn new(path: PathBuf) -> Self {
        Self { path, open: None }
    }

    pub fn exists(&self) -> bool {
        self.path.exists()
    }

    /// Tranca sozinho após um tempo sem uso.
    pub fn is_open(&mut self) -> bool {
        if self
            .open
            .as_ref()
            .is_some_and(|o| o.used.elapsed() > AUTO_LOCK)
        {
            self.open = None;
        }
        if let Some(open) = &mut self.open {
            open.used = Instant::now();
        }
        self.open.is_some()
    }

    pub fn create(&mut self, master: &str) -> Result<()> {
        if self.exists() {
            return Err("o cofre já existe".into());
        }
        if master.chars().count() < MIN_MASTER {
            return Err(format!(
                "a senha mestra precisa de {MIN_MASTER} caracteres ou mais"
            ));
        }
        let salt = random()?;
        self.open = Some(Open {
            key: derive(master, &salt, MEMORY_KIB, PASSES)?,
            salt,
            memory: MEMORY_KIB,
            passes: PASSES,
            logins: vec![],
            used: Instant::now(),
        });
        self.save()
    }

    pub fn unlock(&mut self, master: &str) -> Result<()> {
        let file = Sealed::read(&self.path)?;
        let key = derive(master, &file.salt, file.memory, file.passes)?;
        let logins = file.open(&key).ok_or("senha mestra incorreta")?;
        self.open = Some(Open {
            key,
            salt: file.salt,
            memory: file.memory,
            passes: file.passes,
            logins,
            used: Instant::now(),
        });
        Ok(())
    }

    /// Relê o arquivo: outro Nitty ou uma importação pode ter mudado o cofre,
    /// e gravar a cópia antiga apagaria o que entrou.
    fn refresh(&mut self) -> Result<()> {
        let open = self.open.as_mut().ok_or("cofre trancado")?;
        let logins = Sealed::read(&self.path).map(|f| f.open(&open.key));
        match logins {
            Ok(Some(logins)) => {
                open.logins = logins;
                Ok(())
            }
            _ => {
                self.open = None;
                Err("o cofre mudou no disco; abra de novo".into())
            }
        }
    }

    /// Grava num arquivo novo e troca de uma vez: uma queda no meio não perde
    /// o cofre anterior.
    fn save(&self) -> Result<()> {
        let open = self.open.as_ref().ok_or("cofre trancado")?;
        let list: Vec<[&str; 3]> = open
            .logins
            .iter()
            .map(|l| [&*l.origin, &*l.user, &*l.password])
            .collect();
        let plain = Zeroizing::new(serde_json::to_vec(&list).map_err(|e| e.to_string())?);
        let nonce: [u8; 12] = random()?;
        let data = Aes256Gcm::new((&*open.key).into())
            .encrypt(
                (&nonce).into(),
                Payload {
                    msg: &plain,
                    aad: &open.salt,
                },
            )
            .map_err(|_| "falha ao cifrar o cofre")?;
        let file = json!({
            "versao": 1,
            "memoria_kib": open.memory,
            "passadas": open.passes,
            "sal": B64.encode(open.salt),
            "nonce": B64.encode(nonce),
            "dados": B64.encode(data),
        });
        let tmp = self.path.with_extension("novo");
        let _ = fs::remove_file(&tmp);
        let write = || -> std::io::Result<()> {
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(file.to_string().as_bytes())?;
            f.sync_all()?;
            fs::rename(&tmp, &self.path)
        };
        write().map_err(|e| format!("cofre: {e}"))
    }

    pub fn find(&mut self, origin: &str) -> Result<Vec<Login>> {
        self.refresh()?;
        let logins = self.open.iter().flat_map(|o| &o.logins);
        Ok(logins.filter(|l| l.origin == origin).cloned().collect())
    }

    /// Acrescenta ou atualiza; devolve quantos mudaram.
    pub fn put(&mut self, logins: Vec<Login>) -> Result<usize> {
        self.refresh()?;
        let open = self.open.as_mut().ok_or("cofre trancado")?;
        let mut changed = 0;
        for new in logins {
            let same = |l: &&mut Login| l.origin == new.origin && l.user == new.user;
            match open.logins.iter_mut().find(same) {
                Some(old) if old.password == new.password => continue,
                Some(old) => *old = new,
                None => open.logins.push(new),
            }
            changed += 1;
        }
        if changed > 0 {
            self.save()?;
        }
        Ok(changed)
    }
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut out = [0; N];
    getrandom::fill(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn derive(master: &str, salt: &[u8], memory: u32, passes: u32) -> Result<Zeroizing<[u8; 32]>> {
    let params = Params::new(memory, passes, 1, Some(32)).map_err(|e| e.to_string())?;
    let mut key = Zeroizing::new([0; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(master.as_bytes(), salt, &mut *key)
        .map_err(|e| e.to_string())?;
    Ok(key)
}

/// Origem em que senhas podem ser usadas: https, ou o próprio computador.
pub fn secure_origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority.rsplit('@').next()?.to_lowercase();
    let host = crate::block::host(url);
    let local = host == "localhost" || host == "127.0.0.1" || host == "[::1]";
    let default = match scheme {
        "https" => ":443",
        "http" if local => ":80",
        _ => return None,
    };
    let authority = authority.strip_suffix(default).unwrap_or(&authority);
    (!authority.is_empty()).then(|| format!("{scheme}://{authority}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn login(user: &str, password: &str) -> Login {
        Login {
            origin: "https://a.b".into(),
            user: user.into(),
            password: password.into(),
        }
    }

    #[test]
    fn round_trip_and_wrong_password() {
        let path = std::env::temp_dir().join(format!("nitty-cofre-{}", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut v = Vault::new(path.clone());
        assert!(v.create("curta").is_err() && !v.exists());
        v.create("senha mestra ção").unwrap();
        assert_eq!(
            v.put(vec![login("ana", "s3nh@-😀"), login("bia", "2")]),
            Ok(2)
        );
        assert_eq!(v.put(vec![login("ana", "s3nh@-😀")]), Ok(0));
        assert_eq!(v.put(vec![login("bia", "nova")]), Ok(1));
        assert!(v.create("outra senha mestra").is_err());

        let raw = fs::read_to_string(&path).unwrap();
        for secret in ["s3nh", "ana", "a.b", "mestra"] {
            assert!(!raw.contains(secret));
        }
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let mut v = Vault::new(path.clone());
        assert!(!v.is_open() && v.unlock("errada").is_err() && !v.is_open());
        v.unlock("senha mestra ção").unwrap();
        assert_eq!(
            v.find("https://a.b").unwrap(),
            [login("ana", "s3nh@-😀"), login("bia", "nova")]
        );
        assert!(
            v.find("https://b.a.b").unwrap().is_empty() && v.find("http://a.b").unwrap().is_empty()
        );

        // Dois Nittys abertos: um não apaga o que o outro salvou.
        let mut other = Vault::new(path.clone());
        other.unlock("senha mestra ção").unwrap();
        other.put(vec![login("caio", "3")]).unwrap();
        v.put(vec![login("duda", "4")]).unwrap();
        assert_eq!(other.find("https://a.b").unwrap().len(), 4);

        // Qualquer alteração no conteúdo cifrado é percebida.
        let mut file: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        let mut data = B64.decode(file["dados"].as_str().unwrap()).unwrap();
        data[0] ^= 1;
        file["dados"] = B64.encode(data).into();
        fs::write(&path, file.to_string()).unwrap();
        assert!(v.unlock("senha mestra ção").is_err());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn origins() {
        for (url, origin) in [
            ("https://A.b/login?x", Some("https://a.b")),
            ("https://a.b:443/", Some("https://a.b")),
            ("https://a.b:8443/", Some("https://a.b:8443")),
            ("https://a.b@mau.test/", Some("https://mau.test")),
            ("http://localhost:3000/", Some("http://localhost:3000")),
            ("http://a.b/", None),
            ("http://localhost.mau.test/", None),
            ("file:///x", None),
            ("data:text/html,x", None),
        ] {
            assert_eq!(secure_origin(url).as_deref(), origin, "{url}");
        }
    }
}
