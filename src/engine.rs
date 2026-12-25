//! Motor web: Chromium (CEF) sem janela, entregando pixels em memória.

// As macros do `cef` geram construtores com um argumento por campo.
#![allow(clippy::too_many_arguments)]

use crate::{
    ai::{Config, Source},
    block::Blocker,
    downloads::Download,
    firefox,
    input::{self, KeyKind},
    screen::Screen,
    term::{WAKE_CLOSED, WAKE_REDRAW, wake},
    vault::Login,
    video::{Fail, Video},
};
use cef::{rc::Rc as _, *};
use std::{
    os::raw::c_int,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicI32, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[derive(Default, Clone, PartialEq)]
pub struct Page {
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub error: Option<String>,
    /// Há um campo de texto em foco: as teclas pertencem à página.
    pub editable: bool,
    /// Pedidos bloqueados desde que a página abriu.
    pub blocked: u32,
    /// A página pediu tela cheia (vídeos).
    pub fullscreen: bool,
}

pub struct Tab {
    pub id: u64,
    pub page: Page,
    browser: Option<Browser>,
    /// Mantém vivo o observador que recebe as posições dos links.
    _devtools: Option<Registration>,
}

/// O que o motor pede ao laço principal.
pub enum Request {
    OpenTab(String),
    Hints {
        tab: u64,
        targets: Vec<Target>,
    },
    /// Usuário e senha lidos do formulário da página, a pedido do usuário.
    LoginRead {
        tab: u64,
        login: Option<(String, String)>,
    },
    /// Quais campos foram preenchidos: (usuário, senha).
    LoginFilled(Option<(bool, bool)>),
    Notice(String),
    /// Arquivo clicado, à espera de um destino.
    File(PendingFile),
    /// O que o yt-dlp achou na página.
    Video {
        url: String,
        found: Result<Video, Fail>,
        logged: bool,
    },
    VpnRegistered(Result<(), String>),
    /// A página copiou um texto.
    Copied {
        tab: u64,
        text: String,
    },
    /// Resultados lidos da página de busca.
    Results {
        tab: u64,
        sources: Vec<Source>,
    },
    /// Resposta à consulta de modelos do serviço de IA.
    Models(Box<Config>, Result<Vec<String>, String>),
}

/// Download parado até alguém decidir. Descartado sem `accept`, é cancelado.
pub struct PendingFile {
    pub id: u32,
    pub url: String,
    pub referrer: String,
    pub name: String,
    /// Zero quando o servidor não informa.
    pub total: i64,
    shared: Arc<Shared>,
    callback: Option<BeforeDownloadCallback>,
}

impl PendingFile {
    pub fn accept(&mut self, path: &Path) {
        if let Some(callback) = self.callback.take() {
            callback.cont(Some(&path.to_string_lossy().as_ref().into()), 0);
        }
    }
}

impl Drop for PendingFile {
    fn drop(&mut self) {
        if self.callback.take().is_none() {
            return;
        }
        let mut list = self.shared.downloads.lock().unwrap();
        let at = list.iter().position(|d| d.id == self.id);
        let control = at.and_then(|at| list.remove(at).control);
        drop(list);
        if let Some(control) = control {
            control.cancel();
        }
    }
}

/// Algo clicável: canto superior esquerdo (para o rótulo) e ponto do clique.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub left: i32,
    pub top: i32,
    pub x: i32,
    pub y: i32,
}

pub struct Shared {
    pub size: Mutex<(u32, u32)>,
    pub screen: Mutex<Screen>,
    pub tabs: Mutex<Vec<Tab>>,
    pub active: AtomicU64,
    pub requests: Mutex<Vec<Request>>,
    pub blocker: Arc<Blocker>,
    pub downloads: Mutex<Vec<Download>>,
    next_id: AtomicU64,
    fps: AtomicI32,
}

impl Shared {
    pub fn new(size: (u32, u32), screen: Screen, fps: i32, blocker: Arc<Blocker>) -> Arc<Self> {
        Arc::new(Self {
            size: Mutex::new(size),
            screen: Mutex::new(screen),
            tabs: Mutex::default(),
            active: AtomicU64::new(0),
            requests: Mutex::default(),
            blocker,
            downloads: Mutex::default(),
            next_id: AtomicU64::new(1),
            fps: AtomicI32::new(fps),
        })
    }

    fn update(&self, tab: u64, f: impl FnOnce(&mut Page)) {
        if let Some(t) = self.tabs.lock().unwrap().iter_mut().find(|t| t.id == tab) {
            f(&mut t.page);
        }
        wake(WAKE_REDRAW);
    }

    pub fn request(&self, request: Request) {
        self.requests.lock().unwrap().push(request);
        wake(WAKE_REDRAW);
    }

    fn fps(&self) -> i32 {
        self.fps.load(Ordering::SeqCst)
    }

    /// Muda o ritmo de quadros de todas as abas.
    pub fn set_fps(&self, fps: i32) {
        self.fps.store(fps, Ordering::SeqCst);
        let hosts: Vec<BrowserHost> = {
            let tabs = self.tabs.lock().unwrap();
            let browsers = tabs.iter().filter_map(|t| t.browser.as_ref());
            browsers.filter_map(|b| b.host()).collect()
        };
        for host in hosts {
            host.set_windowless_frame_rate(fps);
        }
    }

    pub fn active(&self) -> u64 {
        self.active.load(Ordering::SeqCst)
    }

    pub fn page(&self) -> Page {
        let active = self.active();
        let tabs = self.tabs.lock().unwrap();
        tabs.iter()
            .find(|t| t.id == active)
            .map(|t| t.page.clone())
            .unwrap_or_default()
    }

