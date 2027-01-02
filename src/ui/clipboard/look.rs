//! What a copied text is (a colour, a link, code), and what of it shows: one line for a list, the parts a search found, and
//! the pieces a long one is laid out in. All of it pure.

use crate::sys::clip_store::{Body, Entry};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Text,
    Code,
    Link,
    /// 0xrrggbb
    Colour(u32),
    Picture,
    Files,
}

/// The kinds that can be looked at by themselves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Only {
    All,
    Texts,
    Pictures,
    Files,
}

impl Only {
    pub const EACH: [Only; 4] = [Only::All, Only::Texts, Only::Pictures, Only::Files];

    pub fn name(self) -> &'static str {
        match self {
            Only::All => "All",
            Only::Texts => "Texts",
            Only::Pictures => "Pictures",
            Only::Files => "Files",
        }
    }

    pub fn has(self, b: &Body) -> bool {
        match self {
            Only::All => true,
            Only::Texts => matches!(b, Body::Text { .. }),
            Only::Pictures => matches!(b, Body::Picture { .. }),
            Only::Files => matches!(b, Body::Files(_)),
        }
    }

    /// The one beside it, and not past the ends.
    pub fn next(self, d: isize) -> Only {
        let i = Only::EACH.iter().position(|o| *o == self).unwrap_or(0);
        Only::EACH[i.saturating_add_signed(d).min(Only::EACH.len() - 1)]
    }
}

pub fn kind(b: &Body) -> Kind {
    let t = match b {
        Body::Text { text, .. } => text,
        Body::Picture { .. } => return Kind::Picture,
        Body::Files(_) => return Kind::Files,
    };
    if let Some(c) = colour(t) {
        Kind::Colour(c)
    } else if link(t).is_some() {
        Kind::Link
    } else if is_code(t) {
        Kind::Code
    } else {
        Kind::Text
    }
}

/// A text that is a colour and nothing else: #rgb, #rrggbb, #rrggbbaa, rgb(1, 2, 3), rgba(1, 2, 3, 0.5).
pub fn colour(t: &str) -> Option<u32> {
    let t = t.trim();
    if t.len() > 40 {
        return None;
    }
    if let Some(h) = t.strip_prefix('#') {
        if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let v = u32::from_str_radix(h, 16).ok()?;
        return match h.len() {
            3 => Some((v >> 8 & 15) * 0x110000 + (v >> 4 & 15) * 0x1100 + (v & 15) * 0x11),
            6 => Some(v),
            8 => Some(v >> 8),
            _ => None,
        };
    }
    let l = t.to_ascii_lowercase();
    let inner = l.strip_prefix("rgba(").or_else(|| l.strip_prefix("rgb("))?.strip_suffix(')')?;
    let v: Vec<&str> = inner.split([',', ' ', '/']).filter(|x| !x.is_empty()).collect();
    if v.len() != 3 && v.len() != 4 {
        return None;
    }
    v[..3].iter().try_fold(0u32, |c, x| Some(c << 8 | x.parse::<u8>().ok()? as u32))
}

/// A text that is one web address and nothing else.
pub fn link(t: &str) -> Option<&str> {
    let t = t.trim();
    let start = t.get(..8)?.to_ascii_lowercase();
    let host = if start == "https://" { &t[8..] } else if start.starts_with("http://") { &t[7..] } else { return None };
    (host.starts_with(|c: char| c.is_alphanumeric() || c == '[') && !t.contains(|c: char| c.is_whitespace() || c.is_control())).then_some(t)
}

