//! Estado da interface e teclado. Três situações:
//! - normal: letras são comandos;
//! - campo de texto em foco ou modo `i`: letras vão para a página;
//! - barra de endereço ou dicas abertas: letras vão para elas.

use crate::{
    block,
    downloads::State,
    engine::{self, Mouse, Request, Shared, Target},
    input::{ALT, CTRL, Event, KeyKind, SHIFT},
    power::Power,
    store::{Entry, Store},
    term::{BAR_ROWS, Size},
    ui,
    url::{HOME, to_url},
    vault::{Login, Vault, secure_origin},
};
use cef::{ImplBrowser, ImplBrowserHost, ImplDownloadItemCallback, MouseEvent, Range};
use std::{
    collections::HashSet,
    io,
    sync::Arc,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const SUGGESTIONS: usize = 10;

mod vk {
    pub const BACKSPACE: i32 = 0x08;
    pub const TAB: i32 = 0x09;
    pub const ENTER: i32 = 0x0D;
    pub const ESC: i32 = 0x1B;
    pub const END: i32 = 0x23;
    pub const HOME: i32 = 0x24;
    pub const LEFT: i32 = 0x25;
    pub const UP: i32 = 0x26;
    pub const RIGHT: i32 = 0x27;
    pub const DOWN: i32 = 0x28;
    pub const DELETE: i32 = 0x2E;
    pub const F5: i32 = 0x74;
    pub const fn key(c: u8) -> i32 {
        c as i32
    }
}

/// O que fazer com o cofre depois de aberto.
pub enum After {
    Fill,
    Save(Login),
}

/// Para que serve a linha de digitação.
#[derive(Default)]
pub enum Kind {
    #[default]
    Address,
    Unlock(After),
    Create(After),
    Confirm(Zeroizing<String>, After),
    /// Escolher entre várias contas do mesmo site.
    Account(Vec<Login>),
}

#[derive(Default)]
pub struct Edit {
    pub kind: Kind,
    pub text: Zeroizing<Vec<char>>,
    pub cursor: usize,
    pub new_tab: bool,
    pub suggestions: Vec<Entry>,
    pub picked: Option<usize>,
}

impl Edit {
    pub fn label(&self) -> &'static str {
        match self.kind {
            Kind::Address if self.new_tab => " nova aba: ",
            Kind::Address => " abrir: ",
            Kind::Unlock(_) => " senha mestra: ",
            Kind::Create(_) => " crie uma senha mestra (8 ou mais): ",
            Kind::Confirm(..) => " repita a senha mestra: ",
            Kind::Account(_) => " qual conta? (setas e Enter) ",
        }
    }

    pub fn is_secret(&self) -> bool {
        matches!(
            self.kind,
            Kind::Unlock(_) | Kind::Create(_) | Kind::Confirm(..)
        )
    }

    fn insert(&mut self, text: &str) {
        for c in text.chars().filter(|c| !c.is_control()) {
            self.text.insert(self.cursor, c);
            self.cursor += 1;
        }
    }

    fn delete_word(&mut self) {
        let end = self.cursor;
        while self.cursor > 0 && self.text[self.cursor - 1] == ' ' {
            self.cursor -= 1;
        }
        while self.cursor > 0 && self.text[self.cursor - 1] != ' ' {
            self.cursor -= 1;
        }
        self.text.drain(self.cursor..end);
    }

    fn value(&self) -> String {
        self.text.iter().collect()
    }
}

pub struct Hints {
    labels: Vec<(String, Target)>,
    typed: String,
    new_tab: bool,
}

impl Hints {
    fn new(targets: Vec<Target>, new_tab: bool) -> Self {
        Self {
            labels: labels(targets.len()).into_iter().zip(targets).collect(),
            typed: String::new(),
            new_tab,
        }
    }

    pub fn visible(&self) -> impl Iterator<Item = (&str, Target)> {
        self.labels
            .iter()
            .filter_map(|(l, t)| Some((l.strip_prefix(&self.typed)?, *t)))
    }
}

