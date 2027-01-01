//! What a model writes, taken apart so that a page can show it: models write
//! Markdown. Only what helps to read an answer is known. Links stay plain
//! text, because text from elsewhere can lead a model. Nothing here is HTML;
//! the templates escape every word.

use spawn_api::desk;

/// A piece of an answer.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Block {
    Text(Vec<Span>),
    Heading(Vec<Span>),
    /// A list; numbered from the first number, if there is one.
    List(Option<u32>, Vec<Vec<Span>>),
    Code(String),
    /// The head, then the rows.
    Table(Vec<Vec<Span>>, Vec<Vec<Vec<Span>>>),
}

/// Words in a line.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Span {
    Plain(String),
    Strong(String),
    Code(String),
}

fn line(spans: &[Span]) -> Vec<desk::Span> {
    spans
        .iter()
        .map(|span| {
            let (text, strong, code) = match span {
                Span::Plain(text) => (text, false, false),
                Span::Strong(text) => (text, true, false),
                Span::Code(text) => (text, false, true),
            };
            desk::Span {
                text: text.clone(),
                strong,
                code,
            }
        })
        .collect()
}

impl From<&Block> for desk::Block {
    fn from(block: &Block) -> Self {
        let lines = |all: &[Vec<Span>]| all.iter().map(|spans| line(spans)).collect();
        match block {
            Block::Text(spans) => Self::Text(line(spans)),
            Block::Heading(spans) => Self::Heading(line(spans)),
            Block::Code(code) => Self::Code(code.clone()),
            Block::List(first, items) => Self::List {
                first: *first,
                items: lines(items),
            },
            Block::Table(head, rows) => Self::Table {
                head: lines(head),
                rows: rows.iter().map(|row| lines(row)).collect(),
            },
        }
    }
}

pub(super) fn read(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut words: Vec<&str> = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let bare = line.trim();
        if let Some(fence) = fence(bare) {
            end(&mut words, &mut blocks);
            let code: Vec<_> = lines.by_ref().take_while(|l| l.trim() != fence).collect();
            blocks.push(Block::Code(code.join("\n")));
        } else if bare.is_empty() || is_rule(bare) {
            end(&mut words, &mut blocks);
        } else if let Some(title) = heading(bare) {
            end(&mut words, &mut blocks);
            blocks.push(Block::Heading(spans(title)));
        } else if bare.starts_with('|') && lines.peek().is_some_and(|next| is_divider(next)) {
            end(&mut words, &mut blocks);
            lines.next();
            let mut rows = Vec::new();
            while let Some(row) = lines.next_if(|next| next.trim().starts_with('|')) {
                rows.push(cells(row));
            }
            blocks.push(Block::Table(cells(bare), rows));
        } else if let Some((number, item)) = item(bare) {
            end(&mut words, &mut blocks);
            let mut item = item.to_owned();
            // The rest of an item is indented.
            while let Some(more) = lines.next_if(|next| {
                next.starts_with("  ")
                    && !next.trim().is_empty()
                    && self::item(next.trim()).is_none()
                    && fence(next.trim()).is_none()
            }) {
                item.push('\n');
                item.push_str(more.trim());
            }
            match blocks.last_mut() {
                Some(Block::List(first, items)) if first.is_some() == number.is_some() => {
                    items.push(spans(&item));
                }
                _ => blocks.push(Block::List(number, vec![spans(&item)])),
            }
        } else {
            words.push(line);
        }
    }
    end(&mut words, &mut blocks);
    blocks
}

fn end(words: &mut Vec<&str>, blocks: &mut Vec<Block>) {
    if !words.is_empty() {
        blocks.push(Block::Text(spans(&words.join("\n"))));
        words.clear();
    }
}

fn fence(line: &str) -> Option<&'static str> {
    ["```", "~~~"]
        .into_iter()
        .find(|mark| line.starts_with(mark))
}

fn is_rule(line: &str) -> bool {
    line.len() >= 3
        && ["-", "*", "_"]
            .iter()
            .any(|mark| line.replace(mark, "").is_empty())
}

