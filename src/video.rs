//! Vídeos pelo `yt-dlp`: descobre o que há na página e baixa.

use crate::{
    downloads::{Control, Download, State},
    engine::{Request, Shared},
    term::{WAKE_REDRAW, wake},
    vpn,
};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

pub struct Video {
    pub title: String,
    /// Maior altura disponível; zero quando não se sabe.
    pub height: u64,
    pub live: bool,
    /// Vídeo em arquivo único, com imagem e som: (endereço, nome).
    pub file: Option<(String, String)>,
}

#[derive(Debug, PartialEq)]
pub enum Fail {
    NoVideo,
    /// O site só entrega a quem está conectado.
    Login,
    Other(String),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Quality {
    Best,
    UpTo(u32),
    Audio,
}

impl Quality {
    fn args(self) -> Vec<String> {
        let args = |list: &[&str]| list.iter().map(ToString::to_string).collect();
        match self {
            Self::Best => args(&["-f", "bv*+ba/b"]),
            // H.264 e AAC em MP4 tocam em qualquer aparelho.
            Self::UpTo(height) => args(&[
                "-f",
                "bv*+ba/b",
                "-S",
                &format!("res:{height},vcodec:h264,acodec:aac"),
                "--merge-output-format",
                "mp4/mkv",
            ]),
            Self::Audio => args(&["-f", "ba[ext=m4a]/ba/b", "-x", "--audio-format", "m4a"]),
        }
    }
}

/// O endereço entra pela entrada padrão: não aparece na lista de processos nem
/// pode ser confundido com uma opção.
fn command(cookies: Option<&CookieFile>) -> Command {
    let mut c = Command::new("yt-dlp");
    c.args(["--ignore-config", "--no-playlist", "--playlist-items", "1"])
        .args(["--socket-timeout", "20", "--batch-file", "-"]);
    if let Some(file) = cookies {
        c.arg("--cookies").arg(&file.0);
    }
    if let Some(proxy) = vpn::curl_proxy() {
        c.args(["--proxy", &proxy]);
        // O ffmpeg não entende esse proxy e sairia por fora da VPN: um
        // endereço morto o faz falhar.
        for name in ["http_proxy", "https_proxy", "all_proxy"] {
            c.env(name, "http://127.0.0.1:9");
        }
    }
    c.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Grupo próprio, para cancelar junto com o ffmpeg.
        .process_group(0);
    // SAFETY: prctl é uma chamada de sistema simples, permitida após fork.
    unsafe {
        c.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    c
}

fn spawn(mut command: Command, url: &str) -> Result<Child, String> {
    let mut child = command.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "falta instalar: sudo pacman -S yt-dlp".into(),
        _ => format!("yt-dlp: {e}"),
    })?;
    let _ = writeln!(child.stdin.take().unwrap(), "{url}");
    Ok(child)
}

/// Demora alguns segundos: chamar fora do laço principal.
pub fn probe(url: &str, cookies: Option<&str>) -> Result<Video, Fail> {
    let file = cookies.map(CookieFile::new).transpose();
    let file = file.map_err(|e| Fail::Other(format!("cookies: {e}")))?;
    let mut command = command(file.as_ref());
    command.args(["--dump-single-json", "--no-warnings"]);
    let child = spawn(command, url).map_err(Fail::Other)?;
    let out = child
        .wait_with_output()
        .map_err(|e| Fail::Other(e.to_string()))?;
    match serde_json::from_slice::<Value>(&out.stdout) {
        Ok(info) if info.is_object() => parse(&info, cookies.is_some()).ok_or(Fail::NoVideo),
        _ => Err(explain(&String::from_utf8_lossy(&out.stderr))),
    }
}

