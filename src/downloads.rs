//! Arquivos baixados: onde salvar e como mostrar o andamento.

use cef::{
    CefString, DownloadItem, DownloadItemCallback, ImplDownloadItem, ImplDownloadItemCallback,
};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    /// Falta o usuário escolher como baixar.
    Waiting,
    Running,
    Done,
    Failed,
    Canceled,
}

/// Como interromper um download em andamento.
#[derive(Clone)]
pub enum Control {
    Engine(DownloadItemCallback),
    /// Grupo de processos do yt-dlp.
    Process(i32),
}

impl Control {
    pub fn cancel(&self) {
        match self {
            Self::Engine(callback) => callback.cancel(),
            // SAFETY: só envia um sinal ao grupo que criamos.
            Self::Process(group) => unsafe {
                libc::kill(-group, libc::SIGTERM);
            },
        }
    }
}

pub struct Download {
    pub id: u32,
    pub path: PathBuf,
    pub state: State,
    pub received: i64,
    /// Zero quando o servidor não informa.
    pub total: i64,
    pub speed: i64,
    pub control: Option<Control>,
}

impl Download {
    pub fn new(id: u32, path: PathBuf) -> Self {
        Self {
            id,
            path,
            state: State::Waiting,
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
        if !matches!(self.state, State::Running | State::Waiting) {
            return None;
        }
        self.received = item.received_bytes();
        self.total = item.total_bytes();
        self.speed = item.current_speed();
        if let Some(control) = control {
            self.control = Some(Control::Engine(control));
        }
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
            State::Waiting => "esperando sua escolha".into(),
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

pub fn size(bytes: i64) -> String {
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

/// O que fazer com arquivos clicados na página.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Files {
    Ask,
    Nitty,
    Fdm,
}

impl Files {
    const ALL: [Self; 3] = [Self::Ask, Self::Nitty, Self::Fdm];

    pub fn name(self) -> &'static str {
        match self {
            Self::Ask => "perguntar",
            Self::Nitty => "sempre o Nitty",
            Self::Fdm => "sempre o FDM",
        }
    }

    pub fn next(self) -> Self {
        Self::ALL[(self as usize + 1) % Self::ALL.len()]
    }
}

/// Escolhas de download, em `baixar.json`.
pub struct Prefs {
    file: PathBuf,
    pub folder: PathBuf,
    pub files: Files,
}

impl Prefs {
    pub fn new(file: PathBuf, default_folder: PathBuf) -> Self {
        let saved: Value = fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        // Um disco externo pode não estar conectado hoje.
        let folder = saved["pasta"].as_str().map(PathBuf::from);
        let files = saved["arquivos"].as_str();
        Self {
            folder: folder.filter(|f| f.is_dir()).unwrap_or(default_folder),
            files: Files::ALL
                .into_iter()
                .find(|f| Some(f.name()) == files)
                .unwrap_or(Files::Ask),
            file,
        }
    }

    pub fn save(&self) -> io::Result<()> {
        let folder = self.folder.to_string_lossy();
        let text = json!({"pasta": folder, "arquivos": self.files.name()}).to_string();
        let tmp = self.file.with_extension("novo");
        fs::write(&tmp, text)?;
        fs::rename(tmp, &self.file)
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").unwrap_or_default().into()
}

/// Com `~` no lugar da pasta do usuário.
pub fn short_path(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) if path.is_absolute() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

fn full_path(text: &str) -> PathBuf {
    match text.trim().strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            home().join(rest.trim_start_matches('/'))
        }
        _ => text.trim().into(),
    }
}

/// Cria a pasta se preciso e confere se dá para gravar nela.
pub fn usable_folder(text: &str) -> Result<PathBuf, String> {
    let path = full_path(text);
    if !path.is_absolute() {
        return Err("escreva o caminho inteiro, como ~/Vídeos".into());
    }
    fs::create_dir_all(&path).map_err(|e| format!("pasta: {e}"))?;
    let path = fs::canonicalize(&path).map_err(|e| format!("pasta: {e}"))?;
    let probe = path.join(format!(".nitty-{}", std::process::id()));
    fs::create_dir(&probe).map_err(|_| "sem permissão para gravar nessa pasta")?;
    let _ = fs::remove_dir(probe);
    Ok(path)
}

/// Pastas que completam o que foi digitado.
pub fn folders(text: &str, limit: usize) -> Vec<String> {
    let path = full_path(text);
    let (parent, start) = if text.ends_with('/') || text.trim() == "~" {
        (path, String::new())
    } else {
        let start = path.file_name().unwrap_or_default().to_string_lossy();
        let start = start.to_lowercase();
        (path.parent().unwrap_or(&path).to_owned(), start)
    };
    let mut found: Vec<String> = fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            name.starts_with(&start) && (start.starts_with('.') || !name.starts_with('.'))
        })
        .map(|e| short_path(&e.path()))
        .collect();
    found.sort();
    found.truncate(limit);
    found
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
    fn folder_choice() {
        let dir = std::env::temp_dir().join(format!("nitty-pasta-{}", std::process::id()));
        for d in ["Vídeos", "Vida", ".oculta"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        let text = dir.display().to_string();
        assert_eq!(
            folders(&format!("{text}/ví"), 9),
            [format!("{text}/Vídeos")]
        );
        assert_eq!(folders(&format!("{text}/"), 9).len(), 2);
        assert!(usable_folder("relativa").is_err() && usable_folder("/proc/x").is_err());
        let new = usable_folder(&format!("{text}/nova/aqui")).unwrap();
        assert!(new.is_dir() && fs::read_dir(&new).unwrap().next().is_none());
        let file = dir.join("baixar.json");
        let mut prefs = Prefs::new(file.clone(), "/padrao".into());
        assert_eq!(
            (prefs.folder.to_str(), prefs.files),
            (Some("/padrao"), Files::Ask)
        );
        (prefs.folder, prefs.files) = (new.clone(), Files::Fdm);
        prefs.save().unwrap();
        let prefs = Prefs::new(file.clone(), "/padrao".into());
        assert_eq!((prefs.folder, prefs.files), (new.clone(), Files::Fdm));
        fs::remove_dir(new).unwrap();
        assert_eq!(
            Prefs::new(file, "/padrao".into()).folder,
            Path::new("/padrao")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sizes() {
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1_540), "1,5 KB");
        assert_eq!(size(250_000_000), "250 MB");
        assert_eq!(size(4_200_000_000), "4,2 GB");
    }
}