fn heading(line: &str) -> Option<&str> {
    let title = line.trim_start_matches('#');
    let depth = line.len() - title.len();
    ((1..=6).contains(&depth) && title.starts_with(' ')).then(|| title.trim())
}

fn item(line: &str) -> Option<(Option<u32>, &str)> {
    for mark in ["- ", "* ", "• "] {
        if let Some(item) = line.strip_prefix(mark) {
            return Some((None, item.trim()));
        }
    }
    let (number, item) = line.split_once(". ").or_else(|| line.split_once(") "))?;
    let short = number.len() <= 3 && number.bytes().all(|b| b.is_ascii_digit());
    Some((Some(number.parse().ok().filter(|_| short)?), item.trim()))
}

fn is_divider(line: &str) -> bool {
    let line = line.trim();
    line.starts_with('|') && line.contains('-') && line.chars().all(|c| "|-: ".contains(c))
}

fn cells(row: &str) -> Vec<Vec<Span>> {
    let row = row.trim().trim_start_matches('|');
    let row = row.strip_suffix('|').unwrap_or(row);
    // An escaped bar belongs to the words.
    row.replace("\\|", "\u{0}")
        .split('|')
        .map(|cell| spans(&cell.trim().replace('\u{0}', "|")))
        .collect()
}

fn spans(text: &str) -> Vec<Span> {
    let mut found = Vec::new();
    let mut plain = String::new();
    let mut rest = text;
    while let Some(next) = rest.chars().next() {
        let marked = [("**", true), ("`", false)]
            .into_iter()
            .find_map(|(mark, strong)| {
                let (inner, after) = rest.strip_prefix(mark)?.split_once(mark)?;
                let fits = !inner.is_empty() && !(strong && inner.starts_with(' '));
                fits.then_some((inner, after, strong))
            });
        let Some((inner, after, strong)) = marked else {
            plain.push(next);
            rest = &rest[next.len_utf8()..];
            continue;
        };
        if !plain.is_empty() {
            found.push(Span::Plain(std::mem::take(&mut plain)));
        }
        found.push(if strong {
            Span::Strong(inner.replace('`', ""))
        } else {
            Span::Code(inner.to_owned())
        });
        rest = after;
    }
    if !plain.is_empty() {
        found.push(Span::Plain(plain));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(text: &str) -> Vec<Span> {
        vec![Span::Plain(text.into())]
    }

    #[test]
    fn an_answer_is_taken_apart() {
        let text = "## Drives\nDrive **C** is `full`:\n\n| Name | Free |\n|---|--:|\n| C | 7 \\| 8 |\n\n1. Empty it\n   today\n2. Look again\n- one\n---\n```powershell\nGet-PSDrive | ft\n\n**x**\n```\nDone.";
        assert_eq!(
            read(text),
            [
                Block::Heading(plain("Drives")),
                Block::Text(vec![
                    Span::Plain("Drive ".into()),
                    Span::Strong("C".into()),
                    Span::Plain(" is ".into()),
                    Span::Code("full".into()),
                    Span::Plain(":".into()),
                ]),
                Block::Table(
                    vec![plain("Name"), plain("Free")],
                    vec![vec![plain("C"), plain("7 | 8")]],
                ),
                Block::List(Some(1), vec![plain("Empty it\ntoday"), plain("Look again")]),
                Block::List(None, vec![plain("one")]),
                Block::Code("Get-PSDrive | ft\n\n**x**".into()),
                Block::Text(plain("Done.")),
            ]
        );
    }

    /// Words come while they are written, and commands have stars in them.
    #[test]
    fn what_is_not_finished_or_not_markdown_stays_as_it_is() {
        for text in [
            "**not yet",
            "2 * 3 ** 4",
            "`half",
            "#1 of 3",
            "[a](http://b)",
            "|",
            "1.5 GB",
        ] {
            assert_eq!(read(text), [Block::Text(plain(text))], "{text}");
        }
        assert_eq!(read("```\nhalf"), [Block::Code("half".into())]);
        assert_eq!(read(" \n\n"), []);
    }
}
