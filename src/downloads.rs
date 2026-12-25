//! Arquivos baixados: onde salvar e como mostrar o andamento.

use cef::{CefString, DownloadItem, DownloadItemCallback, ImplDownloadItem};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Running,
    Done,
    Failed,
    Canceled,
}

pub struct Download {
    pub id: u32,
    pub path: PathBuf,
    pub state: State,
    pub received: i64,
    /// Zero quando o servidor não informa.
    pub total: i64,
    pub speed: i64,
    pub control: Option<DownloadItemCallback>,
}

impl Download {
    pub fn new(id: u32, path: PathBuf) -> Self {
        Self {
            id,
            path,
            state: State::Running,
            received: 0,
            total: 0,
            speed: 0,
            control: None,
        }
    }

    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Atualiza e devolve um aviso quando o download termina.
    pub fn update(
        &mut self,
        item: &DownloadItem,
        control: Option<DownloadItemCallback>,
    ) -> Option<String> {
        if self.state != State::Running {
            return None;
        }
        self.received = item.received_bytes();
        self.total = item.total_bytes();
        self.speed = item.current_speed();
        self.control = control;
        let name = self.name();
        let (state, notice) = if item.is_complete() == 1 {
            // O Chromium pode ter ajustado o nome final.
            let path = CefString::from(&item.full_path()).to_string();
            if !path.is_empty() {
                self.path = path.into();
            }
            (State::Done, format!("baixado: {}", self.name()))
        } else if item.is_canceled() == 1 {
            (State::Canceled, format!("download cancelado: {name}"))
        } else if item.is_interrupted() == 1 {
            (State::Failed, format!("download falhou: {name}"))
        } else {
            return None;
        };
        self.state = state;
        self.control = None;
        Some(notice)
    }

    pub fn progress(&self) -> String {
        match self.state {
            State::Done => format!("pronto, {}", size(self.received)),
            State::Failed => "falhou".into(),
            State::Canceled => "cancelado".into(),
            State::Running if self.total > 0 => format!(
                "{}% de {}, {}/s",
                self.received * 100 / self.total,
                size(self.total),
                size(self.speed)
            ),
            State::Running => format!("{}, {}/s", size(self.received), size(self.speed)),
        }
    }
}

fn size(bytes: i64) -> String {
    let mut n = bytes.max(0) as f64;
    for unit in ["B", "KB", "MB"] {
        if n < 1000.0 {
            let digits = if unit == "B" || n >= 100.0 { 0 } else { 1 };
            return format!("{n:.digits$} {unit}").replace('.', ",");
        }
        n /= 1000.0;
    }
    format!("{n:.1} GB").replace('.', ",")
}

/// O nome vem do site: fica só o último trecho, sem caracteres de controle e
/// sem ponto inicial (arquivo oculto).
fn safe_name(suggested: &str) -> String {
    let last = suggested.rsplit(['/', '\\']).next().unwrap_or("");
    let clean: String = last.chars().filter(|c| !c.is_control()).collect();
    let mut name = clean.trim().trim_start_matches('.').to_owned();
    while name.len() > 200 {
        // Encurta o começo do nome e preserva a extensão.
        let cut = name.chars().next().map_or(1, char::len_utf8);
        name.drain(..cut);
    }
    if name.is_empty() {
        "download".into()
    } else {
        name
    }
}

/// Nunca sobrescreve: acrescenta " (1)", " (2)"...
pub fn free_path(dir: &Path, suggested: &str, active: &[Download]) -> PathBuf {
    let name = safe_name(suggested);
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_owned(), format!(".{ext}")),
        _ => (name, String::new()),
    };
    (0..)
        .map(|n| {
            let suffix = if n == 0 {
                String::new()
            } else {
                format!(" ({n})")
            };
            dir.join(format!("{stem}{suffix}{extension}"))
        })
        .find(|p| p.symlink_metadata().is_err() && !active.iter().any(|d| d.path == *p))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_sites_stay_in_the_folder() {
        for (i, o) in [
            ("relatório.pdf", "relatório.pdf"),
            ("../../.bashrc", "bashrc"),
            ("/etc/passwd", "passwd"),
            ("a\\b\\c.exe", "c.exe"),
            ("x\x1b[31m\n.txt", "x[31m.txt"),
            ("..", "download"),
            ("", "download"),
        ] {
            assert_eq!(safe_name(i), o);
        }
        let long = safe_name(&format!("{}.pdf", "ã".repeat(300)));
        assert!(long.len() <= 200 && long.ends_with(".pdf"));
    }

    #[test]
    fn never_overwrites() {
        let dir = std::env::temp_dir().join(format!("nitty-baixar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "").unwrap();
        let active = [Download::new(1, dir.join("a (1).txt"))];
        assert_eq!(free_path(&dir, "a.txt", &active), dir.join("a (2).txt"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sizes() {
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1_540), "1,5 KB");
        assert_eq!(size(250_000_000), "250 MB");
        assert_eq!(size(4_200_000_000), "4,2 GB");
    }
}
