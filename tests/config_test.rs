use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use tempfile::{TempDir, tempdir};
use trova::config::{
    HostDefaults, init_config_file_with_env, load_settings_with_env, tvmaze_base_url,
};
use trova::library::scan_libraries;
use trova::models::{ConfigDefaults, ProtocolFilter, Settings, SortOrder};

const ENV_KEY: &str = "synthetic-environment-key";
const TOML_KEY: &str = "synthetic-toml-key";
const XML_KEY: &str = "synthetic-xml-key";
const SECRET: &str = "fixture-private-value";
const TVMAZE: &str = "TROVA_TVMAZE_URL";
const MOVIES: &str = "TROVA_MOVIES_DIR";
const TV: &str = "TROVA_TV_DIR";

struct Fixture {
    dir: TempDir,
    toml: PathBuf,
    env: HashMap<String, String>,
    host: HostDefaults,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempdir().unwrap();
        let xdg = dir.path().join("xdg");
        let toml_dir = xdg.join("trova");
        fs::create_dir_all(&toml_dir).unwrap();
        Self {
            toml: toml_dir.join("config.toml"),
            env: HashMap::from([
                (
                    "HOME".into(),
                    dir.path().join("home").to_str().unwrap().into(),
                ),
                ("XDG_CONFIG_HOME".into(), xdg.to_str().unwrap().into()),
                ("PROWLARR_API_KEY".into(), ENV_KEY.into()),
            ]),
            dir,
            host: HostDefaults::default(),
        }
    }

    fn env(&mut self, name: &str, value: &str) {
        self.env.insert(name.into(), value.into());
    }

    fn write(&self, text: impl AsRef<[u8]>) {
        fs::write(&self.toml, text).unwrap();
    }

    #[cfg(unix)]
    fn mode(&self, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&self.toml, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn load(&self, remote: bool) -> Settings {
        load_settings_with_env(remote, &self.host, &self.env).unwrap()
    }

    fn error(&self, remote: bool, message: &str) {
        let err = load_settings_with_env(remote, &self.host, &self.env)
            .err()
            .expect("configuration should fail closed");
        assert!(
            err.to_string().contains(message),
            "expected {message:?}, got {err:?}"
        );
        for fake_key in [SECRET, ENV_KEY, TOML_KEY, XML_KEY] {
            assert!(!err.to_string().contains(fake_key));
            assert!(!format!("{err:?}").contains(fake_key));
        }
    }

    fn xml(&self, text: &str) -> PathBuf {
        let path = self.dir.path().join("prowlarr.xml");
        fs::write(&path, text).unwrap();
        path
    }

    fn use_xml(&mut self) -> PathBuf {
        self.env.remove("PROWLARR_API_KEY");
        let path = self.dir.path().join("prowlarr.xml");
        self.env("PROWLARR_CONFIG_XML", path.to_str().unwrap());
        path
    }
}

#[test]
fn standalone_is_independent_of_implicit_files_and_library_roots() {
    let mut f = Fixture::new();
    f.env("HOMELAB_MEDIA_ROOT", "/unused/media");
    f.env("PROWLARR_UNUSED", "ignored");
    let sibling = f.toml.with_file_name("config.xml");
    fs::write(
        sibling,
        format!("<Config><ApiKey>{XML_KEY}</ApiKey></Config>"),
    )
    .unwrap();
    let settings = f.load(false);
    assert_eq!(settings.base_url.as_str(), "http://127.0.0.1:9696/");
    assert!(!settings.history && settings.history_path.is_none());
    assert!(settings.tvmaze_url.is_none() && settings.tvmaze_cache_path.is_none());
    assert_eq!(settings.api_key, ENV_KEY);
    assert_eq!(settings.defaults, ConfigDefaults::default());
    assert_eq!(
        (settings.movies_dir, settings.tv_dir, settings.media_dir),
        (None, None, None)
    );
    assert!(!settings.movies_dir_explicit && !settings.tv_dir_explicit);
    f.env.remove("PROWLARR_API_KEY");
    f.error(false, "no API key");
}

#[test]
#[cfg(unix)]
fn credential_precedence_distinguishes_missing_and_invalid_xml() {
    let mut f = Fixture::new();
    f.write(format!("api_key = '  {TOML_KEY}  '\n"));
    f.mode(0o600);
    let path = f.xml(&format!(
        "<Config><Nested><ApiKey> {XML_KEY} </ApiKey></Nested></Config>"
    ));
    f.host.prowlarr_xml = Some(path.clone());
    let explicit = f.dir.path().join("explicit.xml");
    fs::write(
        &explicit,
        "<Config><ApiKey>explicit-xml-key</ApiKey></Config>",
    )
    .unwrap();
    f.env("PROWLARR_CONFIG_XML", explicit.to_str().unwrap());
    f.env("PROWLARR_API_KEY", &format!(" {ENV_KEY}\t"));
    assert_eq!(f.load(false).api_key, ENV_KEY);
    f.env("PROWLARR_API_KEY", " ");
    f.error(false, "PROWLARR_API_KEY is empty");
    f.env.remove("PROWLARR_API_KEY");
    assert_eq!(f.load(false).api_key, "explicit-xml-key");
    fs::write(&explicit, format!("<Config><ApiKey>{SECRET}")).unwrap();
    f.error(false, "cannot parse PROWLARR_CONFIG_XML");
    fs::remove_file(&explicit).unwrap();
    f.error(false, "missing file");
    fs::create_dir(&explicit).unwrap();
    f.error(false, "cannot read PROWLARR_CONFIG_XML");
    f.env("PROWLARR_CONFIG_XML", "   ");
    f.error(false, "PROWLARR_CONFIG_XML cannot be empty");
    f.env.remove("PROWLARR_CONFIG_XML");
    assert_eq!(f.load(false).api_key, XML_KEY);
    fs::write(&path, "<Config/>").unwrap();
    f.error(false, "no <ApiKey>");
    fs::write(&path, format!("<Config><ApiKey>{SECRET}")).unwrap();
    f.error(false, "cannot parse host Prowlarr config.xml");
    fs::remove_file(&path).unwrap();
    assert_eq!(f.load(false).api_key, TOML_KEY);
    fs::create_dir(path).unwrap();
    f.error(false, "cannot read host Prowlarr config.xml");
}

#[test]
#[cfg(unix)]
fn key_file_requires_owner_only_mode_even_when_env_wins() {
    let mut f = Fixture::new();
    f.write(format!("api_key = '{TOML_KEY}'"));
    for mode in [0o644, 0o602, 0o610] {
        f.mode(mode);
        f.error(false, &format!("mode {mode:04o}"));
        f.error(false, "chmod 600");
    }
    f.mode(0o400);
    f.env.remove("PROWLARR_API_KEY");
    assert_eq!(f.load(false).api_key, TOML_KEY);
    f.mode(0o600);
    f.write("api_key = '  '");
    f.mode(0o644);
    f.error(false, "no API key");
    f.env("PROWLARR_API_KEY", ENV_KEY);
    assert_eq!(f.load(false).api_key, ENV_KEY);
}

