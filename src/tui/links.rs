//! Only explicitly chosen, vetted tracker links may reach the clipboard or browser.
use crate::{formatting::printable, models::Release, titles::casefold};
use base64::{Engine, engine::general_purpose::STANDARD};
use percent_encoding::percent_decode_str;
use std::io::{self, Write};
use url::Url;

#[cfg(unix)]
mod opener;
#[cfg(unix)]
use opener::page as open_page;
#[cfg(not(unix))]
fn open_page(page: &str) -> bool {
    open::that_detached(page).is_ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Allowed {
    Magnet,
    Web,
    Either,
}

fn hidden(text: &str, matches: impl Fn(&str) -> bool) -> bool {
    if matches(text) {
        return true;
    }
    let mut current = text.to_owned();
    for _ in 0..4 {
        let decoded = percent_decode_str(&current).decode_utf8_lossy();
        // Form decoding replaces *literal* pluses before percent decoding.
        let plus = current.replace('+', " ");
        let form = percent_decode_str(&plus).decode_utf8_lossy();
        if matches(&decoded) || matches(&form) {
            return true;
        }
        if decoded != current {
            current = decoded.into_owned();
        } else if form != current {
            current = form.into_owned();
        } else {
            return false;
        }
    }
    current.contains('+') || percent_decode_str(&current).decode_utf8_lossy() != current
}

fn vetted<'a>(value: &'a str, allow: Allowed, key: &str) -> Option<&'a str> {
    if value.chars().any(|c| c.is_whitespace() || !printable(c)) {
        return None;
    }
    let parsed = Url::parse(value).ok()?;
    match parsed.scheme() {
        "magnet" if allow != Allowed::Web => {}
        "http" | "https" if allow != Allowed::Magnet && parsed.host().is_some() => {
            // WHATWG also accepts "https:example.com" as an absolute URL.
            // A web page here needs an actual authority in the input.
            let authority = value.split_once(':')?.1.strip_prefix("//")?;
            if !parsed.username().is_empty()
                || parsed.password().is_some()
                || authority.is_empty()
                || authority.starts_with(['/', '?', '#', '\\'])
            {
                return None;
            }
        }
        _ => return None,
    }
    for (name, val) in parsed.query_pairs() {
        if hidden(&name, |name| casefold(name) == "apikey")
            || (!key.is_empty()
                && [name.as_ref(), val.as_ref()]
                    .into_iter()
                    .any(|v| hidden(v, |v| v.contains(key))))
        {
            return None;
        }
    }
    if !key.is_empty() && hidden(value, |v| v.contains(key)) {
        return None;
    }
    Some(value)
}

pub(super) fn copy_link<'a>(release: &'a Release, key: &str) -> Option<&'a str> {
    [
        (release.guid.as_deref(), Allowed::Magnet),
        (release.magnet_url.as_deref(), Allowed::Magnet),
        (release.download_url.as_deref(), Allowed::Either),
        (release.magnet_url.as_deref(), Allowed::Either),
    ]
    .into_iter()
    .find_map(|(value, allow)| vetted(value?, allow, key))
}

pub(super) fn info_link<'a>(release: &'a Release, key: &str) -> Option<&'a str> {
    vetted(release.info_url.as_deref()?, Allowed::Web, key)
}

/// Safe to surface in the UI: a notice contains neither a URL nor an opener diagnostic.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LinkNotice {
    PageOpened,
    PageCopied,
    DownloadCopied,
}
impl LinkNotice {
    pub fn message(self) -> &'static str {
        match self {
            Self::PageOpened => "opening the release page",
            Self::PageCopied => {
                "page link sent to the terminal clipboard — paste it into a browser"
            }
            Self::DownloadCopied => {
                "link sent to the terminal clipboard — it may contain a tracker passkey; keep it private"
            }
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct LinkSession {
    pub ssh: bool,
    pub tmux: bool,
}
impl LinkSession {
    pub(crate) fn from_env() -> Self {
        let set = |name| std::env::var_os(name).is_some_and(|v| !v.is_empty());
        Self {
            ssh: set("SSH_CONNECTION") || set("SSH_CLIENT"),
            tmux: set("TMUX"),
        }
    }

    /// Use the local platform's opener for a vetted page. Its error may
    /// contain the link; only success/failure goes back to the UI.
    pub(crate) fn dispatch(
        self,
        page: bool,
        release: &Release,
        key: &str,
        clipboard: &mut String,
        out: &mut dyn Write,
    ) -> io::Result<Option<LinkNotice>> {
        self.activate(page, release, key, clipboard, out, open_page)
    }

    fn copy(self, out: &mut dyn Write, link: &str) -> io::Result<()> {
        let bare = format!("\x1b]52;c;{}\x07", STANDARD.encode(link));
        out.write_all(bare.as_bytes())?;
        if self.tmux || self.ssh {
            write!(out, "\x1bPtmux;\x1b{bare}\x1b\\")?;
        }
        out.flush()
    }
    /// Returns only the user-facing notification, never the URL. A missing
    /// eligible link has no effect. Opening a page over SSH is always a copy.
    pub(crate) fn activate(
        self,
        page: bool,
        release: &Release,
        key: &str,
        clipboard: &mut String,
        out: &mut dyn Write,
        open_page: impl FnOnce(&str) -> bool,
    ) -> io::Result<Option<LinkNotice>> {
        let link = if page {
            info_link(release, key)
        } else {
            copy_link(release, key)
        };
        let Some(link) = link else {
            return Ok(None);
        };
        if page && !self.ssh && open_page(link) {
            return Ok(Some(LinkNotice::PageOpened));
        }
        self.copy(out, link)?;
        link.clone_into(clipboard);
        Ok(Some(if page {
            LinkNotice::PageCopied
        } else {
            LinkNotice::DownloadCopied
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_original_spelling_but_checks_decoded_query_and_url() {
        let key = "x+y/z";
        for link in [
            "https://site.invalid/d?ApiKey=other",
            "https://site.invalid/d?%252561pikey=other",
            "https://site.invalid/file/contains a space",
            "https://site.invalid/d?tag=x%252By%252Fz",
            "file:///some/path",
            "https:///",
            "https:missing-authority",
            "https://user@site.invalid/page",
            "https://user:synthetic@site.invalid/page",
            "https://site.invalid/a\x1b",
        ] {
            assert!(vetted(link, Allowed::Either, key).is_none());
        }
        for link in [
            "https://tracker.invalid/d?passkey=synthetic",
            "magnet:?xt=urn:btih:fixture&dn=Show+2024",
        ] {
            assert_eq!(vetted(link, Allowed::Either, key), Some(link));
        }
    }
    #[test]
    fn ssh_page_skips_opener_and_writes_both_forms() {
        let page = "https://tracker.invalid/page";
        let release =
            Release::from_payload(&serde_json::json!({"title":"Film","infoUrl":page})).unwrap();
        let mut out = Vec::new();
        let mut clipboard = String::new();
        let notice = LinkSession {
            ssh: true,
            tmux: false,
        }
        .activate(true, &release, "fixture", &mut clipboard, &mut out, |_| {
            panic!("remote open")
        })
        .unwrap()
        .unwrap();
        let plain = format!("\x1b]52;c;{}\x07", STANDARD.encode(page));
        assert_eq!(
            out,
            format!("{plain}\x1bPtmux;\x1b{plain}\x1b\\").as_bytes()
        );
        assert!(notice.message().contains("paste it into a browser"));
        assert!(!notice.message().contains(page));
        assert_eq!(clipboard, page);
    }
}
