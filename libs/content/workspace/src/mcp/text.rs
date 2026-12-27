use lb_rs::model::thread::{Body, Buffer, Item};

const THREAD_HEADING: usize = 60;
const PAGE: usize = 12 * 1024;
const SNIPPET: usize = 80;

pub(super) fn page(path: &str, text: &str, line: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    if line > total {
        return format!("{path} has {total} lines");
    }
    let table = path.ends_with(".csv") || path.ends_with(".tsv");
    let mut out = String::new();
    if table && line > 1 {
        out.push_str(lines[0]);
        out.push('\n');
    }
    let mut last = line - 1;
    for l in &lines[line - 1..] {
        if last >= line && out.len() + l.len() + 1 > PAGE {
            break;
        }
        out.push_str(l);
        out.push('\n');
        last += 1;
    }
    let where_ = if last < total {
        format!("lines {line} to {last} of {total}; read on with line {}", last + 1)
    } else {
        format!("lines {line} to {last} of {total}")
    };
    format!("{out}({where_})")
}

pub(super) fn snippet(text: &str, at: usize) -> String {
    let mut start = at.saturating_sub(SNIPPET);
    while !text.is_char_boundary(start) {
        start -= 1;
    }
    let mut end = (at + SNIPPET).min(text.len());
    while !text.is_char_boundary(end) {
        end += 1;
    }
    let mut s = text[start..end]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if start > 0 {
        s.insert(0, '…');
    }
    if end < text.len() {
        s.push('…');
    }
    s
}

pub(super) fn headings(text: &str) -> Vec<(usize, usize, &str)> {
    let mut out = Vec::new();
    let mut fenced = false;
    for (at, line) in text.lines().enumerate() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let level = line.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&level) && line[level..].starts_with(' ') {
            out.push((at, level, line[level..].trim()));
        }
    }
    out
}

pub(super) fn outline(text: &str) -> String {
    let lines: Vec<String> = headings(text)
        .into_iter()
        .map(|(_, level, h)| {
            let size = section_of(text, h).map_or(0, |s| s.len());
            format!("{}{h} ({size} bytes)", "  ".repeat(level - 1))
        })
        .collect();
    if lines.is_empty() { "(no headings)".into() } else { lines.join("\n") }
}

pub(super) fn section_of(text: &str, section: &str) -> Option<String> {
    let wanted = section.trim().trim_start_matches('#').trim().to_lowercase();
    let all = headings(text);
    let named = |h: &&(usize, usize, &str)| h.2.to_lowercase() == wanted;
    let mut holding = all.iter().filter(|h| h.2.to_lowercase().contains(&wanted));
    let &(from, level, _) = match (all.iter().find(named), holding.next(), holding.next()) {
        (Some(named), ..) => named,
        (None, Some(only), None) if !wanted.is_empty() => only,
        _ => return None,
    };
    let next = all
        .iter()
        .find(|&&(at, other, _)| at > from && other <= level);
    let lines: Vec<&str> = text.lines().collect();
    Some(lines[from..next.map_or(lines.len(), |&(at, ..)| at)].join("\n"))
}

pub(super) fn truncate(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_string();
    }
    let mut end = cap;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n(truncated)", &text[..end])
}