#[test]
fn xml_allows_a_bare_doctype_but_does_not_process_entities() {
    let mut f = Fixture::new();
    f.env.remove("PROWLARR_API_KEY");
    let xml = f.xml(
        "<?xml version='1.0'?><!DOCTYPE Config><Config><ApiKey>synthetic&amp;key</ApiKey></Config>",
    );
    f.env("PROWLARR_CONFIG_XML", xml.to_str().unwrap());
    assert_eq!(f.load(false).api_key, "synthetic&key");
    for text in [
        format!("<!DOCTYPE Config [<!ENTITY sample '{SECRET}'>]><Config><ApiKey>&sample;</ApiKey></Config>"),
        format!("<!DOCTYPE Config [<!ENTITY sample '{SECRET}'>]><Config><ApiKey>otherwise-valid</ApiKey></Config>"),
        "<!DOCTYPE Config SYSTEM 'file:///synthetic/disabled.xml'><Config><ApiKey>valid-looking</ApiKey></Config>".into(),
        "<!DOCTYPE Config []><Config><ApiKey>otherwise-valid</ApiKey></Config>".into(),
        "<!DOCTYPE Config PUBLIC 'synthetic' 'file:///synthetic/disabled.xml'><Config><ApiKey>otherwise-valid</ApiKey></Config>".into(),
        format!("<Config><ApiKey>{SECRET}</WrongTag></Config>"),
    ] {
        f.xml(&text);
        f.error(false, "cannot parse");
    }
    f.xml("<Config><ApiKey/></Config>");
    f.error(false, "API key from PROWLARR_CONFIG_XML is empty");
    f.xml("<Config xmlns='urn:test'><ApiKey>wrong-namespace</ApiKey></Config>");
    f.error(false, "no <ApiKey>");
}

#[test]
fn xml_namespaces_do_not_change_the_first_unnamespaced_key() {
    let mut f = Fixture::new();
    f.use_xml();
    for xml in [
        format!(
            "<Config xmlns:q='urn:q'><Item q:xmlns='urn:data'><ApiKey>{XML_KEY}</ApiKey></Item><ApiKey>{ENV_KEY}</ApiKey></Config>"
        ),
        format!(
            "<Config xmlns='urn:cfg'><ApiKey>{ENV_KEY}</ApiKey><Item xmlns=''><ApiKey>{XML_KEY}</ApiKey></Item></Config>"
        ),
        format!("<Config xmlns=''><xml:Note/><ApiKey>{XML_KEY}</ApiKey></Config>"),
        format!(
            "<!-- <!DOCTYPE fake [ --><?fixture <!DOCTYPE fake [ ?><!DOCTYPE p:1Config><Config xmlns:p='urn:q'><p:étude p:漢='https://fixture.invalid/'/><ApiKey>{XML_KEY}</ApiKey></Config>"
        ),
    ] {
        f.xml(&xml);
        assert_eq!(f.load(false).api_key, XML_KEY);
    }
}

#[test]
fn invalid_xml_namespaces_fail_closed_even_after_a_valid_key() {
    let mut f = Fixture::new();
    f.use_xml();
    #[cfg(unix)]
    {
        f.write(format!("api_key = '{TOML_KEY}'"));
        f.mode(0o600);
    }
    for xml in [
        format!("<Config><:ApiKey>{SECRET}</:ApiKey></Config>"),
        format!("<Config><:ApiKey>{SECRET}</ApiKey></Config>"),
        format!("<Config><ApiKey>{SECRET}</:ApiKey></Config>"),
        format!("<Config><ApiKey>{SECRET}</ApiKey><:Later/></Config>"),
        format!("<Config><ApiKey>{SECRET}</ApiKey><Later :note='v'/></Config>"),
        format!("<Config><ApiKey>{SECRET}</ApiKey><Later :xmlns=''/></Config>"),
        format!("<Config><ApiKey>{SECRET}</ApiKey><Later xmlns:p=''/></Config>"),
        format!("<Config><ApiKey>{SECRET}</ApiKey><Later q:xmlns='urn:data'/></Config>"),
        format!(
            "<Config><ApiKey>{SECRET}</ApiKey><Later xmlns:q='urn:a' xmlns:q='urn:b'/></Config>"
        ),
        format!("<Config><ApiKey>{SECRET}</ApiKey><Later xmlns:q='urn:q' q:1Note='v'/></Config>"),
        format!("<!DOCTYPE :Config><Config><ApiKey>{SECRET}</ApiKey></Config>"),
        format!("<!DOCTYPE Config:><Config><ApiKey>{SECRET}</ApiKey></Config>"),
        format!("<Config><ApiKey>{SECRET}</ApiKey><😀/></Config>"),
        format!("<Config xmlns:p='urn:}}'><ApiKey>{SECRET}</ApiKey></Config>"),
    ] {
        f.xml(&xml);
        f.error(false, "cannot parse PROWLARR_CONFIG_XML");
    }
}

#[test]
fn key_validation_and_config_parse_errors_never_echo_secrets() {
    let mut f = Fixture::new();
    for (key, message) in [
        (format!("{SECRET}-é"), "ASCII"),
        (format!("{SECRET}\nmore"), "whitespace or control"),
        (format!("{SECRET}\u{7f}"), "whitespace or control"),
    ] {
        f.env("PROWLARR_API_KEY", &key);
        f.error(false, message);
    }
    f.env.remove("PROWLARR_API_KEY");
    let xml = f.xml(&format!("<Config><ApiKey>{SECRET}-é</ApiKey></Config>"));
    f.env("PROWLARR_CONFIG_XML", xml.to_str().unwrap());
    f.error(false, "ASCII");
    f.write(format!("api_key = \"{SECRET}\n"));
    f.error(false, "cannot parse config.toml");
    f.write(b"api_key = '\xff'");
    f.error(false, "expected UTF-8");
    f.write(format!("api_key = ['{SECRET}']"));
    f.error(false, "api_key:");
    f.write(format!("[defaults]\ncategories = '{SECRET}'"));
    f.error(false, "defaults.categories:");
    f.write(format!("[defaults]\nmax_size = '10{SECRET}'"));
    f.error(false, "defaults.max_size:");
    #[cfg(unix)]
    {
        f.env.remove("PROWLARR_CONFIG_XML");
        f.write(format!("api_key = '{SECRET}-é'"));
        f.mode(0o600);
        f.error(false, "ASCII");
    }
}

fn utf16_xml(text: &str, big_endian: bool, bom: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    if bom {
        bytes.extend(if big_endian {
            [0xfe, 0xff]
        } else {
            [0xff, 0xfe]
        });
    }
    bytes.extend(text.encode_utf16().flat_map(|code| {
        if big_endian {
            code.to_be_bytes()
        } else {
            code.to_le_bytes()
        }
    }));
    bytes
}

#[test]
fn xml_decodes_native_encodings_before_parsing_and_rejecting_dtd_entities() {
    let mut f = Fixture::new();
    let path = f.use_xml();
    for big_endian in [false, true] {
        let endian = if big_endian { "UTF-16BE" } else { "UTF-16LE" };
        for bom in [false, true] {
            for prolog in [
                String::new(),
                "\n\t".into(),
                "<?xml version='1.0' encoding='UTF-16'?>".into(),
                format!("<?xml version='1.0' encoding='{endian}'?>"),
            ] {
                let good = format!(
                    "{prolog}<!DOCTYPE Config><Config><Note>Café 🐈</Note><ApiKey>{XML_KEY}</ApiKey></Config>"
                );
                fs::write(&path, utf16_xml(&good, big_endian, bom)).unwrap();
                assert_eq!(f.load(false).api_key, XML_KEY);
            }
        }
        let good = format!("<Config><ApiKey>{XML_KEY}</ApiKey></Config>");
        fs::write(&path, utf16_xml(&good, big_endian, false)).unwrap();
        assert_eq!(f.load(false).api_key, XML_KEY);
        let bad = format!(
            "<!DOCTYPE Config [<!ENTITY x '{SECRET}'>]><Config><ApiKey>&x;</ApiKey></Config>"
        );
        fs::write(&path, utf16_xml(&bad, big_endian, true)).unwrap();
        f.error(false, "unsupported DTD");
    }
}