/// Rótulos do mesmo tamanho, com as teclas mais fáceis primeiro.
fn labels(count: usize) -> Vec<String> {
    const KEYS: &[u8] = b"fjdkslaghrueiwovnc";
    let mut len = 1;
    while KEYS.len().pow(len) < count {
        len += 1;
    }
    (0..count)
        .map(|mut n| {
            let mut label = vec![0; len as usize];
            for slot in label.iter_mut().rev() {
                *slot = KEYS[n % KEYS.len()];
                n /= KEYS.len();
            }
            String::from_utf8(label).unwrap()
        })
        .collect()
}

pub struct App {
    pub shared: Arc<Shared>,
    pub size: Size,
    pub mouse: Mouse,
    store: Store,
    edit: Option<Edit>,
    hints: Option<Hints>,
    /// Dicas pedidas ao motor; guarda se são para nova aba.
    waiting_hints: Option<bool>,
    help: bool,
    passthrough: bool,
    pending_g: bool,
    /// Teclas entregues à página, para entregar também a soltura.
    held: HashSet<i32>,
    notice: Option<(Instant, String)>,
    bookmark: (String, bool),
    vault: Vault,
    power: Power,
    show_downloads: bool,
    /// Já avisou que sair interrompe downloads.
    quit_warned: Option<Instant>,
    drawn: (String, String),
    fps: (Instant, u64, u64),
}

impl App {
    pub fn new(shared: Arc<Shared>, size: Size, store: Store, vault: Vault, power: Power) -> Self {
        Self {
            shared,
            size,
            store,
            mouse: Mouse::default(),
            edit: None,
            hints: None,
            waiting_hints: None,
            help: false,
            passthrough: false,
            pending_g: false,
            held: HashSet::new(),
            notice: None,
            bookmark: Default::default(),
            vault,
            power,
            show_downloads: false,
            quit_warned: None,
            drawn: Default::default(),
            fps: (Instant::now(), 0, 0),
        }
    }

    pub fn resized(&mut self, size: Size) -> io::Result<()> {
        self.size = size;
        self.hints = None;
        self.drawn = Default::default();
        *self.shared.size.lock().unwrap() = size.page();
        self.shared.screen.lock().unwrap().resized()?;
        self.shared.resized();
        Ok(())
    }

    fn notify(&mut self, text: impl Into<String>) {
        self.notice = Some((Instant::now(), text.into()));
    }

    /// Pedidos vindos do motor.
    /// Acompanha a tomada: menos quadros na bateria.
    pub fn poll_power(&mut self) {
        if self.power.poll() {
            self.shared.set_fps(self.power.fps());
            self.notify(if self.power.is_eco() {
                "na bateria: modo econômico"
            } else {
                "na tomada: modo desempenho"
            });
        }
    }

    pub fn requests(&mut self) {
        let requests = std::mem::take(&mut *self.shared.requests.lock().unwrap());
        for request in requests {
            match request {
                Request::OpenTab(url) => self.open_tab(&url, true),
                Request::Visited { url, title } => {
                    if let Err(e) = self.store.visit(&url, &title) {
                        eprintln!("histórico: {e}");
                    }
                }
                Request::Notice(text) => self.notify(text),
                Request::LoginRead { tab, login } => {
                    let page = self.shared.page();
                    match (secure_origin(&page.url), login) {
                        (Some(origin), Some((user, password))) if tab == self.shared.active() => {
                            self.with_vault(After::Save(Login {
                                origin,
                                user,
                                password,
                            }));
                        }
                        _ => self.notify("nenhuma senha digitada nesta página"),
                    }
                }
                Request::LoginFilled(fields) => match fields {
                    Some((_, true)) => self.notify("login preenchido"),
                    Some((true, false)) => self.notify("usuário preenchido"),
                    _ => self.notify("não encontrei um formulário de login visível"),
                },
                Request::Hints { tab, targets } => {
                    if let Some(new_tab) = self.waiting_hints.take()
                        && tab == self.shared.active()
                    {
                        if targets.is_empty() {
                            self.notify("nenhum link visível");
                        } else {
                            self.hints = Some(Hints::new(targets, new_tab));
                        }
                    }
                }
            }
        }
    }

    fn save_login(&mut self) {
        match secure_origin(&self.shared.page().url) {
            Some(origin) => self.shared.read_login(&origin),
            None => self.notify("senhas só em sites https"),
        }
    }