pub(super) fn thread_text(thread: &Buffer) -> String {
    let mut out = String::new();
    for turn in thread.turns() {
        let when = chrono::DateTime::from_timestamp_millis(turn.start.ts)
            .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default();
        let line = turn.prompt.lines().next().unwrap_or_default();
        let opening: String = line.chars().take(THREAD_HEADING).collect();
        let (by, text) = (&turn.start.by, turn.prompt);
        out.push_str(&format!("## {when} {by}: {opening}\n\n{text}\n\n"));
        for line in thread.lines() {
            match &line.body {
                Body::Item { turn: of, agent: None, item } if *of == turn.id => match item {
                    Item::Said { text, .. } if !text.is_empty() => {
                        out.push_str(&format!("{text}\n\n"))
                    }
                    Item::Call { name, title, .. } => {
                        out.push_str(&format!("- `{name}` {title}\n\n"))
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTE: &str = "intro\n\n# Plan\n\nstep one\n\n## Details\n\nfine print\n\n```\n# not a heading\n```\n\n# Other\n\nend\n";

    #[test]
    fn outline_skips_fences() {
        let sizes: Vec<usize> = ["Plan", "Details", "Other"]
            .iter()
            .map(|h| section_of(NOTE, h).unwrap().len())
            .collect();
        assert_eq!(
            outline(NOTE),
            format!(
                "Plan ({} bytes)\n  Details ({} bytes)\nOther ({} bytes)",
                sizes[0], sizes[1], sizes[2]
            )
        );
    }

    #[test]
    fn section_runs_to_the_next_heading_of_equal_or_higher_level() {
        assert_eq!(
            section_of(NOTE, "plan").unwrap(),
            "# Plan\n\nstep one\n\n## Details\n\nfine print\n\n```\n# not a heading\n```\n"
        );
        assert_eq!(
            section_of(NOTE, "## Details").unwrap(),
            "## Details\n\nfine print\n\n```\n# not a heading\n```\n"
        );
        assert!(section_of(NOTE, "nope").is_none());
        assert_eq!(section_of("# The plan\n\n# The trip\n", "the"), None);
    }

    #[test]
    fn a_page_says_where_it_ends_and_repeats_a_tables_header() {
        let rows: String = (0..2000).map(|i| format!("{i},{}\n", i * 3)).collect();
        let text = format!("id,amount\n{rows}");
        let first = page("/t.csv", &text, 1);
        assert!(first.starts_with("id,amount\n0,0\n"));
        assert!(first.contains("of 2001; read on with line "), "{}", &first[first.len() - 60..]);
        assert!(page("/t.csv", &text, 1500).starts_with("id,amount\n1498,4494"));
        assert!(page("/t.csv", &text, 1995).ends_with("(lines 1995 to 2001 of 2001)"));
        assert_eq!(page("/t.csv", &text, 3000), "/t.csv has 2001 lines");
    }

    #[test]
    fn a_snippet_lands_on_character_boundaries() {
        let text = format!("{} The Pricing Decision was final. {}", "ü".repeat(90), "é".repeat(90));
        let at = text.find("Pricing").unwrap();
        for nudge in 0..3 {
            let s = snippet(&text, at + nudge);
            assert!(s.contains("Pricing Decision") && s.starts_with('…') && s.ends_with('…'));
        }
        assert_eq!(snippet("short", 2), "short");
    }

    #[test]
    fn a_thread_has_a_section_for_each_message() {
        use lb_rs::Uuid;
        use lb_rs::model::thread::Line;
        let mut thread = Buffer::default();
        let mut push = |body| {
            let line = Line { id: Uuid::new_v4(), ts: 0, by: "u".into(), device: "d".into(), body };
            thread.push(line);
        };
        for (prompt, answer) in [
            ("plan the Hartford trip\nwith the dog", "Booked the sitter."),
            ("now the Seattle talk", "Rehearse twice."),
        ] {
            let turn = Uuid::new_v4();
            push(Body::Start {
                turn,
                prompt: prompt.into(),
                checkout: None,
                model: None,
                effort: None,
                permission: None,
                service_tier: None,
                from: None,
            });
            let item = Item::Said { text: answer.into(), model: "m".into() };
            push(Body::Item { turn, agent: None, item });
        }
        let text = thread_text(&thread);
        let found = headings(&text);
        assert_eq!(found.len(), 2);
        assert!(found[0].2.ends_with("u: plan the Hartford trip"), "{}", found[0].2);
        let hartford = section_of(&text, "hartford").unwrap();
        assert!(hartford.contains("with the dog") && hartford.contains("Booked the sitter."));
        assert!(!hartford.contains("Seattle"));
        assert_eq!(section_of(&text, "the"), None);
    }
}