/// Whether a text looks like code or a command, from its first lines. Careful rather than keen: text in a code font is the
/// odder mistake.
fn is_code(t: &str) -> bool {
    const SIGNS: [&str; 12] = ["::", "=>", "->", "&&", "||", "();", "!=", "==", "</", "/>", " --", "${"];
    const STARTS: [&str; 22] = [
        "fn ", "pub ", "let ", "const ", "var ", "import ", "from ", "def ", "class ", "function ", "#include", "using ", "SELECT ", "git ", "cargo ", "npm ", "cd ", "$ ", "//", "/*", "return ", "#!",
    ];
    let (mut lines, mut like) = (0.0f32, 0.0f32);
    for line in t.lines().filter(|l| !l.trim().is_empty()).take(40) {
        let s = line.trim();
        lines += 1.0;
        // "from", "let" and the like begin sentences too: these end like one.
        let sentence = s.ends_with(['.', '?', '!']) && s.contains(' ');
        if s.ends_with(['{', '}', ';']) || SIGNS.iter().any(|x| s.contains(x)) || (!sentence && STARTS.iter().any(|x| s.starts_with(x))) {
            like += 1.0;
        } else if line.starts_with(['\t', ' ']) && !sentence {
            like += 0.5;
        }
    }
    lines > 0.0 && like / lines >= 0.5
}

/// Small letters, one for one, so that places in the result are places in the text.
pub fn lower(s: &str) -> String {
    s.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect()
}

/// A copied file's name, and the folder it is in. A whole drive has no name but its path.
pub fn name_and_folder(path: &str) -> (&str, &str) {
    let p = path.trim_end_matches('\\');
    match p.rsplit_once('\\') {
        Some((folder, name)) => (name, folder),
        None => (path, ""),
    }
}

/// Whether a search (in small letters) finds a copied file: by its name, or by its path when a part of one is typed.
pub fn names(path: &str, q: &str) -> bool {
    let s = if q.contains('\\') { path } else { name_and_folder(path).0 };
    lower(s).contains(q)
}

/// Whether a search (in small letters) finds an entry: in its text, in the names of its files, or by what it is.
pub fn matches(e: &Entry, q: &str) -> bool {
    q.is_empty()
        || match &e.body {
            Body::Text { text, .. } => lower(text).contains(q),
            Body::Picture { w, h, .. } => format!("picture image screenshot photo {w} × {h} {w}x{h}").contains(q),
            Body::Files(paths) => "files folders".contains(q) || paths.iter().any(|p| names(p, q)),
        }
}

/// Where in `s` a search (in small letters) is: start and length, in UTF-16 units.
pub fn found(s: &str, q: &str) -> Vec<(u32, u32)> {
    if q.is_empty() {
        return Vec::new();
    }
    let l = lower(s);
    let n = q.chars().count();
    let (mut chars, mut at, mut byte) = (s.chars(), 0u32, 0usize);
    let mut out = Vec::new();
    for (i, _) in l.match_indices(q).take(400) {
        let skip = l[byte..i].chars().count();
        at += chars.by_ref().take(skip).map(|c| c.len_utf16() as u32).sum::<u32>();
        let len = chars.by_ref().take(n).map(|c| c.len_utf16() as u32).sum::<u32>();
        out.push((at, len));
        at += len;
        byte = i + q.len();
    }
    out
}

/// An entry as one line: spaces and line breaks run together, cut to what can show. With a search (in small letters), from
/// where that is when the beginning does not have it.
pub fn line(e: &Entry, q: &str) -> String {
    const SHOW: usize = 160;
    let t = match &e.body {
        Body::Text { text, .. } => text,
        Body::Picture { w, h, .. } => return format!("Picture, {w} × {h}"),
        Body::Files(paths) => {
            let first = paths.first().map_or("", |p| name_and_folder(p).0);
            return if paths.len() > 1 { format!("{first} and {} more", thousands(paths.len() - 1)) } else { first.into() };
        }
    };
    let mut rest: &str = t;
    let mut cut = false;
    if !q.is_empty() {
        let l = lower(t);
        if let Some(i) = l.find(q).map(|i| l[..i].chars().count()).filter(|i| *i > 36) {
            rest = &t[t.char_indices().nth(i - 16).map_or(0, |c| c.0)..];
            cut = true;
        }
    }
    let mut out = String::from(if cut { "…" } else { "" });
    let mut n = 0;
    for w in rest.split_whitespace() {
        if n > 0 {
            out.push(' ');
        }
        out.extend(w.chars().take(SHOW));
        n += w.chars().take(SHOW).count() + 1;
        if n > SHOW {
            break;
        }
    }
    out
}

