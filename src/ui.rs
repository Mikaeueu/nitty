//! Desenho da interface em texto: abas, endereço, sugestões, dicas e ajuda.

use crate::{
    app::{Edit, Hints},
    engine::Page,
    term::{BAR_ROWS, Size},
};
use unicode_width::UnicodeWidthChar;

const RESET: &str = "\x1b[0m";
const TAB: &str = "\x1b[0;48;5;236;38;5;250m";
const TAB_ACTIVE: &str = "\x1b[0;1;48;5;208;38;5;16m";
const BAR: &str = "\x1b[0;48;5;234;38;5;252m";
const PANEL: &str = "\x1b[0;48;5;235;38;5;252m";
const PICKED: &str = "\x1b[0;48;5;24;38;5;231m";
const HINT: &str = "\x1b[0;1;48;5;220;38;5;16m";
const CURSOR: &str = "\x1b[7m";

pub const HELP: &[(&str, &str)] = &[
    ("f / F", "clicar em link / abrir em nova aba"),
    ("j k h l", "rolar"),
    ("d u", "meia página para baixo / cima"),
    ("gg G", "início / fim"),
    ("o / O", "abrir endereço / editar o atual"),
    ("t x", "nova aba / fechar aba"),
    ("J K", "aba anterior / próxima"),
    ("Alt+1..9", "ir para a aba"),
    ("H L", "voltar / avançar"),
    ("r", "recarregar"),
    ("b", "favoritar ou desfavoritar"),
    ("i", "enviar todas as teclas à página (Esc sai)"),
    ("Esc", "sair do campo de texto"),
    ("Ctrl+L Ctrl+T Ctrl+W", "endereço, nova aba, fechar aba"),
    ("Ctrl+Q", "sair do Nitty"),
];

pub struct View<'a> {
    pub size: Size,
    pub tabs: &'a [(u64, String)],
    pub active: u64,
    pub page: &'a Page,
    pub bookmark: bool,
    pub fps: u64,
    pub mode: &'a str,
    pub notice: Option<&'a str>,
    pub edit: Option<&'a Edit>,
    pub hints: Option<&'a Hints>,
    pub help: bool,
}

/// Colunas ocupadas por cada aba: (id, início, fim).
pub fn tab_spans(count: usize, cols: usize) -> Vec<(usize, usize)> {
    let width = (cols / count.max(1)).clamp(4, 28);
    (0..count)
        .map(|i| (i * width, (i + 1) * width))
        .take_while(|(_, end)| *end <= cols)
        .collect()
}

pub fn bars(v: &View) -> String {
    let cols = v.size.cols as usize;
    let mut out = String::from("\x1b[1;1H");
    let spans = tab_spans(v.tabs.len(), cols);
    for ((id, title), (start, end)) in v.tabs.iter().zip(&spans) {
        out.push_str(if *id == v.active { TAB_ACTIVE } else { TAB });
        out.push_str(&fit(&format!(" {title}"), end - start - 1));
        out.push_str(RESET);
        out.push(' ');
    }
    let used = spans.last().map_or(0, |s| s.1);
    out.push_str(RESET);
    out.push_str(&" ".repeat(cols - used));

    out.push_str(&format!("\x1b[2;1H{BAR}"));
    if let Some(edit) = v.edit {
        out.push_str(&edit_line(edit, cols));
    } else {
        let icon = match v.page {
            Page { error: Some(_), .. } => "✗",
            Page { loading: true, .. } => "…",
            _ if v.bookmark => "★",
            _ => "●",
        };
        let text = v.notice.or(v.page.error.as_deref()).unwrap_or(&v.page.url);
        let right = fit_right(&format!("{}  {:>3} fps ", v.mode, v.fps), cols / 2);
        let left = cols - width(&right);
        out.push_str(&fit(&format!(" {icon} {text}"), left));
        out.push_str(&right);
    }
    out.push_str(RESET);
    out
}

