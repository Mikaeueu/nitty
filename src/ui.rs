//! Desenho da interface em texto: abas, endereço, sugestões, dicas e ajuda.

use crate::{
    ai::{Source, split_picks},
    app::{Edit, Hints, Kind, Summary},
    block,
    engine::Page,
    term::Size,
    vpn,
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
const BUTTON: &str = "\x1b[0;48;5;238;38;5;231m";
const LINK: &str = "\x1b[4;38;5;117m";
const FULLSCREEN: &str = " ⛶ ";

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
    ("s", "busca resumida por IA (Ctrl+S em um campo)"),
    ("I", "configurar a IA: serviço, chave e modelo"),
    ("b", "favoritar ou desfavoritar"),
    ("Ctrl+B", "o mesmo, para o endereço que está digitando"),
    ("p / P", "preencher login / salvar o login digitado"),
    ("Ctrl+P Alt+P", "o mesmo, com o cursor em um campo"),
    ("y", "baixar o vídeo da página; pasta e programa"),
    ("D", "downloads"),
    ("e", "energia: automático, economia ou desempenho"),
    ("a", "ligar ou desligar o bloqueio de anúncios no site"),
    ("v", "ligar ou desligar a VPN"),
    ("F11", "tela cheia, sem a barra (ou o botão ⛶)"),
    ("i", "enviar todas as teclas à página (Esc sai)"),
    ("Esc", "sair do campo de texto"),
    ("Ctrl+L Ctrl+T Ctrl+W", "endereço, nova aba, fechar aba"),
    ("Ctrl+C Ctrl+V", "copiar / colar"),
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
    pub summary: Option<&'a Summary>,
    /// Download em andamento.
    pub download: Option<&'a str>,
    /// Painel de downloads aberto: (nome, situação).
    pub downloads: Option<&'a [(String, String)]>,
    pub ads_allowed: bool,
    /// Ritmo reduzido para poupar bateria.
    pub eco: bool,
    pub vpn: vpn::State,
}

/// Colunas ocupadas por cada aba: (id, início, fim).
pub fn tab_spans(count: usize, cols: usize) -> Vec<(usize, usize)> {
    let width = (cols / count.max(1)).clamp(4, 28);
    (0..count)
        .map(|i| (i * width, (i + 1) * width))
        .take_while(|(_, end)| *end <= cols)
        .collect()
}

/// Linhas acima das sugestões: a barra ou, em tela cheia, só a de digitação.
pub fn edit_rows(size: Size) -> u32 {
    size.bars.max(1)
}

pub fn on_fullscreen_button(size: Size, col: u32) -> bool {
    (col as usize) < size.cols as usize && col as usize + width(FULLSCREEN) >= size.cols as usize
}

pub fn bars(v: &View) -> String {
    let cols = v.size.cols as usize;
    if v.size.bars == 0 {
        let notice = v.notice.or(v.page.error.as_deref());
        return match (v.edit, notice) {
            (Some(edit), _) => format!("\x1b[1;1H{BAR}{}{RESET}", edit_row(v, edit, cols)),
            (None, Some(text)) => {
                let text = fit(&format!(" {text} "), (width(text) + 2).min(cols));
                format!("\x1b[{};1H{BAR}{text}{RESET}", v.size.rows)
            }
            (None, None) => String::new(),
        };
    }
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
        out.push_str(&edit_row(v, edit, cols));
    } else {
        let icon = match v.page {
            Page { error: Some(_), .. } => "✗",
            Page { loading: true, .. } => "…",
            _ if v.bookmark => "★",
            _ => "●",
        };
        let text = v.notice.or(v.page.error.as_deref()).unwrap_or(&v.page.url);
        let mut right = String::from(match v.vpn {
            vpn::State::Off => "",
            vpn::State::Connecting => "VPN...  ",
            vpn::State::On => "VPN  ",
            vpn::State::Down => "VPN caiu  ",
        });
        if let Some(download) = v.download.filter(|_| v.notice.is_none()) {
            right.push_str(&format!("{download}  "));
        }
        if v.ads_allowed {
            right.push_str("anúncios liberados  ");
        } else if v.page.blocked > 0 {
            right.push_str(&format!("{} bloqueados  ", v.page.blocked));
        }
        if v.eco {
            right.push_str("economia  ");
        }
        right.push_str(&format!("{}  {:>3} fps ", v.mode, v.fps));
        let right = fit_right(&right, cols * 2 / 3);
        let button = if cols > 20 { FULLSCREEN } else { "" };
        let left = cols - width(&right) - width(button);
        out.push_str(&fit(&format!(" {icon} {text}"), left));
        out.push_str(&right);
        out.push_str(&format!("{BUTTON}{button}"));
    }
    out.push_str(RESET);
    out
}

/// Linha de digitação, com um aviso ou lembrete à direita se couber.
fn edit_row(v: &View, edit: &Edit, cols: usize) -> String {
    let can_mark = matches!(edit.kind, Kind::Address) && !edit.text.is_empty();
    let hint = v.notice.or(can_mark.then_some("Ctrl+B favorita"));
    let side = hint.map_or(String::new(), |h| format!(" {} ", clean(h)));
    if width(&side) * 2 > cols {
        return edit_line(edit, cols);
    }
    format!("{}{BUTTON}{side}", edit_line(edit, cols - width(&side)))
}

