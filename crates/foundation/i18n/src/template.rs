use std::fmt::{self, Write};

use smol_str::SmolStr;

use crate::error::I18nError;

const STACK_FMT_CAP: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaticTemplatePart {
    Literal(&'static str),
    Param(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaticTemplate {
    Static(&'static str),
    Interpolated {
        parts: &'static [StaticTemplatePart],
        min_len: u32,
    },
}

const _: () = assert!(std::mem::size_of::<StaticTemplate>() <= 24);

impl StaticTemplate {
    pub(crate) fn render_static(&self) -> SmolStr {
        match self {
            Self::Static(text) => SmolStr::new_static(text),
            Self::Interpolated { .. } => self.render(&[]),
        }
    }

    pub(crate) fn render(&self, args: &[(&str, &dyn fmt::Display)]) -> SmolStr {
        match self {
            Self::Static(text) => SmolStr::new_static(text),
            Self::Interpolated { parts, min_len } => render_parts(
                parts.iter().map(|part| match part {
                    StaticTemplatePart::Literal(text) => (*text, false),
                    StaticTemplatePart::Param(name) => (*name, true),
                }),
                *min_len as usize,
                args,
            ),
        }
    }

    pub(crate) fn param_names(&self) -> Vec<SmolStr> {
        match self {
            Self::Static(_) => Vec::new(),
            Self::Interpolated { parts, .. } => {
                collect_param_names(parts.iter().filter_map(|p| match p {
                    StaticTemplatePart::Literal(_) => None,
                    StaticTemplatePart::Param(name) => Some(*name),
                }))
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ParsedTemplatePart {
    Literal(SmolStr),
    Param(SmolStr),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ParsedTemplate {
    Static(SmolStr),
    Interpolated {
        parts: Box<[ParsedTemplatePart]>,
        min_len: u32,
    },
}

impl ParsedTemplate {
    pub fn parse(key: &str, raw: &str) -> Result<Self, I18nError> {
        let bytes = raw.as_bytes();
        let mut cursor = 0usize;
        let mut literal = String::new();
        let mut parts: Vec<ParsedTemplatePart> = Vec::new();
        let mut has_param = false;
        let mut min_len = 0usize;

        while cursor < bytes.len() {
            let Some(rel) = raw[cursor..].find('%') else {
                literal.push_str(&raw[cursor..]);
                break;
            };
            if rel > 0 {
                literal.push_str(&raw[cursor..cursor + rel]);
                cursor += rel;
            }
            if bytes.get(cursor + 1) == Some(&b'%') {
                literal.push('%');
                cursor += 2;
                continue;
            }
            if bytes.get(cursor + 1) == Some(&b'{') {
                let rest = &raw[cursor + 2..];
                let Some(close_rel) = rest.find('}') else {
                    return Err(I18nError::UnclosedPlaceholder {
                        key: SmolStr::new(key),
                    });
                };
                let name = &rest[..close_rel];
                if name.is_empty() {
                    return Err(I18nError::EmptyPlaceholder {
                        key: SmolStr::new(key),
                    });
                }
                if !is_valid_placeholder_name(name) {
                    return Err(I18nError::InvalidPlaceholder {
                        key: SmolStr::new(key),
                        name: SmolStr::new(name),
                    });
                }
                if !literal.is_empty() {
                    min_len = min_len.saturating_add(literal.len());
                    parts.push(ParsedTemplatePart::Literal(SmolStr::new(&literal)));
                    literal.clear();
                }
                parts.push(ParsedTemplatePart::Param(SmolStr::new(name)));
                has_param = true;
                cursor += 2 + close_rel + 1;
                continue;
            }
            literal.push('%');
            cursor += 1;
        }

        if !has_param {
            return Ok(Self::Static(SmolStr::new(&literal)));
        }

        if !literal.is_empty() {
            min_len = min_len.saturating_add(literal.len());
            parts.push(ParsedTemplatePart::Literal(SmolStr::new(&literal)));
        }

        Ok(Self::Interpolated {
            parts: parts.into_boxed_slice(),
            min_len: min_len.min(u32::MAX as usize) as u32,
        })
    }

    pub fn render_static(&self) -> SmolStr {
        match self {
            Self::Static(text) => text.clone(),
            Self::Interpolated { .. } => self.render(&[]),
        }
    }

    pub fn render(&self, args: &[(&str, &dyn fmt::Display)]) -> SmolStr {
        match self {
            Self::Static(text) => text.clone(),
            Self::Interpolated { parts, min_len } => render_parts(
                parts.iter().map(|part| match part {
                    ParsedTemplatePart::Literal(text) => (text.as_str(), false),
                    ParsedTemplatePart::Param(name) => (name.as_str(), true),
                }),
                *min_len as usize,
                args,
            ),
        }
    }

    pub fn param_names(&self) -> Vec<SmolStr> {
        match self {
            Self::Static(_) => Vec::new(),
            Self::Interpolated { parts, .. } => {
                collect_param_names(parts.iter().filter_map(|p| match p {
                    ParsedTemplatePart::Literal(_) => None,
                    ParsedTemplatePart::Param(name) => Some(name.as_str()),
                }))
            }
        }
    }
}

enum StackFmtBuf {
    Stack {
        buf: [u8; STACK_FMT_CAP],
        len: usize,
    },
    Heap(String),
}

impl StackFmtBuf {
    #[inline]
    fn with_hint(hint: usize) -> Self {
        if hint <= STACK_FMT_CAP {
            Self::Stack {
                buf: [0u8; STACK_FMT_CAP],
                len: 0,
            }
        } else {
            Self::Heap(String::with_capacity(hint))
        }
    }

    #[inline]
    fn push_str(&mut self, s: &str) {
        match self {
            Self::Stack { buf, len } => {
                let next_len = *len + s.len();
                if next_len <= STACK_FMT_CAP {
                    buf[*len..next_len].copy_from_slice(s.as_bytes());
                    *len = next_len;
                } else {
                    let mut heap = String::with_capacity(next_len.max(STACK_FMT_CAP * 2));
                    let existing = std::str::from_utf8(&buf[..*len]).unwrap_or("");
                    heap.push_str(existing);
                    heap.push_str(s);
                    *self = Self::Heap(heap);
                }
            }
            Self::Heap(heap) => heap.push_str(s),
        }
    }

    #[inline]
    fn finish(self) -> SmolStr {
        match self {
            Self::Stack { buf, len } => {
                let text = std::str::from_utf8(&buf[..len]).unwrap_or("");
                SmolStr::new(text)
            }
            Self::Heap(heap) => SmolStr::new(&heap),
        }
    }
}

impl fmt::Write for StackFmtBuf {
    #[inline]
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.push_str(s);
        Ok(())
    }
}

fn render_parts<'a>(
    parts: impl Iterator<Item = (&'a str, bool)>,
    min_len: usize,
    args: &[(&str, &dyn fmt::Display)],
) -> SmolStr {
    let hint = min_len.saturating_add(args.len().saturating_mul(8));
    let mut buf = StackFmtBuf::with_hint(hint);
    for (text, is_param) in parts {
        if is_param {
            if let Some((_, val)) = args.iter().rev().find(|(k, _)| *k == text) {
                let _ = write!(&mut buf, "{val}");
            }
        } else {
            buf.push_str(text);
        }
    }
    buf.finish()
}

fn collect_param_names<'a>(params: impl Iterator<Item = &'a str>) -> Vec<SmolStr> {
    let mut names: Vec<SmolStr> = Vec::new();
    for name in params {
        if !names.iter().any(|existing| existing.as_str() == name) {
            names.push(SmolStr::new(name));
        }
    }
    names.sort();
    names
}

fn is_valid_placeholder_name(name: &str) -> bool {
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
