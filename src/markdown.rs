//! Just enough markdown for a decision's context and its thread: headings, bullets and
//! numbered items (nested by indent), pipe tables, fenced code, inline code and bold, wrapped
//! to the card's width so the back knows how far it can scroll.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::theme;

pub fn render(text: &str, width: u16) -> Vec<Line<'static>> {
    let width = usize::from(width.max(10));
    let base = Style::new().fg(theme::TEXT);
    let mut out = Vec::new();
    let mut fenced = false;
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            out.extend(code_rows(line, width));
            continue;
        }
        if line.is_empty() {
            out.push(Line::default());
            continue;
        }
        if is_table_row(line) {
            let start = i - 1;
            while i < lines.len() && is_table_row(lines[i]) {
                i += 1;
            }
            out.extend(table(&lines[start..i], width, base));
            continue;
        }
        if let Some(h) = heading(line) {
            let style = Style::new().fg(theme::BLUE).add_modifier(Modifier::BOLD);
            out.extend(wrap("", inline(h, style), width));
            continue;
        }
        let (prefix, body) = item(line);
        out.extend(wrap(&prefix, inline(body, base), width));
    }
    out
}

/// A line's lead: its indent (two spaces per level, at most four levels) plus `• ` for a
/// `- `/`* ` bullet or `N. ` for a numbered item; wrapped rows indent under the text.
fn item(line: &str) -> (String, &str) {
    let rest = line.trim_start();
    let pad = " ".repeat((line.len() - rest.len()).min(8) / 2 * 2);
    if let Some(b) = rest.strip_prefix("- ").or_else(|| rest.strip_prefix("* ")) {
        return (format!("{pad}• "), b);
    }
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if (1..=3).contains(&digits)
        && let Some(b) = rest[digits..]
            .strip_prefix(". ")
            .or_else(|| rest[digits..].strip_prefix(") "))
    {
        return (format!("{pad}{}. ", &rest[..digits]), b);
    }
    (pad, rest)
}

fn is_table_row(line: &str) -> bool {
    let t = line.trim();
    t.len() > 1 && t.starts_with('|') && t.ends_with('|')
}

fn cells(row: &str) -> Vec<&str> {
    let t = row.trim();
    t[1..t.len() - 1].split('|').map(str::trim).collect()
}

fn is_rule(cells: &[&str]) -> bool {
    cells.iter().all(|c| {
        let c = c.trim_matches(':');
        !c.is_empty() && c.chars().all(|ch| ch == '-')
    })
}

/// A pipe table with its columns padded to the widest cell and the header bold. When it is
/// wider than the card, each row becomes a bullet of `header: cell` pairs instead.
fn table(rows: &[&str], width: usize, base: Style) -> Vec<Line<'static>> {
    let rows: Vec<Vec<&str>> = rows.iter().map(|r| cells(r)).collect();
    let header = rows.len() > 1 && is_rule(&rows[1]);
    let body: Vec<&Vec<&str>> = rows
        .iter()
        .enumerate()
        .filter(|(i, r)| !(header && *i == 1) && !is_rule(r))
        .map(|(_, r)| r)
        .collect();
    let cols = body.iter().map(|r| r.len()).max().unwrap_or(0);
    let text_width = |c: &str| {
        inline(c, base)
            .iter()
            .map(|(t, _)| t.width())
            .sum::<usize>()
    };
    let mut widths = vec![0; cols];
    for r in &body {
        for (j, c) in r.iter().enumerate() {
            widths[j] = widths[j].max(text_width(c));
        }
    }
    let bold = base.add_modifier(Modifier::BOLD);
    let rule = Style::new().fg(theme::MUTED);
    let total = widths.iter().sum::<usize>() + 3 * cols.saturating_sub(1);
    if total > width {
        let names: Vec<&str> = if header { rows[0].clone() } else { vec![] };
        let mut out = Vec::new();
        for (i, r) in body.iter().enumerate() {
            if header && i == 0 {
                continue;
            }
            let mut spans = Vec::new();
            for (j, c) in r.iter().enumerate() {
                if j > 0 {
                    spans.push((" · ".to_string(), rule));
                }
                if let Some(n) = names.get(j).filter(|n| !n.is_empty()) {
                    spans.extend(inline(n, bold));
                    spans.push((": ".to_string(), bold));
                }
                spans.extend(inline(c, base));
            }
            out.extend(wrap("• ", spans, width));
        }
        return out;
    }
    let mut out = Vec::new();
    for (i, r) in body.iter().enumerate() {
        let style = if header && i == 0 { bold } else { base };
        let mut spans = Vec::new();
        for (j, w) in widths.iter().enumerate() {
            if j > 0 {
                spans.push(Span::styled(" │ ", rule));
            }
            let c = r.get(j).copied().unwrap_or("");
            for (t, s) in inline(c, style) {
                spans.push(Span::styled(t, s));
            }
            spans.push(Span::raw(" ".repeat(w - text_width(c))));
        }
        out.push(finish(spans));
        if header && i == 0 {
            let line: Vec<String> = widths.iter().map(|w| "─".repeat(*w)).collect();
            out.push(Line::styled(line.join("─┼─"), rule));
        }
    }
    out
}

