//! A LaTeX document as a page to read: its title, headings, paragraphs, lists, tables, figures,
//! footnotes and math, the math drawn as MathML. It is a reading of the source, not a TeX run:
//! layout commands are left out, and a command Perli doesn't know shows the text it holds.

use std::path::Path;

use pulldown_latex::config::DisplayMode;
use pulldown_latex::{push_mathml, Parser, RenderConfig, Storage};

use crate::preview::{escape, picture_html};

/// Commands that only lay out or set up, with how many `{}` arguments they take.
const LEFT_OUT: &[(&str, usize)] = &[
    ("documentclass", 1),
    ("usepackage", 1),
    ("RequirePackage", 1),
    ("newcommand", 2),
    ("renewcommand", 2),
    ("providecommand", 2),
    ("newenvironment", 3),
    ("renewenvironment", 3),
    ("DeclareMathOperator", 2),
    ("newtheorem", 2),
    ("setlength", 2),
    ("addtolength", 2),
    ("setcounter", 2),
    ("addtocounter", 2),
    ("vspace", 1),
    ("hspace", 1),
    ("vskip", 0),
    ("hskip", 0),
    ("pagestyle", 1),
    ("thispagestyle", 1),
    ("pagenumbering", 1),
    ("bibliographystyle", 1),
    ("bibliography", 1),
    ("graphicspath", 1),
    ("hypersetup", 1),
    ("geometry", 1),
    ("linespread", 1),
    ("label", 1),
    ("index", 1),
    ("input", 1),
    ("include", 1),
    ("includeonly", 1),
    ("color", 1),
    ("definecolor", 3),
    ("title", 1),
    ("author", 1),
    ("date", 1),
    ("thanks", 1),
    ("newpage", 0),
    ("clearpage", 0),
    ("cleardoublepage", 0),
    ("pagebreak", 0),
    ("linebreak", 0),
    ("nopagebreak", 0),
    ("noindent", 0),
    ("indent", 0),
    ("centering", 0),
    ("raggedright", 0),
    ("raggedleft", 0),
    ("medskip", 0),
    ("bigskip", 0),
    ("smallskip", 0),
    ("hfill", 0),
    ("vfill", 0),
    ("par", 0),
    ("tableofcontents", 0),
    ("listoffigures", 0),
    ("listoftables", 0),
    ("appendix", 0),
    ("frontmatter", 0),
    ("mainmatter", 0),
    ("backmatter", 0),
    ("hline", 0),
    ("toprule", 0),
    ("midrule", 0),
    ("bottomrule", 0),
    ("tiny", 0),
    ("scriptsize", 0),
    ("footnotesize", 0),
    ("small", 0),
    ("normalsize", 0),
    ("large", 0),
    ("Large", 0),
    ("LARGE", 0),
    ("huge", 0),
    ("Huge", 0),
    ("bf", 0),
    ("it", 0),
    ("em", 0),
    ("tt", 0),
    ("rm", 0),
    ("sf", 0),
    ("sc", 0),
    ("bfseries", 0),
    ("itshape", 0),
    ("ttfamily", 0),
    ("rmfamily", 0),
    ("sffamily", 0),
    ("scshape", 0),
    ("normalfont", 0),
    ("selectfont", 0),
    ("protect", 0),
    ("relax", 0),
];

/// Inline commands that wrap their one argument in a tag.
const WRAPS: &[(&str, &str)] = &[
    ("textbf", "strong"),
    ("textit", "em"),
    ("textsl", "em"),
    ("emph", "em"),
    ("texttt", "code"),
    ("underline", "u"),
    ("textsc", "span class=\"tex-sc\""),
    ("textsuperscript", "sup"),
    ("textsubscript", "sub"),
    ("sout", "s"),
];

/// Letters and signs a command stands for.
const SIGNS: &[(&str, &str)] = &[
    ("LaTeX", "LaTeX"),
    ("LaTeXe", "LaTeX2ε"),
    ("TeX", "TeX"),
    ("ldots", "…"),
    ("dots", "…"),
    ("textellipsis", "…"),
    ("textendash", "–"),
    ("textemdash", "—"),
    ("textbullet", "•"),
    ("textdegree", "°"),
    ("copyright", "©"),
    ("textcopyright", "©"),
    ("textregistered", "®"),
    ("texttrademark", "™"),
    ("S", "§"),
    ("P", "¶"),
    ("dag", "†"),
    ("ddag", "‡"),
    ("pounds", "£"),
    ("euro", "€"),
    ("ss", "ß"),
    ("ae", "æ"),
    ("AE", "Æ"),
    ("oe", "œ"),
    ("OE", "Œ"),
    ("o", "ø"),
    ("O", "Ø"),
    ("aa", "å"),
    ("AA", "Å"),
    ("l", "ł"),
    ("L", "Ł"),
    ("i", "ı"),
    ("today", ""),
    ("quad", "\u{2003}"),
    ("qquad", "\u{2003}\u{2003}"),
    ("textbackslash", "\\"),
    ("textasciitilde", "~"),
    ("textasciicircum", "^"),
    ("textless", "<"),
    ("textgreater", ">"),
    ("textbar", "|"),
];

