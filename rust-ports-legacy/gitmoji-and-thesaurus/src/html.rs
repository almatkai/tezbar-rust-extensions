/// Minimal bounded HTML DOM parser and selector helpers for Merriam-Webster pages.

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HtmlNode {
    Element(HtmlElement),
    Text(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlElement {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<HtmlNode>,
}

impl HtmlElement {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn has_class(&self, class_name: &str) -> bool {
        self.attr("class")
            .is_some_and(|c| c.split_whitespace().any(|tok| tok == class_name))
    }

    pub fn class_contains(&self, needle: &str) -> bool {
        self.attr("class").is_some_and(|c| c.contains(needle))
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        self.collect_text(&mut out);
        out
    }

    fn collect_text(&self, out: &mut String) {
        for child in &self.children {
            match child {
                HtmlNode::Text(t) => out.push_str(t),
                HtmlNode::Element(el) => el.collect_text(out),
            }
        }
    }

    pub fn first_content_text(&self) -> String {
        match self.children.first() {
            Some(HtmlNode::Text(t)) => t.clone(),
            Some(HtmlNode::Element(el)) => el.text(),
            None => String::new(),
        }
    }

    pub fn find_all<'a>(&'a self, pred: &dyn Fn(&HtmlElement) -> bool) -> Vec<&'a HtmlElement> {
        let mut out = Vec::new();
        self.walk_find(pred, &mut out);
        out
    }

    fn walk_find<'a>(
        &'a self,
        pred: &dyn Fn(&HtmlElement) -> bool,
        out: &mut Vec<&'a HtmlElement>,
    ) {
        if pred(self) {
            out.push(self);
        }
        for child in &self.children {
            if let HtmlNode::Element(el) = child {
                el.walk_find(pred, out);
            }
        }
    }

    pub fn first_matching<'a>(
        &'a self,
        pred: &dyn Fn(&HtmlElement) -> bool,
    ) -> Option<&'a HtmlElement> {
        if pred(self) {
            return Some(self);
        }
        for child in &self.children {
            if let HtmlNode::Element(el) = child {
                if let Some(found) = el.first_matching(pred) {
                    return Some(found);
                }
            }
        }
        None
    }

    pub fn child_elements(&self) -> Vec<&HtmlElement> {
        self.children
            .iter()
            .filter_map(|node| match node {
                HtmlNode::Element(el) => Some(el),
                HtmlNode::Text(_) => None,
            })
            .collect()
    }

    /// Find the first element matching `pred` inside `self` and return all its sibling elements.
    pub fn find_siblings_of<'a>(
        &'a self,
        pred: &dyn Fn(&HtmlElement) -> bool,
    ) -> Option<Vec<&'a HtmlElement>> {
        for (idx, child) in self.children.iter().enumerate() {
            if let HtmlNode::Element(el) = child {
                if pred(el) {
                    let siblings = self
                        .children
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| *i != idx)
                        .filter_map(|(_, node)| match node {
                            HtmlNode::Element(sib) => Some(sib),
                            HtmlNode::Text(_) => None,
                        })
                        .collect();
                    return Some(siblings);
                }
                if let Some(found) = el.find_siblings_of(pred) {
                    return Some(found);
                }
            }
        }
        None
    }
}

fn is_void_tag(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

pub fn decode_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        if let Some(semi) = rest[1..].find(';').filter(|&pos| pos <= 12) {
            let entity = &rest[1..1 + semi];
            if let Some(decoded) = decode_entity(entity) {
                out.push_str(&decoded);
                rest = &rest[2 + semi..];
                continue;
            }
        }
        out.push('&');
        rest = &rest[1..];
    }
    out.push_str(rest);
    out
}

fn decode_entity(entity: &str) -> Option<String> {
    match entity {
        "amp" => Some("&".into()),
        "lt" => Some("<".into()),
        "gt" => Some(">".into()),
        "quot" => Some("\"".into()),
        "apos" => Some("'".into()),
        "nbsp" => Some("\u{00a0}".into()),
        "ndash" => Some("\u{2013}".into()),
        "mdash" => Some("\u{2014}".into()),
        "rsquo" => Some("\u{2019}".into()),
        "lsquo" => Some("\u{2018}".into()),
        "rdquo" => Some("\u{201d}".into()),
        "ldquo" => Some("\u{201c}".into()),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            u32::from_str_radix(&entity[2..], 16)
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string())
        }
        _ if entity.starts_with('#') => entity[1..]
            .parse::<u32>()
            .ok()
            .and_then(char::from_u32)
            .map(|c| c.to_string()),
        _ => None,
    }
}