    /// Abre (ou cria) o cofre, pedindo a senha mestra se preciso, e segue.
    fn with_vault(&mut self, after: After) {
        if self.vault.is_open() {
            self.vault_ready(after);
            return;
        }
        let kind = match after {
            after if self.vault.exists() => Kind::Unlock(after),
            After::Fill => {
                self.notify("cofre vazio: salve um login com P ou use --importar-senhas");
                return;
            }
            after => Kind::Create(after),
        };
        self.edit = Some(Edit {
            kind,
            ..Default::default()
        });
    }

    fn vault_ready(&mut self, after: After) {
        match after {
            After::Save(login) => {
                let text = format!("{} em {}", login.user, login.origin);
                match self.vault.put(vec![login]) {
                    Ok(0) => self.notify(format!("já estava no cofre: {text}")),
                    Ok(_) => self.notify(format!("senha salva: {text}")),
                    Err(e) => self.notify(e),
                }
            }
            After::Fill => {
                let Some(origin) = secure_origin(&self.shared.page().url) else {
                    self.notify("senhas só em sites https");
                    return;
                };
                let mut logins = match self.vault.find(&origin) {
                    Ok(logins) => logins,
                    Err(e) => return self.notify(e),
                };
                match logins.len() {
                    0 => self.notify(format!("nenhuma senha salva para {origin}")),
                    1 => self.shared.fill_login(&logins.remove(0)),
                    _ => {
                        self.edit = Some(Edit {
                            suggestions: logins
                                .iter()
                                .map(|l| Entry {
                                    url: l.origin.clone(),
                                    title: l.user.clone(),
                                    bookmark: false,
                                })
                                .collect(),
                            picked: Some(0),
                            kind: Kind::Account(logins),
                            ..Default::default()
                        });
                    }
                }
            }
        }
    }

    /// Enter ou clique numa linha de digitação.
    fn submit(&mut self, mut edit: Edit) {
        let text = Zeroizing::new(edit.value());
        match std::mem::take(&mut edit.kind) {
            Kind::Address => {
                let url = match edit.picked {
                    Some(i) => edit.suggestions[i].url.clone(),
                    None => to_url(&text),
                };
                self.go(&url, edit.new_tab);
            }
            Kind::Account(logins) => {
                if let Some(login) = edit.picked.and_then(|i| logins.get(i)) {
                    self.shared.fill_login(login);
                }
            }
            Kind::Unlock(after) => match self.vault.unlock(&text) {
                Ok(()) => self.vault_ready(after),
                Err(e) => self.notify(e),
            },
            Kind::Create(after) if text.chars().count() < crate::vault::MIN_MASTER => {
                self.notify("a senha mestra precisa de 8 caracteres ou mais");
                drop(after);
            }
            Kind::Create(after) => {
                self.edit = Some(Edit {
                    kind: Kind::Confirm(text, after),
                    ..Default::default()
                });
            }
            Kind::Confirm(first, after) => {
                if *first != *text {
                    self.notify("as senhas mestras não são iguais; nada foi salvo");
                    return;
                }
                match self.vault.create(&text) {
                    Ok(()) => self.vault_ready(after),
                    Err(e) => self.notify(e),
                }
            }
        }
    }

    fn toggle_ads(&mut self) {
        let url = self.shared.page().url;
        let host = block::host(&url).to_owned();
        if host.is_empty() {
            return;
        }
        let allow = !self.shared.blocker.is_allowed(&url);
        self.shared.blocker.set_allowed(&url, allow);
        if let Err(e) = self.store.set_ads_allowed(&host, allow) {
            eprintln!("bloqueio: {e}");
        }
        self.notify(if allow {
            format!("bloqueio desligado em {host}")
        } else {
            format!("bloqueio ligado em {host}")
        });
        // Sem cache: o que já foi baixado não passaria pelo bloqueio.
        self.browser(|b| b.reload_ignore_cache());
    }

    /// Com downloads em andamento, sair exige repetir o comando.
    fn confirm_quit(&mut self) -> bool {
        let running = {
            let list = self.shared.downloads.lock().unwrap();
            list.iter().any(|d| d.state == State::Running)
        };
        let warned = self
            .quit_warned
            .is_some_and(|t| t.elapsed() < Duration::from_secs(5));
        if running && !warned {
            self.quit_warned = Some(Instant::now());
            self.notify("download em andamento; Ctrl+Q de novo sai");
            return false;
        }
        true
    }