fn edit_line(edit: &Edit, cols: usize) -> String {
    let label = edit.label();
    if edit.is_secret() {
        let dots = "•".repeat(edit.text.len().min(cols.saturating_sub(width(&label) + 1)));
        let rest = cols.saturating_sub(width(&label) + width(&dots) + 1);
        return format!("{label}{dots}{CURSOR} {BAR}{}", " ".repeat(rest));
    }
    let room = cols.saturating_sub(width(&label) + 1);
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
    let rest = cols.saturating_sub(width(&label) + width(&before) + at.width().unwrap_or(1));
    format!("{label}{before}{CURSOR}{at}{BAR}{}", fit(&after, rest))
}

/// O que fica sobre a página: sugestões, dicas de links ou ajuda.
pub fn overlay(v: &View) -> String {
    let cols = v.size.cols as usize;
    let top = if v.edit.is_some() {
        edit_rows(v.size)
    } else {
        v.size.bars
    } as usize;
    let rows = (v.size.rows as usize).saturating_sub(top);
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
                i + 1 + top,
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
                row + v.size.bars + 1,
                col + 1,
                label.to_uppercase()
            ));
        }
    } else if let Some(list) = v.downloads {
        let empty = [("nenhum download nesta sessão".to_owned(), String::new())];
        let list = if list.is_empty() { &empty } else { list };
        let title = (
            "Downloads".to_owned(),
            "número cancela, Esc fecha".to_owned(),
        );
        for (i, (name, state)) in std::iter::once(&title).chain(list).take(rows).enumerate() {
            let half = cols / 2;
            out.push_str(&format!(
                "\x1b[{};1H{PANEL} {} {}{RESET}",
                i + 1 + top,
                fit(name, half.saturating_sub(2)),
                fit(state, cols - half),
            ));
        }
    } else if let Some(summary) = v.summary.filter(|_| !v.help) {
        let cols = summary_width(cols);
        for (i, (line, source)) in summary_lines(summary, v.size).iter().enumerate() {
            if i > 0 && source.is_none() {
                out.push_str(&format!(
                    "\x1b[{};1H{PANEL}{}{RESET}",
                    i + 1 + top,
                    underline_citations(&fit(line, cols)),
                ));
                continue;
            }
            let style = PICKED;
            out.push_str(&format!(
                "\x1b[{};1H{style}{}{RESET}",
                i + 1 + top,
                fit(line, cols),
            ));
        }
    } else if v.help {
        for (i, (keys, what)) in HELP.iter().take(rows).enumerate() {
            out.push_str(&format!(
                "\x1b[{};1H{PANEL}  {} {}{RESET}",
                i + 1 + top,
                fit(keys, 22),
                fit(what, cols.saturating_sub(25).min(50)),
            ));
        }
    }
    out
}

fn summary_width(cols: usize) -> usize {
    cols.min(100)
}

/// Linhas visíveis do painel do resumo; as das fontes dizem qual abrem.
pub fn summary_lines(s: &Summary, size: Size) -> Vec<(String, Option<usize>)> {
    let cols = summary_width(size.cols as usize);
    let rows = size.rows.saturating_sub(size.bars) as usize;
    let answer = s.answer.lock().unwrap();
    let mut body = vec![(String::new(), None)];
    let (text, picks) = split_picks(&answer.text.replace("**", ""), s.sources.len());
    body.extend(
        wrap(&join_citations(&text), cols.saturating_sub(4))
            .into_iter()
            .map(|l| (format!("  {l}"), None)),
    );
    if let Some(error) = &answer.error {
        body.extend(
            wrap(&format!("✗ {error}"), cols.saturating_sub(4))
                .into_iter()
                .map(|l| (format!("  {l}"), None)),
        );
    } else if !answer.done {
        body.push(("  ...".into(), None));
    }
    body.push((String::new(), None));
    let link = |i: usize| {
        let Source(title, url, _) = &s.sources[i];
        format!("{} {} · {title}", i + 1, block::host(url))
    };
    if !picks.is_empty() {
        body.push(("  Vale a visita".into(), None));
        for (i, reason) in &picks {
            body.push((format!("  ★ {}", link(*i)), Some(*i)));
            body.push((format!("      {reason}"), Some(*i)));
        }
        body.push((String::new(), None));
        body.push(("  Outras fontes".into(), None));
    }
    for i in 0..s.sources.len() {
        if picks.iter().all(|(p, _)| *p != i) {
            body.push((format!("  {}", link(i)), Some(i)));
        }
    }
    let room = rows.saturating_sub(2).max(1);
    let scroll = s.scroll.get().min(body.len().saturating_sub(room));
    s.scroll.set(scroll);
    let title = format!(" {} · {}", s.query, s.model);
    let help = " número ou clique abre a fonte, j k rolam, Esc fecha".to_owned();
    std::iter::once((title, None))
        .chain(body.into_iter().skip(scroll).take(room))
        .chain([(help, None)])
        .take(rows)
        .collect()
}