fn edit_line(edit: &Edit, cols: usize) -> String {
    let label = if edit.new_tab {
        " nova aba: "
    } else {
        " abrir: "
    };
    let room = cols.saturating_sub(width(label) + 1);
    // Em textos longos, mostra o trecho que termina no cursor.
    let mut start = edit.cursor;
    let mut used = 0;
    while start > 0 {
        let w = edit.text[start - 1].width().unwrap_or(0);
        if used + w > room.saturating_sub(1) {
            break;
        }
        used += w;
        start -= 1;
    }
    let before: String = edit.text[start..edit.cursor].iter().collect();
    let at = edit.text.get(edit.cursor).copied().unwrap_or(' ');
    let after: String = edit.text.iter().skip(edit.cursor + 1).collect();
    let before = clean(&before);
    let rest = cols.saturating_sub(width(label) + width(&before) + at.width().unwrap_or(1));
    format!("{label}{before}{CURSOR}{at}{BAR}{}", fit(&after, rest))
}

/// O que fica sobre a página: sugestões, dicas de links ou ajuda.
pub fn overlay(v: &View) -> String {
    let cols = v.size.cols as usize;
    let rows = v.size.rows.saturating_sub(BAR_ROWS) as usize;
    let mut out = String::new();
    if let Some(edit) = v.edit {
        for (i, s) in edit.suggestions.iter().take(rows).enumerate() {
            let style = if edit.picked == Some(i) {
                PICKED
            } else {
                PANEL
            };
            let star = if s.bookmark { "★" } else { " " };
            let title = if s.title.is_empty() { &s.url } else { &s.title };
            let half = cols / 2;
            out.push_str(&format!(
                "\x1b[{};1H{style} {star} {} {}{RESET}",
                i + 1 + BAR_ROWS as usize,
                fit(title, half.saturating_sub(5)),
                fit(&s.url, cols - half + 1),
            ));
        }
    } else if let Some(hints) = v.hints {
        for (label, t) in hints.visible() {
            let col = (t.left.max(0) as u32 / v.size.cell_w).min(v.size.cols.saturating_sub(3));
            let row = (t.top.max(0) as u32 / v.size.cell_h).min((rows as u32).saturating_sub(1));
            out.push_str(&format!(
                "\x1b[{};{}H{HINT}{}{RESET}",
                row + BAR_ROWS + 1,
                col + 1,
                label.to_uppercase()
            ));
        }
    } else if v.help {
        for (i, (keys, what)) in HELP.iter().take(rows).enumerate() {
            out.push_str(&format!(
                "\x1b[{};1H{PANEL}  {} {}{RESET}",
                i + 1 + BAR_ROWS as usize,
                fit(keys, 22),
                fit(what, cols.saturating_sub(25).min(50)),
            ));
        }
    }
    out
}

fn width(text: &str) -> usize {
    text.chars().filter_map(|c| c.width()).sum()
}

fn clean(text: &str) -> String {
    text.chars().filter(|c| c.width().is_some()).collect()
}

fn fit_right(text: &str, cols: usize) -> String {
    let w = width(text).min(cols);
    fit(text, w)
}

/// Ajusta o texto à largura. Remove caracteres de controle: título e endereço
/// vêm do site e não podem injetar comandos no terminal.
pub fn fit(text: &str, cols: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let Some(w) = c.width() else { continue };
        if used + w > cols {
            break;
        }
        used += w;
        out.push(c);
    }
    out.push_str(&" ".repeat(cols - used));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_cannot_inject_escapes() {
        let out = fit("a\x1b]0;x\x07b\u{9b}c", 10);
        assert!(!out.chars().any(char::is_control));
        assert_eq!(fit("日本語", 5), "日本 ");
    }

    #[test]
    fn tabs_never_overflow() {
        for count in 0..200 {
            assert!(tab_spans(count, 80).iter().all(|(_, end)| *end <= 80));
        }
        assert_eq!(tab_spans(2, 80), [(0, 28), (28, 56)]);
    }

    #[test]
    fn long_address_fits_the_bar() {
        let text: Vec<char> = "endereço muito longo ".repeat(9).chars().collect();
        for cursor in [0, 5, text.len()] {
            let edit = Edit {
                text: text.clone(),
                cursor,
                ..Default::default()
            };
            let line = edit_line(&edit, 40).replace(CURSOR, "").replace(BAR, "");
            assert_eq!(width(&line), 40);
        }
    }
}