    fn cancel_download(&self, index: usize) {
        let control = {
            let list = self.shared.downloads.lock().unwrap();
            list.iter().rev().nth(index).and_then(|d| d.control.clone())
        };
        if let Some(control) = control {
            control.cancel();
        }
    }

    fn open_tab(&mut self, url: &str, background: bool) {
        if let Err(e) = self.shared.open(url, background) {
            self.notify(e);
        }
    }

    /// Trata um evento; devolve `true` para sair.
    pub fn event(&mut self, event: Event) -> io::Result<bool> {
        match event {
            Event::Graphics { id, message } => {
                self.shared.screen.lock().unwrap().ack(id, &message)?
            }
            Event::Paste(text) => self.paste(&text),
            Event::Mouse {
                button,
                x,
                y,
                mods,
                motion,
                release,
            } => self.mouse_event(button, x, y, mods, motion, release),
            Event::Key {
                vk,
                mods,
                kind: KeyKind::Release,
                ..
            } => {
                if self.held.remove(&vk)
                    && let Some(host) = self.shared.host()
                {
                    engine::send_key(&host, vk, mods, KeyKind::Release, "");
                }
            }
            Event::Key {
                vk,
                mods,
                kind,
                text,
                ..
            } => return Ok(self.key(vk, mods & (SHIFT | ALT | CTRL), kind, &text)),
        }
        Ok(false)
    }

    fn paste(&mut self, text: &str) {
        if let Some(edit) = &mut self.edit {
            edit.insert(text);
            self.suggest();
        } else if let Some(host) = self.shared.host() {
            let at_cursor = Range {
                from: u32::MAX,
                to: u32::MAX,
            };
            host.ime_commit_text(Some(&text.into()), Some(&at_cursor), 0);
        }
    }

    fn mouse_event(&mut self, button: u32, x: i32, y: i32, mods: u32, motion: bool, up: bool) {
        let row = y.max(0) as u32 / self.size.cell_h;
        if !motion && !up {
            self.hints = None;
            self.help = false;
            self.show_downloads = false;
        }
        if row < BAR_ROWS && !motion && !up {
            self.click_bar(button, row, x.max(0) as u32 / self.size.cell_w);
            return;
        }
        if !motion && !up && self.edit.is_some() {
            let row = (row - BAR_ROWS) as usize;
            if let Some(mut edit) = self.edit.take()
                && button == 0
                && row < edit.suggestions.len()
            {
                edit.picked = Some(row);
                self.submit(edit);
            }
            return;
        }
        if let Some(host) = self.shared.host() {
            let y = y - (BAR_ROWS * self.size.cell_h) as i32;
            self.mouse.send(&host, button, (x, y), mods, motion, up);
        }
    }

    fn click_bar(&mut self, button: u32, row: u32, col: u32) {
        if row == 1 {
            if button == 0 && self.edit.is_none() {
                self.edit_address(false, true);
            }
            return;
        }
        let ids: Vec<u64> = self.tab_ids();
        let hit = ui::tab_spans(ids.len(), self.size.cols as usize)
            .iter()
            .position(|(a, b)| (*a..*b).contains(&(col as usize)));
        match (hit, button) {
            (Some(i), 0) => self.shared.select(ids[i]),
            (Some(i), 1) => self.shared.close(ids[i]),
            (None, 0) => self.edit_address(true, false),
            (_, 64) => self.move_tab(-1),
            (_, 65) => self.move_tab(1),
            _ => {}
        }
    }

    fn tab_ids(&self) -> Vec<u64> {
        let tabs = self.shared.tabs.lock().unwrap();
        tabs.iter().map(|t| t.id).collect()
    }

    fn move_tab(&mut self, step: isize) {
        let ids = self.tab_ids();
        let active = self.shared.active();
        if let Some(i) = ids.iter().position(|id| *id == active) {
            let next = (i as isize + step).rem_euclid(ids.len() as isize) as usize;
            self.shared.select(ids[next]);
        }
    }

