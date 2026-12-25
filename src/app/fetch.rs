//! Tecla `y` e links de arquivos: com que programa baixar e em que pasta.

use super::{App, Edit, Kind};
use crate::{
    downloads::{self, Files, Prefs, State, free_path, size},
    engine::{self, PendingFile, Request},
    fdm,
    store::{Entry, is_web},
    video::{self, Fail, Quality, Video},
    vpn,
};
use std::time::{Duration, Instant};

const PROBE_LIMIT: Duration = Duration::from_secs(60);
/// Abaixo disto, várias conexões não fazem diferença.
const LARGE: i64 = 20_000_000;

pub enum Target {
    Page {
        url: String,
        found: Result<Video, Fail>,
        /// O usuário escolheu usar o login dele neste site.
        logged: bool,
    },
    File(PendingFile),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    Video(Quality),
    Login,
    Fdm,
    Nitty,
    /// Item que só explica por que não serve.
    Unavailable,
    Folder,
    Files,
}

struct Item {
    action: Action,
    title: String,
    note: String,
    recommended: bool,
}

pub struct Menu {
    target: Target,
    actions: Vec<Action>,
}

impl Menu {
    pub fn label(&self) -> String {
        let short = |s: &str| {
            let mut out: String = s.chars().filter(|c| !c.is_control()).take(40).collect();
            if s.chars().count() > 40 {
                out.push('…');
            }
            out
        };
        match &self.target {
            Target::File(f) => format!(" baixar {} com? (setas e Enter) ", short(&f.name)),
            Target::Page { found, .. } => match found {
                Ok(v) => format!(" baixar {} com? (setas e Enter) ", short(&v.title)),
                Err(Fail::NoVideo) => " nenhum vídeo nesta página ".into(),
                Err(Fail::Login) => " o site só libera o vídeo com login ".into(),
                Err(Fail::Other(e)) => format!(" {e} "),
            },
        }
    }
}

struct Context<'a> {
    fdm: bool,
    vpn: bool,
    prefs: &'a Prefs,
}

fn items(target: &Target, c: &Context) -> Vec<Item> {
    let item = |action, title: &str, note: &str| Item {
        action,
        title: title.into(),
        note: note.into(),
        recommended: false,
    };
    let best = |mut i: Item| {
        i.recommended = true;
        i.note = format!("recomendado: {}", i.note);
        i
    };
    const FDM: &str = "Free Download Manager";
    let mut list = vec![];
    match target {
        Target::Page { found: Ok(v), .. } => {
            let title = match v.height {
                0 => "Vídeo, melhor qualidade".into(),
                h => format!("Vídeo, melhor qualidade ({h}p)"),
            };
            let video = Action::Video(Quality::Best);
            match &v.file {
                Some(_) if c.fdm && !c.vpn => {
                    let note = "acelera arquivo único";
                    list.push(best(item(Action::Fdm, FDM, note)));
                    list.push(item(video, &title, "yt-dlp"));
                }
                Some(_) if c.fdm => {
                    list.push(best(item(video, &title, "yt-dlp, pela VPN")));
                    list.push(item(Action::Fdm, FDM, "fora da VPN: mostra seu IP"));
                }
                Some(_) => list.push(best(item(video, &title, "yt-dlp"))),
                None => {
                    let note = "yt-dlp junta os pedaços";
                    list.push(best(item(video, &title, note)));
                }
            }
            for height in [1080, 720] {
                if v.height > height {
                    let quality = Quality::UpTo(height as u32);
                    let title = format!("Vídeo até {height}p");
                    list.push(item(Action::Video(quality), &title, "yt-dlp, MP4"));
                }
            }
            let audio = Action::Video(Quality::Audio);
            list.push(item(audio, "Só o áudio", "yt-dlp, M4A"));
            if v.file.is_none() && c.fdm {
                let note = "não serve aqui: vídeo em pedaços";
                list.push(item(Action::Unavailable, FDM, note));
            }
        }
        Target::Page {
            found: Err(Fail::Login),
            logged: false,
            ..
        } => {
            let note = "entrega ao yt-dlp seus cookies do site";
            list.push(item(Action::Login, "Tentar com meu login", note));
        }
        Target::Page { .. } => {}
        Target::File(f) => {
            let length = match f.total {
                n if n > 0 => size(n),
                _ => "tamanho desconhecido".into(),
            };
            let nitty = |note: &str| item(Action::Nitty, "Nitty", note);
            if c.vpn {
                list.push(best(nitty("vai pela VPN")));
                list.push(item(Action::Fdm, FDM, "fora da VPN: mostra seu IP"));
            } else if (1..LARGE).contains(&f.total) {
                list.push(best(nitty(&format!("arquivo pequeno, {length}"))));
                list.push(item(Action::Fdm, FDM, "várias conexões"));
            } else {
                let note = format!("várias conexões, {length}");
                list.push(best(item(Action::Fdm, FDM, &note)));
                list.push(nitty("para arquivos que exigem login"));
            }
        }
    }
    let folder = downloads::short_path(&c.prefs.folder);
    let title = format!("Pasta: {folder}");
    list.push(item(Action::Folder, &title, "mudar (o FDM usa a dele)"));
    if c.fdm {
        let title = format!("Ao clicar em arquivos: {}", c.prefs.files.name());
        let note = format!("mudar para: {}", c.prefs.files.next().name());
        list.push(item(Action::Files, &title, &note));
    }
    list
}