/// Accents, as the combining mark that follows the letter.
const ACCENTS: &[(char, char)] = &[('\'', '\u{301}'), ('`', '\u{300}'), ('^', '\u{302}'), ('"', '\u{308}'), ('~', '\u{303}'), ('=', '\u{304}'), ('.', '\u{307}')];

/// Word accents, written as a command with letters, like `\c{c}`.
const WORD_ACCENTS: &[(&str, char)] = &[("c", '\u{327}'), ("v", '\u{30C}'), ("u", '\u{306}'), ("H", '\u{30B}'), ("k", '\u{328}'), ("r", '\u{30A}'), ("d", '\u{323}'), ("b", '\u{331}')];

/// Math environments, drawn whole as display math.
const MATH_ENVIRONMENTS: &[&str] = &[
    "equation", "equation*", "align", "align*", "alignat", "alignat*", "gather", "gather*", "multline", "multline*", "flalign", "flalign*", "eqnarray", "eqnarray*",
];

/// The page for a LaTeX document. `folder` is where its pictures are looked for, to find one
/// named without its extension.
pub fn html(source: &str, folder: Option<&Path>) -> String {
    let (preamble, body) = match source.find("\\begin{document}") {
        Some(start) => {
            let after = start + "\\begin{document}".len();
            let end = source[after..].find("\\end{document}").map_or(source.len(), |end| after + end);
            (&source[..start], &source[after..end])
        }
        None => ("", source),
    };
    let mut page = Page { folder, footnotes: Vec::new(), title: None, author: None, date: None };
    let preamble = strip_comments(preamble);
    let macros = macros_of(&format!("{preamble}\n{}", strip_comments(body)));
    let body = &expanded(body, &macros);
    let fact = |name: &str| argument_of(&preamble, name);
    page.title = fact("title");
    page.author = fact("author");
    page.date = fact("date");
    let mut out = page.blocks(body);
    if !page.footnotes.is_empty() {
        out.push_str("<section class=\"tex-notes\"><ol>");
        for (at, note) in page.footnotes.iter().enumerate() {
            out.push_str(&format!("<li id=\"tex-note-{}\">{note}</li>", at + 1));
        }
        out.push_str("</ol></section>");
    }
    out
}

/// The user's own commands that take no arguments, as `\newcommand{\R}{\mathbb{R}}`,
/// `\def\R{...}` and `\DeclareMathOperator{\Tr}{Tr}` write them, each with what it stands for.
fn macros_of(text: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for maker in ["\\newcommand", "\\renewcommand", "\\providecommand", "\\DeclareMathOperator", "\\def"] {
        let mut from = 0;
        while let Some(start) = text[from..].find(maker) {
            let mut at = start + from + maker.len();
            from = at;
            let starred = text[at..].starts_with('*');
            if starred {
                at += 1;
            }
            let at = skip_space(text, at);
            // The name, in braces or not.
            let (name, after) = match group_at(text, at) {
                Some((name, after)) => (name.trim(), after),
                None => {
                    let (_, after) = command_at(text, at + 1);
                    (&text[at..after.min(text.len())], after)
                }
            };
            let Some(name) = name.strip_prefix('\\').filter(|name| !name.is_empty() && name.chars().all(|letter| letter.is_ascii_alphabetic())) else { continue };
            let after = skip_space(text, after);
            // One that takes arguments is left as it is.
            if text[after..].starts_with('[') || (maker == "\\def" && text[after..].starts_with('#')) {
                continue;
            }
            let Some((body, _)) = group_at(text, after) else { continue };
            if body.contains('#') {
                continue;
            }
            let body = if maker == "\\DeclareMathOperator" { format!("\\operatorname{{{body}}}") } else { body.to_string() };
            found.push((name.to_string(), body));
        }
    }
    found
}

/// `text` with the user's own commands written out, a few times over for ones made of others.
fn expanded(text: &str, macros: &[(String, String)]) -> String {
    let mut text = text.to_string();
    for _ in 0..3 {
        let mut changed = false;
        for (name, body) in macros {
            let call = format!("\\{name}");
            let mut out = String::with_capacity(text.len());
            let mut from = 0;
            while let Some(found) = text[from..].find(&call) {
                let at = from + found;
                let after = at + call.len();
                let whole = !text[after..].starts_with(|letter: char| letter.is_ascii_alphabetic());
                // Not where it is made.
                let making = ["newcommand{", "renewcommand{", "providecommand{", "def", "DeclareMathOperator{", "newcommand*{"].iter().any(|maker| text[..at].ends_with(maker));
                out.push_str(&text[from..at]);
                if whole && !making {
                    out.push_str(body);
                    // A space after the name only ended it.
                    from = after + text[after..].len() - text[after..].trim_start_matches([' ', '\t']).len();
                    changed = true;
                } else {
                    out.push_str(&call);
                    from = after;
                }
            }
            out.push_str(&text[from..]);
            text = out;
        }
        if !changed {
            break;
        }
    }
    text
}