    fn key(&mut self, key: i32, mods: u32, kind: KeyKind, text: &str) -> bool {
        const Q: i32 = vk::key(b'Q');
        const L: i32 = vk::key(b'L');
        const T: i32 = vk::key(b'T');
        const W: i32 = vk::key(b'W');
        const P: i32 = vk::key(b'P');
        if (key, mods) == (Q, CTRL) {
            return kind == KeyKind::Press && self.confirm_quit();
        }
        if self.edit.is_some() {
            self.edit_key(key, mods, text);
            return false;
        }
        match (key, mods) {
            (L, CTRL) => self.edit_address(false, true),
            (T, CTRL) => self.edit_address(true, false),
            (W, CTRL) => self.shared.close(self.shared.active()),
            (P, CTRL) => self.with_vault(After::Fill),
            (P, ALT) => self.save_login(),
            (vk::TAB, CTRL) => self.move_tab(1),
            (vk::LEFT, ALT) => self.browser(|b| b.go_back()),
            (vk::RIGHT, ALT) => self.browser(|b| b.go_forward()),
            (vk::F5, 0) => self.browser(|b| b.reload()),
            (n @ 0x31..=0x39, ALT) => {
                if let Some(id) = self.tab_ids().get((n - 0x31) as usize) {
                    self.shared.select(*id);
                }
            }
            _ if (key, mods) == (vk::TAB, CTRL | SHIFT) => self.move_tab(-1),
            _ if self.show_downloads && !text.is_empty()
                || self.show_downloads && key == vk::ESC =>
            {
                match text.parse::<usize>() {
                    Ok(n) if n > 0 => self.cancel_download(n - 1),
                    _ => self.show_downloads = false,
                }
            }
            _ if self.hints.is_some() => self.hint_key(key, text),
            _ if self.passthrough => {
                if key == vk::ESC {
                    self.passthrough = false;
                } else {
                    self.forward(key, mods, kind, text);
                }
            }
            _ if self.shared.page().editable => {
                self.forward(key, mods, kind, text);
                if key == vk::ESC {
                    self.shared.blur();
                }
            }
            _ => {
                if mods & (CTRL | ALT) != 0 || !self.command(text) {
                    self.pending_g = false;
                    self.help = false;
                    self.forward(key, mods, kind, text);
                }
            }
        }
        false
    }

    fn browser(&self, f: impl FnOnce(cef::Browser)) {
        if let Some(b) = self.shared.browser() {
            f(b);
        }
    }

    fn forward(&mut self, key: i32, mods: u32, kind: KeyKind, text: &str) {
        if let Some(host) = self.shared.host() {
            engine::send_key(&host, key, mods, kind, text);
            if key != 0 {
                self.held.insert(key);
            }
        }
    }

    /// Comandos de uma letra; devolve `false` se a tecla não é um comando.
    fn command(&mut self, text: &str) -> bool {
        let line = 3 * self.size.cell_h as i32;
        let half = self.size.page().1 as i32 / 2;
        if std::mem::take(&mut self.pending_g) && text == "g" {
            self.tap(vk::HOME);
            return true;
        }
        let help = std::mem::take(&mut self.help);
        match text {
            "j" => self.scroll(0, -line),
            "k" => self.scroll(0, line),
            "h" => self.scroll(line, 0),
            "l" => self.scroll(-line, 0),
            "d" => self.scroll(0, -half),
            "u" => self.scroll(0, half),
            "g" => self.pending_g = true,
            "G" => self.tap(vk::END),
            "f" | "F" => {
                self.waiting_hints = Some(text == "F");
                self.shared.find_targets();
            }
            "o" => self.edit_address(false, false),
            "O" => self.edit_address(false, true),
            "t" => self.edit_address(true, false),
            "x" => self.shared.close(self.shared.active()),
            "J" => self.move_tab(-1),
            "K" => self.move_tab(1),
            "H" => self.browser(|b| b.go_back()),
            "L" => self.browser(|b| b.go_forward()),
            "r" => self.browser(|b| b.reload()),
            "b" => self.toggle_bookmark(),
            "p" => self.with_vault(After::Fill),
            "P" => self.save_login(),
            "a" => self.toggle_ads(),
            "D" => self.show_downloads = true,
            "e" => {
                let mode = self.power.cycle();
                self.shared.set_fps(self.power.fps());
                self.notify(mode);
            }
            "i" => self.passthrough = true,
            "?" => self.help = !help,
            _ => return false,
        }
        true
    }

