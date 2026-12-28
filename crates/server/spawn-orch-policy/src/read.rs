//! Reads a command line into its simple commands, as far as [`crate::check`]
//! needs: quotes and escapes are taken off, so `r''m` is `rm`, and commands
//! inside blocks and substitutions are found too. It is no full parser. What
//! it cannot read is [`Unreadable`], and that is held.

/// What a command is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    /// PowerShell, the default on Windows.
    PowerShell,
    /// Windows' `cmd.exe`.
    Cmd,
    /// `sh` and `bash`.
    Posix,
}

/// The command does not make sense as it is written.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unreadable;

/// One simple command: a program and what it is given.
#[derive(Debug, Default)]
pub(crate) struct Simple {
    /// Without their quotes.
    pub words: Vec<String>,
    /// It reads what another command prints, or a file (`|`, `<`).
    pub fed: bool,
    /// PowerShell runs what its first word stands for (`&`).
    pub called: bool,
}

const MAX_DEPTH: usize = 32;

struct Reader {
    text: Vec<char>,
    at: usize,
    language: Language,
    done: Vec<Simple>,
    /// Inside `` `...` ``, where the next backtick ends it.
    ticked: bool,
}

pub(crate) fn read(language: Language, text: &str) -> Result<Vec<Simple>, Unreadable> {
    let text = text.replace("\r\n", "\n");
    let text = text
        .chars()
        .map(|c| match (language, c) {
            // PowerShell takes typographic quotes and dashes for plain ones.
            (Language::PowerShell, '\u{2018}'..='\u{201b}') => '\'',
            (Language::PowerShell, '\u{201c}'..='\u{201e}') => '"',
            (Language::PowerShell, '\u{2013}'..='\u{2015}') => '-',
            _ => c,
        })
        .collect();
    let mut reader = Reader {
        text,
        at: 0,
        language,
        done: Vec::new(),
        ticked: false,
    };
    reader.commands(None, 0)?;
    Ok(reader.done)
}