/// A code line split by display width, never at spaces only, so a command is never clipped;
/// rows after the first start with `↪ ` so they read as one line.
fn code_rows(line: &str, width: usize) -> Vec<Line<'static>> {
    const FIRST: &str = "  ";
    const NEXT: &str = "  ↪ ";
    let style = Style::new().fg(theme::CODE);
    let mut rows = Vec::new();
    let (mut prefix, mut cur, mut used) = (FIRST, String::new(), 0);
    for c in line.chars() {
        let w = UnicodeWidthChar::width(c).unwrap_or(0);
        let room = width.saturating_sub(prefix.width()).max(1);
        if used + w > room && !cur.is_empty() {
            rows.push(Line::styled(format!("{prefix}{cur}"), style));
            (prefix, cur, used) = (NEXT, String::new(), 0);
        }
        cur.push(c);
        used += w;
    }
    rows.push(Line::styled(format!("{prefix}{cur}"), style));
    rows
}

fn heading(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches('#');
    (rest.len() < line.len() && rest.starts_with(' ')).then(|| rest.trim_start())
}

fn inline(text: &str, base: Style) -> Vec<(String, Style)> {
    let style = |bold: bool, code: bool| {
        if code {
            Style::new().fg(theme::CODE)
        } else if bold {
            base.add_modifier(Modifier::BOLD)
        } else {
            base
        }
    };
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut bold, mut code) = (false, false);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let toggle_bold = c == '*' && !code && chars.peek() == Some(&'*');
        if c == '`' || toggle_bold {
            if !cur.is_empty() {
                out.push((std::mem::take(&mut cur), style(bold, code)));
            }
            if toggle_bold {
                chars.next();
                bold = !bold;
            } else {
                code = !code;
            }
            continue;
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        out.push((cur, style(bold, code)));
    }
    out
}

fn wrap(prefix: &str, spans: Vec<(String, Style)>, width: usize) -> Vec<Line<'static>> {
    let indent = " ".repeat(prefix.width());
    let mut lines = Vec::new();
    let mut line = vec![Span::raw(prefix.to_string())];
    let mut used = prefix.width();
    for (text, style) in spans {
        for word in text.split_inclusive(' ') {
            let need = word.trim_end().width();
            if used + need > width && used > indent.len() {
                lines.push(finish(std::mem::replace(
                    &mut line,
                    vec![Span::raw(indent.clone())],
                )));
                used = indent.len();
            }
            let word = if used == indent.len() {
                word.trim_start()
            } else {
                word
            };
            used += word.width();
            line.push(Span::styled(word.to_string(), style));
        }
    }
    lines.push(finish(line));
    lines
}

