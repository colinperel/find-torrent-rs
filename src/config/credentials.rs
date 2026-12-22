//! Select and validate the API key, decoding Prowlarr XML only when needed.

use std::borrow::Cow;
use std::sync::LazyLock;

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};
use expat::{Events, Handler, Options, Parser, Stopper};
use regex::bytes::Regex;

use super::{
    Environment, HostDefaults, Result, error, read_config, reject_nul, trim_os, xml_codecs,
};

fn validate_key(raw: &str, source: &str) -> Result<String> {
    let key = raw.trim();
    let issue = if key.is_empty() {
        "is empty"
    } else if key.chars().any(|c| c.is_whitespace() || c.is_control()) {
        "contains whitespace or control characters"
    } else if !key.is_ascii() {
        "must use printable ASCII characters"
    } else {
        return Ok(key.to_owned());
    };
    Err(error(format!("API key from {source} {issue}")))
}

pub(super) fn load_api_key(
    env: &Environment<'_>,
    host: &HostDefaults,
    toml_key: Option<String>,
) -> Result<String> {
    if let Some(raw) = env.text("PROWLARR_API_KEY")? {
        return validate_key(&raw, "PROWLARR_API_KEY");
    }
    if let Some(raw) = env.var("PROWLARR_CONFIG_XML") {
        let source = "PROWLARR_CONFIG_XML";
        let raw = trim_os(&raw);
        if raw.is_empty() {
            return Err(error("PROWLARR_CONFIG_XML cannot be empty"));
        }
        let path = env.expand_path(raw, source)?;
        let (_, bytes) = read_config(&path, source)?
            .ok_or_else(|| error("PROWLARR_CONFIG_XML points to a missing file"))?;
        return xml_key(&bytes, source);
    }
    if let Some(path) = &host.prowlarr_xml {
        let source = "host Prowlarr config.xml";
        reject_nul(path, source)?;
        if let Some((_, bytes)) = read_config(path, source)? {
            return xml_key(&bytes, source);
        }
    }
    toml_key
        .map(|key| validate_key(&key, "config.toml"))
        .transpose()?
        .ok_or_else(|| {
            error(
                "no API key. Set api_key in config.toml (create it with `trova --init-config`), \
                 or set PROWLARR_API_KEY or PROWLARR_CONFIG_XML.",
            )
        })
}

// The outer Option distinguishes a malformed declaration from an absent encoding.
fn declared_xml_encoding(bytes: &[u8]) -> Option<Option<&[u8]>> {
    static DECLARATION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r#"(?x)\A<\?xml[\x20\t\r\n]+version[\x20\t\r\n]*=[\x20\t\r\n]*(?:"[a-zA-Z0-9._-]*"|'[a-zA-Z0-9._-]*')"#,
            r#"(?:[\x20\t\r\n]+encoding[\x20\t\r\n]*=[\x20\t\r\n]*(?:"([a-zA-Z][a-zA-Z0-9._-]*)"|'([a-zA-Z][a-zA-Z0-9._-]*)'))?"#,
            r#"(?:[\x20\t\r\n]+standalone[\x20\t\r\n]*=[\x20\t\r\n]*(?:"(?:yes|no)"|'(?:yes|no)'))?[\x20\t\r\n]*\?>"#,
        ))
        .expect("literal XML declaration pattern")
    });
    // xml-stylesheet and other PIs do not declare the document encoding.
    if !bytes
        .get(..5)
        .is_some_and(|start| start.eq_ignore_ascii_case(b"<?xml"))
        || !matches!(
            bytes.get(5),
            None | Some(b' ' | b'\t' | b'\r' | b'\n' | b'?')
        )
    {
        return Some(None);
    }
    let captures = DECLARATION.captures(bytes)?;
    Some(
        captures
            .get(1)
            .or_else(|| captures.get(2))
            .map(|label| label.as_bytes()),
    )
}