    /// Navegador da aba ativa. A trava é solta antes do uso: chamadas ao CEF
    /// podem voltar para os nossos handlers.
    pub fn browser(&self) -> Option<Browser> {
        let active = self.active();
        let tabs = self.tabs.lock().unwrap();
        tabs.iter().find(|t| t.id == active)?.browser.clone()
    }

    pub fn host(&self) -> Option<BrowserHost> {
        self.browser()?.host()
    }

    fn hosts(&self) -> Vec<(u64, BrowserHost)> {
        let tabs = self.tabs.lock().unwrap();
        let browsers: Vec<_> = tabs
            .iter()
            .filter_map(|t| Some((t.id, t.browser.clone()?)))
            .collect();
        drop(tabs);
        browsers
            .into_iter()
            .filter_map(|(id, b)| Some((id, b.host()?)))
            .collect()
    }

    pub fn resized(&self) {
        for (_, host) in self.hosts() {
            host.was_resized();
        }
    }

    pub fn select(&self, tab: u64) {
        self.active.store(tab, Ordering::SeqCst);
        self.screen.lock().unwrap().popup_show(false);
        for (id, host) in self.hosts() {
            let on = id == tab;
            host.was_hidden(!on as c_int);
            host.set_focus(on as c_int);
            if on {
                host.invalidate(PaintElementType::VIEW);
            }
        }
        wake(WAKE_REDRAW);
    }

    pub fn close(&self, tab: u64) {
        for (id, host) in self.hosts() {
            if id == tab {
                host.close_browser(1);
            }
        }
    }

    pub fn close_all(&self) {
        for (_, host) in self.hosts() {
            host.close_browser(1);
        }
    }

    pub fn load(&self, url: &str) {
        if let Some(frame) = self.browser().and_then(|b| b.main_frame()) {
            frame.load_url(Some(&url.into()));
        }
    }

    /// Tira o foco do campo de texto atual.
    pub fn blur(&self) {
        if let Some(frame) = self.browser().and_then(|b| b.main_frame()) {
            frame.execute_java_script(
                Some(&"document.activeElement&&document.activeElement.blur()".into()),
                None,
                0,
            );
        }
    }

    /// Pede as posições dos elementos clicáveis; a resposta chega como
    /// `Request::Hints`.
    pub fn find_targets(&self) {
        if let Some(host) = self.host() {
            evaluate(&host, HINTS_MESSAGE, include_str!("hints.js"));
        }
    }

    /// Lê os resultados da busca aberta; chegam como `Request::Results`.
    pub fn read_results(&self) {
        if let Some(host) = self.host() {
            evaluate(&host, RESULTS_MESSAGE, include_str!("results.js"));
        }
    }

    pub fn read_login(&self, origin: &str) {
        self.login_script(LOGIN_READ_MESSAGE, "ler", origin, "", "");
    }

    pub fn fill_login(&self, login: &Login) {
        self.login_script(
            LOGIN_FILL_MESSAGE,
            "preencher",
            &login.origin,
            &login.user,
            &login.password,
        );
    }

    fn login_script(&self, id: i32, mode: &str, origin: &str, user: &str, password: &str) {
        // Os valores entram como JSON, nunca como código.
        let args = serde_json::json!([mode, origin, user, password]);
        let script = format!("({})(...{args})", include_str!("login.js").trim_end());
        if let Some(host) = self.host() {
            evaluate(&host, id, &script);
        }
    }

    /// Reserva uma aba ainda sem navegador, à direita da atual.
    fn reserve(&self, url: &str) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let active = self.active();
        let mut tabs = self.tabs.lock().unwrap();
        let at = tabs
            .iter()
            .position(|t| t.id == active)
            .map_or(tabs.len(), |i| i + 1);
        tabs.insert(
            at,
            Tab {
                id,
                page: Page {
                    url: url.to_owned(),
                    loading: true,
                    ..Default::default()
                },
                browser: None,
                _devtools: None,
            },
        );
        id
    }

    pub fn open(self: &Arc<Self>, url: &str, background: bool) -> Result<(), String> {
        let id = self.reserve(url);
        if !background {
            self.select(id);
        }
        let ok = browser_host_create_browser(
            Some(&window_info()),
            Some(&mut client(self, id)),
            Some(&url.into()),
            Some(&browser_settings(self.fps())),
            None,
            None,
        );
        if ok == 1 {
            Ok(())
        } else {
            self.tabs.lock().unwrap().retain(|t| t.id != id);
            Err("não foi possível criar a aba".into())
        }
    }
}

const HINTS_MESSAGE: i32 = 1;
const NAMES_MESSAGE: i32 = 2;
const LOGIN_READ_MESSAGE: i32 = 3;
const LOGIN_FILL_MESSAGE: i32 = 4;
const RESULTS_MESSAGE: i32 = 5;

/// Executa um script na página; o resultado volta pelo `NittyDevTools`.
fn evaluate(host: &BrowserHost, id: i32, script: &str) {
    let message = serde_json::json!({
        "id": id,
        "method": "Runtime.evaluate",
        "params": { "expression": script, "returnByValue": true, "awaitPromise": true }
    });
    host.send_dev_tools_message(Some(message.to_string().as_bytes()));
}

fn window_info() -> WindowInfo {
    WindowInfo {
        windowless_rendering_enabled: 1,
        runtime_style: RuntimeStyle::ALLOY,
        ..Default::default()
    }
}

fn browser_settings(fps: i32) -> BrowserSettings {
    BrowserSettings {
        windowless_frame_rate: fps,
        background_color: 0xFFFF_FFFF,
        ..Default::default()
    }
}

