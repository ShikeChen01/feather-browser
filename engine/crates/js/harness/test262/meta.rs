//! Test metadata: the YAML front matter between `/*---` and `---*/` that
//! every test262 file carries (`INTERPRETING.md`, section "Metadata").
//!
//! The reader understands the part of YAML the suite uses and a little more:
//! block mappings, block and flow sequences, flow mappings, plain and quoted
//! scalars (also over several lines), literal (`|`) and folded (`>`) block
//! scalars with chomping indicators, and comments. Anything else is recorded
//! in [`Metadata::problems`]; the reader never fails and never panics.

/// The stage of running a test at which an error is expected or happened.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Phase {
    /// Parsing the source text and checking it for early errors.
    Parse,
    /// Loading and linking the modules it imports.
    Resolution,
    /// Evaluation.
    Runtime,
}

impl Phase {
    pub fn name(self) -> &'static str {
        match self {
            Phase::Parse => "parse",
            Phase::Resolution => "resolution",
            Phase::Runtime => "runtime",
        }
    }

    fn from_name(name: &str) -> Option<Phase> {
        match name {
            "parse" | "early" => Some(Phase::Parse),
            "resolution" => Some(Phase::Resolution),
            "runtime" => Some(Phase::Runtime),
            _ => None,
        }
    }
}

/// `negative:` — the test must end with an uncaught exception.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Negative {
    pub phase: Phase,
    /// Name of the constructor of the expected error, such as `SyntaxError`.
    pub error_type: String,
}

/// `flags:`.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Flags {
    /// Run once, in strict mode.
    pub only_strict: bool,
    /// Run once, in sloppy mode.
    pub no_strict: bool,
    /// The source is module code; run once.
    pub module: bool,
    /// Run once, unmodified, without the harness files.
    pub raw: bool,
    /// The test reports its result through `print`.
    pub is_async: bool,
    /// Informational: the file was generated from `src/`.
    pub generated: bool,
    /// Run only in an agent whose [[CanBlock]] is false.
    pub can_block_is_false: bool,
    /// Run only in an agent whose [[CanBlock]] is true.
    pub can_block_is_true: bool,
    /// More than one behaviour is conforming.
    pub non_deterministic: bool,
}

/// What the front matter of one test says.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Metadata {
    pub description: String,
    pub info: String,
    /// `esid`, or the older `es6id` / `es5id` when there is no `esid`.
    pub esid: String,
    /// Harness files to evaluate before the test, in this order.
    pub includes: Vec<String>,
    pub features: Vec<String>,
    pub locale: Vec<String>,
    pub flags: Flags,
    pub negative: Option<Negative>,
    /// Things the reader did not understand. Empty for a well-formed file.
    pub problems: Vec<String>,
}

impl Metadata {
    /// Reads the metadata of a test file. A file without front matter gives
    /// the defaults and one entry in `problems`.
    pub fn of_source(source: &str) -> Metadata {
        match front_matter(source) {
            Some(text) => Metadata::of_front_matter(text),
            None => Metadata {
                problems: vec!["no /*--- ... ---*/ front matter".to_string()],
                ..Metadata::default()
            },
        }
    }

    /// Reads metadata from the text between `/*---` and `---*/`.
    pub fn of_front_matter(text: &str) -> Metadata {
        let (document, mut problems) = parse_yaml(text);
        let mut meta = Metadata::default();
        let entries = match document {
            Yaml::Map(entries) => entries,
            Yaml::Scalar(text) if text.is_empty() => Vec::new(),
            _ => {
                problems.push("front matter is not a mapping".to_string());
                Vec::new()
            }
        };
        let mut old_id = String::new();
        for (key, value) in entries {
            match key.as_str() {
                "description" => meta.description = scalar_text(&value),
                "info" => meta.info = scalar_text(&value),
                "esid" => meta.esid = scalar_text(&value),
                "es6id" | "es5id" => old_id = scalar_text(&value),
                "includes" => meta.includes = string_list(&value),
                "features" => meta.features = string_list(&value),
                "locale" => meta.locale = string_list(&value),
                "flags" => {
                    for flag in string_list(&value) {
                        match flag.as_str() {
                            "onlyStrict" => meta.flags.only_strict = true,
                            "noStrict" => meta.flags.no_strict = true,
                            "module" => meta.flags.module = true,
                            "raw" => meta.flags.raw = true,
                            "async" => meta.flags.is_async = true,
                            "generated" => meta.flags.generated = true,
                            "CanBlockIsFalse" => meta.flags.can_block_is_false = true,
                            "CanBlockIsTrue" => meta.flags.can_block_is_true = true,
                            "non-deterministic" => meta.flags.non_deterministic = true,
                            other => problems.push(format!("unknown flag '{other}'")),
                        }
                    }
                }
                "negative" => match negative_of(&value) {
                    Ok(negative) => meta.negative = Some(negative),
                    Err(problem) => problems.push(problem),
                },
                // author, timeout and the like do not change how a test runs.
                _ => {}
            }
        }
        if meta.esid.is_empty() {
            meta.esid = old_id;
        }
        meta.problems = problems;
        meta
    }
}