fn decode_xml_bytes<'a>(bytes: &'a [u8], label: &[u8]) -> Option<Cow<'a, str>> {
    if label.eq_ignore_ascii_case(b"UTF-8") {
        return UTF_8.decode_without_bom_handling_and_without_replacement(bytes);
    }
    if label.eq_ignore_ascii_case(b"ISO-8859-1") {
        return Some(encoding_rs::mem::decode_latin1(bytes));
    }
    // Expat uses these byte tables, not WHATWG's label registry: for example,
    // the alias UTF8 supports ASCII only, and Shift_JIS cannot be used at all.
    // Python normalizes the '-' and '_' runs of XML EncNames to underscores.
    let label = std::str::from_utf8(label).ok()?.to_ascii_lowercase();
    let label = label
        .split(['-', '_'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    let lookup = |label: &str, registered_only: bool| {
        xml_codecs::CODECS.iter().find_map(|(names, mapping)| {
            names
                .iter()
                .any(|&(name, registered)| name == label && (!registered_only || registered))
                .then_some(*mapping)
        })
    };
    let mapping = lookup(&label, false).or_else(|| {
        if label.contains('.') {
            lookup(&label.replace('.', "_"), true)
        } else {
            None
        }
    })?;
    let mut text = String::with_capacity(bytes.len());
    for &byte in bytes {
        let code = match byte.checked_sub(xml_codecs::FIRST) {
            Some(i) => mapping[usize::from(i)],
            None => u16::from(byte),
        };
        if code == xml_codecs::UNMAPPED {
            return None;
        }
        text.push(char::from_u32(u32::from(code))?);
    }
    Some(Cow::Owned(text))
}

fn decode_xml(bytes: &[u8]) -> Option<Cow<'_, str>> {
    let (encoding, bom_len) = Encoding::for_bom(bytes).unwrap_or(match bytes {
        // Unmarked UTF-16 starts with a two-byte '<' or XML whitespace, whether
        // or not it has an XML declaration. All other unmarked input starts as UTF-8.
        [0, b'<' | b' ' | b'\t' | b'\r' | b'\n', ..] => (UTF_16BE, 0),
        [b'<' | b' ' | b'\t' | b'\r' | b'\n', 0, ..] => (UTF_16LE, 0),
        _ => (UTF_8, 0),
    });
    let bytes = &bytes[bom_len..];
    let text = if encoding == UTF_8 {
        // As in Expat, a UTF-8 mark is consumed, but the declaration still
        // selects the byte encoding. A UTF-16 label cannot select byte input.
        decode_xml_bytes(bytes, declared_xml_encoding(bytes)?.unwrap_or(b"UTF-8"))?
    } else {
        let text = encoding.decode_without_bom_handling_and_without_replacement(bytes)?;
        let endian_label: &[u8] = if encoding == UTF_16BE {
            b"UTF-16BE"
        } else {
            b"UTF-16LE"
        };
        if declared_xml_encoding(text.as_bytes())?.is_some_and(|label| {
            !label.eq_ignore_ascii_case(b"UTF-16") && !label.eq_ignore_ascii_case(endian_label)
        }) {
            return None;
        }
        text
    };
    (!text.starts_with('\u{feff}')).then_some(text)
}

struct XmlKey {
    stopper: Stopper,
    depth: usize,
    text: Option<Vec<u8>>,
    capturing: bool,
    rejected_doctype: bool,
}

impl Handler for XmlKey {
    const EVENTS: Events = Events::NONE
        .start_element(true)
        .end_element(true)
        .character_data(true)
        .start_doctype_decl(true);

    fn start_element(&mut self, name: &[u8], _: &[(&[u8], &[u8])], _: usize) {
        // A new element ends .text of the already selected ApiKey. Only the
        // first unnamespaced descendant (never the root) can start a capture.
        self.capturing = self.depth != 0 && self.text.is_none() && name == b"ApiKey";
        if self.capturing {
            self.text = Some(Vec::new());
        }
        self.depth += 1;
    }

    fn end_element(&mut self, _: &[u8]) {
        self.capturing = false;
        self.depth -= 1;
    }

    fn character_data(&mut self, data: &[u8]) {
        if self.capturing
            && let Some(text) = &mut self.text
        {
            text.extend_from_slice(data);
        }
    }

    fn start_doctype_decl(
        &mut self,
        _: &[u8],
        system: Option<&[u8]>,
        public: Option<&[u8]>,
        subset: bool,
    ) {
        if subset || system.is_some() || public.is_some() {
            // This event precedes subset processing. Keep the rejection
            // even if the parser refuses the non-resumable stop.
            self.rejected_doctype = true;
            let _ = self.stopper.stop(false);
        }
    }
}

fn xml_key(bytes: &[u8], source: &str) -> Result<String> {
    let parse_error = || {
        error(format!(
            "cannot parse {source}: malformed XML or unsupported DTD"
        ))
    };
    let xml = decode_xml(bytes).ok_or_else(|| {
        error(format!(
            "cannot parse {source}: invalid or unsupported XML encoding"
        ))
    })?;
    // Expat's name tables use a keyed hash; untrusted XML must not know its salt.
    let mut salt = [0; 16];
    getrandom::fill(&mut salt).map_err(|_| error("cannot obtain randomness for the XML parser"))?;
    // The input has already been decoded; don't reinterpret a legacy encoding
    // declaration. Use the same namespace separator as ElementTree.
    let options = Options::new().encoding(b"UTF-8").namespace_separator(b'}');
    let mut parser = Parser::try_with_options(salt, options).ok_or_else(parse_error)?;
    let mut key = XmlKey {
        stopper: parser.stopper(),
        depth: 0,
        text: None,
        capturing: false,
        rejected_doctype: false,
    };
    parser
        .parse_with(&mut key, xml.as_bytes(), true)
        .map_err(|_| parse_error())?;
    if key.rejected_doctype {
        return Err(parse_error());
    }
    let text = key
        .text
        .ok_or_else(|| error(format!("no <ApiKey> element in {source}")))?;
    let text = std::str::from_utf8(&text).map_err(|_| parse_error())?;
    validate_key(text, source)
}
