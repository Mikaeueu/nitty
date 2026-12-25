//! Estado da interface e teclado. Três situações:
//! - normal: letras são comandos;
//! - campo de texto em foco ou modo `i`: letras vão para a página;
//! - barra de endereço ou dicas abertas: letras vão para elas.

mod fetch;

use crate::{
    ai::{self, Config, PROVIDERS, Settings, Source},
    block, clipboard,
    downloads::{self, Control, Prefs, State},
    engine::{self, Mouse, PendingFile, Request, Shared, Target},
    input::{ALT, CTRL, Event, KeyKind, SHIFT},
    power::Power,
    store::{Entry, Store, is_web},
    term::{BAR_ROWS, Size, WAKE_REDRAW, wake},
    ui,
    url::{HOME, encode, search_query, to_url},
    vault::{Login, Vault, secure_origin},
    vpn::{self, Vpn},
    window::Window,
};
use cef::{ImplBrowser, ImplBrowserHost, MouseEvent, Range};
use std::{
    cell::Cell,
    collections::{HashSet, VecDeque},
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const SUGGESTIONS: usize = 10;
const MODELS: usize = 15;
const COPY_WINDOW: Duration = Duration::from_secs(5);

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
    pub const F11: i32 = 0x7A;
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
    /// Busca com resumo por IA.
    Ask,
    /// Como baixar.
    Download(Box<fetch::Menu>),
    /// Pasta dos downloads; depois, volta ao menu.
    Folder(Box<fetch::Target>),
    /// Aceitar os termos do WARP.
    VpnTerms,
    Provider,
    ServiceUrl(Box<Config>),
    Key(Box<Config>),
    Model(Box<Config>, Vec<String>),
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
    pub fn label(&self) -> String {
        match &self.kind {
            Kind::Address if self.new_tab => " nova aba: ".into(),
            Kind::Address => " abrir: ".into(),
            Kind::Unlock(_) => " senha mestra: ".into(),
            Kind::Create(_) => " crie uma senha mestra (8 ou mais): ".into(),
            Kind::Confirm(..) => " repita a senha mestra: ".into(),
            Kind::Account(_) => " qual conta? (setas e Enter) ".into(),
            Kind::Ask => " busca resumida: ".into(),
            Kind::Download(menu) => menu.label(),
            Kind::Folder(_) => " pasta dos downloads: ".into(),
            Kind::VpnTerms => " aceita os termos do WARP, na aba ao lado? digite sim: ".into(),
            Kind::Provider => " serviço de IA? (setas e Enter) ".into(),
            Kind::ServiceUrl(_) => " endereço da API (termina em /v1): ".into(),
            Kind::Key(c) if c.key.is_empty() => format!(" cole a chave de {}: ", c.provider.name),
            Kind::Key(c) => format!(" nova chave de {} (vazio mantém): ", c.provider.name),
            Kind::Model(..) => " modelo? (digite para filtrar) ".into(),
        }
    }

    pub fn is_secret(&self) -> bool {
        matches!(
            self.kind,
            Kind::Unlock(_) | Kind::Create(_) | Kind::Confirm(..) | Kind::Key(_)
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

/// Resposta que chega aos poucos de outra thread.
#[derive(Default)]
pub struct Answer {
    pub text: String,
    pub done: bool,
    pub error: Option<String>,
}

pub struct Summary {
    tab: u64,
    pub query: String,
    pub model: String,
    pub sources: Vec<Source>,
    pub answer: Arc<Mutex<Answer>>,
    /// Limitado ao tamanho do texto por quem desenha.
    pub scroll: Cell<usize>,
    canceled: Arc<AtomicBool>,
}

impl Drop for Summary {
    fn drop(&mut self) {
        self.canceled.store(true, Ordering::Relaxed);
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
    settings: Settings,
    vpn: Vpn,
    pub window: Window,
    /// Barra escondida a pedido do usuário.
    immersive: bool,
    summary: Option<Summary>,
    /// Busca a resumir assim que a página abrir: aba, pergunta e início.
    searching: Option<(u64, String, Instant)>,
    /// Última ação do usuário na página. Sem uma recente, ela não copia nada.
    touched: Instant,
    show_downloads: bool,
    prefs: Prefs,
    /// Arquivos clicados, à espera da escolha.
    files: VecDeque<PendingFile>,
    /// Início da procura de vídeo em andamento.
    probing: Option<Instant>,
    /// Já avisou que sair interrompe downloads.
    quit_warned: Option<Instant>,
    drawn: (String, String),
    fps: (Instant, u64, u64),
}

impl App {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        shared: Arc<Shared>,
        size: Size,
        store: Store,
        vault: Vault,
        power: Power,
        settings: Settings,
        vpn: Vpn,
        prefs: Prefs,
    ) -> Self {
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
            settings,
            vpn,
            window: Window::default(),
            immersive: false,
            summary: None,
            searching: None,
            touched: Instant::now(),
            show_downloads: false,
            prefs,
            files: VecDeque::new(),
            probing: None,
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
        self.shared.screen.lock().unwrap().resized(size.bars)?;
        self.shared.resized();
        Ok(())
    }

    /// `F11` ou o botão da barra.
    fn toggle_fullscreen(&mut self) {
        if self.shared.page().fullscreen {
            self.immersive = false;
            if let Some(host) = self.shared.host() {
                host.exit_fullscreen(1);
            }
        } else {
            self.immersive = !self.immersive;
        }
    }

    /// Esconde ou mostra a barra conforme o usuário e a página pedem.
    pub fn poll_fullscreen(&mut self) -> io::Result<()> {
        let on = self.immersive || self.shared.page().fullscreen;
        if on == (self.size.bars == 0) {
            return Ok(());
        }
        self.window.set_fullscreen(on);
        if on {
            self.notify("F11 sai da tela cheia");
        } else {
            self.notice = None;
        }
        self.resized(Size {
            bars: if on { 0 } else { BAR_ROWS },
            ..self.size
        })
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

    /// `v`: liga ou desliga a VPN.
    fn toggle_vpn(&mut self) {
        if self.vpn.state() != vpn::State::Off {
            match engine::switch_proxy(None) {
                Ok(()) => {
                    self.vpn.disconnect();
                    self.notify("VPN desligada: os sites voltam a ver seu IP");
                }
                Err(e) => self.notify(format!("a VPN continua ligada: {e}")),
            }
        } else if let Some(missing) = self.vpn.missing() {
            self.notify(missing);
        } else if self.vpn.is_registered() {
            self.connect_vpn();
        } else {
            self.open_tab(vpn::TERMS, true);
            self.edit = Some(Edit {
                kind: Kind::VpnTerms,
                ..Default::default()
            });
        }
    }

    fn connect_vpn(&mut self) {
        let ready = self.vpn.reserve().map_err(|e| e.to_string());
        match ready.and_then(|port| engine::switch_proxy(Some(port))) {
            Ok(()) => {
                self.vpn.connect();
                self.notify("ligando a VPN...");
            }
            Err(e) => {
                self.vpn.disconnect();
                self.notify(format!("a VPN não ligou: {e}"));
            }
        }
    }

    pub fn poll_vpn(&mut self) {
        match self.vpn.poll() {
            Some(vpn::State::On) => {
                self.notify("VPN ligada: os sites veem um IP da Cloudflare");
                // Páginas que tentaram abrir antes de o túnel ficar pronto.
                if self.shared.page().error.is_some() {
                    self.browser(|b| b.reload());
                }
            }
            Some(vpn::State::Down) => {
                self.notify("VPN sem conexão: navegação bloqueada (v desliga a VPN)");
            }
            _ => {}
        }
    }

    pub fn requests(&mut self) {
        let requests = std::mem::take(&mut *self.shared.requests.lock().unwrap());
        for request in requests {
            match request {
                Request::OpenTab(url) => self.open_tab(&url, true),
                Request::Notice(text) => self.notify(text),
                Request::File(file) => self.files.push_back(file),
                Request::Video { url, found, logged } => self.video_found(url, found, logged),
                Request::VpnRegistered(result) => match result {
                    Ok(()) if self.vpn.state() == vpn::State::Off => self.connect_vpn(),
                    Ok(()) => {}
                    Err(e) => self.notify(format!("VPN: {e}")),
                },
                Request::Copied { tab, text } => {
                    if tab == self.shared.active() && self.touched.elapsed() < COPY_WINDOW {
                        let shared = self.shared.clone();
                        std::thread::spawn(move || {
                            shared.request(Request::Notice(match clipboard::write(&text) {
                                Ok(()) => "copiado".into(),
                                Err(e) => format!("não foi possível copiar: {e}"),
                            }));
                        });
                    }
                }
                Request::Results { tab, sources } => self.summarize(tab, sources),
                Request::Models(config, models) => match models {
                    // Não atropela o que o usuário estiver digitando agora.
                    Ok(_) if self.edit.is_some() => {}
                    Ok(models) => {
                        self.notice = None;
                        self.edit = Some(Edit {
                            kind: Kind::Model(config, models),
                            ..Default::default()
                        });
                        self.suggest();
                    }
                    Err(e) => self.notify(e),
                },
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

    /// `s`: resume a busca aberta ou pergunta o que buscar.
    fn ask(&mut self) {
        if self.settings.active().is_none() {
            self.choose_provider();
            self.notify("primeiro, escolha um serviço de IA");
            return;
        }
        match search_query(&self.shared.page().url) {
            Some(query) => self.search_for_summary(query),
            None => {
                self.edit = Some(Edit {
                    kind: Kind::Ask,
                    ..Default::default()
                });
            }
        }
    }

    fn search_for_summary(&mut self, query: String) {
        self.summary = None;
        self.searching = Some((self.shared.active(), query, Instant::now()));
    }

    /// Pede os resultados quando a página da busca termina de abrir, e fecha
    /// o resumo quando a aba sai dela.
    pub fn poll_search(&mut self) {
        let page = self.shared.page();
        let here = |tab, query: &str| {
            tab == self.shared.active() && search_query(&page.url).as_deref() == Some(query)
        };
        if let Some((tab, query, since)) = &self.searching {
            if here(*tab, query) && !page.loading {
                self.shared.read_results();
                self.searching = None;
                self.notify("lendo os resultados...");
            } else if since.elapsed() > Duration::from_secs(20) {
                self.searching = None;
                self.notify("a busca não abriu; resumo cancelado");
            }
        } else if let Some(s) = &self.summary
            && s.tab == self.shared.active()
            && !here(s.tab, &s.query)
        {
            self.summary = None;
        }
    }

    fn summarize(&mut self, tab: u64, sources: Vec<Source>) {
        let page = self.shared.page();
        let (Some(query), Some(config)) = (search_query(&page.url), self.settings.active()) else {
            return;
        };
        if tab != self.shared.active() {
            return;
        }
        if sources.is_empty() {
            self.notify("não encontrei resultados nesta página");
            return;
        }
        let summary = Summary {
            tab,
            model: format!("{}, {}", config.provider.name, config.model),
            answer: Arc::default(),
            scroll: Cell::new(0),
            canceled: Arc::default(),
            query,
            sources,
        };
        let question = ai::summary_question(&summary.query, &summary.sources);
        let (answer, canceled) = (summary.answer.clone(), summary.canceled.clone());
        std::thread::spawn(move || {
            let result = config.ask(ai::SUMMARY_RULES, &question, |text| {
                answer.lock().unwrap().text.push_str(text);
                wake(WAKE_REDRAW);
                !canceled.load(Ordering::Relaxed)
            });
            let mut answer = answer.lock().unwrap();
            answer.done = true;
            answer.error = result.err();
            drop(answer);
            wake(WAKE_REDRAW);
        });
        self.notice = None;
        self.summary = Some(summary);
    }

    /// Resumo da aba ativa.
    fn visible_summary(&self) -> Option<&Summary> {
        self.summary
            .as_ref()
            .filter(|s| s.tab == self.shared.active())
    }

    /// Teclas do painel; devolve `false` para as que não são dele.
    fn summary_key(&mut self, key: i32, text: &str) -> bool {
        let Some(summary) = &mut self.summary else {
            return false;
        };
        match (key, text) {
            (vk::ESC, _) => self.summary = None,
            (vk::DOWN, _) | (_, "j") => summary.scroll.set(summary.scroll.get() + 1),
            (vk::UP, _) | (_, "k") => {
                summary.scroll.set(summary.scroll.get().saturating_sub(1));
            }
            _ => {
                let source = text.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
                let Some(Source(_, url, _)) = source.and_then(|i| summary.sources.get(i)) else {
                    return false;
                };
                let url = url.clone();
                self.open_tab(&url, false);
            }
        }
        true
    }

    /// `I`: escolher o serviço de IA, a chave e o modelo.
    fn choose_provider(&mut self) {
        let active = self.settings.active().map(|c| c.provider.id);
        let mut suggestions: Vec<Entry> = PROVIDERS
            .iter()
            .map(|p| Entry {
                title: p.name.into(),
                url: if active == Some(p.id) {
                    "em uso".into()
                } else if self.settings.saved(p).is_some() {
                    "chave salva".into()
                } else {
                    p.keys.into()
                },
                bookmark: active == Some(p.id),
            })
            .collect();
        if active.is_some() {
            suggestions.push(Entry {
                title: "Apagar todas as chaves salvas".into(),
                url: String::new(),
                bookmark: false,
            });
        }
        self.edit = Some(Edit {
            kind: Kind::Provider,
            picked: Some(0),
            suggestions,
            ..Default::default()
        });
    }

    fn provider_chosen(&mut self, index: usize) {
        let Some(provider) = PROVIDERS.get(index) else {
            match self.settings.clear() {
                Ok(()) => self.notify("chaves de IA apagadas"),
                Err(e) => self.notify(e),
            }
            return;
        };
        let config = self.settings.saved(provider);
        let config = Box::new(config.unwrap_or_else(|| Config::new(provider)));
        if provider.url.is_empty() {
            let mut edit = Edit::default();
            edit.insert(&config.url);
            edit.kind = Kind::ServiceUrl(config);
            self.edit = Some(edit);
        } else if provider.keys.is_empty() {
            self.list_models(config);
        } else {
            self.edit = Some(Edit {
                kind: Kind::Key(config),
                ..Default::default()
            });
        }
    }

    fn list_models(&mut self, config: Box<Config>) {
        self.notify(format!("consultando {}...", config.provider.name));
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let models = config.models();
            // Serviço próprio sem lista: o nome do modelo é digitado.
            let models = match models {
                Err(e) if config.provider.url.is_empty() && e.contains("erro 404") => Ok(vec![]),
                other => other,
            };
            shared.request(Request::Models(config, models));
        });
    }

    fn model_chosen(&mut self, mut config: Box<Config>, model: String) {
        if model.is_empty() {
            self.notify("nenhum modelo escolhido; nada mudou");
            return;
        }
        config.model = model;
        if let Err(e) = self.settings.save(&config) {
            self.notify(e);
            return;
        }
        self.notify(format!("salvo; testando {}...", config.model));
        let shared = self.shared.clone();
        std::thread::spawn(move || {
            let result = config.ask("Responda só: ok", "Teste", |_| true);
            shared.request(Request::Notice(match result {
                Ok(()) => format!("IA pronta: {}. Tecle s para buscar", config.model),
                Err(e) => format!("salvo, mas o teste falhou: {e}"),
            }));
        });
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
            Kind::Ask => {
                if !text.trim().is_empty() {
                    let url = format!("{HOME}?q={}", encode(text.trim(), b""));
                    self.go(&url, false);
                    self.search_for_summary(text.trim().to_owned());
                }
            }
            Kind::Download(menu) => {
                if let Some(i) = edit.picked {
                    self.menu_chosen(*menu, i);
                }
            }
            Kind::Folder(target) => {
                let picked = edit.picked.and_then(|i| edit.suggestions.get(i));
                let folder = picked.map_or(text.as_str(), |e| e.title.as_str());
                self.folder_chosen(*target, folder);
            }
            Kind::VpnTerms => {
                if text.trim().to_lowercase() != "sim" {
                    self.notify("VPN não configurada");
                    return;
                }
                self.notify("registrando este navegador no WARP...");
                let (shared, register) = (self.shared.clone(), self.vpn.register());
                std::thread::spawn(move || {
                    shared.request(Request::VpnRegistered(register()));
                });
            }
            Kind::Provider => {
                if let Some(i) = edit.picked {
                    self.provider_chosen(i);
                }
            }
            Kind::ServiceUrl(mut config) => match config.set_url(&text) {
                Ok(()) => {
                    self.edit = Some(Edit {
                        kind: Kind::Key(config),
                        ..Default::default()
                    });
                }
                Err(e) => self.notify(e),
            },
            Kind::Key(mut config) => {
                let own = config.provider.url.is_empty();
                if text.trim().is_empty() && config.key.is_empty() && !own {
                    self.notify("nenhuma chave informada; nada mudou");
                    return;
                }
                if !text.trim().is_empty()
                    && let Err(e) = config.set_key(&text)
                {
                    return self.notify(e);
                }
                self.list_models(config);
            }
            Kind::Model(config, _) => {
                let model = match edit.picked {
                    Some(i) => edit.suggestions[i].title.clone(),
                    None => text.trim().to_owned(),
                };
                self.model_chosen(config, model);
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
            let mut list = self.shared.downloads.lock().unwrap();
            list.iter_mut().rev().nth(index).and_then(|d| {
                let control = d.control.clone();
                if matches!(control, Some(Control::Process(_))) {
                    d.state = State::Canceled;
                }
                control
            })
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
        if row < self.size.bars && !motion && !up {
            self.click_bar(button, row, x.max(0) as u32 / self.size.cell_w);
            return;
        }
        if self.edit.is_none()
            && self.click_summary(
                button,
                (row, x.max(0) as u32 / self.size.cell_w),
                motion || up,
            )
        {
            return;
        }
        if !motion && !up && self.edit.is_some() {
            let Some(row) = row.checked_sub(ui::edit_rows(self.size)) else {
                return; // a própria linha de digitação
            };
            let row = row as usize;
            if let Some(mut edit) = self.edit.take()
                && button == 0
                && row < edit.suggestions.len()
            {
                edit.picked = Some(row);
                self.submit(edit);
            }
            return;
        }
        if !motion {
            self.touched = Instant::now();
        }
        if let Some(host) = self.shared.host() {
            let y = y - (self.size.bars * self.size.cell_h) as i32;
            self.mouse.send(&host, button, (x, y), mods, motion, up);
        }
    }

    /// Mouse sobre o painel do resumo: rola ou abre a fonte clicada.
    fn click_summary(&mut self, button: u32, at: (u32, u32), moving: bool) -> bool {
        let Some(row) = at.0.checked_sub(self.size.bars) else {
            return false;
        };
        let Some(lines) = self
            .visible_summary()
            .map(|s| ui::summary_lines(s, self.size))
        else {
            return false;
        };
        let Some((line, source)) = lines.get(row as usize) else {
            return false;
        };
        // Fora das linhas de fonte, valem as citações do texto: [1].
        let source = source.or_else(|| ui::citation_at(line, at.1 as usize));
        let key = match (button, source) {
            _ if moving => return true,
            (64, _) => "k".into(),
            (65, _) => "j".into(),
            (0, Some(i)) => (i + 1).to_string(),
            _ => return true,
        };
        self.summary_key(0, &key);
        true
    }

    fn click_bar(&mut self, button: u32, row: u32, col: u32) {
        if row == 1 {
            if button == 0 && self.edit.is_none() && ui::on_fullscreen_button(self.size, col) {
                self.toggle_fullscreen();
            } else if button == 0 && self.edit.is_none() {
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
        const S: i32 = vk::key(b'S');
        const V: i32 = vk::key(b'V');
        if (key, mods) == (Q, CTRL) {
            return kind == KeyKind::Press && self.confirm_quit();
        }
        if (key, mods) == (vk::F11, 0) {
            if kind == KeyKind::Press {
                self.toggle_fullscreen();
            }
            return false;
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
            (S, CTRL) => self.ask(),
            // Sem texto copiado (uma imagem, por exemplo), a página decide.
            (V, CTRL) if self.shared.page().editable => match clipboard::read() {
                Some(text) => self.paste(&text),
                None => self.forward(key, mods, kind, text),
            },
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
            _ if mods & (CTRL | ALT) == 0
                && !self.passthrough
                && self.visible_summary().is_some()
                && (key == vk::ESC || !self.shared.page().editable)
                && self.summary_key(key, text) => {}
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
        self.touched = Instant::now();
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
            "v" => self.toggle_vpn(),
            "y" => self.find_video(),
            "D" => self.show_downloads = true,
            "e" => {
                let mode = self.power.cycle();
                self.shared.set_fps(self.power.fps());
                self.notify(mode);
            }
            "s" => self.ask(),
            "I" => self.choose_provider(),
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

    /// `Ctrl+B` ao digitar: guarda o endereço, ou tira o favorito escolhido.
    fn bookmark_typed(&mut self) {
        let Some(edit) = &self.edit else { return };
        let picked = edit.picked.and_then(|i| edit.suggestions.get(i));
        let (url, title) = match picked {
            Some(entry) => (entry.url.clone(), entry.title.clone()),
            None => (to_url(&edit.value()), edit.value().trim().to_owned()),
        };
        if title.is_empty() || !is_web(&url) || search_query(&url).is_some() {
            self.notify("digite um endereço, como site.com.br");
            return;
        }
        match self.store.toggle_bookmark(&url, &title) {
            Ok(true) => self.notify("★ salvo nos favoritos"),
            Ok(false) => self.notify("removido dos favoritos"),
            Err(e) => self.notify(format!("favoritos: {e}")),
        }
        self.bookmark.0.clear();
        self.suggest();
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
            self.touched = Instant::now();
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
            && let Kind::Model(_, models) = &edit.kind
        {
            let typed = edit.value().to_lowercase();
            let words: Vec<&str> = typed.split_whitespace().collect();
            edit.suggestions = models
                .iter()
                .filter(|m| words.iter().all(|w| m.to_lowercase().contains(w)))
                .take(MODELS)
                .map(|m| Entry {
                    title: m.clone(),
                    url: String::new(),
                    bookmark: false,
                })
                .collect();
            edit.picked = (!edit.suggestions.is_empty()).then_some(0);
            return;
        }
        if let Some(edit) = &mut self.edit
            && matches!(edit.kind, Kind::Folder(_))
        {
            edit.picked = None;
            edit.suggestions = downloads::folders(&edit.value(), SUGGESTIONS)
                .into_iter()
                .map(|title| Entry {
                    title,
                    url: String::new(),
                    bookmark: false,
                })
                .collect();
            return;
        }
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
        if key == vk::key(b'V') && mods & CTRL != 0 {
            match clipboard::read() {
                Some(text) => self.paste(&text),
                None => {
                    self.edit = None;
                    self.notify("nada para colar: copie o texto primeiro");
                }
            }
            return;
        }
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
            (k, CTRL) if k == vk::key(b'B') && matches!(edit.kind, Kind::Address) => {
                return self.bookmark_typed();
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
            summary: self.visible_summary(),
            download: download.as_deref(),
            downloads: panel.as_deref(),
            eco: self.power.is_eco(),
            vpn: self.vpn.state(),
            ads_allowed: self.shared.blocker.is_allowed(&page.url),
        };
        let bars = ui::bars(&view);
        let overlay = ui::overlay(&view);
        if (&bars, &overlay) == (&self.drawn.0, &self.drawn.1) {
            return Ok(());
        }
        let mut out = String::from("\x1b[?2026h");
        // Em tela cheia, a linha de digitação e os avisos ficam sobre a página.
        if overlay != self.drawn.1 || self.size.bars == 0 {
            // Apaga só o texto; a imagem da página continua.
            let top = self.size.bars + 1;
            out.push_str(&format!("\x1b[{top};1H\x1b[0m\x1b[J{overlay}"));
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
