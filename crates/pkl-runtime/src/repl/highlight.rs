//! REPL syntax highlighting and backtick bolding matching Pkl 0.32.0 `Repl.kt`
//! and `SyntaxHighlighter.java`.

use crate::diagnostic::ansi::{AnsiCode, AnsiCodeSet, AnsiStringBuilder};
use crate::value::PklString;

/// Applies Pkl 0.32.0 `SyntaxHighlighter` ANSI styling to Pkl source / rendered value text.
pub fn syntax_highlight(source: &str, use_color: bool) -> String {
    let mut sb = AnsiStringBuilder::new(use_color);
    let pkl = PklString::from(source);
    crate::diagnostic::highlight::write_to(&mut sb, &pkl);
    sb.finish_pkl().to_java_utf8()
}

/// Formats the `pkl{n}> ` prompt, applying `FAINT` (`\x1b[2m...\x1b[0m`) only when
/// `faint_prompt` is `true` (matching JLine's `AttributedString.toAnsi(terminal)` behavior:
/// colored only when `color == true` AND the terminal is color-capable, not dumb/piped).
pub fn format_prompt(request_id: usize, continuation: bool, faint_prompt: bool) -> String {
    let text = if continuation {
        " ".repeat(format!("pkl{request_id}> ").len())
    } else {
        format!("pkl{request_id}> ")
    };
    if faint_prompt {
        let mut sb = AnsiStringBuilder::new(true);
        sb.append_styled(AnsiCodeSet::of(AnsiCode::Faint), &text);
        sb.finish_pkl().to_java_utf8()
    } else {
        text
    }
}

/// Replicates `Repl.kt:250-266`'s unconditional backtick-splitting bold highlighter.
///
/// Upstream Kotlin uses `str.split("`", "```")`, where the shorter delimiter `` ` `` is
/// checked BEFORE `` ``` `` at every index. Consequently:
/// - Single backticks `` `foo` `` wrap `foo` in `\x1b[1mfoo\x1b[22m`.
/// - Triple backticks `` ```code``` `` split into `["", "", "", "code", "", "", ""]`,
///   producing `\x1b[1m\x1b[22m\x1b[1mcode\x1b[22m\x1b[1m\x1b[22m` (matching live Pkl 0.32.0
///   byte-for-byte, even when `--color never` or piped!).
pub fn highlight_backticks(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    let mut bold = false;
    for part in input.split('`') {
        if bold {
            out.push_str("\x1b[1m");
            out.push_str(part);
            out.push_str("\x1b[22m");
        } else {
            out.push_str(part);
        }
        bold = !bold;
    }
    out
}

/// Strips the synthetic `` `THE REPL TEXT EXPR` =  `` expression preamble and its matching
/// caret-line indentation from a rendered Pkl diagnostic (`StackTraceRenderer.java:186-205`).
///
/// Only strips when the source line content after `<lineno> | ` actually starts with the
/// synthetic preamble, and strips only that leading prefix so literal occurrences inside
/// expressions or strings are preserved.
pub fn strip_expression_preamble(rendered: &str) -> String {
    const PREAMBLE: &str = crate::vm::repl::REPL_EXPR_PREAMBLE;
    let spaces = " ".repeat(PREAMBLE.len());
    // Apple Pkl 0.32.1 (0237938b) strips `EXPRESSION_PREAMBLE` inside
    // `StackTraceRenderer` rather than post-splitting in `ReplServer`, so
    // preserve exact trailing newline semantics (including ANSI-colored errors
    // ending with `\n\x1b[0m` with no trailing `\n` after the reset code).
    let lines: Vec<&str> = rendered.split('\n').collect();
    let mut out = String::with_capacity(rendered.len());
    let mut i = 0;
    while i < lines.len() {
        if i > 0 {
            out.push('\n');
        }
        let line = lines[i];
        let stripped_line = strip_leading_preamble_after_gutter(line, PREAMBLE);
        if let Some(new_line) = stripped_line {
            out.push_str(&new_line);
            if i + 1 < lines.len() {
                out.push('\n');
                let decoration = lines[i + 1];
                out.push_str(&decoration.replacen(&spaces, "", 1));
                i += 2;
                continue;
            }
        } else {
            out.push_str(line);
        }
        i += 1;
    }
    out
}

fn strip_leading_preamble_after_gutter(line: &str, preamble: &str) -> Option<String> {
    let sep = " | ";
    let sep_idx = line.find(sep)?;
    let rest = &line[sep_idx + sep.len()..];
    // Preserve ANSI reset/styling sequences that immediately close the line-number
    // gutter (e.g. `\x1b[2m1 | \x1b[0m`) before the source text begins.
    let mut start = 0;
    let mut lead = rest.char_indices().peekable();
    while let Some(&(_, ch)) = lead.peek() {
        if ch == '\x1b' {
            let mut probe = lead.clone();
            probe.next();
            if probe.peek().is_some_and(|(_, next)| *next == '[') {
                lead.next();
                lead.next();
                for (seq_idx, seq_ch) in lead.by_ref() {
                    start = seq_idx + seq_ch.len_utf8();
                    if ('@'..='~').contains(&seq_ch) {
                        break;
                    }
                }
                continue;
            }
        }
        break;
    }
    let prefix = &line[..sep_idx + sep.len() + start];
    let body = &rest[start..];
    if let Some(after) = body.strip_prefix(preamble) {
        return Some(format!("{prefix}{after}"));
    }
    // Also handle ANSI-colored source lines where syntax-highlighting escape codes wrap
    // `` `THE REPL TEXT EXPR` =  `` immediately after the line-number gutter.
    let mut visible = String::new();
    let mut bytes = body.char_indices().peekable();
    let mut cut_at = None;
    while let Some((idx, ch)) = bytes.next() {
        if ch == '\x1b' && bytes.peek().is_some_and(|(_, next)| *next == '[') {
            bytes.next();
            for (_, seq_ch) in bytes.by_ref() {
                if ('@'..='~').contains(&seq_ch) {
                    break;
                }
            }
            continue;
        }
        visible.push(ch);
        if !preamble.starts_with(visible.as_str()) {
            return None;
        }
        if visible.len() == preamble.len() {
            cut_at = Some(idx + ch.len_utf8());
            break;
        }
    }
    let cut = cut_at?;
    Some(format!("{prefix}{}", &body[cut..]))
}