fn client(shared: &Arc<Shared>, tab: u64) -> Client {
    NittyClient::new(
        NittyRender::new(shared.clone(), tab),
        NittyDisplay::new(shared.clone(), tab),
        NittyLoad::new(shared.clone(), tab),
        NittyLife::new(shared.clone(), tab),
        NittyRequest::new(shared.clone(), NittyResource::new(shared.clone(), tab)),
        NittyDownload::new(shared.clone()),
        shared.clone(),
        tab,
    )
}

/// Mensagem do processo da página: "o foco está (ou não) em um campo de texto".
const FOCUS_MESSAGE: &str = "nitty-foco";

const COPY_MESSAGE: &str = "nitty-copia";
/// Acima disto, o texto copiado é ignorado.
const COPY_LIMIT: usize = 8 << 20;

wrap_v8_handler! {
    struct NittyCopy;

    impl V8Handler {
        /// Função que `copy.js` recebe para entregar o texto copiado.
        fn execute(
            &self,
            _name: Option<&CefString>,
            _object: Option<&mut V8Value>,
            arguments: Option<&[Option<V8Value>]>,
            _retval: Option<&mut Option<V8Value>>,
            _exception: Option<&mut CefString>,
        ) -> c_int {
            let text = arguments
                .and_then(|a| a.first()?.as_ref())
                .filter(|v| v.is_string() == 1)
                .map(|v| CefString::from(&v.string_value()).to_string());
            if let Some(text) = text.filter(|t| t.len() <= COPY_LIMIT)
                && let Some(frame) = v8_context_get_current_context().and_then(|c| c.frame())
                && let Some(mut message) = process_message_create(Some(&COPY_MESSAGE.into()))
                && let Some(args) = message.argument_list()
            {
                args.set_string(0, Some(&text.as_str().into()));
                frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            }
            1
        }
    }
}

wrap_render_process_handler! {
    struct NittyRenderer;

    impl RenderProcessHandler {
        /// Vale para todos os quadros da página. A função fica só dentro do
        /// nosso script: a página não a alcança diretamente.
        fn on_context_created(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            context: Option<&mut V8Context>,
        ) {
            let Some(context) = context else { return };
            let code = include_str!("copy.js");
            let mut install = None;
            // Sem `error`, o CEF recusa a chamada em silêncio.
            let mut error = None;
            context.eval(
                Some(&code.into()),
                None,
                0,
                Some(&mut install),
                Some(&mut error),
            );
            if install.is_none() {
                eprintln!("copiar: o script não pôde ser instalado");
            }
            let report = v8_value_create_function(
                Some(&"nitty".into()),
                Some(&mut NittyCopy::new()),
            );
            if let Some(install) = install {
                install.execute_function(None, Some(&[report]));
            }
        }

        /// Roda dentro do processo da página. Vale também para campos que já
        /// abrem focados e para os que estão em iframes.
        fn on_focused_node_changed(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            node: Option<&mut Domnode>,
        ) {
            let editable = node.is_some_and(|n| n.is_editable() == 1);
            if let Some(frame) = frame
                && let Some(mut message) = process_message_create(Some(&FOCUS_MESSAGE.into()))
                && let Some(args) = message.argument_list()
            {
                args.set_bool(0, editable as c_int);
                frame.send_process_message(ProcessId::BROWSER, Some(&mut message));
            }
        }
    }
}

wrap_app! {
    struct NittyApp {
        flags: Vec<String>,
    }

    impl App {
        fn render_process_handler(&self) -> Option<RenderProcessHandler> {
            Some(NittyRenderer::new())
        }

        fn on_before_command_line_processing(
            &self,
            process_type: Option<&CefString>,
            command_line: Option<&mut CommandLine>,
        ) {
            // Só o processo principal; ele repassa o necessário aos demais.
            if process_type.is_some_and(|t| !t.to_string().is_empty()) {
                return;
            }
            let Some(cmd) = command_line else { return };
            for flag in &self.flags {
                match flag.split_once('=') {
                    Some((k, v)) => cmd.append_switch_with_value(Some(&k.into()), Some(&v.into())),
                    None => cmd.append_switch(Some(&flag.as_str().into())),
                }
            }
        }
    }
}

wrap_render_handler! {
    struct NittyRender {
        shared: Arc<Shared>,
        tab: u64,
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(rect) = rect {
                let (w, h) = *self.shared.size.lock().unwrap();
                *rect = Rect { x: 0, y: 0, width: w as c_int, height: h as c_int };
            }
        }

        fn on_popup_show(&self, browser: Option<&mut Browser>, show: c_int) {
            if self.shared.active() != self.tab {
                return;
            }
            self.shared.screen.lock().unwrap().popup_show(show == 1);
            // Pede a página de novo: para pôr o menu por cima ou apagá-lo.
            if let Some(host) = browser.and_then(|b| b.host()) {
                host.invalidate(PaintElementType::VIEW);
            }
        }

        fn on_popup_size(&self, _browser: Option<&mut Browser>, rect: Option<&Rect>) {
            if let Some(r) = rect
                && self.shared.active() == self.tab
            {
                self.shared.screen.lock().unwrap().popup_move(r.x, r.y);
            }
        }

        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            buffer: *const u8,
            width: c_int,
            height: c_int,
        ) {
            if self.shared.active() != self.tab || buffer.is_null() || width <= 0 || height <= 0 {
                return;
            }
            // SAFETY: o CEF garante width*height*4 bytes, alinhados, durante a chamada.
            let pixels = unsafe {
                std::slice::from_raw_parts(buffer.cast::<u32>(), width as usize * height as usize)
            };
            let (width, height) = (width as u32, height as u32);
            let size = *self.shared.size.lock().unwrap();
            let mut screen = self.shared.screen.lock().unwrap();
            let result = if type_ == PaintElementType::POPUP {
                screen.popup_paint(pixels, width)
            } else if size == (width, height) {
                screen.paint(pixels, width, height)
            } else {
                Ok(()) // quadro atrasado, ainda no tamanho anterior da janela
            };
            if let Err(e) = result {
                eprintln!("falha ao enviar quadro: {e}");
            }
        }
    }
}

