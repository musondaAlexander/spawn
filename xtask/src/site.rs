//! `cargo xtask site`: puts the website together in `target/site/`, from
//! `site/` (its pages get the menu and the footer, the rest is copied as it
//! is), the guide in `docs/guide/` and `CHANGELOG.md` (Markdown, so they also
//! read well on GitHub). `.github/workflows/site.yml` publishes it.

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
/// The website's own pages, `site/_NAME.html`: name, title and description.
const PAGES: [(&str, &str, &str); 5] = [
    (
        "screen",
        "See their screen and use it",
        "See the screen of a Windows computer you support, and use its mouse and keyboard once the person there allows it. Free and open source.",
    ),
    (
        "ai",
        "Remote support with Claude Code or your own model",
        "Let Claude Code or a model of your choice look into a computer's problem, with its own limited key and a record of every command.",
    ),
    (
        "teams",
        "Remote support for a team, on your own server",
        "One list of computers, one history and tickets from the people you help, on a server you run yourself. Free and open source.",
    ),
    (
        "security",
        "Who can do what, and what is not solved yet",
        "How Spawn decides who gets in, what is encrypted and recorded, how to end access, and the known limits of this early release.",
    ),
    (
        "compare",
        "Spawn, RustDesk, MeshCentral or SSH",
        "An honest comparison of remote support tools: what each does well, and when to choose another one than Spawn.",
    ),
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

/// Copies `from` into `to`, except the page parts (`_*`).
fn copy(from: &Path, to: &Path) -> Result<(), String> {
    let cannot = |err: std::io::Error| format!("cannot copy {}: {err}", from.display());
    fs::create_dir_all(to).map_err(cannot)?;
    for entry in fs::read_dir(from).map_err(cannot)? {
        let entry = entry.map_err(cannot)?;
        let target = to.join(entry.file_name());
        if entry.file_name().to_string_lossy().starts_with('_') {
            continue;
        }
        if entry.path().is_dir() {
            copy(&entry.path(), &target)?;
        } else {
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
    let part = |name: &str| read(&site.join(format!("_{name}.html")));
    let (header, footer) = (part("header")?, part("footer")?);
    let whole = |page: &str| {
        page.replace("{{header}}", header.trim_end())
            .replace("{{footer}}", footer.trim_end())
    };
    let page = whole(&part("page")?);
    let front = whole(&read(&site.join("index.html"))?).replace("{{root}}", "./");
    write(&out.join("index.html"), &front)?;

    let shell = part("shell")?;
    for (name, title, description) in PAGES {
        let shell = whole(&shell.replace("{{content}}", &part(name)?));
        let filled = fill(&shell, title, "./", "", "", "")
            .replace("{{name}}", name)
            .replace("{{description}}", description)
            // The menu says which page this is.
            .replace(
                &format!("<a href=\"./{name}.html\">"),
                &format!("<a href=\"./{name}.html\" aria-current=\"page\">"),
            );
        write(&out.join(format!("{name}.html")), &filled)?;
    }

    let guide = out.join("guide");
    fs::create_dir_all(&guide)
        .map_err(|err| format!("cannot create {}: {err}", guide.display()))?;
    for (name, label) in GUIDE {
        let text = read(&root.join("docs/guide").join(format!("{name}.md")))?;
        let content = render(&text, link).map_err(|err| format!("docs/guide/{name}.md: {err}"))?;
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
        &part("downloads")?,
    );
    write(&out.join("downloads.html"), &numbers)?;

    let news = render(&read(&root.join("CHANGELOG.md"))?, link_from_root)
        .map_err(|err| format!("CHANGELOG.md: {err}"))?;
    let news = fill(&page, "What is new", "./", "", &menu(None, "guide/"), &news);
    write(&out.join("changelog.html"), &news)?;
    check_links(&out)?;
    Ok(out)
}

/// Fails when a page leads to a file or a heading the website does not have.
fn check_links(out: &Path) -> Result<(), String> {
    let mut pages = BTreeMap::new();
    for folder in [out.to_path_buf(), out.join("guide")] {
        let cannot = |err: std::io::Error| format!("cannot read {}: {err}", folder.display());
        for entry in fs::read_dir(&folder).map_err(cannot)? {
            let path = entry.map_err(cannot)?.path();
            if path.extension().is_some_and(|kind| kind == "html") {
                let text = read(&path)?;
                pages.insert(path, text);
            }
        }
    }
    for (path, text) in &pages {
        let folder = path.parent().unwrap_or(out);
        for to in [" href=\"", " src=\""]
            .iter()
            .flat_map(|name| text.split(name).skip(1))
            .filter_map(|rest| rest.split('"').next())
            .filter(|to| !to.starts_with("https://"))
        {
            let broken = || format!("{}: the link to {to} leads nowhere", path.display());
            let (file, heading) = to.split_once('#').unwrap_or((to, ""));
            let target = match file {
                "" => path.clone(),
                file if file.ends_with('/') => folder.join(file).join("index.html"),
                file => folder.join(file),
            };
            let target = target.canonicalize().map_err(|_| broken())?;
            if heading.is_empty() {
                continue;
            }
            let id = format!("id=\"{heading}\"");
            if !read(&target)?.contains(&id) {
                return Err(broken());
            }
        }
    }
    Ok(())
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

/// The same for a page in the repository's root.
fn link_from_root(to: &str) -> Result<String, String> {
    if to.starts_with('#') || to.starts_with("https://") {
        return Ok(to.to_owned());
    }
    match to.strip_prefix("docs/guide/") {
        Some(page) => link(page).map(|page| format!("guide/{page}")),
        None => Ok(format!("{SOURCE}{to}")),
    }
}

fn render(markdown: &str, link: fn(&str) -> Result<String, String>) -> Result<String, String> {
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
        assert_eq!(
            link_from_root("docs/guide/files.md").as_deref(),
            Ok("guide/files.html")
        );
        assert_eq!(link_from_root("PLAN.md"), Ok(format!("{SOURCE}PLAN.md")));
        assert!(link_from_root("docs/guide/missing.md").is_err());
        assert!(render("[a](#nowhere)", link).is_err());
    }

    #[test]
    fn headings_can_be_linked_to() {
        let page = render(
            "# Check `your` download!\n\n[up](#check-your-download)",
            link,
        )
        .unwrap();
        assert!(page.contains("<h1 id=\"check-your-download\">"), "{page}");
    }

    #[test]
    fn every_guide_page_renders() {
        for (name, _) in GUIDE {
            let path = workspace_root().join(format!("docs/guide/{name}.md"));
            let page = render(&read(&path).unwrap(), link).unwrap();
            assert!(page.starts_with("<h1"), "{name} starts with its title");
        }
    }
}