fn negative_of(value: &Yaml) -> Result<Negative, String> {
    let Yaml::Map(entries) = value else {
        return Err("'negative' is not a mapping".to_string());
    };
    let mut phase = None;
    let mut error_type = String::new();
    for (key, value) in entries {
        match key.as_str() {
            "phase" => {
                let name = scalar_text(value);
                phase = Phase::from_name(&name);
                if phase.is_none() {
                    return Err(format!("unknown negative phase '{name}'"));
                }
            }
            "type" => error_type = scalar_text(value),
            _ => {}
        }
    }
    match phase {
        Some(phase) if !error_type.is_empty() => Ok(Negative { phase, error_type }),
        Some(_) => Err("'negative' has no type".to_string()),
        None => Err("'negative' has no phase".to_string()),
    }
}

fn scalar_text(value: &Yaml) -> String {
    match value {
        Yaml::Scalar(text) => text.trim().to_string(),
        _ => String::new(),
    }
}

fn string_list(value: &Yaml) -> Vec<String> {
    match value {
        Yaml::List(items) => items
            .iter()
            .map(scalar_text)
            .filter(|s| !s.is_empty())
            .collect(),
        Yaml::Scalar(text) if !text.trim().is_empty() => vec![text.trim().to_string()],
        _ => Vec::new(),
    }
}

/// The text between the first `/*---` and the `---*/` that follows it.
pub fn front_matter(source: &str) -> Option<&str> {
    let start = source.find("/*---")? + 5;
    let len = source[start..].find("---*/")?;
    Some(&source[start..start + len])
}

// ----- the YAML subset -----

/// A YAML value. Scalars are not typed: `1`, `true` and `~` are text.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Yaml {
    Scalar(String),
    List(Vec<Yaml>),
    /// Entries in source order; a repeated key appears twice.
    Map(Vec<(String, Yaml)>),
}

/// Deepest nesting of flow collections and of block collections.
const MAX_YAML_DEPTH: u32 = 32;

/// Parses a YAML document of the supported subset. Returns the value and a
/// list of problems, which is empty when everything was understood.
pub fn parse_yaml(text: &str) -> (Yaml, Vec<String>) {
    let mut reader = Reader {
        lines: split_lines(text),
        pos: 0,
        problems: Vec::new(),
    };
    reader.skip_blank();
    let value = match reader.lines.get(reader.pos) {
        Some(line) => {
            let indent = line.indent;
            reader.block(indent, 0)
        }
        None => Yaml::Scalar(String::new()),
    };
    reader.skip_blank();
    if let Some(line) = reader.lines.get(reader.pos) {
        let problem = format!("line {}: unexpected content", line.number);
        reader.problems.push(problem);
    }
    (value, reader.problems)
}

#[derive(Clone, Copy)]
struct Line<'a> {
    /// Number of leading spaces (a tab counts as one).
    indent: usize,
    /// The line without its indentation and trailing white space.
    text: &'a str,
    /// The line without trailing white space.
    full: &'a str,
    number: usize,
}

impl Line<'_> {
    fn is_blank(&self) -> bool {
        self.text.is_empty()
    }

    fn is_comment(&self) -> bool {
        self.text.starts_with('#')
    }

    fn is_sequence_item(&self) -> bool {
        self.text == "-" || self.text.starts_with("- ")
    }
}