pub fn parse_html(input: &str) -> HtmlElement {
    let mut stack = vec![HtmlElement {
        tag: "document".into(),
        attrs: Vec::new(),
        children: Vec::new(),
    }];

    let bytes = input.as_bytes();
    let mut pos = 0usize;
    let mut tokens = 0;

    while pos < bytes.len() {
        tokens += 1;
        if tokens > 50_000 || stack.len() > 128 {
            break;
        }
        if bytes[pos] != b'<' {
            let next_lt = input[pos..].find('<').map_or(bytes.len(), |off| pos + off);
            let text = decode_entities(&input[pos..next_lt]);
            if !text.is_empty() {
                if let Some(top) = stack.last_mut() {
                    top.children.push(HtmlNode::Text(text));
                }
            }
            pos = next_lt;
            continue;
        }

        // Comment
        if input[pos..].starts_with("<!--") {
            let end = input[pos + 4..]
                .find("-->")
                .map_or(bytes.len(), |off| pos + 4 + off + 3);
            pos = end;
            continue;
        }

        // Declaration or processing instruction (<!DOCTYPE ...>, <?xml ...?>)
        if input[pos..].starts_with("<!") || input[pos..].starts_with("<?") {
            let end = input[pos + 2..]
                .find('>')
                .map_or(bytes.len(), |off| pos + 2 + off + 1);
            pos = end;
            continue;
        }

        // Closing tag
        if input[pos..].starts_with("</") {
            let end = find_tag_end(input, pos + 2).unwrap_or(bytes.len());
            let raw_name = input[pos + 2..end].trim_end_matches('>').trim();
            let tag_name = raw_name
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if !tag_name.is_empty() {
                if let Some(match_idx) = stack.iter().rposition(|el| el.tag == tag_name) {
                    if match_idx > 0 {
                        while stack.len() > match_idx {
                            let closed = stack.pop().expect("non-empty stack");
                            if let Some(parent) = stack.last_mut() {
                                parent.children.push(HtmlNode::Element(closed));
                            }
                        }
                    }
                }
            }
            pos = end;
            continue;
        }

        // Opening tag
        let Some(tag_end) = find_tag_end(input, pos + 1) else {
            let text = decode_entities(&input[pos..]);
            if let Some(top) = stack.last_mut() {
                top.children.push(HtmlNode::Text(text));
            }
            break;
        };

        let inner = input[pos + 1..tag_end.saturating_sub(1)].trim();
        let (self_closing, attrs_str) = if let Some(stripped) = inner.strip_suffix('/') {
            (true, stripped.trim())
        } else {
            (false, inner)
        };

        let mut parts = attrs_str.splitn(2, char::is_whitespace);
        let tag_name = parts.next().unwrap_or("").to_ascii_lowercase();
        let attr_part = parts.next().unwrap_or("");

        if tag_name.is_empty() {
            pos = tag_end;
            continue;
        }

        let attrs = parse_attrs(attr_part);
        pos = tag_end;

        // Skip raw content inside <script> and <style>
        if matches!(tag_name.as_str(), "script" | "style") && !self_closing {
            let close_needle = format!("</{tag_name}");
            let mut search_from = pos;
            let mut found_end = bytes.len();
            while search_from < bytes.len() {
                let lower_slice = input[search_from..].to_ascii_lowercase();
                if let Some(off) = lower_slice.find(&close_needle) {
                    let after = search_from + off + close_needle.len();
                    if let Some(gt_off) = input[after..].find('>') {
                        found_end = after + gt_off + 1;
                        break;
                    }
                    search_from = after;
                } else {
                    break;
                }
            }
            pos = found_end;
            continue;
        }

        let elem = HtmlElement {
            tag: tag_name.clone(),
            attrs,
            children: Vec::new(),
        };

        if self_closing || is_void_tag(&tag_name) {
            if let Some(top) = stack.last_mut() {
                top.children.push(HtmlNode::Element(elem));
            }
        } else if stack.len() < 256 {
            stack.push(elem);
        }
    }

    while stack.len() > 1 {
        let closed = stack.pop().expect("stack > 1");
        if let Some(parent) = stack.last_mut() {
            parent.children.push(HtmlNode::Element(closed));
        }
    }

    stack.pop().expect("root document")
}

fn find_tag_end(input: &str, start: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => {
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    return Some(i + 1);
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_attrs(raw: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let name = raw[name_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let val_start = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                let val = decode_entities(&raw[val_start..i]);
                if i < bytes.len() && bytes[i] == q {
                    i += 1;
                }
                val
            } else {
                let val_start = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                decode_entities(&raw[val_start..i])
            }
        } else {
            String::new()
        };

        if !name.is_empty() {
            attrs.push((name, value));
        }
    }

    attrs
}
