//! Apaga os rastros de navegação que o Chromium grava. Cookies e dados dos
//! sites ficam: sem eles, seria preciso entrar nas contas a cada vez.

use std::{fs, io::ErrorKind, path::Path};

const TRACES: &[&str] = &[
    "Cache",
    "Code Cache",
    "DIPS",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
    "Favicons",
    "GPUCache",
    "History",
    "Network Action Predictor",
    "Reporting and NEL",
    "Session Storage",
    "Sessions",
    "Shared Dictionary",
    "Site Characteristics Database",
    "Top Sites",
    "Visited Links",
    "heavy_ad_intervention_opt_out.db",
];

/// Só pode ser chamada com o Chromium deste perfil encerrado.
pub fn forget(chromium: &Path) {
    let dir = chromium.join("Default");
    for name in TRACES {
        for suffix in ["", "-journal", "-wal", "-shm"] {
            let path = dir.join(format!("{name}{suffix}"));
            let result = match path.symlink_metadata() {
                Ok(m) if m.is_dir() => fs::remove_dir_all(&path),
                Ok(_) => fs::remove_file(&path),
                Err(_) => continue,
            };
            if let Err(e) = result
                && e.kind() != ErrorKind::NotFound
            {
                eprintln!("privacidade: {name}: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_logins() {
        let dir = std::env::temp_dir().join(format!("nitty-rastros-{}", std::process::id()));
        let default = dir.join("Default");
        for d in ["Cache/x", "Local Storage/leveldb", "IndexedDB/a"] {
            fs::create_dir_all(default.join(d)).unwrap();
        }
        for f in [
            "History",
            "History-journal",
            "DIPS-wal",
            "Cookies",
            "Preferences",
        ] {
            fs::write(default.join(f), "").unwrap();
        }
        forget(&dir);
        let mut left: Vec<_> = fs::read_dir(&default)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(
            left,
            ["Cookies", "IndexedDB", "Local Storage", "Preferences"]
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