fn byte_xml(bom: bool, label: &str, note: &[u8], key: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    if bom {
        bytes.extend(b"\xef\xbb\xbf");
    }
    bytes.extend(format!("<?xml version='1.0' encoding='{label}'?><Config><Note>").bytes());
    bytes.extend(note);
    bytes.extend(b"</Note><ApiKey>");
    bytes.extend(key);
    bytes.extend(b"</ApiKey></Config>");
    bytes
}

#[test]
fn xml_declaration_selects_its_encoding_with_or_without_a_byte_order_mark() {
    let mut f = Fixture::new();
    let path = f.use_xml();
    for bom in [false, true] {
        // The non-ASCII body must decode, and any encoding-specific space
        // must be trimmed from the exact key returned by the loader.
        let cases: &[(&str, &[u8], &[u8])] = &[
            ("uTf-8", "Café".as_bytes(), b"\xc2\xa0"),
            ("US-ASCII", b"ASCII", b""),
            ("UTF8", b"ASCII", b""),
            ("us_ascii", b"ASCII", b""),
            ("cp65001", b"ASCII", b""),
            ("ISO-2022-JP", b"ASCII", b""),
            ("ISO-8859-1", b"\xe9", b"\xa0"),
            ("LATIN1", b"\xe9", b"\xa0"),
            ("ISO-8859-2", b"\xb1", b"\xa0"),
            ("ISO-8859-15", b"\xa4", b"\xa0"),
            ("CP1250", b"\xa3", b"\xa0"),
            ("Windows--1251", b"\xc6", b"\xa0"),
            ("windows.1251", b"\xc6", b"\xa0"),
            ("windows-1252", b"\x80", b"\xa0"),
            ("CP1252", b"\x80", b"\xa0"),
            ("CP1257", b"\xde", b"\xa0"),
            ("KOI8-R", b"\xf1", b"\x9a"),
            ("CP437", b"\x82", b"\xff"),
            ("IBM866", b"\x86", b"\xff"),
        ];
        for &(label, note, space) in cases {
            let key = [space, XML_KEY.as_bytes()].concat();
            fs::write(&path, byte_xml(bom, label, note, &key)).unwrap();
            assert_eq!(f.load(false).api_key, XML_KEY, "{label}, BOM={bom}");
        }
    }
    f.xml(&format!(
        "<?xml-stylesheet encoding='{SECRET}'?><Config><Note>Café</Note><ApiKey>{XML_KEY}</ApiKey></Config>"
    ));
    assert_eq!(f.load(false).api_key, XML_KEY);
}

#[test]
fn xml_rejects_unsupported_declarations_with_or_without_a_bom() {
    let mut f = Fixture::new();
    let path = f.use_xml();
    #[cfg(unix)]
    {
        f.write(format!("api_key = '{TOML_KEY}'"));
        f.mode(0o600);
    }
    for bom in [true, false] {
        for label in [
            SECRET,
            "Shift_JIS",
            "GB18030",
            "EUC-JP",
            "Big5",
            "UTF-7",
            "UTF-32",
            "UTF-16",
            "UTF-16LE",
            "x-user-defined",
            "UNICODE-1-1-UTF-8",
            "",
            "iso-8859-1:1987",
            "koi8.r",
            "latin-9",
        ] {
            fs::write(&path, byte_xml(bom, label, b"", XML_KEY.as_bytes())).unwrap();
            f.error(false, "invalid or unsupported XML encoding");
        }
    }
}

#[test]
fn xml_rejects_malformed_or_incompatible_encoding_bytes() {
    let mut f = Fixture::new();
    let path = f.use_xml();
    for bom in [true, false] {
        let xml = format!(
            "{}<?xml\tversion='1.0' encoding='US-ASCII' standalone='yes'?><Config><Note>Café</Note><ApiKey>{SECRET}</ApiKey></Config>",
            if bom { "\u{feff}" } else { "" }
        );
        fs::write(&path, xml).unwrap();
        f.error(false, "invalid or unsupported XML encoding");
        for (label, bytes) in [
            ("US-ASCII", &b"\xc3\xa9"[..]),
            ("UTF8", b"\xc2\xa0"),
            ("UTF_8", b"\xc2\xa0"),
            ("ISO-2022-JP", b"\xc2\xa0"),
            ("UTF-8", b"\xed\xa0\x80"),
            ("windows-1252", b"\x81"),
            ("windows-1251", b"\x98"),
            ("CP1257", b"\x81"),
        ] {
            fs::write(&path, byte_xml(bom, label, bytes, SECRET.as_bytes())).unwrap();
            f.error(false, "invalid or unsupported XML encoding");
        }
        for big_endian in [false, true] {
            let wrong_endian = if big_endian { "UTF-16LE" } else { "UTF-16BE" };
            for label in ["UTF-8", wrong_endian, "UTF-16-LE", "US-ASCII", SECRET] {
                let xml = format!(
                    "<?xml version='1.0' encoding='{label}'?><Config><ApiKey>{SECRET}</ApiKey></Config>"
                );
                fs::write(&path, utf16_xml(&xml, big_endian, bom)).unwrap();
                f.error(false, "invalid or unsupported XML encoding");
            }
            let mut malformed = utf16_xml("<Config>", big_endian, bom);
            malformed.extend(if big_endian {
                [0xd8, 0x00]
            } else {
                [0x00, 0xd8]
            });
            fs::write(&path, &malformed).unwrap();
            f.error(false, "invalid or unsupported XML encoding");
            malformed.pop();
            fs::write(&path, &malformed).unwrap();
            f.error(false, "invalid or unsupported XML encoding");
        }
    }
}

#[test]
fn xml_key_ignores_comments_and_processing_instructions_but_stops_at_elements() {
    let mut f = Fixture::new();
    f.use_xml();
    for (input, key) in [
        (
            "first<!-- ignored -->second<?fixture ignore?>third<![CDATA[&fourth]]>tail<Child/>unused",
            "firstsecondthird&fourthtail",
        ),
        (
            "<!-- ignored --><?fixture ignore?><![CDATA[synthetic]]>-key",
            "synthetic-key",
        ),
        ("first<Child/>second<![CDATA[unused]]>", "first"),
    ] {
        f.xml(&format!("<Config><ApiKey>{input}</ApiKey></Config>"));
        assert_eq!(f.load(false).api_key, key);
    }
    f.xml("<Config><ApiKey><Child/>unused</ApiKey></Config>");
    f.error(false, "API key from PROWLARR_CONFIG_XML is empty");
}