/// The preamble without its comments, for finding the title and author in.
fn strip_comments(text: &str) -> String {
    text.lines().map(|line| &line[..comment_at(line).unwrap_or(line.len())]).collect::<Vec<_>>().join("\n")
}

/// Where a comment starts in a line: a `%` with no backslash right before it.
fn comment_at(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    (0..bytes.len()).find(|&at| bytes[at] == b'%' && (at == 0 || bytes[at - 1] != b'\\'))
}

/// The argument of the first `\name{...}` in `text`, as raw LaTeX.
fn argument_of(text: &str, name: &str) -> Option<String> {
    let pattern = format!("\\{name}");
    let mut from = 0;
    while let Some(found) = text[from..].find(&pattern) {
        let after = from + found + pattern.len();
        // `\title` but not `\titlepage`.
        if text[after..].starts_with(|letter: char| letter.is_ascii_alphabetic()) {
            from = after;
            continue;
        }
        let mut at = skip_optional(text, skip_space(text, after));
        at = skip_space(text, at);
        return group_at(text, at).map(|(inner, _)| inner.to_string());
    }
    None
}

fn skip_space(text: &str, mut at: usize) -> usize {
    while text[at..].starts_with([' ', '\t', '\r', '\n']) {
        at += 1;
    }
    at
}

/// Past a `[...]` at `at`, if there is one.
fn skip_optional(text: &str, at: usize) -> usize {
    optional_at(text, at).map_or(at, |(_, end)| end)
}

/// A `[...]` at `at`: what it holds and where it ends.
fn optional_at(text: &str, at: usize) -> Option<(&str, usize)> {
    if !text[at..].starts_with('[') {
        return None;
    }
    let mut depth = 0;
    for (offset, letter) in text[at..].char_indices() {
        match letter {
            '{' => depth += 1,
            '}' => depth -= 1,
            ']' if depth == 0 => return Some((&text[at + 1..at + offset], at + offset + 1)),
            _ => {}
        }
    }
    None
}

/// A `{...}` at `at`: what it holds and where it ends. Backslashed braces don't count.
fn group_at(text: &str, at: usize) -> Option<(&str, usize)> {
    if !text[at..].starts_with('{') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut depth = 0;
    let mut offset = at;
    while offset < bytes.len() {
        match bytes[offset] {
            b'\\' => offset += 1,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&text[at + 1..offset], offset + 1));
                }
            }
            _ => {}
        }
        offset += 1;
    }
    None
}

/// The name of the command that starts at `at`, just past its backslash, and where it ends.
fn command_at(text: &str, at: usize) -> (&str, usize) {
    let rest = &text[at..];
    let letters = rest.find(|letter: char| !letter.is_ascii_alphabetic()).unwrap_or(rest.len());
    if letters > 0 {
        let mut end = at + letters;
        if text[end..].starts_with('*') {
            end += 1;
        }
        return (&text[at..end], end);
    }
    match rest.chars().next() {
        Some(letter) => (&text[at..at + letter.len_utf8()], at + letter.len_utf8()),
        None => ("", at),
    }
}

/// Where the `\end{name}` that closes the `\begin{name}` before `from` starts, and where it ends.
fn environment_end(text: &str, from: usize, name: &str) -> Option<(usize, usize)> {
    let (open, close) = (format!("\\begin{{{name}}}"), format!("\\end{{{name}}}"));
    let mut depth = 1;
    let mut at = from;
    loop {
        let next_close = text[at..].find(&close)? + at;
        match text[at..next_close].find(&open) {
            Some(opened) => {
                depth += 1;
                at += opened + open.len();
            }
            None => {
                depth -= 1;
                if depth == 0 {
                    return Some((next_close, next_close + close.len()));
                }
                at = next_close + close.len();
            }
        }
    }
}

/// Splits `text` at each `marker` that stands at the top: not in braces or an inner environment.
fn split_top<'a>(text: &'a str, marker: &str) -> Vec<&'a str> {
    let bytes = text.as_bytes();
    let (mut parts, mut depth, mut environments, mut start, mut at) = (Vec::new(), 0i32, 0i32, 0, 0);
    while at < bytes.len() {
        if depth == 0 && environments == 0 && text[at..].starts_with(marker) {
            // `\item` but not `\itemsep`.
            let after = at + marker.len();
            let whole = !marker.ends_with(|letter: char| letter.is_ascii_alphabetic()) || !text[after..].starts_with(|letter: char| letter.is_ascii_alphabetic());
            if whole {
                parts.push(&text[start..at]);
                start = after;
                at = after;
                continue;
            }
        }
        if text[at..].starts_with("\\begin{") {
            environments += 1;
        } else if text[at..].starts_with("\\end{") {
            environments -= 1;
        }
        match bytes[at] {
            b'\\' => at += 1,
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        at += 1;
    }
    parts.push(&text[start..]);
    parts
}