fn finish(mut spans: Vec<Span<'static>>) -> Line<'static> {
    spans.retain(|s| !s.content.is_empty());
    if let Some(last) = spans.last_mut() {
        last.content = last.content.trim_end().to_string().into();
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Modifier;

    fn plain(lines: &[Line]) -> Vec<String> {
        lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn headings_lose_their_hashes_and_turn_bold() {
        let l = render("### Why", 40);
        assert_eq!(plain(&l), ["Why"]);
        assert!(l[0].spans[0].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(l[0].spans[0].style.fg, Some(theme::BLUE));
    }

    #[test]
    fn bullets_get_a_dot_and_wrapped_lines_indent_under_it() {
        assert_eq!(
            plain(&render("- one two three four five six", 14)),
            ["• one two", "  three four", "  five six"]
        );
    }

    #[test]
    fn inline_code_and_bold_lose_their_markers() {
        let l = render("a **two** and `x`", 40);
        assert_eq!(plain(&l), ["a two and x"]);
        let bold = l[0]
            .spans
            .iter()
            .find(|s| s.content.contains("two"))
            .unwrap();
        assert!(bold.style.add_modifier.contains(Modifier::BOLD));
        let code = l[0].spans.iter().find(|s| s.content.contains('x')).unwrap();
        assert_eq!(code.style.fg, Some(theme::CODE));
    }

    #[test]
    fn fences_are_dropped_and_their_lines_kept_as_code() {
        let l = render("```\nlet x = 1;\n```", 40);
        assert_eq!(plain(&l), ["  let x = 1;"]);
        assert_eq!(l[0].style.fg, Some(theme::CODE));
    }

    #[test]
    fn long_fenced_lines_wrap_with_a_marker() {
        let cmd = "kubectl --context prod01 -n ecfx exec deploy/ecfx-admin -- python3 -c 'x'";
        let l = plain(&render(&format!("```\n{cmd}\n```"), 30));
        assert!(l.len() > 1, "{l:?}");
        assert!(l[0].starts_with("  ") && !l[0].starts_with("  ↪"));
        assert!(l[1..].iter().all(|r| r.starts_with("  ↪ ")), "{l:?}");
        assert!(l.iter().all(|r| r.width() <= 30), "{l:?}");
        let joined: String = l
            .iter()
            .enumerate()
            .map(|(i, r)| {
                if i == 0 {
                    &r[2..]
                } else {
                    &r["  ↪ ".len()..]
                }
            })
            .collect();
        assert_eq!(joined, cmd);
    }

    #[test]
    fn long_fenced_word_wraps_by_character() {
        let token = "a".repeat(60);
        let l = plain(&render(&format!("```\n{token}\n```"), 30));
        assert_eq!(l.len(), 3, "{l:?}");
        assert!(l.iter().all(|r| r.width() <= 30), "{l:?}");
    }

    #[test]
    fn blank_lines_stay() {
        assert_eq!(plain(&render("a\n\nb", 40)), ["a", "", "b"]);
    }

    #[test]
    fn a_word_longer_than_the_width_gets_its_own_line() {
        let url = "https://gitlab.com/acme/acme-backend/-/merge_requests/870#note_4026396373";
        assert_eq!(
            plain(&render(&format!("see {url} now"), 20)),
            ["see", url, "now"]
        );
    }

    #[test]
    fn numbered_items_keep_their_number_and_indent_wrapped_rows() {
        assert_eq!(
            plain(&render("1. one two three four\n2) five", 14)),
            ["1. one two", "   three four", "2. five"]
        );
        assert_eq!(plain(&render("2026 was a year", 40)), ["2026 was a year"]);
    }

    #[test]
    fn nested_items_indent_by_level() {
        assert_eq!(
            plain(&render("- a\n  - b\n    1. c\n  more about b", 40)),
            ["• a", "  • b", "    1. c", "  more about b"]
        );
    }

    #[test]
    fn a_table_lines_up_its_columns() {
        let md = "| job | before | after |\n|---|---:|---|\n| `audit` | 309 s | 1012 s |\n| build | 12 s | 9 s |";
        let l = render(md, 60);
        assert_eq!(
            plain(&l),
            [
                "job   │ before │ after",
                "──────┼────────┼───────",
                "audit │ 309 s  │ 1012 s",
                "build │ 12 s   │ 9 s",
            ]
        );
        assert!(l[0].spans[0].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(l[2].spans[0].style.fg, Some(theme::CODE));
    }

    #[test]
    fn a_table_wider_than_the_card_becomes_bullets() {
        let md = "| job | what changed |\n|---|---|\n| audit | made interruptible in round three |";
        assert_eq!(
            plain(&render(md, 30)),
            [
                "• job: audit · what changed:",
                "  made interruptible in round",
                "  three"
            ]
        );
    }

    #[test]
    fn the_fixture_context_renders() {
        let ctx = "### Why\n\nThe reviewer asked for **two** paths.\n\n- `fallbackMeter` misses the DMS save\n- the retry path\n\n```\ncode line\n```";
        assert_eq!(
            plain(&render(ctx, 60)),
            [
                "Why",
                "",
                "The reviewer asked for two paths.",
                "",
                "• fallbackMeter misses the DMS save",
                "• the retry path",
                "",
                "  code line"
            ]
        );
    }
}