wrap_display_handler! {
    struct NittyDisplay {
        shared: Arc<Shared>,
        tab: u64,
    }

    impl DisplayHandler {
        fn on_fullscreen_mode_change(&self, _browser: Option<&mut Browser>, fullscreen: c_int) {
            self.shared.update(self.tab, |p| p.fullscreen = fullscreen == 1);
        }

        fn on_address_change(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            if frame.is_some_and(|f| f.is_main() == 1) {
                let url = url.map(ToString::to_string).unwrap_or_default();
                self.shared.update(self.tab, |p| p.url = url);
            }
        }

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            let title = title.map(ToString::to_string).unwrap_or_default();
            self.shared.update(self.tab, |p| p.title = title);
        }
    }
}

wrap_load_handler! {
    struct NittyLoad {
        shared: Arc<Shared>,
        tab: u64,
    }

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            browser: Option<&mut Browser>,
            is_loading: c_int,
            _can_go_back: c_int,
            _can_go_forward: c_int,
        ) {
            self.shared.update(self.tab, |p| {
                p.loading = is_loading == 1;
                if p.loading {
                    p.error = None;
                }
            });
            if is_loading == 0 && let Some(host) = browser.and_then(|b| b.host()) {
                evaluate(&host, NAMES_MESSAGE, include_str!("names.js"));
            }
        }

        fn on_load_start(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _transition_type: TransitionType,
        ) {
            if frame.is_some_and(|f| f.is_main() == 1) {
                self.shared.update(self.tab, |p| {
                    p.editable = false;
                    p.blocked = 0;
                });
            }
        }

        fn on_load_error(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            error_code: Errorcode,
            error_text: Option<&CefString>,
            _failed_url: Option<&CefString>,
        ) {
            let aborted = error_code == Errorcode::from(sys::cef_errorcode_t::ERR_ABORTED);
            if !aborted && frame.is_some_and(|f| f.is_main() == 1) {
                let text = error_text.map(ToString::to_string).unwrap_or_default();
                self.shared.update(self.tab, |p| p.error = Some(text));
            }
        }
    }
}

wrap_life_span_handler! {
    struct NittyLife {
        shared: Arc<Shared>,
        tab: u64,
    }

    impl LifeSpanHandler {
        /// Pop-ups viram abas, mantendo o vínculo com a página de origem (alguns
        /// logins dependem dele). Sem clique do usuário, são bloqueados.
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: c_int,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            target_disposition: WindowOpenDisposition,
            user_gesture: c_int,
            _popup_features: Option<&PopupFeatures>,
            window: Option<&mut WindowInfo>,
            new_client: Option<&mut Option<Client>>,
            settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut c_int>,
        ) -> c_int {
            let (Some(window), Some(new_client), Some(settings)) = (window, new_client, settings)
            else {
                return 1;
            };
            if user_gesture == 0 {
                return 1;
            }
            let url = target_url.map(ToString::to_string).unwrap_or_default();
            let id = self.shared.reserve(&url);
            *window = window_info();
            *settings = browser_settings(self.shared.fps());
            *new_client = Some(client(&self.shared, id));
            if target_disposition != WindowOpenDisposition::NEW_BACKGROUND_TAB {
                self.shared.select(id);
            }
            0
        }

        fn on_after_created(&self, browser: Option<&mut Browser>) {
            let Some(b) = browser else { return };
            let Some(host) = b.host() else { return };
            let registration = host.add_dev_tools_message_observer(Some(&mut NittyDevTools::new(
                self.shared.clone(),
                self.tab,
            )));
            let mut tabs = self.shared.tabs.lock().unwrap();
            if let Some(t) = tabs.iter_mut().find(|t| t.id == self.tab) {
                t.browser = Some(b.clone());
                t._devtools = registration;
            }
            drop(tabs);
            let on = self.shared.active() == self.tab;
            host.was_hidden(!on as c_int);
            host.set_focus(on as c_int);
            // O ritmo pode ter mudado enquanto a aba era criada.
            host.set_windowless_frame_rate(self.shared.fps());
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            let mut tabs = self.shared.tabs.lock().unwrap();
            let Some(at) = tabs.iter().position(|t| t.id == self.tab) else {
                return;
            };
            let closed = tabs.remove(at);
            let next = tabs.get(at).or(tabs.last()).map(|t| t.id);
            drop(tabs);
            drop(closed);
            match next {
                None => wake(WAKE_CLOSED),
                Some(next) if self.shared.active() == self.tab => self.shared.select(next),
                Some(_) => wake(WAKE_REDRAW),
            }
        }
    }
}

wrap_request_handler! {
    struct NittyRequest {
        shared: Arc<Shared>,
        resource: ResourceRequestHandler,
    }

    impl RequestHandler {
        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut cef::Request>,
            _is_navigation: c_int,
            _is_download: c_int,
            _request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut c_int>,
        ) -> Option<ResourceRequestHandler> {
            Some(self.resource.clone())
        }

        /// Ctrl+clique e botão do meio.
        fn on_open_urlfrom_tab(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            target_url: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            user_gesture: c_int,
        ) -> c_int {
            if user_gesture == 1 && let Some(url) = target_url {
                self.shared.request(Request::OpenTab(url.to_string()));
            }
            1
        }
    }
}