/// Splits on LF, CR LF and CR.
fn split_lines(text: &str) -> Vec<Line<'_>> {
    let mut lines = Vec::new();
    let bytes = text.as_bytes();
    let mut start = 0;
    let mut pos = 0;
    let mut number = 1;
    while pos <= bytes.len() {
        let at_end = pos == bytes.len();
        if at_end || bytes[pos] == b'\n' || bytes[pos] == b'\r' {
            let full = text[start..pos].trim_end_matches([' ', '\t']);
            let trimmed = full.trim_start_matches([' ', '\t']);
            lines.push(Line {
                indent: full.len() - trimmed.len(),
                text: trimmed,
                full,
                number,
            });
            number += 1;
            if !at_end && bytes[pos] == b'\r' && bytes.get(pos + 1) == Some(&b'\n') {
                pos += 1;
            }
            start = pos + 1;
        }
        pos += 1;
    }
    lines
}

struct Reader<'a> {
    lines: Vec<Line<'a>>,
    pos: usize,
    problems: Vec<String>,
}

impl<'a> Reader<'a> {
    fn current(&self) -> Option<Line<'a>> {
        self.lines.get(self.pos).copied()
    }

    fn problem(&mut self, line: Line<'_>, what: &str) {
        self.problems.push(format!("line {}: {what}", line.number));
    }

    /// Skips blank lines and comment lines.
    fn skip_blank(&mut self) {
        while let Some(line) = self.current() {
            if line.is_blank() || line.is_comment() {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    /// A block node whose first line is the current one, at `indent`.
    fn block(&mut self, indent: usize, depth: u32) -> Yaml {
        let Some(line) = self.current() else {
            return Yaml::Scalar(String::new());
        };
        if depth > MAX_YAML_DEPTH {
            self.problem(line, "nested too deeply");
            self.skip_deeper_than(indent.saturating_sub(1));
            return Yaml::Scalar(String::new());
        }
        if line.is_sequence_item() {
            self.sequence(indent, depth)
        } else if split_key(line.text).is_some() {
            self.mapping(indent, depth)
        } else {
            // A bare scalar where a collection was expected.
            self.pos += 1;
            let first = strip_comment(line.text).to_string();
            Yaml::Scalar(self.plain_continuation(first, indent.saturating_sub(1)))
        }
    }

    /// Skips the lines that belong to a node indented more than `indent`.
    fn skip_deeper_than(&mut self, indent: usize) {
        while let Some(line) = self.current() {
            if line.is_blank() || line.indent > indent {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn mapping(&mut self, indent: usize, depth: u32) -> Yaml {
        let mut entries = Vec::new();
        loop {
            self.skip_blank();
            let Some(line) = self.current() else { break };
            if line.indent < indent {
                break;
            }
            if line.indent > indent {
                self.problem(line, "unexpected indentation");
                self.pos += 1;
                continue;
            }
            let Some((key, rest)) = split_key(line.text) else {
                // A sequence at this level ends the mapping; anything else is noise.
                if line.is_sequence_item() {
                    break;
                }
                self.problem(line, "expected 'key: value'");
                self.pos += 1;
                continue;
            };
            self.pos += 1;
            let value = self.value_after_key(rest, line, depth, true);
            entries.push((key, value));
        }
        Yaml::Map(entries)
    }

    /// The value of a mapping entry whose key line (already consumed) is
    /// `line`; `rest` is what follows the colon on that line. Sequence items
    /// are read the same way, with the dash in the place of the key; only a
    /// mapping key (`is_key`) may have its sequence at its own indentation.
    fn value_after_key(&mut self, rest: &'a str, line: Line<'a>, depth: u32, is_key: bool) -> Yaml {
        let rest = rest.trim_start_matches([' ', '\t']);
        let first = rest.chars().next();
        match first {
            None | Some('#') => {
                self.skip_blank();
                match self.current() {
                    Some(next) if next.indent > line.indent => self.block(next.indent, depth + 1),
                    // A sequence may sit at the indentation of its key.
                    Some(next)
                        if is_key && next.indent == line.indent && next.is_sequence_item() =>
                    {
                        self.sequence(next.indent, depth + 1)
                    }
                    _ => Yaml::Scalar(String::new()),
                }
            }
            Some('|' | '>') => self.block_scalar(rest, line),
            Some('[' | '{') => {
                let text = self.gather_flow(rest, line);
                let chars: Vec<char> = text.chars().collect();
                let mut flow = Flow {
                    chars: &chars,
                    pos: 0,
                    bad: false,
                };
                let value = flow.value(0);
                flow.skip_space();
                if flow.bad || flow.pos < chars.len() {
                    self.problem(line, "malformed flow collection");
                }
                value
            }
            Some(quote @ ('"' | '\'')) => {
                let text = self.gather_quoted(rest, quote);
                let chars: Vec<char> = text.chars().collect();
                let mut flow = Flow {
                    chars: &chars,
                    pos: 0,
                    bad: false,
                };
                let value = flow.quoted(quote);
                if flow.bad {
                    self.problem(line, "unterminated quoted scalar");
                }
                Yaml::Scalar(value)
            }
            Some(_) => {
                let first = strip_comment(rest).to_string();
                Yaml::Scalar(self.plain_continuation(first, line.indent))
            }
        }
    }

    /// Appends the following lines that continue a plain scalar: those
    /// indented more than `parent_indent`. Line breaks fold into spaces and
    /// blank lines into line feeds.
    fn plain_continuation(&mut self, mut text: String, parent_indent: usize) -> String {
        let mut blanks = 0;
        while let Some(line) = self.current() {
            if line.is_blank() {
                blanks += 1;
                self.pos += 1;
                continue;
            }
            if line.indent <= parent_indent || line.is_comment() {
                break;
            }
            if blanks > 0 {
                text.extend(std::iter::repeat_n('\n', blanks));
                blanks = 0;
            } else if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(strip_comment(line.text));
            self.pos += 1;
        }
        text
    }

    /// `|` and `>` scalars. `header` starts with the indicator.
    fn block_scalar(&mut self, header: &str, key_line: Line<'a>) -> Yaml {
        let folded = header.starts_with('>');
        let mut chomp = ' ';
        let mut explicit = None;
        for c in strip_comment(&header[1..]).chars() {
            match c {
                '-' | '+' => chomp = c,
                '1'..='9' => explicit = c.to_digit(10).map(|d| d as usize),
                ' ' | '\t' => {}
                _ => self.problem(key_line, "unexpected text after block scalar indicator"),
            }
        }
        // The lines of the scalar: blank ones, and those indented more than the key.
        let first = self.pos;
        let mut end = first;
        while let Some(line) = self.lines.get(end) {
            if line.is_blank() || line.indent > key_line.indent {
                end += 1;
            } else {
                break;
            }
        }
        self.pos = end;
        let body = &self.lines[first..end];
        let block_indent = match explicit {
            Some(extra) => key_line.indent + extra,
            None => body
                .iter()
                .find(|l| !l.is_blank())
                .map_or(key_line.indent + 1, |l| l.indent),
        };
        let mut out = String::new();
        // `pending` line feeds separate the previous line from the next one.
        let mut pending = 0usize;
        let mut previous_more_indented = false;
        let mut any = false;
        for line in body {
            if line.is_blank() {
                pending += 1;
                continue;
            }
            let content = line.full.get(block_indent.min(line.indent)..).unwrap_or("");
            let more_indented = line.indent > block_indent;
            if any {
                if folded && pending == 1 && !more_indented && !previous_more_indented {
                    out.push(' ');
                } else {
                    let feeds = if folded && !more_indented && !previous_more_indented {
                        pending - 1
                    } else {
                        pending
                    };
                    out.extend(std::iter::repeat_n('\n', feeds));
                }
            } else {
                // Leading blank lines are kept.
                out.extend(std::iter::repeat_n('\n', pending));
            }
            out.push_str(content);
            pending = 1;
            previous_more_indented = more_indented;
            any = true;
        }
        match chomp {
            '-' => {}
            '+' => out.extend(std::iter::repeat_n('\n', pending.max(usize::from(any)))),
            _ if any => out.push('\n'),
            _ => {}
        }
        Yaml::Scalar(out)
    }

    /// The text of a flow collection that starts in `rest` and may run over
    /// the following lines, up to the bracket that closes it.
    fn gather_flow(&mut self, rest: &str, key_line: Line<'a>) -> String {
        let mut text = String::new();
        let mut depth = 0i32;
        let mut quote = None;
        let mut piece = rest;
        loop {
            let mut previous = ' ';
            let mut cut = piece.len();
            for (at, c) in piece.char_indices() {
                match quote {
                    Some(q) => {
                        if c == q && !(q == '"' && previous == '\\') {
                            quote = None;
                        }
                    }
                    None => match c {
                        '"' | '\'' => quote = Some(c),
                        '[' | '{' => depth += 1,
                        ']' | '}' => depth -= 1,
                        '#' if previous == ' ' || previous == '\t' => {
                            cut = at;
                            break;
                        }
                        _ => {}
                    },
                }
                previous = if previous == '\\' && c == '\\' {
                    ' '
                } else {
                    c
                };
            }
            text.push_str(&piece[..cut]);
            if depth <= 0 {
                break;
            }
            // Unbalanced: the collection continues on the next line.
            match self.current() {
                Some(next) if next.is_blank() || next.indent > key_line.indent => {
                    self.pos += 1;
                    text.push(' ');
                    piece = next.text;
                }
                // A closing bracket may sit at the indentation of the key.
                Some(next) if next.text.starts_with([']', '}']) => {
                    self.pos += 1;
                    text.push(' ');
                    piece = next.text;
                }
                _ => break,
            }
        }
        text
    }

    /// The text of a quoted scalar that starts in `rest` and may run over
    /// the following lines.
    fn gather_quoted(&mut self, rest: &str, quote: char) -> String {
        let mut text = rest.to_string();
        while !quoted_is_closed(&text, quote) {
            let Some(next) = self.current() else { break };
            self.pos += 1;
            if next.is_blank() {
                text.push('\n');
            } else {
                if !text.ends_with('\n') {
                    text.push(' ');
                }
                text.push_str(next.text);
            }
        }
        text
    }

    fn sequence(&mut self, indent: usize, depth: u32) -> Yaml {
        let mut items = Vec::new();
        loop {
            self.skip_blank();
            let Some(line) = self.current() else { break };
            if line.indent != indent || !line.is_sequence_item() {
                if line.indent > indent {
                    self.problem(line, "unexpected indentation");
                    self.pos += 1;
                    continue;
                }
                break;
            }
            self.pos += 1;
            let rest = line.text[1..].trim_start_matches([' ', '\t']);
            items.push(self.value_after_key(rest, line, depth, false));
        }
        Yaml::List(items)
    }
}

/// Does `text`, which starts with `quote`, contain the closing quote?
fn quoted_is_closed(text: &str, quote: char) -> bool {
    let mut chars = text.chars().skip(1).peekable();
    while let Some(c) = chars.next() {
        if quote == '"' && c == '\\' {
            chars.next();
        } else if c == quote {
            if quote == '\'' && chars.peek() == Some(&'\'') {
                chars.next();
            } else {
                return true;
            }
        }
    }
    false
}

/// Splits `key: rest` at the first colon that is followed by white space or
/// ends the line. The key may be quoted. `None` if the line has no key.
fn split_key(text: &str) -> Option<(String, &str)> {
    let first = text.chars().next()?;
    if matches!(first, '[' | '{' | '|' | '>' | '#' | '&' | '*' | '!') {
        return None;
    }
    if first == '"' || first == '\'' {
        let close = text[1..].find(first)? + 1;
        let after = &text[close + 1..];
        let rest = after.trim_start_matches([' ', '\t']).strip_prefix(':')?;
        if !(rest.is_empty() || rest.starts_with([' ', '\t'])) {
            return None;
        }
        return Some((text[1..close].to_string(), rest));
    }
    let bytes = text.as_bytes();
    for (at, &b) in bytes.iter().enumerate() {
        if b == b':' && matches!(bytes.get(at + 1), None | Some(b' ' | b'\t')) {
            let key = text[..at].trim_end_matches([' ', '\t']);
            if key.is_empty() {
                return None;
            }
            return Some((key.to_string(), &text[at + 1..]));
        }
        // A comment before any colon: no key on this line.
        if b == b'#' && at > 0 && matches!(bytes[at - 1], b' ' | b'\t') {
            return None;
        }
    }
    None
}

/// Removes a trailing ` # comment` from a plain scalar.
fn strip_comment(text: &str) -> &str {
    let bytes = text.as_bytes();
    for (at, &b) in bytes.iter().enumerate() {
        if b == b'#' && (at == 0 || matches!(bytes[at - 1], b' ' | b'\t')) {
            return text[..at].trim_end_matches([' ', '\t']);
        }
    }
    text.trim_end_matches([' ', '\t'])
}

/// Reader of flow collections and quoted scalars over one gathered string.
struct Flow<'a> {
    chars: &'a [char],
    pos: usize,
    bad: bool,
}

impl Flow<'_> {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n')) {
            self.pos += 1;
        }
    }

    fn value(&mut self, depth: u32) -> Yaml {
        self.skip_space();
        match self.peek() {
            Some('[') if depth < MAX_YAML_DEPTH => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_space();
                    match self.peek() {
                        Some(']') => {
                            self.pos += 1;
                            break;
                        }
                        None => {
                            self.bad = true;
                            break;
                        }
                        Some(',') => {
                            self.pos += 1;
                        }
                        Some(_) => {
                            let before = self.pos;
                            items.push(self.value(depth + 1));
                            if self.pos == before {
                                self.bad = true;
                                self.pos += 1;
                            }
                        }
                    }
                }
                Yaml::List(items)
            }
            Some('{') if depth < MAX_YAML_DEPTH => {
                self.pos += 1;
                let mut entries = Vec::new();
                loop {
                    self.skip_space();
                    match self.peek() {
                        Some('}') => {
                            self.pos += 1;
                            break;
                        }
                        None => {
                            self.bad = true;
                            break;
                        }
                        Some(',') => {
                            self.pos += 1;
                        }
                        Some(_) => {
                            let before = self.pos;
                            let key = self.scalar(true);
                            self.skip_space();
                            let value = if self.peek() == Some(':') {
                                self.pos += 1;
                                self.value(depth + 1)
                            } else {
                                Yaml::Scalar(String::new())
                            };
                            entries.push((key, value));
                            if self.pos == before {
                                self.bad = true;
                                self.pos += 1;
                            }
                        }
                    }
                }
                Yaml::Map(entries)
            }
            Some('[' | '{') => {
                self.bad = true;
                self.pos = self.chars.len();
                Yaml::Scalar(String::new())
            }
            _ => Yaml::Scalar(self.scalar(false)),
        }
    }

    /// A quoted or plain scalar inside a flow collection. A plain scalar
    /// ends at `,`, `]` or `}`, and as a mapping key also at `:`.
    fn scalar(&mut self, is_key: bool) -> String {
        self.skip_space();
        match self.peek() {
            Some(quote @ ('"' | '\'')) => self.quoted(quote),
            _ => {
                let start = self.pos;
                while let Some(c) = self.peek() {
                    let colon_ends = c == ':'
                        && is_key
                        && matches!(self.chars.get(self.pos + 1), None | Some(' ' | '\t'));
                    if matches!(c, ',' | ']' | '}') || colon_ends {
                        break;
                    }
                    self.pos += 1;
                }
                let text: String = self.chars[start..self.pos].iter().collect();
                text.trim().to_string()
            }
        }
    }

    /// A scalar in single or double quotes, starting at the opening quote.
    fn quoted(&mut self, quote: char) -> String {
        let mut out = String::new();
        self.pos += 1;
        loop {
            let Some(c) = self.peek() else {
                self.bad = true;
                return out;
            };
            self.pos += 1;
            if c == quote {
                if quote == '\'' && self.peek() == Some('\'') {
                    self.pos += 1;
                    out.push('\'');
                    continue;
                }
                return out;
            }
            if quote == '"' && c == '\\' {
                let Some(escape) = self.peek() else {
                    self.bad = true;
                    return out;
                };
                self.pos += 1;
                match escape {
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    '0' => out.push('\0'),
                    'x' => self.hex_escape(2, &mut out),
                    'u' => self.hex_escape(4, &mut out),
                    'U' => self.hex_escape(8, &mut out),
                    other => out.push(other),
                }
                continue;
            }
            out.push(c);
        }
    }

    fn hex_escape(&mut self, digits: usize, out: &mut String) {
        let mut value = 0u32;
        for _ in 0..digits {
            match self.peek().and_then(|c| c.to_digit(16)) {
                Some(digit) => {
                    value = value.wrapping_mul(16).wrapping_add(digit);
                    self.pos += 1;
                }
                None => {
                    self.bad = true;
                    return;
                }
            }
        }
        out.push(char::from_u32(value).unwrap_or('\u{FFFD}'));
    }
}