    /// Rola o que estiver no centro da página, inclusive painéis internos.
    fn scroll(&self, dx: i32, dy: i32) {
        if let Some(host) = self.shared.host() {
            let (w, h) = self.size.page();
            let center = MouseEvent {
                x: w as i32 / 2,
                y: h as i32 / 2,
                modifiers: 0,
            };
            host.send_mouse_wheel_event(Some(&center), dx, dy);
        }
    }

    fn tap(&self, key: i32) {
        if let Some(host) = self.shared.host() {
            engine::send_key(&host, key, 0, KeyKind::Press, "");
            engine::send_key(&host, key, 0, KeyKind::Release, "");
        }
    }

    fn toggle_bookmark(&mut self) {
        let page = self.shared.page();
        match self.store.toggle_bookmark(&page.url, &page.title) {
            Ok(true) => self.notify("adicionado aos favoritos"),
            Ok(false) => self.notify("removido dos favoritos"),
            Err(e) => self.notify(format!("favoritos: {e}")),
        }
        self.bookmark.0.clear();
    }

    fn hint_key(&mut self, key: i32, text: &str) {
        let Some(hints) = &mut self.hints else { return };
        if key == vk::BACKSPACE {
            hints.typed.pop();
            return;
        }
        if key == vk::ESC {
            self.hints = None;
            return;
        }
        if text.is_empty() {
            return; // Shift e afins
        }
        hints.typed.push_str(&text.to_lowercase());
        let mut left = hints.visible();
        let found = match (left.next(), left.next()) {
            (Some(("", target)), None) => Some(target),
            (Some(_), _) => return,
            (None, _) => None,
        };
        drop(left);
        let new_tab = hints.new_tab;
        self.hints = None;
        if let (Some(t), Some(host)) = (found, self.shared.host()) {
            // Clique de verdade: a página o trata como ação do usuário.
            let mods = if new_tab { CTRL } else { 0 };
            self.mouse.send(&host, 0, (t.x, t.y), mods, true, false);
            self.mouse.send(&host, 0, (t.x, t.y), mods, false, false);
            self.mouse.send(&host, 0, (t.x, t.y), mods, false, true);
        }
    }

    fn edit_address(&mut self, new_tab: bool, current: bool) {
        let mut edit = Edit {
            new_tab,
            ..Default::default()
        };
        if current {
            edit.insert(&self.shared.page().url);
        }
        self.edit = Some(edit);
        self.hints = None;
        self.help = false;
        self.suggest();
    }

    fn suggest(&mut self) {
        if let Some(edit) = &mut self.edit
            && matches!(edit.kind, Kind::Address)
        {
            edit.picked = None;
            edit.suggestions = self
                .store
                .suggest(&edit.value(), SUGGESTIONS)
                .unwrap_or_default();
        }
    }

    fn edit_key(&mut self, key: i32, mods: u32, text: &str) {
        let Some(edit) = &mut self.edit else { return };
        let count = edit.suggestions.len();
        match (key, mods) {
            (vk::ESC, _) => {
                self.edit = None;
                return;
            }
            (vk::ENTER, _) => {
                let edit = self.edit.take().unwrap();
                self.submit(edit);
                return;
            }
            (vk::DOWN, _) | (vk::TAB, 0) if count > 0 => {
                edit.picked = Some(edit.picked.map_or(0, |i| (i + 1) % count));
                return;
            }
            (vk::UP, _) | (vk::TAB, SHIFT) if count > 0 => {
                edit.picked = Some(edit.picked.map_or(count - 1, |i| (i + count - 1) % count));
                return;
            }
            (vk::LEFT, _) => {
                edit.cursor = edit.cursor.saturating_sub(1);
                return;
            }
            (vk::RIGHT, _) => {
                edit.cursor = (edit.cursor + 1).min(edit.text.len());
                return;
            }
            (vk::HOME, _) => {
                edit.cursor = 0;
                return;
            }
            (vk::END, _) => {
                edit.cursor = edit.text.len();
                return;
            }
            (vk::BACKSPACE, 0 | SHIFT) => {
                if edit.cursor > 0 {
                    edit.cursor -= 1;
                    edit.text.remove(edit.cursor);
                }
            }
            (vk::BACKSPACE, _) => edit.delete_word(),
            (vk::DELETE, _) => {
                if edit.cursor < edit.text.len() {
                    edit.text.remove(edit.cursor);
                }
            }
            (k, CTRL) if k == vk::key(b'W') => edit.delete_word(),
            (k, CTRL) if k == vk::key(b'U') => {
                edit.text.drain(..edit.cursor);
                edit.cursor = 0;
            }
            _ if !text.is_empty() && mods & (CTRL | ALT) == 0 => edit.insert(text),
            _ => return,
        }
        self.suggest();
    }