#[test]
fn xml_validates_declarations_and_processing_instructions() {
    fn encodings(xml: &str) -> [Vec<u8>; 6] {
        [
            xml.as_bytes().to_vec(),
            [b"\xef\xbb\xbf", xml.as_bytes()].concat(),
            utf16_xml(xml, false, false),
            utf16_xml(xml, false, true),
            utf16_xml(xml, true, false),
            utf16_xml(xml, true, true),
        ]
    }

    let mut f = Fixture::new();
    let path = f.use_xml();
    #[cfg(unix)]
    {
        f.write(format!("api_key = '{TOML_KEY}'"));
        f.mode(0o600);
    }
    for declaration in ["<?xml\tversion='1.0'?>", "<?xml\nversion='1.0'?>"] {
        let xml = format!(
            "{declaration}<?fixture?><Config xmlns:p='urn:fixture'><p:Note/><ApiKey><!-- <?a:b?> -->synthetic:<?étude\tdata:ok?><![CDATA[<?xml!?>]]>-key</ApiKey></Config><?fixture\n?>"
        );
        for bytes in encodings(&xml) {
            fs::write(&path, bytes).unwrap();
            assert_eq!(f.load(false).api_key, "synthetic:<?xml!?>-key");
        }
    }

    for (pi, valid_at_start) in [
        ("<?xml!?>", false),
        ("<?xml version='2.0'?>", false),
        ("<?xmlAversion='1.0'?>", false),
        ("<?xml\u{a0}version='1.0'?>", false),
        ("<?fixture=note?>", false),
        ("<?étude/data?>", false),
        ("<?a:b?>", false),
        ("<?:b data?>", false),
        ("<?b:?>", false),
        ("<?xml:foo data?>", false),
        ("<?xMl\tversion='1.0'?>", false),
        ("<?xml\nversion='1.0'?>", true),
    ] {
        let root = format!("<Config><ApiKey>{SECRET}</ApiKey></Config>");
        let mut invalid = vec![
            format!("<!-- leading comment -->{pi}{root}"),
            format!("<Config><ApiKey>{SECRET}{pi}</ApiKey></Config>"),
            format!("{root}{pi}"),
        ];
        if !valid_at_start {
            invalid.push(format!("{pi}{root}"));
        }
        for xml in invalid {
            for bytes in encodings(&xml) {
                fs::write(&path, bytes).unwrap();
                f.error(false, "cannot parse PROWLARR_CONFIG_XML");
            }
        }
    }
}

#[test]
fn large_valid_configs_are_read_and_unreadable_toml_is_not_treated_as_missing() {
    let mut f = Fixture::new();
    let large = " ".repeat(1024 * 1024 + 1);
    f.write(format!("#{large}\n[defaults]\nmin_seeders = 7"));
    assert_eq!(f.load(false).defaults.min_seeders, Some(7.into()));
    let xml = f.xml(&format!(
        "<Config><!--{large}--><ApiKey>{XML_KEY}</ApiKey></Config>"
    ));
    f.env.remove("PROWLARR_API_KEY");
    f.env("PROWLARR_CONFIG_XML", xml.to_str().unwrap());
    assert_eq!(f.load(false).api_key, XML_KEY);
    fs::remove_file(&f.toml).unwrap();
    fs::create_dir(&f.toml).unwrap();
    f.error(false, "cannot read config.toml");
}

#[test]
fn config_size_limit_includes_the_boundary_and_never_falls_back_on_overflow() {
    const LIMIT: usize = 4 * 1024 * 1024;
    let mut f = Fixture::new();
    let toml = "history = false\n#";
    f.write(format!("{toml}{}", " ".repeat(LIMIT - toml.len())));
    assert!(!f.load(false).history);
    f.write(format!("#{}", " ".repeat(LIMIT)));
    f.error(false, "cannot read config.toml: exceeds");

    f.write("");
    let xml = format!("<Config><ApiKey>{XML_KEY}</ApiKey></Config>");
    let path = f.use_xml();
    fs::write(&path, format!("{xml}{}", " ".repeat(LIMIT - xml.len()))).unwrap();
    assert_eq!(f.load(false).api_key, XML_KEY);
    fs::write(&path, format!("{xml}{}", " ".repeat(LIMIT + 1 - xml.len()))).unwrap();
    f.error(false, "cannot read PROWLARR_CONFIG_XML: exceeds");
    f.env.remove("PROWLARR_CONFIG_XML");
    f.host.prowlarr_xml = Some(path);
    f.error(false, "cannot read host Prowlarr config.xml: exceeds");
}

#[cfg(unix)]
#[test]
fn config_fifos_are_rejected_without_waiting_for_a_writer() {
    use std::{sync::mpsc, time::Duration};
    for xml in [false, true] {
        let mut f = Fixture::new();
        let path = if xml { f.use_xml() } else { f.toml.clone() };
        nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRUSR).unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            f.error(false, "expected a regular file");
            tx.send(()).unwrap();
        });
        rx.recv_timeout(Duration::from_secs(5))
            .expect("FIFO blocked settings load");
    }
}

#[test]
fn config_and_history_resolve_only_absolute_xdg_roots_and_supplied_home() {
    let mut f = Fixture::new();
    let home = f.dir.path().join("home");
    let fallback = home.join(".config/trova");
    fs::create_dir_all(&fallback).unwrap();
    fs::write(
        fallback.join("config.toml"),
        "history = true\n[defaults]\nmin_seeders = 57",
    )
    .unwrap();
    for relative in [None, Some(""), Some("ignored/profile")] {
        for variable in ["XDG_CONFIG_HOME", "XDG_STATE_HOME"] {
            if let Some(value) = relative {
                f.env(variable, value);
            } else {
                f.env.remove(variable);
            }
        }
        let s = f.load(false);
        assert_eq!(s.defaults.min_seeders, Some(57.into()));
        assert_eq!(
            s.history_path,
            Some(home.join(".local/state/trova/history"))
        );
    }
    for (home, expected) in [
        ("", "empty"),
        ("relative/home", "absolute"),
        ("/bad\0home", "NUL byte"),
    ] {
        f.env("HOME", home);
        f.error(false, expected);
    }
    f.env("XDG_CONFIG_HOME", "/bad\0path");
    f.error(false, "XDG_CONFIG_HOME: path cannot contain a NUL byte");
    f.env.remove("XDG_CONFIG_HOME");
    f.env.remove("HOME");
    f.error(false, "XDG_CONFIG_HOME");
    let config_root = f.dir.path().join("xdg");
    let state_root = f.dir.path().join("state");
    f.write("history = true\nairdates = true");
    f.env("XDG_CONFIG_HOME", config_root.to_str().unwrap());
    f.env("XDG_STATE_HOME", state_root.to_str().unwrap());
    assert_eq!(
        f.load(false).history_path,
        Some(state_root.join("trova/history"))
    );
    assert_eq!(
        f.load(false).tvmaze_cache_path,
        Some(state_root.join("trova/tvmaze-cache.json"))
    );
    for home in ["", "relative/home", "/bad\0home"] {
        f.env("HOME", home);
        assert!(f.load(false).history_path.is_some());
        f.env.remove("XDG_STATE_HOME");
        assert!(f.load(false).history_path.is_none());
        f.env("XDG_STATE_HOME", state_root.to_str().unwrap());
    }
    f.env("HOME", home.to_str().unwrap());
    f.env("XDG_STATE_HOME", "/bad\0state");
    assert!(f.load(false).history_path.is_none());
}