impl App {
    /// `y`: procura o vídeo da página e pergunta como baixar.
    pub(super) fn find_video(&mut self) {
        let url = self.shared.page().url;
        if !is_web(&url) {
            self.notify("abra a página de um vídeo primeiro");
            return;
        }
        self.probe(url, false);
    }

    fn probe(&mut self, url: String, logged: bool) {
        if self.probing.is_some_and(|t| t.elapsed() < PROBE_LIMIT) {
            self.notify("ainda procurando o vídeo...");
            return;
        }
        self.probing = Some(Instant::now());
        self.notify("procurando o vídeo da página...");
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let cookies = logged.then(|| engine::cookies_for(&url));
            let found = video::probe(&url, cookies.as_deref());
            shared.request(Request::Video { url, found, logged });
        });
    }

    pub(super) fn video_found(&mut self, url: String, found: Result<Video, Fail>, logged: bool) {
        self.probing = None;
        if self.shared.page().url != url || self.edit.is_some() {
            return; // o usuário já foi fazer outra coisa
        }
        if matches!(found, Err(Fail::Login)) && logged {
            self.notify("nem com o seu login: entre na sua conta neste site e tente de novo");
            return;
        }
        self.notice = None;
        self.open_menu(Target::Page { url, found, logged });
    }

    /// Arquivos clicados esperam aqui se o usuário estiver digitando.
    pub fn poll_files(&mut self) {
        while self.edit.is_none()
            && let Some(file) = self.files.pop_front()
        {
            let vpn = self.vpn.state() != vpn::State::Off;
            let possible = fdm::is_installed() && is_web(&file.url);
            match self.prefs.files {
                Files::Ask if possible => self.open_menu(Target::File(file)),
                Files::Fdm if possible && !vpn => self.file_to_fdm(file),
                _ => self.keep_file(file),
            }
        }
    }

    fn open_menu(&mut self, target: Target) {
        let context = Context {
            fdm: fdm::is_installed(),
            vpn: self.vpn.state() != vpn::State::Off,
            prefs: &self.prefs,
        };
        let items = items(&target, &context);
        self.edit = Some(Edit {
            picked: Some(0),
            kind: Kind::Download(Box::new(Menu {
                target,
                actions: items.iter().map(|i| i.action).collect(),
            })),
            suggestions: items
                .into_iter()
                .map(|i| Entry {
                    title: i.title,
                    url: i.note,
                    bookmark: i.recommended,
                })
                .collect(),
            ..Default::default()
        });
    }

    pub(super) fn menu_chosen(&mut self, menu: Menu, index: usize) {
        let Some(action) = menu.actions.get(index).copied() else {
            return;
        };
        match (action, menu.target) {
            (Action::Folder, target) => {
                let mut edit = Edit::default();
                edit.insert(&downloads::short_path(&self.prefs.folder));
                edit.kind = Kind::Folder(Box::new(target));
                self.edit = Some(edit);
                self.suggest();
            }
            (Action::Files, target) => {
                self.prefs.files = self.prefs.files.next();
                self.save_prefs();
                self.open_menu(target);
            }
            (Action::Unavailable, target) => {
                self.open_menu(target);
                self.notify("use o yt-dlp neste vídeo");
            }
            (Action::Login, Target::Page { url, .. }) => self.probe(url, true),
            (Action::Fdm, Target::File(file)) => self.file_to_fdm(file),
            (_, Target::File(file)) => self.keep_file(file),
            (
                Action::Fdm,
                Target::Page {
                    url,
                    found:
                        Ok(Video {
                            file: Some((file, name)),
                            ..
                        }),
                    ..
                },
            ) => self.send_to_fdm(file, url, name),
            (Action::Video(quality), Target::Page { url, found, logged }) => {
                let Ok(video) = found else { return };
                if video.live {
                    self.notify("transmissão ao vivo: tente depois que terminar");
                    return;
                }
                let (shared, folder) = (self.shared.clone(), self.prefs.folder.clone());
                std::thread::spawn(move || {
                    let cookies = logged.then(|| engine::cookies_for(&url));
                    video::start(shared, url, &video.title, quality, folder, cookies);
                });
                self.notify("baixando; D mostra o andamento");
            }
            _ => {}
        }
    }

    pub(super) fn folder_chosen(&mut self, target: Target, text: &str) {
        match downloads::usable_folder(text) {
            Ok(folder) => {
                self.prefs.folder = folder;
                self.open_menu(target);
                self.save_prefs();
            }
            Err(e) => {
                let mut edit = Edit::default();
                edit.insert(text);
                edit.kind = Kind::Folder(Box::new(target));
                self.edit = Some(edit);
                self.notify(e);
            }
        }
    }

    fn save_prefs(&mut self) {
        if let Err(e) = self.prefs.save() {
            self.notify(format!("a escolha não foi salva: {e}"));
        }
    }

    /// Baixa pelo próprio Nitty.
    fn keep_file(&mut self, mut file: PendingFile) {
        let path = {
            let mut list = self.shared.downloads.lock().unwrap();
            let path = free_path(&self.prefs.folder, &file.name, &list);
            if let Some(d) = list.iter_mut().find(|d| d.id == file.id) {
                d.path = path.clone();
                d.state = State::Running;
            }
            path
        };
        file.accept(&path);
    }

    fn file_to_fdm(&mut self, file: PendingFile) {
        let (url, referrer, name) = (file.url.clone(), file.referrer.clone(), file.name.clone());
        drop(file); // cancela aqui; o FDM começa do zero
        self.send_to_fdm(url, referrer, name);
    }

    fn send_to_fdm(&mut self, url: String, referrer: String, name: String) {
        self.notify("enviando ao FDM...");
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let sent = fdm::send(&url, &referrer, &name);
            shared.request(Request::Notice(match sent {
                Ok(()) => "enviado: continue na janela do FDM".into(),
                Err(e) => e,
            }));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn first(target: &Target, fdm: bool, vpn: bool) -> (Action, usize) {
        let prefs = Prefs::new("/x/baixar.json".into(), "/x".into());
        let prefs = &prefs;
        let list = items(target, &Context { fdm, vpn, prefs });
        assert_eq!(
            list.iter().filter(|i| i.recommended).count(),
            list[0].recommended as usize
        );
        (list[0].action, list.len())
    }

    #[test]
    fn recommendations() {
        let page = |file: bool, height| Target::Page {
            url: "https://x.test/".into(),
            logged: false,
            found: Ok(Video {
                title: "t".into(),
                height,
                live: false,
                file: file.then(|| ("https://x.test/a.mp4".into(), "a.mp4".into())),
            }),
        };
        let best = Action::Video(Quality::Best);
        // Pedaços: sempre yt-dlp. Arquivo único: FDM, se houver e sem VPN.
        assert_eq!(first(&page(false, 2160), true, false), (best, 7));
        assert_eq!(first(&page(true, 720), true, false).0, Action::Fdm);
        assert_eq!(first(&page(true, 720), true, true).0, best);
        assert_eq!(first(&page(true, 720), false, false), (best, 3));
        let login = Target::Page {
            url: String::new(),
            logged: false,
            found: Err(Fail::Login),
        };
        assert_eq!(first(&login, true, false).0, Action::Login);
    }
}