wrap_resource_request_handler! {
    struct NittyResource {
        shared: Arc<Shared>,
        tab: u64,
    }

    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut cef::Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            let Some(request) = request else {
                return ReturnValue::CONTINUE;
            };
            let kind = match request.resource_type() {
                ResourceType::MAIN_FRAME | ResourceType::NAVIGATION_PRELOAD_MAIN_FRAME => {
                    return ReturnValue::CONTINUE;
                }
                ResourceType::SUB_FRAME | ResourceType::NAVIGATION_PRELOAD_SUB_FRAME => {
                    "sub_frame"
                }
                ResourceType::STYLESHEET => "stylesheet",
                ResourceType::SCRIPT => "script",
                ResourceType::IMAGE | ResourceType::FAVICON => "image",
                ResourceType::FONT_RESOURCE => "font",
                ResourceType::OBJECT => "object",
                ResourceType::MEDIA => "media",
                ResourceType::XHR => "xhr",
                ResourceType::PING => "ping",
                _ => "other",
            };
            let url = CefString::from(&request.url()).to_string();
            let mut page = CefString::from(&request.first_party_for_cookies()).to_string();
            if page.is_empty() {
                let tabs = self.shared.tabs.lock().unwrap();
                if let Some(t) = tabs.iter().find(|t| t.id == self.tab) {
                    page = t.page.url.clone();
                }
            }
            if self.shared.blocker.blocks(&url, &page, kind) {
                self.shared.update(self.tab, |p| p.blocked += 1);
                ReturnValue::CANCEL
            } else {
                ReturnValue::CONTINUE
            }
        }
    }
}

wrap_download_handler! {
    struct NittyDownload {
        shared: Arc<Shared>,
    }

    impl DownloadHandler {
        fn can_download(
            &self,
            _browser: Option<&mut Browser>,
            _url: Option<&CefString>,
            _request_method: Option<&CefString>,
        ) -> c_int {
            1
        }

        fn on_before_download(
            &self,
            browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> c_int {
            let (Some(item), Some(callback)) = (download_item, callback) else {
                return 0;
            };
            let name = suggested_name.map(ToString::to_string).unwrap_or_default();
            let mut list = self.shared.downloads.lock().unwrap();
            match list.iter_mut().find(|d| d.id == item.id()) {
                Some(d) => d.path = name.as_str().into(),
                None => list.push(Download::new(item.id(), name.as_str().into())),
            }
            drop(list);
            self.shared.request(Request::File(PendingFile {
                id: item.id(),
                url: CefString::from(&item.url()).to_string(),
                referrer: browser
                    .and_then(|b| b.main_frame())
                    .map(|f| CefString::from(&f.url()).to_string())
                    .unwrap_or_default(),
                name,
                total: item.total_bytes(),
                shared: self.shared.clone(),
                callback: Some(callback.clone()),
            }));
            1
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            callback: Option<&mut DownloadItemCallback>,
        ) {
            let Some(item) = download_item else { return };
            let mut list = self.shared.downloads.lock().unwrap();
            let d = match list.iter().position(|d| d.id == item.id()) {
                Some(at) => &mut list[at],
                // O primeiro aviso vem antes de `on_before_download` e traz o
                // controle, necessário para cancelar.
                None if item.is_in_progress() == 1 => {
                    list.push(Download::new(item.id(), PathBuf::new()));
                    list.last_mut().unwrap()
                }
                None => return,
            };
            let notice = d.update(item, callback.cloned());
            drop(list);
            match notice {
                Some(text) => self.shared.request(Request::Notice(text)),
                None => wake(WAKE_REDRAW),
            }
        }
    }
}

wrap_dev_tools_message_observer! {
    struct NittyDevTools {
        shared: Arc<Shared>,
        tab: u64,
    }

    impl DevToolsMessageObserver {
        fn on_dev_tools_method_result(
            &self,
            _browser: Option<&mut Browser>,
            message_id: c_int,
            _success: c_int,
            result: Option<&[u8]>,
        ) {
            let json = result
                .and_then(|r| serde_json::from_slice::<serde_json::Value>(r).ok())
                .unwrap_or_default();
            let value = &json["result"]["value"];
            match message_id {
                HINTS_MESSAGE => self.shared.request(Request::Hints {
                    tab: self.tab,
                    targets: parse_targets(value),
                }),
                NAMES_MESSAGE => self.hide_ads(value),
                LOGIN_READ_MESSAGE => self.shared.request(Request::LoginRead {
                    tab: self.tab,
                    login: serde_json::from_value(value.clone()).ok(),
                }),
                RESULTS_MESSAGE => {
                    let list: Vec<(String, String, String)> =
                        serde_json::from_value(value.clone()).unwrap_or_default();
                    self.shared.request(Request::Results {
                        tab: self.tab,
                        sources: list.into_iter().map(|(t, u, s)| Source(t, u, s)).collect(),
                    });
                }
                LOGIN_FILL_MESSAGE => self.shared.request(Request::LoginFilled(
                    serde_json::from_value(value.clone()).ok(),
                )),
                _ => {}
            }
        }
    }
}

impl NittyDevTools {
    fn hide_ads(&self, names: &serde_json::Value) {
        let (classes, ids): (Vec<String>, Vec<String>) =
            serde_json::from_value(names.clone()).unwrap_or_default();
        let tabs = self.shared.tabs.lock().unwrap();
        let Some((url, browser)) = tabs
            .iter()
            .find(|t| t.id == self.tab)
            .and_then(|t| Some((t.page.url.clone(), t.browser.clone()?)))
        else {
            return;
        };
        drop(tabs);
        let css = self.shared.blocker.css(&url, &classes, &ids);
        if css.is_empty() {
            return;
        }
        if let Some(frame) = browser.main_frame() {
            let script = format!(
                "(c=>{{const s=document.createElement('style');s.textContent=c;\
                 document.documentElement.append(s)}})({})",
                serde_json::Value::from(css)
            );
            frame.execute_java_script(Some(&script.as_str().into()), None, 0);
        }
    }
}

fn parse_targets(value: &serde_json::Value) -> Vec<Target> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let n = |i: usize| t.get(i)?.as_f64().map(|v| v as i32);
            Some(Target {
                left: n(0)?,
                top: n(1)?,
                x: n(2)?,
                y: n(3)?,
            })
        })
        .collect()
}

