//! Lyricsfile 1.0, the YAML document LRCLIB returns as `lyricsfile`.
//! Plain text, line times, and word times all live in that one document.
//! https://lrclib.net/lyricsfile

const MAX_BYTES: usize = 2_000_000;
const MAX_DEPTH: usize = 32;
/// A last word with no end of its own is sung until the next word, but not
/// across a long break between lines.
const MAX_HELD_WORD_MS: u64 = 4_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileWord {
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileLine {
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub words: Vec<FileWord>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Lyricsfile {
    Instrumental,
    Document {
        lines: Vec<FileLine>,
        plain: Option<String>,
    },
    Invalid,
}

/// `song_ms` fills a missing end on the last line. Zero uses `duration_ms`
/// from the file, then five seconds after the last line.
pub(crate) fn parse(document: &str, song_ms: u32) -> Lyricsfile {
    if document.len() > MAX_BYTES {
        return Lyricsfile::Invalid;
    }
    let root = match parse_yaml(document) {
        Some(Node::Map(map)) => map,
        _ => return Lyricsfile::Invalid,
    };
    match map_node(&root, "version") {
        Some(Node::Str(version)) if version == "1.0" => {}
        _ => return Lyricsfile::Invalid,
    }
    let Some(Node::Map(metadata)) = map_node(&root, "metadata") else {
        return Lyricsfile::Invalid;
    };
    if map_node(metadata, "instrumental")
        .and_then(node_bool)
        .unwrap_or(false)
    {
        return Lyricsfile::Instrumental;
    }
    // `offset_ms` has no agreed meaning in the 1.0 draft, so it is not applied.
    let file_duration = map_node(metadata, "duration_ms")
        .and_then(node_i64)
        .filter(|ms| *ms > 0)
        .map(|ms| ms as u64);

    let raw_lines = match map_node(&root, "lines") {
        None | Some(Node::Null) => Vec::new(),
        Some(Node::Seq(items)) => {
            let mut lines = Vec::with_capacity(items.len());
            for item in items {
                match read_line(item) {
                    Ok(Some(line)) => lines.push(line),
                    Ok(None) => {}
                    Err(()) => return Lyricsfile::Invalid,
                }
            }
            lines
        }
        Some(_) => return Lyricsfile::Invalid,
    };
    let plain = match map_node(&root, "plain") {
        None | Some(Node::Null) => None,
        Some(node) => match node_text(node) {
            Some(text) if !text.trim().is_empty() => Some(text),
            Some(_) => None,
            None => return Lyricsfile::Invalid,
        },
    };
    let lines = time_lines(raw_lines, song_ms as u64, file_duration);
    Lyricsfile::Document { lines, plain }
}

#[derive(Clone, Debug)]
struct RawWord {
    text: String,
    start_ms: Option<u64>,
    end_ms: Option<u64>,
}

#[derive(Clone, Debug)]
struct RawLine {
    text: String,
    start_ms: u64,
    end_ms: Option<u64>,
    words: Vec<RawWord>,
}

fn read_line(node: &Node) -> Result<Option<RawLine>, ()> {
    let Node::Map(map) = node else {
        return Err(());
    };
    let mut text = match map_node(map, "text") {
        None | Some(Node::Null) => String::new(),
        Some(node) => node_text(node).ok_or(())?,
    };
    let mut words = match map_node(map, "words") {
        None | Some(Node::Null) => Vec::new(),
        Some(Node::Seq(items)) => items
            .iter()
            .map(read_word)
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect(),
        Some(_) => return Err(()),
    };
    merge_space_words(&mut words);
    let timed = !words.is_empty() && words.iter().all(|word| word.start_ms.is_some());
    if !timed {
        if text.trim().is_empty() {
            text = words.iter().map(|word| word.text.as_str()).collect();
        }
        words.clear();
    }
    let Some(start_ms) = map_node(map, "start_ms")
        .and_then(node_i64)
        .filter(|ms| *ms >= 0)
    else {
        return Ok(None);
    };
    let start_ms = start_ms as u64;
    let end_ms = map_node(map, "end_ms")
        .and_then(node_i64)
        .filter(|ms| *ms >= start_ms as i64)
        .map(|ms| ms as u64);
    if text.trim().is_empty() && words.is_empty() {
        return Ok(None);
    }
    Ok(Some(RawLine {
        text,
        start_ms,
        end_ms,
        words,
    }))
}

fn read_word(node: &Node) -> Result<Option<RawWord>, ()> {
    let Node::Map(map) = node else {
        return Err(());
    };
    let text = match map_node(map, "text") {
        None | Some(Node::Null) => String::new(),
        Some(node) => node_text(node).ok_or(())?,
    };
    if text.is_empty() {
        return Ok(None);
    }
    let start_ms = match map_node(map, "start_ms") {
        None | Some(Node::Null) => None,
        Some(node) => node_i64(node).filter(|ms| *ms >= 0).map(|ms| ms as u64),
    };
    let end_ms = match map_node(map, "end_ms") {
        None | Some(Node::Null) => None,
        Some(node) => node_i64(node)
            .filter(|ms| *ms >= 0 && start_ms.is_none_or(|start| *ms as u64 >= start))
            .map(|ms| ms as u64),
    };
    Ok(Some(RawWord {
        text,
        start_ms,
        end_ms,
    }))
}

fn merge_space_words(words: &mut Vec<RawWord>) {
    let mut merged: Vec<RawWord> = Vec::with_capacity(words.len());
    let mut lead = String::new();
    for word in words.drain(..) {
        if word.text.trim().is_empty() {
            if let Some(previous) = merged.last_mut() {
                previous.text.push_str(&word.text);
            } else {
                lead.push_str(&word.text);
            }
            continue;
        }
        let mut word = word;
        if !lead.is_empty() {
            lead.push_str(&word.text);
            word.text = std::mem::take(&mut lead);
        }
        merged.push(word);
    }
    if !lead.is_empty() {
        if let Some(previous) = merged.last_mut() {
            previous.text.push_str(&lead);
        }
    }
    *words = merged;
}

fn time_lines(mut lines: Vec<RawLine>, song_ms: u64, file_duration: Option<u64>) -> Vec<FileLine> {
    lines.sort_by_key(|line| line.start_ms);
    let last_start = lines.last().map(|line| line.start_ms).unwrap_or(0);
    let song_end = if song_ms > 0 {
        song_ms.max(last_start.saturating_add(1))
    } else if let Some(duration) = file_duration {
        duration.max(last_start.saturating_add(1))
    } else {
        last_start.saturating_add(5_000)
    };
    let mut timed = Vec::with_capacity(lines.len());
    for index in 0..lines.len() {
        let start = lines[index].start_ms;
        let explicit = lines[index].end_ms.filter(|end| *end >= start);
        let next_start = lines
            .iter()
            .skip(index + 1)
            .map(|line| line.start_ms)
            .find(|start_ms| *start_ms > start);
        let line_end = explicit.unwrap_or_else(|| next_start.unwrap_or(song_end).max(start + 1));
        let overlaps_next = explicit
            .is_some_and(|end| lines.get(index + 1).is_some_and(|next| next.start_ms < end));
        let mut words = Vec::with_capacity(lines[index].words.len());
        let starts: Vec<u64> = lines[index]
            .words
            .iter()
            .filter_map(|word| word.start_ms)
            .collect();
        for word in &lines[index].words {
            let Some(word_start) = word.start_ms else {
                continue;
            };
            let end = word
                .end_ms
                .filter(|end| *end >= word_start)
                .or_else(|| {
                    starts
                        .iter()
                        .copied()
                        .filter(|start| *start > word_start)
                        .min()
                })
                .or_else(|| {
                    if overlaps_next {
                        return None;
                    }
                    let across = lines.get(index + 1).and_then(|next| {
                        next.words
                            .iter()
                            .filter_map(|word| word.start_ms)
                            .filter(|start| *start > word_start)
                            .min()
                            .or(Some(next.start_ms).filter(|start| *start > word_start))
                    })?;
                    (across.saturating_sub(word_start) <= MAX_HELD_WORD_MS).then_some(across)
                })
                .unwrap_or_else(|| {
                    if line_end > word_start {
                        line_end
                    } else {
                        word_start.saturating_add(600)
                    }
                });
            words.push(FileWord {
                text: word.text.clone(),
                start_ms: word_start,
                end_ms: end.max(word_start),
            });
        }
        separate_words(&lines[index].text, &mut words);
        let text = if lines[index].text.trim().is_empty() {
            words.iter().map(|word| word.text.as_str()).collect()
        } else {
            lines[index].text.clone()
        };
        if text.trim().is_empty() && words.is_empty() {
            continue;
        }
        timed.push(FileLine {
            text,
            start_ms: start,
            end_ms: line_end.max(start),
            words,
        });
    }
    timed
}

/// Writers put the space that rebuilds the line on the word. When they left
/// the spaces out, put them back so the words still read as the line.
fn separate_words(line_text: &str, words: &mut [FileWord]) {
    if words.is_empty() {
        return;
    }
    let joined: String = words.iter().map(|word| word.text.as_str()).collect();
    let wanted = line_text.trim();
    if wanted.is_empty() || joined.trim() == wanted {
        return;
    }
    let spaced = words
        .iter()
        .map(|word| word.text.trim())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if spaced != wanted {
        return;
    }
    let last = words.len() - 1;
    for word in words.iter_mut().take(last) {
        if !word.text.ends_with(char::is_whitespace) {
            word.text.push(' ');
        }
    }
}

fn map_node<'a>(map: &'a [(String, Node)], key: &str) -> Option<&'a Node> {
    map.iter()
        .find(|(name, _)| name == key)
        .map(|(_, node)| node)
}

