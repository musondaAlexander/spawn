//! `cargo xtask site`: puts the website together in `target/site/`, from
//! `site/` (copied as it is) and the guide in `docs/guide/` (Markdown, so it
//! also reads well on GitHub). `.github/workflows/site.yml` publishes it.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

use pulldown_cmark::{CowStr, Event, Options, Parser, Tag, TagEnd, html};

use crate::workspace_root;

/// The guide's pages in order: file in `docs/guide/` and name in the menu.
/// The first is also the guide's front page.
const GUIDE: [(&str, &str); 11] = [
    ("install", "Install"),
    ("connect", "Connect a computer"),
    ("server", "Set up a server"),
    ("files", "Move files"),
    ("tickets", "Tickets"),
    ("screen", "See a screen"),
    ("assistant", "Assistant"),
    ("commands", "Commands"),
    ("claude-code", "Claude Code"),
    ("settings", "Settings and files"),
    ("troubleshooting", "Troubleshooting"),
];
const SOURCE: &str = "https://github.com/musondaAlexander/spawn/blob/main/";

/// Runs the task.
pub fn run() -> ExitCode {
    match build(&workspace_root()) {
        Ok(out) => {
            println!("site: ready: {}", out.join("index.html").display());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("site: {err}");
            ExitCode::FAILURE
        }
    }
}

fn read(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|err| format!("cannot read {}: {err}", path.display()))
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    fs::write(path, text).map_err(|err| format!("cannot write {}: {err}", path.display()))
}

/// Copies `from` into `to`, except the page parts (`_*.html`).
fn copy(from: &Path, to: &Path) -> Result<(), String> {
    let cannot = |err: std::io::Error| format!("cannot copy {}: {err}", from.display());
    fs::create_dir_all(to).map_err(cannot)?;
    for entry in fs::read_dir(from).map_err(cannot)? {
        let entry = entry.map_err(cannot)?;
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy(&entry.path(), &target)?;
        } else if !entry.file_name().to_string_lossy().starts_with('_') {
            fs::copy(entry.path(), target).map_err(cannot)?;
        }
    }
    Ok(())
}

fn build(root: &Path) -> Result<PathBuf, String> {
    let site = root.join("site");
    let out = root.join("target").join("site");
    if out.exists() {
        fs::remove_dir_all(&out)
            .map_err(|err| format!("cannot replace {}: {err}", out.display()))?;
    }
    copy(&site, &out)?;
    let page = read(&site.join("_page.html"))?;

    let guide = out.join("guide");
    fs::create_dir_all(&guide)
        .map_err(|err| format!("cannot create {}: {err}", guide.display()))?;
    for (name, label) in GUIDE {
        let text = read(&root.join("docs/guide").join(format!("{name}.md")))?;
        let content = render(&text).map_err(|err| format!("docs/guide/{name}.md: {err}"))?;
        let filled = fill(&page, label, "../", "", &menu(Some(name), ""), &content);
        write(&guide.join(format!("{name}.html")), &filled)?;
        if name == GUIDE[0].0 {
            write(&guide.join("index.html"), &filled)?;
        }
    }

    let numbers = fill(
        &page,
        "Download numbers",
        "./",
        "<script src=\"downloads.js\" defer></script>\n",
        &menu(None, "guide/"),
        &read(&site.join("_downloads.html"))?,
    );
    write(&out.join("downloads.html"), &numbers)?;
    Ok(out)
}

fn fill(page: &str, title: &str, root: &str, head: &str, nav: &str, content: &str) -> String {
    page.replace("{{title}}", title)
        .replace("{{root}}", root)
        .replace("{{head}}", head)
        .replace("{{nav}}", nav)
        .replace("{{content}}", content)
}

fn menu(current: Option<&str>, folder: &str) -> String {
    let mut out = String::new();
    for (name, label) in GUIDE {
        let here = if current == Some(name) {
            " aria-current=\"page\""
        } else {
            ""
        };
        let _ = writeln!(out, "<a href=\"{folder}{name}.html\"{here}>{label}</a>");
    }
    out
}

/// The address of a heading, as GitHub makes it.
fn slug(heading: &str) -> String {
    heading
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
            _ => None,
        })
        .collect()
}

/// Where a link in a guide page leads on the website: other guide pages are
/// next to it, and everything else in the repository is on GitHub.
fn link(to: &str) -> Result<String, String> {
    if to.starts_with('#') || to.starts_with("https://") {
        return Ok(to.to_owned());
    }
    if let Some(outside) = to.strip_prefix("../../") {
        return Ok(format!("{SOURCE}{outside}"));
    }
    if let Some(docs) = to.strip_prefix("../") {
        return Ok(format!("{SOURCE}docs/{docs}"));
    }
    let (file, heading) = to
        .split_once('#')
        .map_or((to, String::new()), |(file, at)| (file, format!("#{at}")));
    file.strip_suffix(".md")
        .filter(|name| GUIDE.iter().any(|(page, _)| page == name))
        .map(|name| format!("{name}.html{heading}"))
        .ok_or_else(|| format!("the link to {to} leads nowhere"))
}

fn render(markdown: &str) -> Result<String, String> {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let mut events: Vec<Event<'_>> = Parser::new_ext(markdown, options).collect();
    let mut headings = BTreeMap::new();
    for at in 0..events.len() {
        if matches!(events[at], Event::Start(Tag::Heading { .. })) {
            let text: String = events[at..]
                .iter()
                .take_while(|event| !matches!(event, Event::End(TagEnd::Heading(_))))
                .filter_map(|event| match event {
                    Event::Text(text) | Event::Code(text) => Some(text.as_ref()),
                    _ => None,
                })
                .collect();
            headings.insert(at, slug(&text));
        }
    }
    for (at, event) in events.iter_mut().enumerate() {
        match event {
            Event::Start(Tag::Heading { id, .. }) => {
                *id = headings.get(&at).cloned().map(CowStr::from);
            }
            Event::Start(Tag::Link { dest_url, .. }) => {
                if let Some(heading) = dest_url.strip_prefix('#')
                    && !headings.values().any(|known| known == heading)
                {
                    return Err(format!("there is no heading #{heading}"));
                }
                *dest_url = link(dest_url)?.into();
            }
            _ => {}
        }
    }
    let mut out = String::new();
    html::push_html(&mut out, events.into_iter());
    // Wide tables scroll by themselves rather than widening the page.
    Ok(out
        .replace("<table>", "<div class=\"scroll\"><table>")
        .replace("</table>", "</table></div>"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_lead_to_pages_or_to_github() {
        assert_eq!(link("commands.md").as_deref(), Ok("commands.html"));
        assert_eq!(link("connect.md#a-b").as_deref(), Ok("connect.html#a-b"));
        assert_eq!(
            link("../../SECURITY.md"),
            Ok(format!("{SOURCE}SECURITY.md"))
        );
        assert_eq!(link("../api.md"), Ok(format!("{SOURCE}docs/api.md")));
        assert!(link("missing.md").is_err());
        assert!(render("[a](#nowhere)").is_err());
    }

    #[test]
    fn headings_can_be_linked_to() {
        let page = render("# Check `your` download!\n\n[up](#check-your-download)").unwrap();
        assert!(page.contains("<h1 id=\"check-your-download\">"), "{page}");
    }

    #[test]
    fn every_guide_page_renders() {
        for (name, _) in GUIDE {
            let path = workspace_root().join(format!("docs/guide/{name}.md"));
            let page = render(&read(&path).unwrap()).unwrap();
            assert!(page.starts_with("<h1"), "{name} starts with its title");
        }
    }
}