fn parse(info: &Value, logged: bool) -> Option<Video> {
    let info = if info["_type"] == "playlist" {
        info["entries"].get(0)?
    } else {
        info
    };
    let formats = info["formats"].as_array();
    let height = formats
        .into_iter()
        .flatten()
        .chain([info])
        .filter_map(|f| f["height"].as_u64())
        .max()
        .unwrap_or(0);
    let title = info["title"].as_str().unwrap_or("vídeo").to_owned();
    let live = info["is_live"] == true;
    let whole = info["requested_formats"].is_null()
        && matches!(info["protocol"].as_str(), Some("http" | "https"));
    let file = info["url"]
        .as_str()
        // Com login, só o yt-dlp recebeu os cookies.
        .filter(|_| whole && !live && !logged)
        .map(|url| {
            let extension = info["ext"].as_str().unwrap_or("mp4");
            (url.to_owned(), format!("{title}.{extension}"))
        });
    Some(Video {
        title,
        height,
        live,
        file,
    })
}

fn explain(stderr: &str) -> Fail {
    let Some(error) = stderr.lines().rfind(|l| l.starts_with("ERROR:")) else {
        return Fail::Other("o yt-dlp não respondeu".into());
    };
    let lower = error.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if has(&["unsupported url", "no video", "no media found"]) {
        Fail::NoVideo
    } else if has(&["drm"]) {
        Fail::Other("vídeo protegido contra cópia".into())
    } else if has(&["--cookies", "sign in", "log in", "logged-in", "login"]) {
        Fail::Login
    } else {
        let text = error.trim_start_matches("ERROR:").trim();
        Fail::Other(text.chars().take(140).collect())
    }
}

/// Começa a baixar; aparece na lista de downloads.
pub fn start(
    shared: Arc<Shared>,
    url: String,
    title: &str,
    quality: Quality,
    folder: PathBuf,
    cookies: Option<String>,
) {
    // Longe da numeração do Chromium.
    static NEXT: AtomicU32 = AtomicU32::new(1 << 31);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = title.replace('/', "-");
    let mut entry = Download::new(id, folder.join(name));
    entry.state = State::Running;
    shared.downloads.lock().unwrap().push(entry);
    // A thread dura enquanto o yt-dlp: ele morre com ela.
    std::thread::spawn(move || {
        let work = folder.join(format!(".nitty-{}-{id}", std::process::id()));
        let result = run(&shared, id, &url, quality, &folder, &work, cookies);
        let _ = fs::remove_dir_all(&work);
        let mut list = shared.downloads.lock().unwrap();
        let Some(d) = list.iter_mut().find(|d| d.id == id) else {
            return;
        };
        d.control = None;
        let notice = match result {
            _ if d.state == State::Canceled => format!("download cancelado: {}", d.name()),
            Ok(path) => {
                d.received = path.metadata().map_or(0, |m| m.len() as i64);
                d.path = path;
                d.state = State::Done;
                format!("baixado: {}", d.name())
            }
            Err(e) => {
                d.state = State::Failed;
                format!("download falhou: {e}")
            }
        };
        drop(list);
        shared.request(Request::Notice(notice));
    });
}