/// Trechos como [1] ou [2, 5], em posições de caractere.
fn citations(line: &str) -> Vec<(usize, usize)> {
    let chars: Vec<char> = line.chars().collect();
    let mut found = vec![];
    let mut open = None;
    for (i, c) in chars.iter().enumerate() {
        match c {
            '[' => open = Some(i),
            ']' => {
                if let Some(start) = open.take()
                    && chars[start + 1..i].iter().any(char::is_ascii_digit)
                {
                    found.push((start, i + 1));
                }
            }
            c if c.is_ascii_digit() || matches!(c, ',' | ' ') => {}
            _ => open = None,
        }
    }
    found
}

/// Tira os espaços de "[1, 2]", para a citação não se dividir entre linhas.
fn join_citations(text: &str) -> String {
    let marks = citations(text);
    let inside = |i| marks.iter().any(|(start, end)| (*start..*end).contains(&i));
    text.chars()
        .enumerate()
        .filter(|(i, c)| *c != ' ' || !inside(*i))
        .map(|(_, c)| c)
        .collect()
}

/// Fonte citada nesta coluna da tela, a partir de zero.
pub fn citation_at(line: &str, col: usize) -> Option<usize> {
    let mut used = 0;
    let at = line.chars().position(|c| {
        used += c.width().unwrap_or(0);
        used > col
    })?;
    let (start, end) = citations(line)
        .into_iter()
        .find(|(start, end)| (*start..*end).contains(&at))?;
    let chars: Vec<char> = line.chars().collect();
    // Da posição do clique para a esquerda até o começo do número; no
    // colchete ou no espaço, vale o número seguinte.
    let mut from = at;
    while from > start && chars[from - 1].is_ascii_digit() && chars[at].is_ascii_digit() {
        from -= 1;
    }
    let digits: String = chars[from..end]
        .iter()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let number: usize = match digits.parse() {
        Ok(n) => n,
        Err(_) => {
            let inside: String = chars[start + 1..end - 1].iter().collect();
            inside.split(',').next_back()?.trim().parse().ok()?
        }
    };
    number.checked_sub(1)
}

fn underline_citations(line: &str) -> String {
    let marks = citations(line);
    let mut out = String::new();
    for (i, c) in line.chars().enumerate() {
        if marks.iter().any(|(start, _)| *start == i) {
            out.push_str(LINK);
        }
        out.push(c);
        if marks.iter().any(|(_, end)| *end == i + 1) {
            out.push_str(PANEL);
        }
    }
    out
}

/// Quebra em linhas por palavras; as maiores que a linha são cortadas.
fn wrap(text: &str, cols: usize) -> Vec<String> {
    let cols = cols.max(2);
    let mut lines = vec![];
    for paragraph in text.trim().lines() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            if !line.is_empty() && width(&line) + 1 + width(word) > cols {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            for c in word.chars() {
                if width(&line) + c.width().unwrap_or(0) > cols {
                    lines.push(std::mem::take(&mut line));
                }
                line.push(c);
            }
        }
        lines.push(line);
    }
    lines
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
    fn citations_are_clickable() {
        let line = "  日本 [1], ver [2, 15] e [nota] [x1].";
        let at = |text: &str| {
            let byte = line.find(text).unwrap();
            citation_at(line, width(&line[..byte]))
        };
        assert_eq!(
            (at("[1]"), at("1]"), at("], ver")),
            (Some(0), Some(0), Some(0))
        );
        assert_eq!(
            (at("2, 15"), at("15]"), at("5] e")),
            (Some(1), Some(14), Some(14))
        );
        assert_eq!((at("ver"), at("nota"), at("x1")), (None, None, None));
        assert_eq!(citation_at(line, 500), None);
        assert_eq!(join_citations("a b [1, 2,  3] [x y]"), "a b [1,2,3] [x y]");
    }

    #[test]
    fn wrapping() {
        assert_eq!(
            wrap("um dois três\n\nquatro", 8),
            ["um dois", "três", "", "quatro"]
        );
        assert_eq!(wrap("a abcdefghij", 4), ["a", "abcd", "efgh", "ij"]);
        // Japonês não usa espaços e ocupa duas colunas por letra.
        assert_eq!(wrap("日本語", 5), ["日本", "語"]);
        assert!(wrap("", 5).is_empty());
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
                text: text.clone().into(),
                cursor,
                ..Default::default()
            };
            let line = edit_line(&edit, 40).replace(CURSOR, "").replace(BAR, "");
            assert_eq!(width(&line), 40);
        }
        let secret = Edit {
            kind: Kind::Unlock(crate::app::After::Fill),
            text: text.into(),
            ..Default::default()
        };
        let line = edit_line(&secret, 40).replace(CURSOR, "").replace(BAR, "");
        assert!(width(&line) == 40 && !line.contains("longo"));
    }
}