impl Reader {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.text.get(self.at + ahead).copied()
    }

    fn escape(&self) -> char {
        match self.language {
            Language::PowerShell => '`',
            Language::Cmd => '^',
            Language::Posix => '\\',
        }
    }

    /// Reads commands up to `end`, or to the end of the text.
    fn commands(&mut self, end: Option<char>, depth: usize) -> Result<(), Unreadable> {
        if depth > MAX_DEPTH {
            return Err(Unreadable);
        }
        let cmd = self.language == Language::Cmd;
        let mut now = Simple::default();
        // Something stands since the last operator; one waits for its right side.
        let (mut some, mut waiting) = (false, false);
        while let Some(c) = self.peek(0) {
            if Some(c) == end {
                self.at += 1;
                self.done.push(now);
                return if waiting { Err(Unreadable) } else { Ok(()) };
            }
            match c {
                '\n' | ';' if !(cmd && c == ';') => {
                    self.at += 1;
                    if c == ';' && waiting {
                        return Err(Unreadable);
                    }
                    if !waiting {
                        self.done.push(std::mem::take(&mut now));
                        some = false;
                    }
                }
                _ if c.is_whitespace() || (cmd && matches!(c, ',' | ';' | '=')) => self.at += 1,
                '|' | '&' => {
                    self.at += 1;
                    let twice = self.peek(0) == Some(c);
                    if twice {
                        self.at += 1;
                    }
                    if c == '&' && !twice && self.language == Language::PowerShell && !some {
                        now.called = true;
                        continue;
                    }
                    if !some {
                        return Err(Unreadable);
                    }
                    self.done.push(std::mem::take(&mut now));
                    now.fed = c == '|' && !twice;
                    some = false;
                    // A single `&` may end a command.
                    waiting = c == '|' || twice;
                }
                '<' | '>' => {
                    self.at += 1;
                    if self.language == Language::PowerShell
                        && c == '<'
                        && self.peek(0) == Some('#')
                    {
                        self.skip_past("#>")?;
                        continue;
                    }
                    now.fed |= c == '<';
                    // `2>&1`: not the operator `&`.
                    if self.peek(0) == Some('&') {
                        self.at += 1;
                    }
                }
                '#' if !cmd => {
                    while self.peek(0).is_some_and(|c| c != '\n') {
                        self.at += 1;
                    }
                }
                // Grouping; cmd forgives brackets that do not match.
                '(' | ')' if cmd => {
                    self.at += 1;
                    self.done.push(std::mem::take(&mut now));
                    some = c == ')';
                    waiting = false;
                }
                '(' => {
                    self.at += 1;
                    self.commands(Some(')'), depth + 1)?;
                    (some, waiting) = (true, false);
                    if now.called && now.words.is_empty() {
                        // `& (...)`: what runs is worked out first.
                        now.words.push("$(".into());
                    }
                }
                '{' if self.language == Language::PowerShell => {
                    self.at += 1;
                    self.commands(Some('}'), depth + 1)?;
                    (some, waiting) = (true, false);
                }
                ')' => return Err(Unreadable),
                '}' if self.language == Language::PowerShell => return Err(Unreadable),
                _ => {
                    let from = self.at;
                    let word = self.word(depth)?;
                    if self.at == from {
                        // A backtick that ends something else than it began.
                        return Err(Unreadable);
                    }
                    now.words.push(word);
                    (some, waiting) = (true, false);
                }
            }
        }
        if waiting || end.is_some() {
            return Err(Unreadable);
        }
        self.done.push(now);
        Ok(())
    }

    fn skip_past(&mut self, mark: &str) -> Result<(), Unreadable> {
        let mark: Vec<char> = mark.chars().collect();
        while self.at < self.text.len() {
            if self.text[self.at..].starts_with(&mark) {
                self.at += mark.len();
                return Ok(());
            }
            self.at += 1;
        }
        Err(Unreadable)
    }

    fn ends_word(&self, c: char) -> bool {
        c.is_whitespace()
            || matches!(c, ';' | '|' | '&' | '<' | '>' | '(' | ')')
            || match self.language {
                Language::PowerShell => matches!(c, '{' | '}'),
                Language::Cmd => matches!(c, ',' | '='),
                Language::Posix => false,
            }
    }

    fn word(&mut self, depth: usize) -> Result<String, Unreadable> {
        let mut word = String::new();
        let cmd = self.language == Language::Cmd;
        while let Some(c) = self.peek(0) {
            let next = self.peek(1);
            if c == self.escape() {
                // At the end of a line it joins the next one.
                match next {
                    Some('\n') => {}
                    Some(next) => word.push(next),
                    None => return Err(Unreadable),
                }
                self.at += 2;
            } else if c == '$' && next == Some('(') && !cmd {
                self.at += 2;
                self.commands(Some(')'), depth + 1)?;
                word.push_str("$(");
            } else if c == '$' && next == Some('{') && !cmd {
                while let Some(c) = self.peek(0) {
                    self.at += 1;
                    word.push(c);
                    if c == '}' {
                        break;
                    }
                }
                if !word.ends_with('}') {
                    return Err(Unreadable);
                }
            } else if c == '`' && self.ticked {
                break;
            } else if c == '`' && self.language == Language::Posix {
                self.at += 1;
                self.ticks(depth)?;
                word.push_str("$(");
            } else if c == '@'
                && self.language == Language::PowerShell
                && matches!(next, Some('\'' | '"'))
                && self.peek(2) == Some('\n')
            {
                self.at += 3;
                let from = self.at;
                self.skip_past(if next == Some('"') { "\n\"@" } else { "\n'@" })?;
                word.extend(&self.text[from..self.at - 3]);
            } else if c == '\'' && !cmd {
                self.at += 1;
                if self.language == Language::Posix && word.ends_with('$') {
                    // `$'\x72m'`: the shell works out what it says.
                    word.push('(');
                }
                self.plain_quotes(&mut word)?;
            } else if c == '"' {
                self.at += 1;
                self.quotes(&mut word, depth)?;
            } else if self.ends_word(c) {
                break;
            } else {
                word.push(c);
                self.at += 1;
            }
        }
        Ok(word)
    }

    /// `` `command` ``, after its first backtick.
    fn ticks(&mut self, depth: usize) -> Result<(), Unreadable> {
        let outer = std::mem::replace(&mut self.ticked, true);
        self.commands(Some('`'), depth + 1)?;
        self.ticked = outer;
        Ok(())
    }

    /// Up to the closing `'`; PowerShell writes one inside as `''`.
    fn plain_quotes(&mut self, word: &mut String) -> Result<(), Unreadable> {
        while let Some(c) = self.peek(0) {
            self.at += 1;
            if c != '\'' {
                word.push(c);
            } else if self.language == Language::PowerShell && self.peek(0) == Some('\'') {
                self.at += 1;
                word.push(c);
            } else {
                return Ok(());
            }
        }
        Err(Unreadable)
    }

    /// Up to the closing `"`. Commands inside still run.
    fn quotes(&mut self, word: &mut String, depth: usize) -> Result<(), Unreadable> {
        let cmd = self.language == Language::Cmd;
        while let Some(c) = self.peek(0) {
            self.at += 1;
            let next = self.peek(0);
            if c == '"' {
                if self.language == Language::PowerShell && next == Some('"') {
                    self.at += 1;
                    word.push(c);
                    continue;
                }
                return Ok(());
            } else if c == self.escape() && !cmd {
                word.push(next.ok_or(Unreadable)?);
                self.at += 1;
            } else if c == '$' && next == Some('(') && !cmd {
                self.at += 1;
                self.commands(Some(')'), depth + 1)?;
                word.push_str("$(");
            } else if c == '`' && self.language == Language::Posix {
                self.ticks(depth)?;
                word.push_str("$(");
            } else {
                word.push(c);
            }
        }
        Err(Unreadable)
    }
}