fn run(
    shared: &Shared,
    id: u32,
    url: &str,
    quality: Quality,
    folder: &Path,
    work: &Path,
    cookies: Option<String>,
) -> Result<PathBuf, String> {
    let file = cookies.as_deref().map(CookieFile::new).transpose();
    let file = file.map_err(|e| format!("cookies: {e}"))?;
    let paths = |kind: &str, path: &Path| format!("{kind}:{}", path.display());
    let mut command = command(file.as_ref());
    command
        .args(quality.args())
        .args(["-N", "8", "--newline", "--progress"])
        .args(["-P", &paths("home", folder), "-P", &paths("temp", work)])
        .args([
            "-o",
            "%(title).150B%(height& {}p|)s [%(id)s].%(ext)s",
            "--progress-template",
            "download:NITTY %(progress.downloaded_bytes)s \
             %(progress.total_bytes,progress.total_bytes_estimate)s %(progress.speed)s",
            "--print",
            "after_move:ARQUIVO %(filepath)s",
        ]);
    let mut child = spawn(command, url)?;
    let pid = child.id() as i32;
    let set = |f: &mut dyn FnMut(&mut Download)| {
        let mut list = shared.downloads.lock().unwrap();
        if let Some(d) = list.iter_mut().find(|d| d.id == id) {
            f(d);
        }
        drop(list);
        wake(WAKE_REDRAW);
    };
    set(&mut |d| d.control = Some(Control::Process(pid)));

    let mut errors = child.stderr.take().unwrap();
    let errors = std::thread::spawn(move || {
        let mut text = vec![];
        let _ = errors.read_to_end(&mut text);
        String::from_utf8_lossy(&text).into_owned()
    });
    let mut path = None;
    for line in BufReader::new(child.stdout.take().unwrap()).split(b'\n') {
        let Ok(line) = line else { break };
        let line = String::from_utf8_lossy(&line);
        if let Some(done) = line.strip_prefix("ARQUIVO ") {
            path = Some(PathBuf::from(done.trim_end()));
        } else if let Some([received, total, speed]) = progress(&line) {
            set(&mut |d| (d.received, d.total, d.speed) = (received, total, speed));
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let errors = errors.join().unwrap_or_default();
    match path {
        Some(path) if status.success() => Ok(path),
        _ => Err(match explain(&errors) {
            Fail::NoVideo => "nenhum vídeo encontrado".into(),
            Fail::Login => "o site exige login".into(),
            Fail::Other(text) => text,
        }),
    }
}

/// Valores desconhecidos chegam como `NA`.
fn progress(line: &str) -> Option<[i64; 3]> {
    let mut parts = line.strip_prefix("NITTY ")?.split_whitespace();
    let mut next = || {
        let value = parts.next()?.parse::<f64>();
        Some(value.map_or(0, |n| n as i64))
    };
    Some([next()?, next()?, next()?])
}

/// Cookies em um arquivo só do usuário, apagado logo após o uso.
struct CookieFile(PathBuf);

impl CookieFile {
    fn new(cookies: &str) -> std::io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, Into::into);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("nitty-{}-{n}", std::process::id()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        let guard = Self(path);
        file.write_all(b"# Netscape HTTP Cookie File\n")?;
        file.write_all(cookies.as_bytes())?;
        Ok(guard)
    }
}

impl Drop for CookieFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tells_single_files_from_pieces() {
        let single = json!({"title": "A", "protocol": "https", "url": "https://x.test/a", "ext": "avi",
                            "formats": [{"height": 360}, {"height": 720}]});
        let v = parse(&single, false).unwrap();
        assert_eq!((v.height, v.live), (720, false));
        assert_eq!(v.file, Some(("https://x.test/a".into(), "A.avi".into())));
        assert_eq!(parse(&single, true).unwrap().file, None);
        let pieces = json!({"title": "B", "requested_formats": [{}, {}], "height": 1080});
        let list = json!({"_type": "playlist", "entries": [pieces]});
        let v = parse(&list, false).unwrap();
        assert_eq!((v.height, v.file), (1080, None));
        let hls = json!({"protocol": "m3u8_native", "url": "https://x.test/a"});
        assert_eq!(parse(&hls, false).unwrap().file, None);
        assert!(parse(&json!({"_type": "playlist", "entries": []}), false).is_none());
    }

    #[test]
    fn errors_and_progress() {
        let e = |s: &str| explain(&format!("WARNING: x\nERROR: {s}\n"));
        assert_eq!(e("Unsupported URL: https://x.test"), Fail::NoVideo);
        assert_eq!(
            e("[youtube] a: Sign in to confirm. Use --cookies"),
            Fail::Login
        );
        assert!(matches!(e("This video is DRM protected"), Fail::Other(t) if t.contains("cópia")));
        assert_eq!(progress("NITTY 1024 2048.5 NA"), Some([1024, 2048, 0]));
        assert_eq!(progress("[download] x"), None);
    }

    #[test]
    fn cookie_file_is_private_and_temporary() {
        use std::os::unix::fs::PermissionsExt;
        let file = CookieFile::new("a.test\tFALSE\t/\tTRUE\t0\tn\tv\n").unwrap();
        let path = file.0.clone();
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        drop(file);
        assert!(!path.exists());
    }
}