fn node_i64(node: &Node) -> Option<i64> {
    match node {
        Node::Int(value) => Some(*value),
        Node::Str(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn node_text(node: &Node) -> Option<String> {
    match node {
        Node::Null => Some(String::new()),
        Node::Str(text) => Some(text.clone()),
        Node::Int(value) => Some(value.to_string()),
        Node::Bool(true) => Some("true".into()),
        Node::Bool(false) => Some("false".into()),
        Node::Seq(_) | Node::Map(_) => None,
    }
}

fn node_bool(node: &Node) -> Option<bool> {
    match node {
        Node::Bool(value) => Some(*value),
        Node::Str(text) => match text.trim().to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" => Some(true),
            "false" | "no" | "off" => Some(false),
            _ => None,
        },
        Node::Null => Some(false),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Seq(Vec<Node>),
    Map(Vec<(String, Node)>),
}

fn parse_yaml(document: &str) -> Option<Node> {
    let document = document.strip_prefix('\u{feff}').unwrap_or(document);
    let document = document.replace("\r\n", "\n").replace('\r', "\n");
    let mut parser = Parser {
        lines: document.lines().map(str::to_string).collect(),
        index: 0,
        depth: 0,
    };
    parser.parse_root()
}

struct Parser {
    lines: Vec<String>,
    index: usize,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> Option<&str> {
        self.lines.get(self.index).map(String::as_str)
    }

    fn skip_empties(&mut self) {
        while let Some(line) = self.peek() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                self.index += 1;
            } else {
                break;
            }
        }
    }

    fn parse_root(&mut self) -> Option<Node> {
        self.skip_empties();
        if self
            .peek()
            .is_some_and(|line| line.trim() == "---" || line.trim().starts_with("--- "))
        {
            self.index += 1;
            self.skip_empties();
        }
        let line = self.peek()?.to_string();
        let indent = leading_spaces(&line).ok()?;
        let body = &line[indent..];
        if body.starts_with("- ")
            || body == "-"
            || body.starts_with('%')
            || body.starts_with("---")
            || body.starts_with("...")
        {
            return None;
        }
        let map = self.parse_map(indent).ok()?;
        self.skip_empties();
        if self.peek().is_some() {
            return None;
        }
        Some(Node::Map(map))
    }

    fn parse_map(&mut self, key_indent: usize) -> Result<Vec<(String, Node)>, ()> {
        if self.depth >= MAX_DEPTH {
            return Err(());
        }
        self.depth += 1;
        let parsed = self.parse_map_entries(key_indent);
        self.depth -= 1;
        parsed
    }

    fn parse_map_entries(&mut self, key_indent: usize) -> Result<Vec<(String, Node)>, ()> {
        let mut map = Vec::new();
        loop {
            self.skip_empties();
            let Some(line) = self.peek().map(str::to_string) else {
                break;
            };
            let indent = leading_spaces(&line)?;
            if indent < key_indent {
                break;
            }
            if indent > key_indent {
                return Err(());
            }
            let body = line[indent..].to_string();
            if body.starts_with("- ") || body == "-" {
                return Err(());
            }
            let structural = strip_comment(&body);
            let structural = structural.trim_end();
            if !looks_like_key(structural) {
                return Err(());
            }
            let (key, value_src) = split_key(structural)?;
            if key.is_empty() || map.iter().any(|(name, _)| name == &key) {
                return Err(());
            }
            self.index += 1;
            let value = self.parse_value(&value_src, key_indent)?;
            map.push((key, value));
        }
        Ok(map)
    }

    fn parse_seq(&mut self, dash_indent: usize) -> Result<Node, ()> {
        if self.depth >= MAX_DEPTH {
            return Err(());
        }
        self.depth += 1;
        let parsed = self.parse_seq_items(dash_indent);
        self.depth -= 1;
        parsed.map(Node::Seq)
    }

    fn parse_seq_items(&mut self, dash_indent: usize) -> Result<Vec<Node>, ()> {
        let mut items = Vec::new();
        loop {
            self.skip_empties();
            let Some(line) = self.peek().map(str::to_string) else {
                break;
            };
            let indent = leading_spaces(&line)?;
            if indent != dash_indent {
                if indent < dash_indent {
                    break;
                }
                return Err(());
            }
            let body = line[indent..].to_string();
            if body == "-" {
                self.index += 1;
                items.push(self.nested_or_null(dash_indent)?);
                continue;
            }
            let Some(rest) = body.strip_prefix("- ") else {
                break;
            };
            let rest = rest.to_string();
            self.index += 1;
            items.push(self.parse_seq_item(&rest, dash_indent)?);
        }
        Ok(items)
    }

    fn parse_seq_item(&mut self, rest: &str, dash_indent: usize) -> Result<Node, ()> {
        let structural = strip_comment(rest);
        let trimmed = structural.trim();
        if trimmed.is_empty() {
            return self.nested_or_null(dash_indent);
        }
        if block_header(trimmed).is_some() {
            return self.parse_block_scalar(trimmed, dash_indent);
        }
        if trimmed.starts_with('[') || trimmed.starts_with('{') {
            return parse_flow(trimmed);
        }
        if looks_like_key(trimmed) {
            let key_indent = dash_indent + 2 + rest.chars().take_while(|ch| *ch == ' ').count();
            let (key, value_src) = split_key(trimmed)?;
            if key.is_empty() {
                return Err(());
            }
            let value = self.parse_value(&value_src, key_indent)?;
            let mut map = vec![(key, value)];
            for (key, value) in self.parse_map_entries(key_indent)? {
                if map.iter().any(|(name, _)| name == &key) {
                    return Err(());
                }
                map.push((key, value));
            }
            return Ok(Node::Map(map));
        }
        if head_is(trimmed, &['&', '*', '!', '\'', '"']) {
            if head_is(trimmed, &['\'', '"']) {
                return parse_quoted_scalar(trimmed);
            }
            return Err(());
        }
        parse_plain_scalar(trimmed)
    }

    fn parse_value(&mut self, value_src: &str, key_indent: usize) -> Result<Node, ()> {
        let trimmed = value_src.trim();
        if trimmed.is_empty() {
            return self.nested_or_null(key_indent);
        }
        if block_header(trimmed).is_some() {
            return self.parse_block_scalar(trimmed, key_indent);
        }
        if trimmed.starts_with('[') || trimmed.starts_with('{') {
            return parse_flow(trimmed);
        }
        if head_is(trimmed, &['&', '*', '!']) {
            return Err(());
        }
        if head_is(trimmed, &['\'', '"']) {
            return parse_quoted_scalar(trimmed);
        }
        parse_plain_scalar(trimmed)
    }

    fn nested_or_null(&mut self, key_indent: usize) -> Result<Node, ()> {
        self.skip_empties();
        let Some(line) = self.peek().map(str::to_string) else {
            return Ok(Node::Null);
        };
        let indent = leading_spaces(&line)?;
        let body = line[indent..].to_string();
        if indent > key_indent {
            if body.starts_with("- ") || body == "-" {
                return self.parse_seq(indent);
            }
            return self.parse_map(indent).map(Node::Map);
        }
        if indent == key_indent && (body.starts_with("- ") || body == "-") {
            return self.parse_seq(indent);
        }
        Ok(Node::Null)
    }

    fn parse_block_scalar(&mut self, header: &str, parent_indent: usize) -> Result<Node, ()> {
        let (style, chomp, explicit) = block_header(header).ok_or(())?;
        let mut pieces = Vec::new();
        let mut content_indent = explicit.map(|extra| parent_indent + extra);
        loop {
            let Some(line) = self.peek().map(str::to_string) else {
                break;
            };
            if line.trim().is_empty() {
                pieces.push(String::new());
                self.index += 1;
                continue;
            }
            let indent = leading_spaces(&line)?;
            if indent <= parent_indent {
                break;
            }
            if content_indent.is_none() {
                content_indent = Some(indent);
            }
            let Some(content_indent) = content_indent else {
                return Err(());
            };
            if indent < content_indent {
                return Err(());
            }
            pieces.push(line[content_indent..].to_string());
            self.index += 1;
        }
        Ok(Node::Str(finish_block(&pieces, style, chomp)))
    }
}

fn leading_spaces(line: &str) -> Result<usize, ()> {
    let mut count = 0;
    for byte in line.bytes() {
        if byte == b' ' {
            count += 1;
        } else if byte == b'\t' {
            return Err(());
        } else {
            break;
        }
    }
    Ok(count)
}

fn strip_comment(input: &str) -> String {
    let mut out = String::new();
    let mut chars = input.chars().peekable();
    let mut single = false;
    let mut double = false;
    let mut escaped = false;
    while let Some(ch) = chars.next() {
        if double {
            out.push(ch);
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '"' {
                double = false;
            }
            continue;
        }
        if single {
            out.push(ch);
            if ch == '\'' {
                if chars.peek().is_some_and(|next| *next == '\'') {
                    out.push(chars.next().unwrap_or('\''));
                } else {
                    single = false;
                }
            }
            continue;
        }
        if ch == '\'' {
            single = true;
            out.push(ch);
            continue;
        }
        if ch == '"' {
            double = true;
            out.push(ch);
            continue;
        }
        if ch == '#' && (out.is_empty() || out.ends_with(char::is_whitespace)) {
            while out.ends_with(char::is_whitespace) {
                out.pop();
            }
            return out;
        }
        out.push(ch);
    }
    out
}

fn head_is(text: &str, chars: &[char]) -> bool {
    text.chars().next().is_some_and(|ch| chars.contains(&ch))
}

fn looks_like_key(content: &str) -> bool {
    let content = content.trim_start();
    if content.is_empty() || head_is(content, &['-', '?', '&', '*', '!']) {
        return false;
    }
    if head_is(content, &['\'', '"']) {
        let parsed = if content.starts_with('\'') {
            take_single(content)
        } else {
            take_double(content)
        };
        let Ok((_, end)) = parsed else {
            return false;
        };
        return content[end..].trim_start().starts_with(':');
    }
    let Some(colon) = content.find(':') else {
        return false;
    };
    if content[..colon].trim().is_empty() {
        return false;
    }
    let after = &content[colon + 1..];
    after.is_empty() || head_is(after, &[' ', '\t'])
}

fn split_key(content: &str) -> Result<(String, String), ()> {
    let content = content.trim_start();
    if head_is(content, &['\'', '"']) {
        let (key, end) = if content.starts_with('\'') {
            take_single(content)?
        } else {
            take_double(content)?
        };
        let rest = content[end..].trim_start();
        let rest = rest.strip_prefix(':').ok_or(())?;
        return Ok((key, rest.to_string()));
    }
    let colon = content.find(':').ok_or(())?;
    let key = content[..colon].trim();
    if key.is_empty() {
        return Err(());
    }
    Ok((key.to_string(), content[colon + 1..].to_string()))
}

fn parse_quoted_scalar(raw: &str) -> Result<Node, ()> {
    let (text, end) = if raw.starts_with('\'') {
        take_single(raw)?
    } else {
        take_double(raw)?
    };
    if raw[end..].trim().is_empty() {
        Ok(Node::Str(text))
    } else {
        Err(())
    }
}

fn parse_plain_scalar(raw: &str) -> Result<Node, ()> {
    if head_is(raw, &['&', '*', '!']) {
        return Err(());
    }
    if raw.is_empty() || raw == "~" || raw.eq_ignore_ascii_case("null") {
        return Ok(Node::Null);
    }
    if raw.eq_ignore_ascii_case("true") {
        return Ok(Node::Bool(true));
    }
    if raw.eq_ignore_ascii_case("false") {
        return Ok(Node::Bool(false));
    }
    if let Some(number) = plain_int(raw) {
        return Ok(Node::Int(number));
    }
    Ok(Node::Str(raw.to_string()))
}

fn plain_int(raw: &str) -> Option<i64> {
    let digits = raw
        .strip_prefix('+')
        .or_else(|| raw.strip_prefix('-'))
        .unwrap_or(raw);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

fn take_single(input: &str) -> Result<(String, usize), ()> {
    if !input.starts_with('\'') {
        return Err(());
    }
    let bytes = input.as_bytes();
    let mut out = String::new();
    let mut index = 1;
    while index < bytes.len() {
        if bytes[index] == b'\'' {
            if index + 1 < bytes.len() && bytes[index + 1] == b'\'' {
                out.push('\'');
                index += 2;
                continue;
            }
            return Ok((out, index + 1));
        }
        let ch = input[index..].chars().next().ok_or(())?;
        out.push(ch);
        index += ch.len_utf8();
    }
    Err(())
}

fn take_double(input: &str) -> Result<(String, usize), ()> {
    if !input.starts_with('"') {
        return Err(());
    }
    let bytes = input.as_bytes();
    let mut index = 1;
    let mut out = String::new();
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => {
                index += 1;
                if index >= bytes.len() {
                    return Err(());
                }
                match bytes[index] {
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'\\' => out.push('\\'),
                    b'"' => out.push('"'),
                    b'\'' => out.push('\''),
                    b'/' => out.push('/'),
                    b'0' => out.push('\0'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000c}'),
                    b'u' => {
                        index += 1;
                        let code = take_hex(bytes, &mut index, 4)?;
                        out.push(char::from_u32(code).ok_or(())?);
                        continue;
                    }
                    b'U' => {
                        index += 1;
                        let code = take_hex(bytes, &mut index, 8)?;
                        out.push(char::from_u32(code).ok_or(())?);
                        continue;
                    }
                    _ => return Err(()),
                }
                index += 1;
            }
            b'"' => return Ok((out, index + 1)),
            _ => {
                let ch = input[index..].chars().next().ok_or(())?;
                out.push(ch);
                index += ch.len_utf8();
            }
        }
    }
    Err(())
}