#[test]
fn explicit_library_roots_override_host_and_only_explicit_missing_roots_warn() {
    let mut f = Fixture::new();
    let home = f.dir.path().join("home");
    let host_media = f.dir.path().join("host-media");
    f.host.media_dir = Some(host_media.clone());
    f.write("[library]\nmovies_dir = ' ~/films '\ntv_dir = '  '");
    #[cfg(unix)]
    f.mode(0o644);
    let settings = f.load(false);
    assert_eq!(settings.movies_dir, Some(home.join("films")));
    assert_eq!(settings.tv_dir, Some(host_media.join("TV Shows")));
    assert_eq!(settings.media_dir, Some(host_media));
    assert!(settings.movies_dir_explicit && !settings.tv_dir_explicit);
    let (_, warnings) = scan_libraries(&settings.library_roots());
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("movie library check skipped"));
    f.env(MOVIES, "  ");
    f.env(TV, "./~/env-tv");
    let settings = f.load(false);
    assert_eq!(
        (settings.movies_dir.clone(), settings.media_dir.clone()),
        (None, None)
    );
    assert_eq!(settings.tv_dir, Some(home.join("env-tv")));
    assert!(settings.movies_dir_explicit && settings.tv_dir_explicit);
    let (_, warnings) = scan_libraries(&settings.library_roots());
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("TV library check skipped"));
    f.env(TV, "");
    assert!(scan_libraries(&f.load(false).library_roots()).1.is_empty());
    f.env(TV, "~no-such-user-xyz/tv");
    f.error(false, "TROVA_TV_DIR: cannot expand home directory");
    f.env(TV, "/synthetic/invalid\0tv");
    f.error(false, "TROVA_TV_DIR: path cannot contain a NUL byte");
}

#[test]
fn unused_host_paths_are_not_validated_but_used_paths_reject_nul() {
    let mut f = Fixture::new();
    f.host = HostDefaults {
        prowlarr_xml: Some(PathBuf::from("/synthetic/bad\0.xml")),
        media_dir: Some(PathBuf::from("/synthetic/bad\0media")),
    };
    f.error(false, "media_dir: path cannot contain a NUL byte");
    f.env(MOVIES, "");
    f.env(TV, "");
    let disabled = f.load(false);
    assert!(
        disabled.movies_dir.is_none() && disabled.tv_dir.is_none() && disabled.media_dir.is_none()
    );
    f.env.remove(MOVIES);
    f.env.remove(TV);
    f.write("[library]\nmovies_dir = '/synthetic/movies'\ntv_dir = '/synthetic/tv'");
    let overridden = f.load(false);
    assert!(overridden.media_dir.is_none());
    f.env.remove("PROWLARR_API_KEY");
    f.error(
        false,
        "host Prowlarr config.xml: path cannot contain a NUL byte",
    );
    f.env("PROWLARR_CONFIG_XML", "/synthetic/bad\0.xml");
    f.error(false, "PROWLARR_CONFIG_XML: path cannot contain a NUL byte");
    f.env.remove("HOME");
    f.env("PROWLARR_CONFIG_XML", "~/file.xml");
    f.error(false, "home directory");
    f.env("PROWLARR_CONFIG_XML", "~no-such-user-xyz/file.xml");
    f.error(false, "home directory");
}

#[test]
fn standalone_tilde_and_dot_tilde_expand_in_env_and_toml() {
    let mut f = Fixture::new();
    f.env.remove("PROWLARR_API_KEY");
    let home = f.dir.path().join("home");
    fs::create_dir(&home).unwrap();
    fs::write(
        home.join("prowlarr.xml"),
        format!("<Config><ApiKey>{XML_KEY}</ApiKey></Config>"),
    )
    .unwrap();
    for prefix in ["~", "./~"] {
        f.env("PROWLARR_CONFIG_XML", &format!("{prefix}/prowlarr.xml"));
        f.env(MOVIES, &format!("{prefix}/EnvMovies"));
        f.env(TV, &format!("{prefix}/EnvTV"));
        let settings = f.load(false);
        assert_eq!(settings.api_key, XML_KEY);
        assert_eq!(settings.movies_dir, Some(home.join("EnvMovies")));
        assert_eq!(settings.tv_dir, Some(home.join("EnvTV")));
        f.env.remove(MOVIES);
        f.env.remove(TV);
        f.write(format!(
            "[library]\nmovies_dir = '{prefix}/TomlMovies'\ntv_dir = '{prefix}/TomlTV'"
        ));
        let settings = f.load(false);
        assert_eq!(settings.movies_dir, Some(home.join("TomlMovies")));
        assert_eq!(settings.tv_dir, Some(home.join("TomlTV")));
    }
}