/// MathML for a piece of math.
fn math(source: &str, block: bool) -> String {
    let storage = Storage::new();
    let parser = Parser::new(source, &storage);
    let config = RenderConfig { display_mode: if block { DisplayMode::Block } else { DisplayMode::Inline }, ..RenderConfig::default() };
    let mut out = String::new();
    match push_mathml(&mut out, parser, config) {
        // Math it can't read shows as written, not as its parser's report.
        Ok(()) if !out.contains("<merror") => out,
        _ => format!("<code class=\"tex-math\">{}</code>", escape(source.trim())),
    }
}

/// A single paragraph's insides, without its `<p>`, so a list item or a cell stays tight.
fn unwrapped(blocks: String) -> String {
    match blocks.strip_prefix("<p>").and_then(|inner| inner.strip_suffix("</p>")) {
        Some(inner) if !inner.contains("<p>") => inner.to_string(),
        _ => blocks,
    }
}

struct Page<'a> {
    folder: Option<&'a Path>,
    footnotes: Vec<String>,
    title: Option<String>,
    author: Option<String>,
    date: Option<String>,
}

/// A run of blocks being written, with the paragraph not yet closed.
#[derive(Default)]
struct Writer {
    out: String,
    paragraph: String,
}

impl Writer {
    fn end_paragraph(&mut self) {
        let text = self.paragraph.trim();
        if !text.is_empty() {
            self.out.push_str(&format!("<p>{text}</p>"));
        }
        self.paragraph.clear();
    }

    fn block(&mut self, html: &str) {
        self.end_paragraph();
        self.out.push_str(html);
    }

    fn done(mut self) -> String {
        self.end_paragraph();
        self.out
    }
}