wrap_client! {
    struct NittyClient {
        render: RenderHandler,
        display: DisplayHandler,
        load: LoadHandler,
        life: LifeSpanHandler,
        request: RequestHandler,
        download: DownloadHandler,
        shared: Arc<Shared>,
        tab: u64,
    }

    impl Client {
        fn on_process_message_received(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _source_process: ProcessId,
            message: Option<&mut ProcessMessage>,
        ) -> c_int {
            let Some(message) = message else { return 0 };
            let Some(args) = message.argument_list() else { return 0 };
            match CefString::from(&message.name()).to_string().as_str() {
                FOCUS_MESSAGE => {
                    let editable = args.bool(0) == 1;
                    self.shared.update(self.tab, |p| p.editable = editable);
                }
                COPY_MESSAGE => self.shared.request(Request::Copied {
                    tab: self.tab,
                    text: CefString::from(&args.string(0)).to_string(),
                }),
                _ => return 0,
            }
            1
        }

        fn render_handler(&self) -> Option<RenderHandler> { Some(self.render.clone()) }
        fn display_handler(&self) -> Option<DisplayHandler> { Some(self.display.clone()) }
        fn load_handler(&self) -> Option<LoadHandler> { Some(self.load.clone()) }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> { Some(self.life.clone()) }
        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(self.download.clone())
        }

        fn request_handler(&self) -> Option<RequestHandler> { Some(self.request.clone()) }
    }
}

wrap_completion_callback! {
    struct Done {
        tx: mpsc::Sender<()>,
    }

    impl CompletionCallback {
        fn on_complete(&self) {
            let _ = self.tx.send(());
        }
    }
}

wrap_set_cookie_callback! {
    struct CookieSet {
        tx: mpsc::Sender<bool>,
    }

    impl SetCookieCallback {
        fn on_complete(&self, success: c_int) {
            let _ = self.tx.send(success == 1);
        }
    }
}

/// Endereços da rede de casa continuam fora da VPN.
const LOCAL_NETWORKS: &str = "10.0.0.0/8,172.16.0.0/12,192.168.0.0/16";

wrap_task! {
    struct SetProxy {
        port: Option<u16>,
        tx: mpsc::Sender<Result<bool, String>>,
    }

    impl Task {
        fn execute(&self) {
            let _ = self.tx.send(apply_proxy(self.port));
        }
    }
}

wrap_task! {
    struct CloseConnections;

    impl Task {
        fn execute(&self) {
            if let Some(context) = request_context_get_global_context() {
                // Sem um retorno de chamada, o CEF derruba o programa.
                let (tx, _) = mpsc::channel();
                context.close_all_connections(Some(&mut Done::new(tx)));
            }
        }
    }
}

/// `false` enquanto o perfil ainda carrega, logo depois de iniciar.
fn apply_proxy(port: Option<u16>) -> Result<bool, String> {
    const PROXY: &str = "proxy";
    let ready = |m: &PreferenceManager| m.has_preference(Some(&PROXY.into())) == 1;
    // O das páginas e o do próprio Chromium, que baixa atualizações.
    let (Some(pages), Some(own)) = (
        request_context_get_global_context()
            .map(|c| PreferenceManager::from(&c))
            .filter(ready),
        preference_manager_get_global().filter(ready),
    ) else {
        return Ok(false);
    };
    let proxy = port.map(|port| {
        serde_json::json!({
            "mode": "fixed_servers",
            "server": format!("socks5://127.0.0.1:{port}"),
            "bypass_list": LOCAL_NETWORKS,
        })
    });
    // O WebRTC usa UDP, que não passa pelo proxy e mostraria o IP real.
    let webrtc = port.map(|_| "disable_non_proxied_udp".into());
    set_preference(&pages, "webrtc.ip_handling_policy", webrtc)?;
    set_preference(&own, PROXY, proxy.clone())?;
    set_preference(&pages, PROXY, proxy)?;
    Ok(true)
}

/// Sem valor, volta ao padrão.
fn set_preference(
    manager: &PreferenceManager,
    name: &str,
    value: Option<serde_json::Value>,
) -> Result<(), String> {
    let mut value = value.and_then(|v| {
        let json = v.to_string();
        cef::parse_json(Some(&json.as_str().into()), JsonParserOptions::default())
    });
    // Vazio viraria um ponteiro nulo, que o CEF recusa em silêncio.
    let mut error = CefString::from(" ");
    if manager.set_preference(Some(&name.into()), value.as_mut(), Some(&mut error)) == 1 {
        Ok(())
    } else {
        Err(format!("{name}: {error}"))
    }
}