#[test]
fn all_27_oracle_invalid_toml_cases_fail_closed_with_field_names() {
    let mut f = Fixture::new();
    f.env(MOVIES, "");
    f.env(TV, "");
    for (text, field) in [
        (r#"library = "movies""#, "library"),
        ("defaults = false", "defaults"),
        ("[library]\nmovies_dir = true", "library.movies_dir"),
        (
            "[library]\ntv_dir = '~no-such-user-xyz/tv'",
            "library.tv_dir",
        ),
        ("[library]\nmovies_dir = \"\\u0000\"", "library.movies_dir"),
        ("[library]\nmovie_dir = '/films'", "library.movie_dir"),
        ("[defaults]\nmin_seeders = -1", "defaults.min_seeders"),
        ("[defaults]\nmin_seeders = true", "defaults.min_seeders"),
        ("[defaults]\nmin_seeders = '5'", "defaults.min_seeders"),
        ("[defaults]\nmax_size = 5", "defaults.max_size"),
        ("[defaults]\nmax_size = '12watts'", "defaults.max_size"),
        ("[defaults]\nresolution = []", "defaults.resolution"),
        ("[defaults]\nresolution = ''", "defaults.resolution"),
        (
            "[defaults]\nresolution = ['1080p', '480p']",
            "defaults.resolution",
        ),
        ("[defaults]\nresolution = [1080]", "defaults.resolution"),
        ("[defaults]\nprotocol = 'ssh'", "defaults.protocol"),
        ("[defaults]\nsort = 'fastest'", "defaults.sort"),
        (
            "[defaults]\nenglish_only = 'false'",
            "defaults.english_only",
        ),
        ("[defaults]\nhide_suspect = 1", "defaults.hide_suspect"),
        (
            "[defaults]\nhide_in_library = 'true'",
            "defaults.hide_in_library",
        ),
        ("[defaults]\nseason_only = 0", "defaults.season_only"),
        ("[defaults]\ncategories = []", "defaults.categories"),
        ("[defaults]\ncategories = ''", "defaults.categories"),
        (
            "[defaults]\ncategories = [true, 'tv']",
            "defaults.categories",
        ),
        ("[defaults]\ncategories = [-1]", "defaults.categories"),
        (
            "[defaults]\ncategories = 'movies,unknown'",
            "defaults.categories",
        ),
        ("[defaults]\ncategory = 'movies'", "defaults.category"),
    ] {
        f.write(text);
        f.error(false, &format!("{field}:"));
    }
}

#[test]
fn ranking_preferences_change_search_order_without_removing_rows() {
    use trova::models::Release;
    use trova::results::{LaunchFilters, Overlays, filter_results};
    let f = Fixture::new();
    f.write(
        r#"[ranking]
        prefer_english = false
        penalize_yts = false
        resolution_order = ["1080P", "720p"]
        codec_order = ["h.264", "av1"]
        movie_min_1080p = "1GiB"
        movie_min_2160p = "10GiB"
    "#,
    );
    let defaults = f.load(false).defaults;
    let launch = LaunchFilters::resolve(&ConfigDefaults::default(), &defaults, false, false, None);
    let rows: Vec<_> = [
        ("A.2160p.HEVC", 9, 100),
        ("B.2160p.HEVC", 10, 50),
        ("C.1080p.HEVC", 3, 50),
        ("D.1080p.H264", 3, 60),
        ("E.1080p.H264.FRENCH-YIFY", 1, 70),
        ("F.720p.HEVC", 1, 50),
        ("G.1080p.AV1", 3, 40),
    ]
    .into_iter()
    .map(|(title, gib, seeders)| {
        Release::from_payload(&serde_json::json!({
            "title": title, "guid": title, "indexer": "Fixture", "indexerId": 1,
            "protocol": "torrent", "seeders": seeders, "size": gib * (1u64 << 30)
        }))
        .unwrap()
    })
    .collect();
    let result = filter_results(&rows, &launch.filters, Overlays::default());
    assert_eq!(result.kept, [4, 3, 6, 2, 5, 1, 0]);
}

#[test]
fn invalid_ranking_settings_are_rejected() {
    let f = Fixture::new();
    for (key, value) in [
        ("codec_order", "['HEVC', 'hevc']"),
        ("codec_order", "['unknown']"),
        ("resolution_order", "[]"),
        ("resolution_order", "['1080p', 720]"),
        ("prefer_english", "'false'"),
        ("movie_min_2160p", "'invalid'"),
        ("movie_min_1080p", "2"),
        ("typo", "true"),
    ] {
        f.write(format!("[ranking]\n{key} = {value}"));
        f.error(false, &format!("ranking.{key}:"));
    }
}

#[test]
fn negative_category_integer_reports_a_value_error() {
    let f = Fixture::new();
    f.write("[defaults]\ncategories = [-1]");
    f.error(false, "defaults.categories: category ID cannot be negative");
}

#[test]
fn both_toml_default_list_forms_expose_typed_values() {
    let f = Fixture::new();
    for (res, cats) in [
        ("['1080p', ' sd ']", "['tv', 2000, 'movies']"),
        ("'1080p, sd'", "'TV,2000,movies'"),
    ] {
        f.write(format!("[defaults]\nmin_seeders = 0\nmax_size = '700M'\nresolution = {res}\nprotocol = ' Usenet '\nsort = 'TITLE'\nenglish_only = true\nhide_suspect = false\nhide_in_library = false\nseason_only = false\ncategories = {cats}\n"));
        assert_eq!(
            f.load(false).defaults,
            ConfigDefaults {
                min_seeders: Some(0.into()),
                max_size_bytes: Some((700u64 * 1024 * 1024).into()),
                resolution: Some(["1080p".into(), "SD".into()].into()),
                protocol_filter: Some(ProtocolFilter::Usenet),
                sort_order: Some(SortOrder::Title),
                english_only: Some(true),
                hide_suspect: Some(false),
                hide_in_library: Some(false),
                season_only: Some(false),
                categories: Some(vec![5000.into(), 2000.into()]),
                ..ConfigDefaults::default()
            }
        );
    }
}

#[test]
fn toml_integer_defaults_keep_exact_decimal_and_radix_values() {
    let f = Fixture::new();
    f.write("[defaults]\nmin_seeders = +340_282366920938463463374607431768211457\ncategories = ['tv', 0x1_0000_0000_0000_0000_0000_0000_0000_0001, '340282366920938463463374607431768211457', 18446744073709551616]\nmax_size = '18446744073709551615.5B'");
    let defaults = f.load(false).defaults;
    assert_eq!(
        defaults.min_seeders.unwrap().to_string(),
        "340282366920938463463374607431768211457"
    );
    assert_eq!(
        defaults.max_size_bytes.unwrap().to_string(),
        "18446744073709551616"
    );
    assert_eq!(
        defaults
            .categories
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        [
            "5000",
            "340282366920938463463374607431768211457",
            "18446744073709551616"
        ]
    );
    f.write(format!("[defaults]\nmin_seeders = {}", "9".repeat(4301)));
    f.error(false, "defaults.min_seeders:");
}

#[test]
fn history_and_airdates_toggles_and_top_level_schema_are_strict() {
    let mut f = Fixture::new();
    let history = f.dir.path().join("home/.local/state/trova/history");
    fs::create_dir_all(history.parent().unwrap()).unwrap();
    fs::write(&history, "untouched").unwrap();
    f.write("airdates = true");
    let settings = f.load(false);
    assert!(!settings.history && settings.history_path.is_none());
    assert_eq!(
        settings.tvmaze_url.unwrap().as_str(),
        "https://api.tvmaze.com/"
    );
    assert!(settings.tvmaze_cache_path.is_some());
    f.write("history = true");
    let settings = f.load(false);
    assert!(settings.history);
    assert_eq!(settings.history_path.as_deref(), Some(history.as_path()));
    assert!(settings.tvmaze_url.is_none() && settings.tvmaze_cache_path.is_none());
    f.write("history = false\nairdates = false");
    f.env(TVMAZE, "not a URL");
    let settings = f.load(false);
    assert!(!settings.history);
    assert!(
        settings.history_path.is_none()
            && settings.tvmaze_url.is_none()
            && settings.tvmaze_cache_path.is_none()
    );
    assert_eq!(fs::read_to_string(history).unwrap(), "untouched");
    for (text, field) in [
        ("history = 'false'", "history"),
        ("history = 0", "history"),
        ("airdates = 1", "airdates"),
        ("airdates = 'true'", "airdates"),
        ("remote_url = 1", "remote_url"),
        ("remote_urll = 'https://test.invalid'", "remote_urll"),
    ] {
        f.write(text);
        f.error(false, &format!("{field}:"));
    }
}

#[test]
fn remote_flag_requires_https_in_toml_and_conflicts_with_any_env_url() {
    let mut f = Fixture::new();
    f.error(true, "--remote needs remote_url");
    f.write("remote_url = '  '");
    f.error(true, "--remote needs remote_url");
    f.write("remote_url = ' https://prowlarr.example.invalid:8443/proxy/// '");
    assert_eq!(f.load(false).base_url.as_str(), "http://127.0.0.1:9696/");
    assert_eq!(
        f.load(true).base_url.as_str(),
        "https://prowlarr.example.invalid:8443/proxy/"
    );
    f.env("PROWLARR_URL", "");
    f.error(true, "--remote and PROWLARR_URL are both set");
    f.env.remove("PROWLARR_URL");
    f.env("PROWLARR_ALLOW_INSECURE_HTTP", "1");
    f.write("remote_url = 'http://127.0.0.1:9696'");
    f.error(true, "remote_url must use https");
    f.write(format!(
        "remote_url = 'https://{SECRET}:synthetic@localhost'"
    ));
    f.error(true, "remote_url must not contain embedded credentials");
}

#[test]
fn environment_url_requires_separate_non_loopback_and_plaintext_consents() {
    let mut f = Fixture::new();
    for url in [
        "http://127.9.8.7:9696",
        "http://LOCALHOST:9696",
        "http://[::1]:9696",
        "http://[0:0:0:0:0:0:0:1]:9696",
        "http://[::ffff:127.0.0.1]:9696",
        "http://[::ffff:7f09:807]:9696",
    ] {
        f.env("PROWLARR_URL", url);
        assert_eq!(f.load(false).base_url.port(), Some(9696));
    }
    for url in [
        "https://test.invalid",
        "http://0.0.0.0",
        "http://[::ffff:192.0.2.10]",
        "http://[::127.0.0.1]",
        "http://localhost.",
    ] {
        f.env("PROWLARR_URL", url);
        f.error(false, "PROWLARR_ALLOW_REMOTE=1");
    }
    f.env("PROWLARR_URL", "http://192.0.2.10:9696/base/");
    f.env("PROWLARR_ALLOW_INSECURE_HTTP", "1");
    f.error(false, "PROWLARR_ALLOW_REMOTE=1");
    f.env.remove("PROWLARR_ALLOW_INSECURE_HTTP");
    f.env("PROWLARR_ALLOW_REMOTE", "1");
    f.error(false, "PROWLARR_ALLOW_INSECURE_HTTP=1");
    for v in ["1", "true", " YES ", "On"] {
        f.env("PROWLARR_ALLOW_REMOTE", v);
        f.env("PROWLARR_ALLOW_INSECURE_HTTP", v);
        assert_eq!(
            f.load(false).base_url.as_str(),
            "http://192.0.2.10:9696/base/"
        );
    }
    for v in ["0", "false", " NO ", "Off", ""] {
        f.env("PROWLARR_ALLOW_INSECURE_HTTP", v);
        f.error(false, "PROWLARR_ALLOW_INSECURE_HTTP=1");
    }
    f.env("PROWLARR_URL", "https://test.invalid");
    assert_eq!(f.load(false).base_url.as_str(), "https://test.invalid/");
    f.env("PROWLARR_URL", "http://127.0.0.1");
    for name in ["PROWLARR_ALLOW_REMOTE", "PROWLARR_ALLOW_INSECURE_HTTP"] {
        f.env(name, SECRET);
        f.error(false, &format!("{name} must be one of"));
        f.env.remove(name);
    }
    f.env("PROWLARR_APP_URL", SECRET);
    f.error(false, "PROWLARR_APP_URL should be PROWLARR_URL");
}

#[test]
fn both_services_reject_unsafe_url_forms_without_echoing_input() {
    let mut f = Fixture::new();
    f.env("PROWLARR_ALLOW_REMOTE", "1");
    f.env("PROWLARR_ALLOW_INSECURE_HTTP", "1");
    let bad = [
        "".into(),
        " ".into(),
        "http://".into(),
        "http://:9696".into(),
        "http:///hidden.invalid/".into(),
        "http:/test.invalid".into(),
        "ftp://localhost".into(),
        "https://@localhost/".into(),
        "https://localhost:/".into(),
        "https://localhost:65536/".into(),
        "https://localhost:abc/".into(),
        "https://localhost/a b".into(),
        "https://local\nhost".into(),
        "https://localhost/a\tb".into(),
        "https://localhost/a\r\nb".into(),
        "https://localhost/a\x01b".into(),
        "https://localhost/a\u{85}b".into(),
        "https://localhost/a\0b".into(),
        "https://localhost/a/../b".into(),
        "https://localhost/a/%2e%2E/b".into(),
        "https://localhost\\@test.invalid".into(),
        "https://%6cocalhost".into(),
        "http://127.1".into(),
        "http://0177.0.0.1".into(),
        "http://2130706433".into(),
        "http://0x7f000001".into(),
        "http://127.0.0.1.".into(),
        "http://ｌｏｃａｌｈｏｓｔ".into(),
        "http://☃/".into(),
        "http://xn--n3h/".into(),
        "http://xn--/".into(),
        "http://localhost..".into(),
        "https://[::1".into(),
        format!("https://{SECRET}@test.invalid"),
        format!("http://localhost/path?api_key={SECRET}"),
        format!("http://localhost/path#{SECRET}"),
        format!("http://localhost:{SECRET}"),
    ];
    for url in bad {
        f.env("PROWLARR_URL", &url);
        f.error(false, "PROWLARR_URL");
        let err = tvmaze_base_url(&url).unwrap_err();
        assert!(err.to_string().contains(TVMAZE));
        assert!(!err.to_string().contains(SECRET));
    }
}

#[test]
fn service_hosts_and_outer_whitespace_preserve_normal_consent() {
    let mut f = Fixture::new();
    f.write("remote_url = \"\\t\\r\\n \"");
    f.error(true, "--remote needs remote_url");
    f.write("remote_url = \"\\t https://prowlarr_app/v1 \\r\\n\"");
    assert_eq!(f.load(true).base_url.as_str(), "https://prowlarr_app/v1/");
    f.write("remote_url = \"https://prowlarr_app/v\\n1\"");
    f.error(true, "remote_url is invalid");
    f.env("PROWLARR_URL", "\t https://prowlarr_app/v1 \r\n");
    f.error(false, "PROWLARR_ALLOW_REMOTE=1");
    f.env("PROWLARR_ALLOW_REMOTE", "1");
    assert_eq!(f.load(false).base_url.as_str(), "https://prowlarr_app/v1/");
    f.env("PROWLARR_URL", "\t http://prowlarr_app/v1 \r\n");
    f.error(false, "PROWLARR_ALLOW_INSECURE_HTTP=1");
    f.env("PROWLARR_ALLOW_INSECURE_HTTP", "1");
    assert_eq!(f.load(false).base_url.as_str(), "http://prowlarr_app/v1/");
    f.write("airdates = true");
    f.env(TVMAZE, "\r\n http://tvmaze_fixture/v1\t");
    assert_eq!(
        f.load(false).tvmaze_url.unwrap().as_str(),
        "http://tvmaze_fixture/v1/"
    );
}

#[test]
fn valid_url_normalization_preserves_proxy_prefix_and_encoded_path() {
    let mut f = Fixture::new();
    f.env("PROWLARR_URL", " HTTP://127.0.0.1:9/prefix%20path/// ");
    f.write("airdates = true");
    f.env(TVMAZE, "http://127.0.0.1:9");
    let settings = f.load(false);
    assert_eq!(
        settings.base_url.as_str(),
        "http://127.0.0.1:9/prefix%20path/"
    );
    assert_eq!(
        settings.base_url.join("api/v1/search").unwrap().as_str(),
        "http://127.0.0.1:9/prefix%20path/api/v1/search"
    );
    assert_eq!(settings.tvmaze_url.unwrap().as_str(), "http://127.0.0.1:9/");
    f.env(TVMAZE, "https://bücher.example.invalid/v1");
    assert_eq!(
        f.load(false).tvmaze_url.unwrap().as_str(),
        "https://xn--bcher-kva.example.invalid/v1/"
    );
    f.env(TVMAZE, "http://☃/");
    f.error(false, TVMAZE);
}

// A subprocess exercises the default entrypoint without observing the developer's environment.
#[test]
fn default_loader_reads_only_synthetic_relevant_process_environment() {
    let f = Fixture::new();
    f.write("history = false\n[defaults]\nmin_seeders = 13");
    let binary = std::env::current_exe().unwrap();
    let output = Command::new(binary)
        .env_clear()
        .envs(&f.env)
        .env("CONFIG_TEST_SUBPROCESS", "1")
        .env("XDG_STATE_HOME", "/synthetic/unused-state")
        .args(["--exact", "process_environment_fixture"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "subprocess failed: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn process_environment_fixture() {
    if std::env::var_os("CONFIG_TEST_SUBPROCESS").as_deref() != Some("1".as_ref()) {
        return;
    }
    let home = std::env::var_os("HOME").unwrap();
    let xdg = std::env::var_os("XDG_CONFIG_HOME").unwrap();
    // Refuse to invoke the process loader unless HOME and XDG are on the same synthetic root.
    let (home, xdg) = (PathBuf::from(home), PathBuf::from(xdg));
    assert_eq!(home.file_name().unwrap(), "home");
    assert_eq!(xdg.file_name().unwrap(), "xdg");
    assert_eq!(home.parent(), xdg.parent());
    assert!(
        xdg.parent()
            .unwrap()
            .file_name()
            .unwrap()
            .as_encoded_bytes()
            .starts_with(b".tmp")
    );
    let path = trova::config::default_config_path().unwrap();
    assert_eq!(path, xdg.join("trova/config.toml"));
    let settings = trova::config::load_settings(false, &HostDefaults::default()).unwrap();
    assert_eq!(settings.api_key, ENV_KEY);
    assert_eq!(settings.defaults.min_seeders, Some(13.into()));
    assert!(!settings.history);
}

#[cfg(unix)]
#[test]
fn process_loader_accepts_native_paths_and_skips_inactive_text_and_home() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let f = Fixture::new();
    let root = f.dir.path().canonicalize().unwrap();
    let (xdg, xml) = native_fixture_files(&root);
    let config = xdg.join("trova");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("config.toml"),
        "history = true\nairdates = false",
    )
    .unwrap();
    fs::write(&xml, format!("<Config><ApiKey>{XML_KEY}</ApiKey></Config>")).unwrap();
    for has_home in [false, true] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .env_clear()
            .current_dir(&root)
            .env("CONFIG_TEST_NATIVE_PATHS", "1")
            .env("XDG_CONFIG_HOME", &xdg)
            .env(
                "XDG_STATE_HOME",
                root.join(OsStr::from_bytes(b"state-\xfe")),
            )
            .env("PROWLARR_CONFIG_XML", &xml)
            .env(TVMAZE, OsStr::from_bytes(b"\xff"))
            .args(["--exact", "native_path_process_fixture"]);
        if has_home {
            child
                .env("HOME", root.join(OsStr::from_bytes(b"home-\xff")))
                .env(MOVIES, OsStr::from_bytes(b" \t~/movies-\xfe\t "));
        }
        let output = child.output().unwrap();
        assert!(
            output.status.success(),
            "native-path subprocess failed: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}

#[cfg(unix)]
#[test]
fn native_path_process_fixture() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    if std::env::var_os("CONFIG_TEST_NATIVE_PATHS").as_deref() != Some(OsStr::new("1")) {
        return;
    }
    let root = std::env::current_dir().unwrap();
    assert!(root.file_name().unwrap().as_bytes().starts_with(b".tmp"));
    let (xdg, xml) = native_fixture_files(&root);
    let state = root.join(OsStr::from_bytes(b"state-\xfe"));
    let home = root.join(OsStr::from_bytes(b"home-\xff"));
    assert_eq!(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        Some(xdg.as_os_str())
    );
    assert_eq!(
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        Some(state.as_os_str())
    );
    assert_eq!(
        std::env::var_os("PROWLARR_CONFIG_XML").map(PathBuf::from),
        Some(xml)
    );
    assert_eq!(std::env::var_os("PROWLARR_API_KEY"), None);
    let expected_movies = std::env::var_os("HOME").map(|raw_home| {
        assert_eq!(raw_home, home.as_os_str());
        assert_eq!(
            std::env::var_os(MOVIES).as_deref(),
            Some(OsStr::from_bytes(b" \t~/movies-\xfe\t "))
        );
        home.join(OsStr::from_bytes(b"movies-\xfe"))
    });
    assert_eq!(
        trova::config::default_config_path().unwrap(),
        xdg.join("trova/config.toml")
    );
    let settings = trova::config::load_settings(false, &HostDefaults::default()).unwrap();
    assert_eq!(settings.api_key, XML_KEY);
    assert_eq!(settings.movies_dir, expected_movies);
    assert_eq!(settings.history_path, Some(state.join("trova/history")));
    assert!(settings.tvmaze_url.is_none());
}

#[cfg(unix)]
fn native_fixture_files(root: &std::path::Path) -> (PathBuf, PathBuf) {
    // APFS may reject non-UTF-8 names on disk. HOME, library, and state paths
    // need not exist, so the fixture still exercises those on macOS.
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    if cfg!(target_os = "linux") {
        (
            root.join(OsStr::from_bytes(b"xdg-\xfe")),
            root.join(OsStr::from_bytes(b"test-\xff.xml")),
        )
    } else {
        (root.join("xdg"), root.join("test.xml"))
    }
}

#[cfg(unix)]
#[test]
fn init_config_creates_private_starter_toml_without_overwriting() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir().unwrap();
    let xdg = dir.path().join("xdg");
    let mut env = HashMap::from([
        ("HOME".into(), dir.path().to_string_lossy().into_owned()),
        ("XDG_CONFIG_HOME".into(), xdg.to_string_lossy().into_owned()),
    ]);
    let created = init_config_file_with_env(&env).unwrap();
    assert_eq!(created, xdg.join("trova/config.toml"));
    let mode = fs::metadata(&created).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    let contents = fs::read_to_string(&created).unwrap();
    assert!(contents.contains("history = false"));
    assert!(contents.contains("airdates = false"));
    assert!(contents.contains("# api_key ="));
    assert!(contents.contains("prowlarr.example.invalid"));
    assert!(contents.contains("# hide_in_library = true"));
    assert!(contents.contains("# season_only = true"));
    assert!(contents.contains("keeps [ranking].prefer_english active for searches"));
    assert!(contents.contains("# sort = \"seeders\""));
    assert!(!contents.contains(ENV_KEY));

    // Starter TOML loads cleanly when credentials come from env.
    env.insert("PROWLARR_API_KEY".into(), ENV_KEY.into());
    let loaded = load_settings_with_env(false, &HostDefaults::default(), &env).unwrap();
    assert_eq!(loaded.api_key, ENV_KEY);
    assert!(!loaded.history && loaded.history_path.is_none());
    assert!(loaded.tvmaze_url.is_none() && loaded.tvmaze_cache_path.is_none());

    // Second call refuses to overwrite and preserves existing file contents.
    fs::write(&created, "history = false\n").unwrap();
    let err = init_config_file_with_env(&env).unwrap_err().to_string();
    assert!(err.contains("already exists"), "{err}");
    assert_eq!(fs::read_to_string(&created).unwrap(), "history = false\n");
}

#[cfg(not(unix))]
#[test]
fn init_config_refuses_on_non_unix_without_creating_files() {
    let dir = tempdir().unwrap();
    let xdg = dir.path().join("xdg");
    let env = HashMap::from([
        ("HOME".into(), dir.path().to_string_lossy().into_owned()),
        ("XDG_CONFIG_HOME".into(), xdg.to_string_lossy().into_owned()),
    ]);
    let err = init_config_file_with_env(&env).unwrap_err().to_string();
    assert!(err.contains("PROWLARR_API_KEY"), "{err}");
    assert!(!xdg.exists());
}