/// A text in pieces to lay out one by one, so that only those in sight are drawn: cut at line ends, or inside a line that is
/// too long for one.
pub fn pieces(t: &str) -> Vec<&str> {
    const SOME: usize = 1500;
    const MOST: usize = 6000;
    let mut out = Vec::new();
    let mut rest = t;
    while rest.len() > SOME {
        // The first line end past `SOME`, if it is near enough.
        let from = rest.ceil_char_boundary(SOME);
        match rest[from..].find('\n').map(|i| i + from).filter(|i| *i < MOST) {
            Some(i) => {
                out.push(rest[..i].trim_end_matches('\r'));
                rest = &rest[i + 1..];
            }
            None if rest.len() > MOST => {
                let i = rest.floor_char_boundary(MOST);
                out.push(&rest[..i]);
                rest = &rest[i..];
            }
            None => break,
        }
    }
    out.push(rest);
    out
}

/// "1,234".
pub fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What an entry is, in a few words.
pub fn about(e: &Entry, k: Kind) -> String {
    let some = |n: usize, one: &str| format!("{} {one}{}", thousands(n), if n == 1 { "" } else { "s" });
    let mut v: Vec<String> = Vec::new();
    match &e.body {
        Body::Text { text, .. } => {
            if let Kind::Colour(c) = k {
                v.push(format!("#{c:06x}"));
                v.push(format!("rgb({}, {}, {})", c >> 16, c >> 8 & 255, c & 255));
            } else {
                v.push(some(text.chars().count(), "character"));
                let lines = text.lines().count();
                if lines > 1 {
                    v.push(some(lines, "line"));
                }
            }
            if e.body.is_rich() {
                v.push("formatted".into());
            }
        }
        Body::Picture { w, h, bytes, .. } => {
            v.push(format!("{w} × {h}"));
            v.push(if *bytes >= 1 << 20 { format!("{:.1} MB", *bytes as f64 / (1 << 20) as f64) } else { format!("{} KB", bytes.div_ceil(1024)) });
        }
        Body::Files(paths) => v.push(some(paths.len(), "item")),
    }
    v.join("  ·  ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::clip_store::tests::{files, text};

    fn kind_of(s: &str) -> Kind {
        kind(&text(1, 1, s).body)
    }

    #[test]
    fn what_a_text_is() {
        assert_eq!(kind_of(" #7c8cff\n"), Kind::Colour(0x7c8cff));
        assert_eq!(kind_of("#fa0"), Kind::Colour(0xffaa00));
        assert_eq!(kind_of("#11223380"), Kind::Colour(0x112233));
        assert_eq!(kind_of("rgb(124, 140, 255)"), Kind::Colour(0x7c8cff));
        assert_eq!(kind_of("rgba(0 0 0 / 0.5)"), Kind::Colour(0));
        for not in ["#12", "#1234", "#+12345", "rgb(1, 2)", "rgb(300, 0, 0)", "#7c8cff is nice"] {
            assert_eq!(kind_of(not), Kind::Text, "{not}");
        }
        assert_eq!(kind_of("https://example.com/a?b=c"), Kind::Link);
        assert_eq!(kind_of("HTTP://example.com"), Kind::Link);
        for not in ["https://", "https:// example.com", "see https://example.com", "ms-settings:display", "file:///c:/x"] {
            assert_ne!(kind_of(not), Kind::Link, "{not}");
        }
        for code in ["cargo build --release && ./target/release/hull.exe", "fn main() {\n    println!(\"hi\");\n}", "def a(x):\n    return x", "SELECT * FROM t", "<div>\n  <b>a</b>\n</div>"] {
            assert_eq!(kind_of(code), Kind::Code, "{code}");
        }
        for prose in ["Hello there", "Let me know.\nThanks", "from here on, it is easy.", "Dear all,\n\nThe meeting moves to Friday; bring snacks.\n\nBest", "ünïcödé ✓ 日本語"] {
            assert_eq!(kind_of(prose), Kind::Text, "{prose}");
        }
    }

    #[test]
    fn searches_mark_what_they_find() {
        assert_eq!(found("Hull is a hull", "hull"), [(0, 4), (10, 4)]);
        // Units of UTF-16: an emoji is two.
        assert_eq!(found("😀 Über über", "über"), [(3, 4), (8, 4)]);
        assert_eq!(found("abc", ""), []);
        assert_eq!(found("aaa", "aa"), [(0, 2)]);
        // Letters that get longer in small ones do not move the rest.
        assert_eq!(found("İİ x", "x"), [(3, 1)]);
        assert!(matches(&text(1, 1, "The QUICK fox"), "quick f"));
    }

    #[test]
    fn one_line() {
        assert_eq!(line(&text(1, 1, "  a\r\n\tb   c \n"), ""), "a b c");
        let long = format!("{}needle here", "word ".repeat(40));
        let l = line(&text(1, 1, &long), "needle");
        assert!(l.starts_with('…') && l.ends_with("needle here"), "{l}");
        assert!(line(&text(1, 1, &"x".repeat(9000)), "").len() < 200);
    }

    #[test]
    fn files_by_their_names() {
        let one = files(1, 1, &[r"C:\Reports\June 2026.pdf"]);
        let more = files(2, 1, &[r"C:\Trip", r"D:\Photos\Lake.JPG", r"D:\"]);
        assert_eq!((kind(&one.body), line(&one, ""), line(&more, "lake")), (Kind::Files, "June 2026.pdf".into(), "Trip and 2 more".into()));
        assert_eq!((about(&one, Kind::Files), about(&more, Kind::Files)), ("1 item".into(), "3 items".into()));
        assert_eq!([r"C:\Trip", r"D:\Photos\Lake.JPG", r"D:\", r"\\nas\share\a b\"].map(name_and_folder), [("Trip", "C:"), ("Lake.JPG", r"D:\Photos"), (r"D:\", ""), ("a b", r"\\nas\share")]);
        // By any of the names, by what they are, and by the folder only when a path is typed.
        assert!(matches(&more, "lake") && matches(&one, "june") && matches(&one, "files"));
        assert!(!matches(&one, "reports") && matches(&one, r"reports\") && !matches(&one, "lake"));
    }

    #[test]
    fn one_kind_by_itself() {
        let (t, f) = (text(1, 1, "a").body, files(2, 1, &["C:\\a"]).body);
        assert_eq!(Only::EACH.map(|o| (o.has(&t), o.has(&f))), [(true, true), (true, false), (false, false), (false, true)]);
        assert_eq!((Only::All.next(-1), Only::All.next(1), Only::Files.next(1)), (Only::All, Only::Texts, Only::Files));
        // Every entry has one of them, and every one its name.
        assert!(Only::EACH.iter().all(|o| !o.name().is_empty()));
    }

    #[test]
    fn pieces_have_everything() {
        for t in ["".to_string(), "a\n\nb".into(), "line one\r\nline two\r\n".repeat(900), "é".repeat(20_000), format!("{}\n{}", "x".repeat(1500), "y".repeat(8000))] {
            let p = pieces(&t);
            let bare = |s: &str| s.replace(['\r', '\n'], "");
            assert_eq!(bare(&p.concat()), bare(&t));
            assert!(p.iter().all(|x| x.len() <= 6000));
        }
        assert_eq!(pieces("a\n\nb"), ["a\n\nb"]);
    }

    #[test]
    fn in_words() {
        assert_eq!(thousands(1_234_567), "1,234,567");
        assert_eq!(thousands(12), "12");
        assert_eq!(about(&text(1, 1, "a"), Kind::Text), "1 character");
        assert_eq!(about(&text(1, 1, "ab\nc"), Kind::Text), "4 characters  ·  2 lines");
    }
}