    fn go(&mut self, url: &str, new_tab: bool) {
        if new_tab {
            self.open_tab(url, false);
        } else {
            self.shared.load(url);
        }
    }

    pub fn draw(&mut self) -> io::Result<()> {
        let page = self.shared.page();
        if self.bookmark.0 != page.url {
            self.bookmark = (page.url.clone(), self.store.is_bookmark(&page.url));
        }
        if self
            .notice
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() > Duration::from_secs(4))
        {
            self.notice = None;
        }
        let tabs: Vec<(u64, String)> = {
            let tabs = self.shared.tabs.lock().unwrap();
            tabs.iter()
                .map(|t| {
                    let p = &t.page;
                    let name = [&p.title, &p.url].into_iter().find(|s| !s.is_empty());
                    (t.id, name.map_or(HOME, |s| s).to_owned())
                })
                .collect()
        };
        let (download, panel) = {
            let list = self.shared.downloads.lock().unwrap();
            let running = list.iter().rfind(|d| d.state == State::Running);
            let panel = self.show_downloads.then(|| {
                let lines = list.iter().rev().take(9).enumerate();
                lines
                    .map(|(i, d)| (format!("{} {}", i + 1, d.name()), d.progress()))
                    .collect::<Vec<_>>()
            });
            (
                running.map(|d| format!("↓ {} {}", d.name(), d.progress())),
                panel,
            )
        };
        let mut screen = self.shared.screen.lock().unwrap();
        if self.fps.0.elapsed() >= Duration::from_secs(1) {
            let shown = screen.shown_total;
            let rate = (shown - self.fps.1) as f64 / self.fps.0.elapsed().as_secs_f64();
            self.fps = (Instant::now(), shown, rate.round() as u64);
        }
        let view = ui::View {
            size: self.size,
            tabs: &tabs,
            active: self.shared.active(),
            page: &page,
            bookmark: self.bookmark.1,
            fps: self.fps.2,
            mode: if self.hints.is_some() {
                "LINKS"
            } else if self.passthrough {
                "TUDO À PÁGINA (Esc sai)"
            } else if page.editable {
                "TEXTO (Esc sai)"
            } else {
                "? ajuda"
            },
            notice: self.notice.as_ref().map(|(_, t)| t.as_str()),
            edit: self.edit.as_ref(),
            hints: self.hints.as_ref(),
            help: self.help,
            download: download.as_deref(),
            downloads: panel.as_deref(),
            eco: self.power.is_eco(),
            ads_allowed: self.shared.blocker.is_allowed(&page.url),
        };
        let bars = ui::bars(&view);
        let overlay = ui::overlay(&view);
        if (&bars, &overlay) == (&self.drawn.0, &self.drawn.1) {
            return Ok(());
        }
        let mut out = String::from("\x1b[?2026h");
        if overlay != self.drawn.1 {
            // Apaga só o texto; a imagem da página continua.
            out.push_str(&format!("\x1b[{};1H\x1b[0m\x1b[J{overlay}", BAR_ROWS + 1));
        }
        out.push_str(&bars);
        out.push_str("\x1b[?2026l");
        screen.write(out.as_bytes())?;
        self.drawn = (bars, overlay);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_unique_and_same_length() {
        for n in [1, 18, 19, 324, 325, 600] {
            let l = labels(n);
            assert_eq!(l.iter().collect::<HashSet<_>>().len(), n);
            assert!(l.iter().all(|x| x.len() == l[0].len()));
        }
        assert_eq!(labels(18)[0].len(), 1);
        assert_eq!(labels(19)[0].len(), 2);
    }

    #[test]
    fn editing_text() {
        let mut e = Edit::default();
        e.insert("olá mundo\n");
        assert_eq!(e.value(), "olá mundo");
        e.delete_word();
        assert_eq!((e.value().as_str(), e.cursor), ("olá ", 4));
        e.cursor = 0;
        e.insert("é ");
        assert_eq!(e.value(), "é olá ");
    }
}