/// Passa a navegar pelo proxy desta porta, ou direto.
pub fn set_proxy(port: Option<u16>) -> Result<(), String> {
    let limit = Instant::now() + Duration::from_secs(5);
    loop {
        let (tx, rx) = mpsc::channel();
        post_task(ThreadId::UI, Some(&mut SetProxy::new(port, tx)));
        let done = rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "o motor não respondeu")??;
        if done {
            break;
        }
        if Instant::now() > limit {
            return Err("o perfil do motor não carregou".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

/// Troca o caminho durante o uso: encerra também as conexões já abertas.
pub fn switch_proxy(port: Option<u16>) -> Result<(), String> {
    set_proxy(port)?;
    // A troca leva um instante para chegar ao processo de rede: a segunda vez
    // fecha o que tiver sido aberto nesse meio-tempo.
    for delay in [0, 300] {
        post_delayed_task(ThreadId::UI, Some(&mut CloseConnections::new()), delay);
    }
    Ok(())
}

wrap_cookie_visitor! {
    struct CookieReader {
        tx: mpsc::Sender<String>,
    }

    impl CookieVisitor {
        fn visit(
            &self,
            cookie: Option<&Cookie>,
            _count: c_int,
            _total: c_int,
            _delete_cookie: Option<&mut c_int>,
        ) -> c_int {
            let Some(c) = cookie else { return 1 };
            let domain = c.domain.to_string();
            let expires = if c.has_expires == 1 {
                c.expires.val / 1_000_000 - UNIX_TO_1601
            } else {
                0
            };
            let yes = |b: bool| if b { "TRUE" } else { "FALSE" }.to_owned();
            let fields = [
                format!("{}{domain}", if c.httponly == 1 { "#HttpOnly_" } else { "" }),
                yes(domain.starts_with('.')),
                c.path.to_string(),
                yes(c.secure == 1),
                expires.to_string(),
                c.name.to_string(),
                c.value.to_string(),
            ];
            if !fields.iter().any(|f| f.contains(char::is_control)) {
                let _ = self.tx.send(fields.join("\t") + "\n");
            }
            1
        }
    }
}

/// Cookies que o site desta página receberia, no formato do Netscape.
pub fn cookies_for(url: &str) -> String {
    let (tx, rx) = mpsc::channel();
    let mut visitor = CookieReader::new(tx);
    if let Some(manager) = cookie_manager_get_global_manager(None) {
        manager.visit_url_cookies(Some(&url.into()), 1, Some(&mut visitor));
    }
    drop(visitor);
    let mut out = String::new();
    // O canal fecha quando o Chromium solta o visitante.
    while let Ok(line) = rx.recv_timeout(Duration::from_secs(3)) {
        out.push_str(&line);
    }
    out
}

/// O Chromium conta o tempo desde 1601.
const UNIX_TO_1601: i64 = 11_644_473_600;

pub struct Engine {
    args: args::Args,
    app: App,
}

impl Engine {
    /// Precisa ser a primeira coisa do programa: o Chromium reexecuta este
    /// mesmo binário para seus subprocessos, e nesse caso devolvemos `Err`
    /// com o código de saída.
    pub fn bootstrap(flags: Vec<String>) -> Result<Self, i32> {
        let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
        let args = args::Args::new();
        let mut app = NittyApp::new(flags);
        let code = execute_process(
            Some(args.as_main_args()),
            Some(&mut app),
            std::ptr::null_mut(),
        );
        if code >= 0 {
            return Err(code);
        }
        Ok(Self { args, app })
    }

    pub fn start(&mut self, profile: &Path, log: &Path) -> Result<(), String> {
        let profile = profile.to_string_lossy();
        let settings = Settings {
            windowless_rendering_enabled: 1,
            multi_threaded_message_loop: 1,
            // Nossos argumentos não são opções do Chromium.
            command_line_args_disabled: 1,
            disable_signal_handlers: 1,
            root_cache_path: profile.as_ref().into(),
            cache_path: profile.as_ref().into(),
            persist_session_cookies: 1,
            log_file: log.to_string_lossy().as_ref().into(),
            log_severity: LogSeverity::WARNING,
            accept_language_list: "pt-BR,pt,en-US,en".into(),
            locale: "pt-BR".into(),
            background_color: 0xFFFF_FFFF,
            ..Default::default()
        };
        let ok = initialize(
            Some(self.args.as_main_args()),
            Some(&settings),
            Some(&mut self.app),
            std::ptr::null_mut(),
        );
        if ok == 1 {
            Ok(())
        } else {
            Err(format!(
                "o Chromium não iniciou (código {}). Já existe outro nitty aberto?",
                get_exit_code()
            ))
        }
    }

    /// Grava cookies vindos do Firefox. Devolve quantos o Chromium aceitou.
    pub fn import_cookies(&self, cookies: &[firefox::Cookie]) -> Result<usize, String> {
        let wait = Duration::from_secs(10);
        let (ready_tx, ready_rx) = mpsc::channel();
        let manager = cookie_manager_get_global_manager(Some(&mut Done::new(ready_tx)))
            .ok_or("o Chromium não abriu o armazenamento de cookies")?;
        ready_rx
            .recv_timeout(wait)
            .map_err(|_| "o armazenamento de cookies não respondeu")?;

        let (tx, rx) = mpsc::channel();
        let mut sent = 0;
        for c in cookies {
            let scheme = if c.secure { "https" } else { "http" };
            let url = format!("{scheme}://{}{}", c.host.trim_start_matches('.'), c.path);
            // Sem ponto inicial, o cookie vale só para aquele host exato.
            let domain = if c.host.starts_with('.') { &c.host } else { "" };
            let cookie = Cookie {
                name: c.name.as_str().into(),
                value: c.value.as_str().into(),
                domain: domain.into(),
                path: c.path.as_str().into(),
                secure: c.secure as c_int,
                httponly: c.http_only as c_int,
                has_expires: 1,
                expires: Basetime {
                    val: (c.expiry + UNIX_TO_1601) * 1_000_000,
                },
                same_site: match c.same_site {
                    0 if c.secure => CookieSameSite::NO_RESTRICTION,
                    1 => CookieSameSite::LAX_MODE,
                    2 => CookieSameSite::STRICT_MODE,
                    _ => CookieSameSite::UNSPECIFIED,
                },
                ..Default::default()
            };
            let mut callback = CookieSet::new(tx.clone());
            if manager.set_cookie(
                Some(&url.as_str().into()),
                Some(&cookie),
                Some(&mut callback),
            ) == 1
            {
                sent += 1;
            }
        }
        let mut accepted = 0;
        for _ in 0..sent {
            if rx
                .recv_timeout(wait)
                .map_err(|_| "a gravação dos cookies não terminou")?
            {
                accepted += 1;
            }
        }
        let (tx, rx) = mpsc::channel();
        manager.flush_store(Some(&mut Done::new(tx)));
        rx.recv_timeout(wait)
            .map_err(|_| "os cookies não foram salvos em disco")?;
        Ok(accepted)
    }

    /// Só depois de fechar todas as abas.
    pub fn stop(self) {
        drop(self.app);
        shutdown();
    }
}

const LEFT_DOWN: u32 = 16;
const MIDDLE_DOWN: u32 = 32;
const RIGHT_DOWN: u32 = 64;

fn cef_mods(mods: u32) -> u32 {
    let mut out = 0;
    for (bit, flag) in [(input::SHIFT, 2), (input::CTRL, 4), (input::ALT, 8)] {
        if mods & bit != 0 {
            out |= flag;
        }
    }
    out
}

pub fn send_key(host: &BrowserHost, vk: i32, mods: u32, kind: KeyKind, text: &str) {
    if vk == 0 {
        // Acentos compostos (ã, é, ç...) e emoji.
        if kind != KeyKind::Release && !text.is_empty() {
            // Intervalo "inválido" = inserir no cursor. Com None o CEF ignora tudo.
            let at_cursor = Range {
                from: u32::MAX,
                to: u32::MAX,
            };
            host.ime_commit_text(Some(&text.into()), Some(&at_cursor), 0);
        }
        return;
    }
    let mut event = KeyEvent {
        windows_key_code: vk,
        modifiers: cef_mods(mods) | if kind == KeyKind::Repeat { 8192 } else { 0 },
        type_: if kind == KeyKind::Release {
            KeyEventType::KEYUP
        } else {
            KeyEventType::RAWKEYDOWN
        },
        ..Default::default()
    };
    host.send_key_event(Some(&event));
    if kind == KeyKind::Release || mods & (input::CTRL | input::ALT) != 0 {
        return;
    }
    let text = if vk == 13 { "\r" } else { text };
    for unit in text.encode_utf16() {
        event.type_ = KeyEventType::CHAR;
        event.windows_key_code = unit.into();
        event.character = unit;
        event.unmodified_character = unit;
        host.send_key_event(Some(&event));
    }
}

#[derive(Default)]
pub struct Mouse {
    held: u32,
    last_click: Option<(std::time::Instant, i32, i32, u32, i32)>,
}

impl Mouse {
    pub fn send(
        &mut self,
        host: &BrowserHost,
        button: u32,
        (x, y): (i32, i32),
        mods: u32,
        motion: bool,
        release: bool,
    ) {
        let mut event = MouseEvent {
            x,
            y,
            modifiers: cef_mods(mods) | self.held,
        };
        if motion {
            host.send_mouse_move_event(Some(&event), 0);
            return;
        }
        const STEP: i32 = 80;
        let (kind, flag) = match button {
            64 => return host.send_mouse_wheel_event(Some(&event), 0, STEP),
            65 => return host.send_mouse_wheel_event(Some(&event), 0, -STEP),
            66 => return host.send_mouse_wheel_event(Some(&event), STEP, 0),
            67 => return host.send_mouse_wheel_event(Some(&event), -STEP, 0),
            0 => (MouseButtonType::LEFT, LEFT_DOWN),
            1 => (MouseButtonType::MIDDLE, MIDDLE_DOWN),
            2 => (MouseButtonType::RIGHT, RIGHT_DOWN),
            _ => return,
        };
        let mut count = 1;
        if release {
            self.held &= !flag;
            if let Some((.., c)) = self.last_click {
                count = c;
            }
        } else {
            self.held |= flag;
            if let Some((at, lx, ly, b, c)) = self.last_click
                && b == button
                && at.elapsed().as_millis() < 400
                && (lx - x).abs() < 5
                && (ly - y).abs() < 5
            {
                count = c % 3 + 1;
            }
            self.last_click = Some((std::time::Instant::now(), x, y, button, count));
        }
        event.modifiers = cef_mods(mods) | self.held;
        host.send_mouse_click_event(Some(&event), kind, release as c_int, count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_ignore_malformed_items() {
        let json = serde_json::json!([[1, 2, 3.7, 4], ["x", 1, 1, 1], [1]]);
        let t = Target {
            left: 1,
            top: 2,
            x: 3,
            y: 4,
        };
        assert_eq!(parse_targets(&json), [t]);
        assert!(parse_targets(&"nada".into()).is_empty());
    }
}