impl Page<'_> {
    /// LaTeX as blocks: paragraphs, headings, lists and the rest.
    fn blocks(&mut self, text: &str) -> String {
        let mut writer = Writer::default();
        self.write(text, &mut writer);
        writer.done()
    }

    /// LaTeX inside a line, as in a heading or a command's argument: no paragraphs.
    fn inline(&mut self, text: &str) -> String {
        let blocks = self.blocks(text);
        blocks.replace("</p><p>", " ").replace("<p>", "").replace("</p>", "")
    }

    fn write(&mut self, text: &str, writer: &mut Writer) {
        let mut at = 0;
        while at < text.len() {
            let rest = &text[at..];
            let letter = rest.chars().next().unwrap_or(' ');
            match letter {
                '%' => at += rest.find('\n').map_or(rest.len(), |end| end + 1),
                '\\' => at = self.command(text, at + 1, writer),
                '$' => {
                    let block = rest.starts_with("$$");
                    let open = if block { 2 } else { 1 };
                    let close = if block { "$$" } else { "$" };
                    let end = find_unescaped(&text[at + open..], close).map(|end| at + open + end);
                    match end {
                        Some(end) => {
                            writer.paragraph.push_str(&math(&text[at + open..end], block));
                            at = end + close.len();
                        }
                        None => {
                            writer.paragraph.push('$');
                            at += 1;
                        }
                    }
                }
                '\n' => {
                    let blank = rest[1..].trim_start_matches([' ', '\t', '\r']).starts_with('\n');
                    if blank {
                        writer.end_paragraph();
                    } else {
                        writer.paragraph.push(' ');
                    }
                    at += 1;
                }
                '{' | '}' => at += 1,
                '~' => {
                    writer.paragraph.push('\u{a0}');
                    at += 1;
                }
                '-' if rest.starts_with("---") => {
                    writer.paragraph.push('—');
                    at += 3;
                }
                '-' if rest.starts_with("--") => {
                    writer.paragraph.push('–');
                    at += 2;
                }
                '`' if rest.starts_with("``") => {
                    writer.paragraph.push('“');
                    at += 2;
                }
                '\'' if rest.starts_with("''") => {
                    writer.paragraph.push('”');
                    at += 2;
                }
                '`' => {
                    writer.paragraph.push('‘');
                    at += 1;
                }
                '\'' => {
                    writer.paragraph.push('’');
                    at += 1;
                }
                '&' => {
                    writer.paragraph.push(' ');
                    at += 1;
                }
                _ => {
                    writer.paragraph.push_str(&escape(&letter.to_string()));
                    at += letter.len_utf8();
                }
            }
        }
    }

    /// The `{...}` argument at `at`, past any space, as raw LaTeX, and where it ends. A command
    /// with no braces takes the next letter, as TeX does.
    fn argument(text: &str, at: usize) -> (&str, usize) {
        let at = skip_space(text, at);
        if let Some(found) = group_at(text, at) {
            return found;
        }
        match text[at..].chars().next() {
            Some(letter) if letter != '\\' && letter != '}' => (&text[at..at + letter.len_utf8()], at + letter.len_utf8()),
            _ => ("", at),
        }
    }

    /// Writes the command whose name starts at `at`, and says where the text goes on.
    fn command(&mut self, text: &str, at: usize, writer: &mut Writer) -> usize {
        let (name, end) = command_at(text, at);
        let next = self.run(text, name, end, writer);
        // TeX ends a command's letters at the first space, and drops the spaces.
        if next == end && name.starts_with(|letter: char| letter.is_ascii_alphabetic()) {
            return end + text[end..].len() - text[end..].trim_start_matches([' ', '\t']).len();
        }
        next
    }

    fn run(&mut self, text: &str, name: &str, mut end: usize, writer: &mut Writer) -> usize {
        let bare = name.trim_end_matches('*');
        match bare {
            "" => end,
            "\\" => {
                writer.paragraph.push_str("<br>");
                skip_optional(text, end)
            }
            "(" | "[" => {
                let close = if name == "(" { "\\)" } else { "\\]" };
                let stop = text[end..].find(close).map_or(text.len(), |stop| end + stop);
                writer.paragraph.push_str(&math(&text[end..stop], name == "["));
                (stop + close.len()).min(text.len())
            }
            "&" | "%" | "$" | "#" | "_" | "{" | "}" => {
                writer.paragraph.push_str(&escape(name));
                end
            }
            " " | "," | ";" | ":" | "!" | "/" | "@" => {
                if name != "!" && name != "/" && name != "@" {
                    writer.paragraph.push(' ');
                }
                end
            }
            "-" => end,
            "begin" => self.environment(text, end, writer),
            "end" => Self::argument(text, end).1,
            "part" | "chapter" | "section" | "subsection" | "subsubsection" => {
                let (heading, after) = Self::argument(text, skip_optional(text, skip_space(text, end)));
                let level = match bare {
                    "subsection" => 3,
                    "subsubsection" => 4,
                    _ => 2,
                };
                let heading = self.inline(heading);
                writer.block(&format!("<h{level}>{heading}</h{level}>"));
                after
            }
            "paragraph" | "subparagraph" => {
                let (heading, after) = Self::argument(text, skip_optional(text, skip_space(text, end)));
                writer.end_paragraph();
                let heading = self.inline(heading);
                writer.paragraph.push_str(&format!("<strong>{heading}</strong> "));
                after
            }
            "maketitle" => {
                let mut head = String::from("<header class=\"tex-title\">");
                for (part, tag) in [(self.title.clone(), "h1"), (self.author.clone(), "p class=\"tex-author\""), (self.date.clone(), "p class=\"tex-date\"")] {
                    if let Some(part) = part.filter(|part| !part.trim().is_empty() && part.trim() != "\\today") {
                        let names: Vec<String> = part.split("\\and").map(|name| self.inline(name.trim())).collect();
                        let inner = names.join(", ");
                        let close = tag.split(' ').next().unwrap_or(tag);
                        head.push_str(&format!("<{tag}>{inner}</{close}>"));
                    }
                }
                head.push_str("</header>");
                writer.block(&head);
                end
            }
            "footnote" => {
                let (note, after) = Self::argument(text, skip_optional(text, end));
                let note = self.inline(note);
                self.footnotes.push(note);
                let number = self.footnotes.len();
                writer.paragraph.push_str(&format!("<sup class=\"tex-note\"><a href=\"#tex-note-{number}\">{number}</a></sup>"));
                after
            }
            "url" => {
                let (link, after) = Self::argument(text, end);
                writer.paragraph.push_str(&link_html(link, &escape(link)));
                after
            }
            "href" => {
                let (link, after) = Self::argument(text, end);
                let (words, after) = Self::argument(text, after);
                let words = self.inline(words);
                writer.paragraph.push_str(&link_html(link, &words));
                after
            }
            "cite" | "citep" | "citet" | "parencite" | "textcite" | "autocite" => {
                let (keys, after) = Self::argument(text, skip_optional(text, skip_optional(text, end)));
                writer.paragraph.push_str(&format!("<span class=\"tex-ref\">[{}]</span>", escape(keys)));
                after
            }
            "ref" | "eqref" | "autoref" | "cref" | "Cref" | "pageref" => {
                let (key, after) = Self::argument(text, end);
                writer.paragraph.push_str(&format!("<span class=\"tex-ref\">{}</span>", escape(key)));
                after
            }
            "caption" => {
                let (caption, after) = Self::argument(text, skip_optional(text, end));
                let caption = self.inline(caption);
                writer.block(&format!("<figcaption>{caption}</figcaption>"));
                after
            }
            "includegraphics" => {
                let (path, after) = Self::argument(text, skip_optional(text, end));
                let path = self.picture_path(path.trim());
                writer.paragraph.push_str(&picture_html(&path, ""));
                after
            }
            "item" => {
                // Outside a list, an item is a new line with its mark.
                let (mark, after) = optional_at(text, skip_space(text, end)).unwrap_or(("•", end));
                let mark = self.inline(mark);
                writer.end_paragraph();
                writer.paragraph.push_str(&format!("{mark} "));
                after
            }
            _ => {
                if let Some((_, tag)) = WRAPS.iter().find(|(command, _)| *command == bare) {
                    let (inner, after) = Self::argument(text, end);
                    let inner = self.inline(inner);
                    let close = tag.split(' ').next().unwrap_or(tag);
                    writer.paragraph.push_str(&format!("<{tag}>{inner}</{close}>"));
                    return after;
                }
                if let Some((_, sign)) = SIGNS.iter().find(|(command, _)| *command == bare) {
                    writer.paragraph.push_str(sign);
                    // A space after a command with letters only ends its name.
                    return if text[end..].starts_with("{}") { end + 2 } else { end };
                }
                if let Some(&(_, mark)) = name.chars().next().and_then(|first| ACCENTS.iter().find(|(accent, _)| *accent == first)).filter(|_| name.len() == 1) {
                    let (letter, after) = Self::argument(text, end);
                    writer.paragraph.push_str(&escape(letter.trim_start_matches('\\')));
                    writer.paragraph.push(mark);
                    return after;
                }
                if let Some(&(_, mark)) = WORD_ACCENTS.iter().find(|(command, _)| *command == name) {
                    let (letter, after) = Self::argument(text, end);
                    writer.paragraph.push_str(&escape(letter));
                    writer.paragraph.push(mark);
                    return after;
                }
                if let Some(&(_, count)) = LEFT_OUT.iter().find(|(command, _)| *command == bare) {
                    end = skip_optional(text, end);
                    for _ in 0..count {
                        let at = skip_space(text, end);
                        end = group_at(text, at).map_or(end, |(_, after)| after);
                        end = skip_optional(text, end);
                    }
                    return end;
                }
                // A command Perli doesn't know: what its arguments say is kept.
                skip_optional(text, end)
            }
        }
    }

    /// A picture's path, with the extension found when the source leaves it out.
    fn picture_path(&self, path: &str) -> String {
        let named = Path::new(path);
        if named.extension().is_some() {
            return path.to_string();
        }
        let Some(folder) = self.folder else { return path.to_string() };
        ["png", "jpg", "jpeg", "gif", "bmp", "webp", "svg"]
            .iter()
            .map(|extension| format!("{path}.{extension}"))
            .find(|found| folder.join(found).is_file())
            .unwrap_or_else(|| path.to_string())
    }

    /// Writes the environment whose name is at `at`, just past `\begin`, and says where the text
    /// goes on.
    fn environment(&mut self, text: &str, at: usize, writer: &mut Writer) -> usize {
        let (name, after_name) = Self::argument(text, at);
        let Some((inner_end, after)) = environment_end(text, after_name, name) else {
            return after_name;
        };
        let inner = &text[after_name..inner_end];
        let bare = name.trim_end_matches('*');
        match bare {
            "verbatim" | "Verbatim" | "lstlisting" | "minted" | "comment" => {
                if bare != "comment" {
                    let mut code = skip_optional(inner, 0);
                    if bare == "minted" {
                        code = group_at(inner, code).map_or(code, |(_, end)| end);
                    }
                    let code = inner[code..].trim_start_matches(['\r', '\n']).trim_end();
                    writer.block(&format!("<pre><code>{}</code></pre>", escape(code)));
                }
            }
            _ if MATH_ENVIRONMENTS.contains(&name) => {
                let whole = format!("\\begin{{{name}}}{inner}\\end{{{name}}}");
                let source = if bare == "eqnarray" { whole.replace(name, "align*") } else { whole };
                writer.paragraph.push_str(&math(&source, true));
            }
            "displaymath" => writer.paragraph.push_str(&math(inner, true)),
            "math" => writer.paragraph.push_str(&math(inner, false)),
            "itemize" | "enumerate" | "description" => {
                let list = self.list(bare, skip_optional(inner, 0), inner);
                writer.block(&list);
            }
            "thebibliography" => {
                let items = split_top(&inner[Self::argument(inner, 0).1..], "\\bibitem");
                let mut list = String::from("<h2>References</h2><ol class=\"tex-references\">");
                for item in items.iter().skip(1) {
                    let after = skip_optional(item, 0);
                    let (_, after) = Self::argument(item, after);
                    list.push_str(&format!("<li>{}</li>", unwrapped(self.blocks(&item[after..]))));
                }
                list.push_str("</ol>");
                writer.block(&list);
            }
            "abstract" => {
                let blocks = self.blocks(inner);
                writer.block(&format!("<section class=\"tex-abstract\"><h2>Abstract</h2>{blocks}</section>"));
            }
            "quote" | "quotation" | "verse" => {
                let blocks = self.blocks(inner);
                writer.block(&format!("<blockquote>{blocks}</blockquote>"));
            }
            "figure" | "table" | "wrapfigure" | "subfigure" => {
                let mut from = skip_optional(inner, 0);
                if bare == "wrapfigure" || bare == "subfigure" {
                    from = group_at(inner, skip_space(inner, from)).map_or(from, |(_, end)| end);
                }
                let blocks = self.blocks(&inner[from..]);
                writer.block(&format!("<figure class=\"tex-figure\">{blocks}</figure>"));
            }
            "tabular" | "tabularx" | "tabulary" | "longtable" | "array" => {
                let mut from = skip_optional(inner, 0);
                if bare == "tabularx" || bare == "tabulary" {
                    from = group_at(inner, skip_space(inner, from)).map_or(from, |(_, end)| end);
                }
                from = group_at(inner, skip_space(inner, from)).map_or(from, |(_, end)| end);
                let table = self.table(&inner[from..]);
                writer.block(&table);
            }
            "center" | "flushleft" | "flushright" | "minipage" | "titlepage" => {
                let from = if bare == "minipage" { group_at(inner, skip_space(inner, skip_optional(inner, 0))).map_or(0, |(_, end)| end) } else { 0 };
                let blocks = self.blocks(&inner[from..]);
                writer.block(&format!("<div class=\"tex-{bare}\">{blocks}</div>"));
            }
            "theorem" | "lemma" | "proposition" | "corollary" | "definition" | "remark" | "example" | "proof" => {
                let (title, from) = optional_at(inner, 0).map_or(("", 0), |(title, end)| (title, end));
                let mut label = format!("{}{}", bare[..1].to_uppercase(), &bare[1..]);
                if !title.is_empty() {
                    label = format!("{label} ({})", self.inline(title));
                }
                let blocks = self.blocks(&inner[from..]);
                writer.block(&format!("<div class=\"tex-theorem\"><strong>{label}.</strong> {blocks}</div>"));
            }
            _ => self.write(inner, writer),
        }
        after
    }

    fn list(&mut self, kind: &str, from: usize, inner: &str) -> String {
        let items = split_top(&inner[from..], "\\item");
        let tag = match kind {
            "enumerate" => "ol",
            "description" => "dl",
            _ => "ul",
        };
        let mut out = format!("<{tag}>");
        for item in items.iter().skip(1) {
            let (label, rest) = match optional_at(item, skip_space(item, 0)) {
                Some((label, end)) => (Some(label), &item[end..]),
                None => (None, *item),
            };
            let content = unwrapped(self.blocks(rest));
            if tag == "dl" {
                let label = label.map(|label| self.inline(label)).unwrap_or_default();
                out.push_str(&format!("<dt>{label}</dt><dd>{content}</dd>"));
            } else {
                out.push_str(&format!("<li>{content}</li>"));
            }
        }
        out.push_str(&format!("</{tag}>"));
        out
    }

    fn table(&mut self, inner: &str) -> String {
        let mut out = String::from("<table class=\"tex-table\">");
        for row in split_top(inner, "\\\\") {
            // A row's `\\[2pt]` leaves its space at the start of the next.
            let row_text = &inner_row(&row[skip_optional(row, skip_space(row, 0))..]);
            if row_text.trim().is_empty() {
                continue;
            }
            out.push_str("<tr>");
            for cell in split_top(row_text, "&") {
                let cell = cell.trim();
                if let Some(rest) = cell.strip_prefix("\\multicolumn") {
                    let (span, after) = Self::argument(rest, 0);
                    let (_, after) = Self::argument(rest, after);
                    let (content, _) = Self::argument(rest, after);
                    let content = self.inline(content);
                    out.push_str(&format!("<td colspan=\"{}\">{content}</td>", span.trim().parse::<u32>().unwrap_or(1)));
                } else {
                    let content = self.inline(cell);
                    out.push_str(&format!("<td>{content}</td>"));
                }
            }
            out.push_str("</tr>");
        }
        out.push_str("</table>");
        out
    }
}