fn take_hex(bytes: &[u8], index: &mut usize, digits: usize) -> Result<u32, ()> {
    if *index + digits > bytes.len() {
        return Err(());
    }
    let text = std::str::from_utf8(&bytes[*index..*index + digits]).map_err(|_| ())?;
    let value = u32::from_str_radix(text, 16).map_err(|_| ())?;
    *index += digits;
    Ok(value)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockStyle {
    Literal,
    Folded,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Chomp {
    Clip,
    Strip,
    Keep,
}

fn block_header(header: &str) -> Option<(BlockStyle, Chomp, Option<usize>)> {
    let header = header.trim();
    let bytes = header.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let style = match bytes[0] {
        b'|' => BlockStyle::Literal,
        b'>' => BlockStyle::Folded,
        _ => return None,
    };
    let mut index = 1;
    let mut chomp = Chomp::Clip;
    let mut indent = None;
    while index < bytes.len() {
        match bytes[index] {
            b'-' => {
                if chomp != Chomp::Clip {
                    return None;
                }
                chomp = Chomp::Strip;
            }
            b'+' => {
                if chomp != Chomp::Clip {
                    return None;
                }
                chomp = Chomp::Keep;
            }
            b'1'..=b'9' => {
                if indent.is_some() {
                    return None;
                }
                indent = Some((bytes[index] - b'0') as usize);
            }
            _ => break,
        }
        index += 1;
    }
    header[index..]
        .trim()
        .is_empty()
        .then_some((style, chomp, indent))
}

fn finish_block(pieces: &[String], style: BlockStyle, chomp: Chomp) -> String {
    let mut lines = pieces.to_vec();
    if chomp != Chomp::Keep {
        while lines.last().is_some_and(|line| line.is_empty()) {
            lines.pop();
        }
    }
    let body = match style {
        BlockStyle::Literal => lines.join("\n"),
        BlockStyle::Folded => fold_lines(&lines),
    };
    match chomp {
        Chomp::Strip => body,
        Chomp::Clip if body.is_empty() => body,
        Chomp::Clip => format!("{body}\n"),
        Chomp::Keep => {
            let mut text = match style {
                BlockStyle::Literal => pieces.join("\n"),
                BlockStyle::Folded => fold_lines(pieces),
            };
            text.push('\n');
            text
        }
    }
}

fn fold_lines(lines: &[String]) -> String {
    let mut out = String::new();
    let mut broken = true;
    for line in lines {
        if line.is_empty() {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push('\n');
            broken = true;
            continue;
        }
        if !broken {
            if line.starts_with(' ') {
                out.push('\n');
            } else {
                out.push(' ');
            }
        }
        out.push_str(line);
        broken = false;
    }
    out
}

struct Flow<'a> {
    text: &'a str,
    index: usize,
    depth: usize,
}

fn parse_flow(raw: &str) -> Result<Node, ()> {
    let mut flow = Flow {
        text: raw,
        index: 0,
        depth: 0,
    };
    let node = flow.parse_node()?;
    flow.skip();
    if flow.index < flow.text.len() {
        return Err(());
    }
    Ok(node)
}

impl Flow<'_> {
    fn peek(&self) -> Option<char> {
        self.text[self.index..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.index += ch.len_utf8();
        Some(ch)
    }

    fn skip(&mut self) {
        loop {
            match self.peek() {
                Some(ch) if ch == ' ' || ch == '\t' || ch == '\n' || ch == '\r' => {
                    self.bump();
                }
                Some('#') => {
                    while let Some(ch) = self.bump() {
                        if ch == '\n' {
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
    }

    fn parse_node(&mut self) -> Result<Node, ()> {
        if self.depth > MAX_DEPTH {
            return Err(());
        }
        self.skip();
        match self.peek() {
            Some('[') => self.parse_seq(),
            Some('{') => self.parse_map(),
            Some('\'') => {
                let (text, end) = take_single(&self.text[self.index..])?;
                self.index += end;
                Ok(Node::Str(text))
            }
            Some('"') => {
                let (text, end) = take_double(&self.text[self.index..])?;
                self.index += end;
                Ok(Node::Str(text))
            }
            Some('&' | '*' | '!') => Err(()),
            Some(_) => self.parse_plain(),
            None => Err(()),
        }
    }

    fn parse_seq(&mut self) -> Result<Node, ()> {
        self.bump();
        self.depth += 1;
        let mut items = Vec::new();
        loop {
            self.skip();
            if self.peek() == Some(']') {
                self.bump();
                self.depth -= 1;
                return Ok(Node::Seq(items));
            }
            if !items.is_empty() {
                if self.peek() != Some(',') {
                    return Err(());
                }
                self.bump();
                self.skip();
                if self.peek() == Some(']') {
                    self.bump();
                    self.depth -= 1;
                    return Ok(Node::Seq(items));
                }
            }
            items.push(self.parse_node()?);
        }
    }

    fn parse_map(&mut self) -> Result<Node, ()> {
        self.bump();
        self.depth += 1;
        let mut map = Vec::new();
        loop {
            self.skip();
            if self.peek() == Some('}') {
                self.bump();
                self.depth -= 1;
                return Ok(Node::Map(map));
            }
            if !map.is_empty() {
                if self.peek() != Some(',') {
                    return Err(());
                }
                self.bump();
                self.skip();
                if self.peek() == Some('}') {
                    self.bump();
                    self.depth -= 1;
                    return Ok(Node::Map(map));
                }
            }
            let key = self.parse_key()?;
            self.skip();
            if self.bump() != Some(':') {
                return Err(());
            }
            if map.iter().any(|(name, _)| name == &key) {
                return Err(());
            }
            map.push((key, self.parse_node()?));
        }
    }

    fn parse_key(&mut self) -> Result<String, ()> {
        self.skip();
        match self.peek() {
            Some('\'') => {
                let (text, end) = take_single(&self.text[self.index..])?;
                self.index += end;
                Ok(text)
            }
            Some('"') => {
                let (text, end) = take_double(&self.text[self.index..])?;
                self.index += end;
                Ok(text)
            }
            Some(_) => {
                let start = self.index;
                while let Some(ch) = self.peek() {
                    if ch == ':'
                        || ch == ','
                        || ch == '}'
                        || ch == ']'
                        || ch == '#'
                        || ch.is_whitespace()
                    {
                        break;
                    }
                    self.bump();
                }
                if self.index == start {
                    return Err(());
                }
                Ok(self.text[start..self.index].to_string())
            }
            None => Err(()),
        }
    }

    fn parse_plain(&mut self) -> Result<Node, ()> {
        let start = self.index;
        while let Some(ch) = self.peek() {
            if matches!(ch, ',' | '[' | ']' | '{' | '}' | '#' | '\n' | '\r') {
                break;
            }
            self.bump();
        }
        parse_plain_scalar(self.text[start..self.index].trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(source: &str) -> Lyricsfile {
        parse(source, 0)
    }

    fn lines_of(source: &str) -> Vec<FileLine> {
        match document(source) {
            Lyricsfile::Document { lines, .. } => lines,
            other => panic!("expected lines, got {other:?}"),
        }
    }

    #[test]
    fn reads_word_line_and_plain_examples() {
        let word = lines_of(
            r#"
version: '1.0'
metadata:
  title: 'Small Hours'
  artist: 'Example Artist'
  instrumental: false
lines:
  - text: 'Stay until the morning'
    start_ms: 4200
    end_ms: 6800
    words:
      - text: 'Stay '
        start_ms: 4200
        end_ms: 4800
      - text: 'until '
        start_ms: 4800
        end_ms: 5400
      - text: 'the '
        start_ms: 5400
        end_ms: 5750
      - text: 'morning'
        start_ms: 5750
        end_ms: 6800
plain: |
  Stay until the morning
"#,
        );
        assert_eq!(word.len(), 1);
        assert_eq!(word[0].words.len(), 4);
        assert_eq!(word[0].words[1].start_ms, 4800);
        assert_eq!(word[0].words[1].end_ms, 5400);
        assert_eq!(word[0].words[0].text, "Stay ");

        let line = lines_of(
            r#"
version: "1.0"
metadata:
  title: City Signals
  artist: Example Artist
lines:
  - text: Waiting for the signal
    start_ms: 12400
    end_ms: 15750
  - text: Watching all the lights change
    start_ms: 15800
    end_ms: 20100
"#,
        );
        assert_eq!(line.len(), 2);
        assert!(line[0].words.is_empty());
        assert_eq!(line[0].text, "Waiting for the signal");
        assert_eq!(line[1].start_ms, 15800);

        match document(
            r#"
version: '1.0'
metadata:
  title: Morning Light
  artist: Example Artist
plain: |
  Morning light through the window
  A new day begins
"#,
        ) {
            Lyricsfile::Document { lines, plain } => {
                assert!(lines.is_empty());
                assert_eq!(
                    plain.as_deref(),
                    Some("Morning light through the window\nA new day begins\n")
                );
            }
            other => panic!("expected plain, got {other:?}"),
        }
    }

    #[test]
    fn an_open_last_word_runs_until_the_next_word() {
        let lines = lines_of(
            r#"
version: '1.0'
metadata:
  title: T
  artist: A
lines:
- text: Hello world
  start_ms: 1000
  end_ms: 1500
  words:
  - text: 'Hello '
    start_ms: 1000
  - text: world
    start_ms: 1400
- text: Next line
  start_ms: 1500
  end_ms: 2200
  words:
  - text: Next
    start_ms: 1700
"#,
        );
        assert_eq!(lines[0].words[0].end_ms, 1400);
        assert_eq!(lines[0].words[1].end_ms, 1700);
        assert_eq!(lines[0].end_ms, 1500);
    }

    #[test]
    fn overlapping_lines_keep_the_written_end() {
        let lines = lines_of(
            r#"
version: '1.0'
metadata:
  title: Two Voices
  artist: Example Duo
lines:
  - text: 'I will follow the river'
    start_ms: 10000
    end_ms: 15000
  - text: 'Follow the river home'
    start_ms: 12500
    end_ms: 16500
"#,
        );
        assert_eq!(lines[0].end_ms, 15000);
        assert_eq!(lines[1].start_ms, 12500);
        assert_eq!(lines[1].end_ms, 16500);
    }

    #[test]
    fn plain_block_keeps_words_as_text_and_strips_the_tail() {
        match document(
            r#"
version: '1.0'
metadata:
  title: 'Portal: Still Alive'
  artist: Someone
  instrumental: false
lines: []
plain: |-
  This was a triumph.
  words: not a word timing array

"#,
        ) {
            Lyricsfile::Document { lines, plain } => {
                assert!(lines.is_empty());
                assert_eq!(
                    plain.as_deref(),
                    Some("This was a triumph.\nwords: not a word timing array")
                );
            }
            other => panic!("expected plain, got {other:?}"),
        }
    }

    #[test]
    fn quotes_apostrophes_and_a_word_that_is_no() {
        let lines = lines_of(
            r#"
version: '1.0'
metadata:
  title: T
  artist: A
lines:
- text: 'I''m making a note here:'
  start_ms: 3030
  end_ms: 5345
  words:
  - text: 'I''m '
    start_ms: 3030
  - text: no
    start_ms: 4330
- text: '"Huge Success"'
  start_ms: 6000
  end_ms: 7000
- text: It's hard to overstate my satisfaction.
  start_ms: 8030
  end_ms: 9000
"#,
        );
        assert_eq!(lines[0].text, "I'm making a note here:");
        assert_eq!(lines[0].words[0].text, "I'm ");
        assert_eq!(lines[0].words[1].text, "no");
        assert_eq!(lines[1].text, "\"Huge Success\"");
        assert_eq!(lines[2].text, "It's hard to overstate my satisfaction.");
    }

    #[test]
    fn spaces_are_put_back_when_the_words_omit_them() {
        let lines = lines_of(
            r#"
version: '1.0'
metadata:
  title: T
  artist: A
lines:
- text: Stay until
  start_ms: 0
  end_ms: 1000
  words:
  - text: Stay
    start_ms: 0
    end_ms: 400
  - text: until
    start_ms: 400
    end_ms: 1000
"#,
        );
        assert_eq!(lines[0].words[0].text, "Stay ");
        assert_eq!(lines[0].words[1].text, "until");
    }

    #[test]
    fn words_without_times_stay_on_the_line() {
        let lines = lines_of(
            r#"
version: '1.0'
metadata:
  title: T
  artist: A
  instrumental: false
lines:
- text: Hello world
  start_ms: 1000
  words: []
- text: ignored
  start_ms: 2000
  words:
  - text: "Word "
  - text: sync
"#,
        );
        assert!(lines[0].words.is_empty());
        assert_eq!(lines[0].text, "Hello world");
        assert_eq!(lines[0].end_ms, 2000);
        assert!(lines[1].words.is_empty());
        assert_eq!(lines[1].text, "ignored");
    }

    #[test]
    fn instrumental_and_rejected_documents() {
        assert_eq!(
            document(
                r#"
version: '1.0'
metadata:
  title: Quiet Transit
  artist: Example Ensemble
  duration_ms: 240000
  instrumental: true
"#
            ),
            Lyricsfile::Instrumental
        );
        assert!(matches!(
            document("version: '2.0'\nmetadata:\n  title: T\n  artist: A\n"),
            Lyricsfile::Invalid
        ));
        assert!(matches!(
            document("version: '1.0'\nmetadata:\n  title: T\n  title: Twice\n  artist: A\n"),
            Lyricsfile::Invalid
        ));
        assert!(matches!(
            document("version: '1.0'\nmetadata:\n\ttitle: Tabbed\n  artist: A\n"),
            Lyricsfile::Invalid
        ));
    }
}
