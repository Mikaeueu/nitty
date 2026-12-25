//! Motor web: Chromium (CEF) sem janela, entregando pixels em memória.

use crate::{
    input::{self, KeyKind},
    screen::Screen,
    term::{WAKE_CLOSED, WAKE_REDRAW, wake},
};
use cef::{rc::Rc as _, *};
use std::{
    os::raw::c_int,
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Default, Clone, PartialEq)]
pub struct Page {
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub error: Option<String>,
}

pub struct Shared {
    pub size: Mutex<(u32, u32)>,
    pub page: Mutex<Page>,
    pub screen: Mutex<Screen>,
    browser: Mutex<Option<Browser>>,
}

impl Shared {
    pub fn new(size: (u32, u32), screen: Screen) -> Arc<Self> {
        Arc::new(Self {
            size: Mutex::new(size),
            page: Mutex::default(),
            screen: Mutex::new(screen),
            browser: Mutex::default(),
        })
    }

    fn update(&self, f: impl FnOnce(&mut Page)) {
        f(&mut self.page.lock().unwrap());
        wake(WAKE_REDRAW);
    }

    pub fn host(&self) -> Option<BrowserHost> {
        self.browser.lock().unwrap().as_ref()?.host()
    }

    pub fn with_browser(&self, f: impl FnOnce(&Browser)) {
        let browser = self.browser.lock().unwrap().clone();
        if let Some(b) = browser {
            f(&b);
        }
    }
}

wrap_app! {
    struct NittyApp {
        flags: Vec<String>,
    }

    impl App {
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
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(rect) = rect {
                let (w, h) = *self.shared.size.lock().unwrap();
                *rect = Rect { x: 0, y: 0, width: w as c_int, height: h as c_int };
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
            if type_ != PaintElementType::VIEW || buffer.is_null() || width <= 0 || height <= 0 {
                return;
            }
            // Quadro atrasado, ainda no tamanho anterior da janela.
            if *self.shared.size.lock().unwrap() != (width as u32, height as u32) {
                return;
            }
            // SAFETY: o CEF garante width*height*4 bytes, alinhados, durante a chamada.
            let pixels = unsafe {
                std::slice::from_raw_parts(buffer.cast::<u32>(), width as usize * height as usize)
            };
            let mut screen = self.shared.screen.lock().unwrap();
            if let Err(e) = screen.paint(pixels, width as u32, height as u32) {
                eprintln!("falha ao enviar quadro: {e}");
            }
        }
    }
}

wrap_display_handler! {
    struct NittyDisplay {
        shared: Arc<Shared>,
    }

    impl DisplayHandler {
        fn on_address_change(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            if frame.is_some_and(|f| f.is_main() == 1) {
                let url = url.map(ToString::to_string).unwrap_or_default();
                self.shared.update(|p| p.url = url);
            }
        }

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            let title = title.map(ToString::to_string).unwrap_or_default();
            self.shared.update(|p| p.title = title);
        }
    }
}

wrap_load_handler! {
    struct NittyLoad {
        shared: Arc<Shared>,
    }

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            _browser: Option<&mut Browser>,
            is_loading: c_int,
            _can_go_back: c_int,
            _can_go_forward: c_int,
        ) {
            self.shared.update(|p| {
                p.loading = is_loading == 1;
                if p.loading {
                    p.error = None;
                }
            });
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
                self.shared.update(|p| p.error = Some(text));
            }
        }
    }
}

wrap_life_span_handler! {
    struct NittyLife {
        shared: Arc<Shared>,
    }

    impl LifeSpanHandler {
        /// Sem isto, um pop-up abriria uma janela de verdade fora do terminal.
        /// Até existirem abas, o destino abre na própria página.
        fn on_before_popup(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: c_int,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            user_gesture: c_int,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut c_int>,
        ) -> c_int {
            let url = target_url.map(ToString::to_string).unwrap_or_default();
            if user_gesture == 1
                && (url.starts_with("https://") || url.starts_with("http://"))
                && let Some(frame) = browser.and_then(|b| b.main_frame())
            {
                frame.load_url(target_url);
            }
            1
        }

        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(b) = browser {
                *self.shared.browser.lock().unwrap() = Some(b.clone());
                if let Some(host) = b.host() {
                    host.set_focus(1);
                }
            }
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            self.shared.browser.lock().unwrap().take();
            wake(WAKE_CLOSED);
        }
    }
}

wrap_client! {
    struct NittyClient {
        render: RenderHandler,
        display: DisplayHandler,
        load: LoadHandler,
        life: LifeSpanHandler,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> { Some(self.render.clone()) }
        fn display_handler(&self) -> Option<DisplayHandler> { Some(self.display.clone()) }
        fn load_handler(&self) -> Option<LoadHandler> { Some(self.load.clone()) }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> { Some(self.life.clone()) }
    }
}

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

    pub fn open(&self, shared: &Arc<Shared>, url: &str, fps: i32) -> Result<(), String> {
        let mut client = NittyClient::new(
            NittyRender::new(shared.clone()),
            NittyDisplay::new(shared.clone()),
            NittyLoad::new(shared.clone()),
            NittyLife::new(shared.clone()),
        );
        let window = WindowInfo {
            windowless_rendering_enabled: 1,
            runtime_style: RuntimeStyle::ALLOY,
            ..Default::default()
        };
        let settings = BrowserSettings {
            windowless_frame_rate: fps,
            background_color: 0xFFFF_FFFF,
            ..Default::default()
        };
        let ok = browser_host_create_browser(
            Some(&window),
            Some(&mut client),
            Some(&url.into()),
            Some(&settings),
            None,
            None,
        );
        if ok == 1 {
            Ok(())
        } else {
            Err("não foi possível criar a página".into())
        }
    }

    /// Só depois de `WAKE_CLOSED`.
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