/// A table row without its rules, which only draw lines.
fn inner_row(row: &str) -> String {
    let mut text = row.to_string();
    for rule in ["\\hline", "\\toprule", "\\midrule", "\\bottomrule", "\\endhead", "\\endfirsthead"] {
        text = text.replace(rule, "");
    }
    while let Some(start) = text.find("\\cline") {
        let end = group_at(&text, start + "\\cline".len()).map_or(start + "\\cline".len(), |(_, end)| end);
        text.replace_range(start..end, "");
    }
    text
}

/// Where `marker` comes next with no backslash right before it.
fn find_unescaped(text: &str, marker: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(found) = text[from..].find(marker) {
        let at = from + found;
        if at == 0 || text.as_bytes()[at - 1] != b'\\' {
            return Some(at);
        }
        from = at + marker.len();
    }
    None
}

/// A link that opens only when it goes to the web or to mail.
fn link_html(link: &str, words: &str) -> String {
    if crate::preview::is_web_link(link) {
        format!("<a href=\"{}\">{words}</a>", escape(link))
    } else {
        words.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(source: &str) -> String {
        html(source, None)
    }

    #[test]
    fn a_document_shows_its_title_headings_and_paragraphs() {
        let source = r"\documentclass{article}
\usepackage{amsmath} % for maths
\title{Harbor Notes}
\author{Ana \and Bo}
\begin{document}
\maketitle
\section{Tides}
The tide comes in --- twice a day.% a comment
It goes out too.

A new paragraph with \textbf{bold} and \emph{stress}.
\end{document}";
        let html = page(source);
        assert!(html.starts_with("<header class=\"tex-title\"><h1>Harbor Notes</h1><p class=\"tex-author\">Ana, Bo</p></header>"), "{html}");
        assert!(html.contains("<h2>Tides</h2><p>The tide comes in — twice a day.It goes out too.</p>"), "{html}");
        assert!(html.contains("<p>A new paragraph with <strong>bold</strong> and <em>stress</em>.</p>"), "{html}");
        assert!(!html.contains("amsmath") && !html.contains("comment"));
    }

    #[test]
    fn math_becomes_mathml() {
        let html = page(r"Area is $\pi r^2$ and \[ E = mc^2 \] and
\begin{align} a &= b \\ c &= d \end{align}");
        assert_eq!(html.matches("<math").count(), 3, "{html}");
        assert!(html.contains("display=\"block\""), "{html}");
        assert!(html.contains("<mi>π</mi>") || html.contains("π"), "{html}");
        assert!(!html.contains("\\pi"));
    }

    #[test]
    fn lists_tables_and_notes() {
        let html = page(r"\begin{itemize}
  \item First\footnote{A note.}
  \item[*] Second
\end{itemize}
\begin{enumerate}\item One \begin{itemize}\item inner\end{itemize}\item Two\end{enumerate}
\begin{tabular}{|l|r|}
\hline
Name & Size \\ \hline
\multicolumn{2}{c}{Both} \\
\end{tabular}");
        assert!(html.contains("<ul><li>First<sup class=\"tex-note\"><a href=\"#tex-note-1\">1</a></sup></li><li>Second</li></ul>"), "{html}");
        assert!(html.contains("<ol><li><p>One</p><ul><li>inner</li></ul></li><li>Two</li></ol>"), "{html}");
        assert!(html.contains("<table class=\"tex-table\"><tr><td>Name</td><td>Size</td></tr><tr><td colspan=\"2\">Both</td></tr></table>"), "{html}");
        assert!(html.contains("<li id=\"tex-note-1\">A note.</li>"), "{html}");
    }

    #[test]
    fn code_stays_as_written_and_signs_come_out() {
        let html = page("\\begin{verbatim}\n\\section{not a heading} 50% & $x$\n\\end{verbatim}\nCaf\\'e costs \\$5 \\& more~now, ``quoted''.");
        assert!(html.contains("<pre><code>\\section{not a heading} 50% &amp; $x$</code></pre>"), "{html}");
        assert!(html.contains("Cafe\u{301} costs $5 &amp; more\u{a0}now, “quoted”."), "{html}");
    }

    #[test]
    fn links_open_only_to_the_web_and_pictures_stay_on_this_pc() {
        let html = page(r"\href{https://example.com}{site} \href{file:///c:/x}{local} \url{http://a.b} \includegraphics[width=3cm]{figs/boat.png}");
        assert!(html.contains("<a href=\"https://example.com\">site</a> local <a href=\"http://a.b\">http://a.b</a>"), "{html}");
        assert!(html.contains("data-picture=\"figs/boat.png\""), "{html}");
    }

    #[test]
    fn the_writers_own_commands_are_written_out() {
        let html = page("\\newcommand{\\R}{\\mathbb{R}}\\def\\eps{\\varepsilon}\\newcommand{\\pair}[2]{(#1,#2)}\n$f: \\R \\to \\R$, $\\eps$, $\\Rest$");
        assert!(html.contains("ℝ"), "{html}");
        assert!(!html.contains("\\R ") && !html.contains("\\eps"), "{html}");
        // An unknown command in math shows the math as written.
        assert!(html.contains("<code class=\"tex-math\">\\Rest</code>"), "{html}");
    }

    #[test]
    fn unknown_commands_keep_their_words_and_layout_goes() {
        let html = page(r"\vspace{2em}\newcommand{\R}{\mathbb{R}}\mycommand{Kept words}\noindent Text");
        assert_eq!(html, "<p>Kept wordsText</p>");
    }
}
