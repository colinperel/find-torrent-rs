//! Command-line syntax and displayed-row selection.

use std::collections::{BTreeSet, HashSet};
use std::ffi::OsString;

use clap::{
    Arg, ArgAction, ArgGroup, Args, ColorChoice, Command, FromArgMatches,
    builder::{PossibleValuesParser, TypedValueParser},
    error::ErrorKind,
};

use crate::config::default_config_path;
use crate::formatting::printable;
use crate::models::{
    ConfigDefaults, DEFAULT_SEARCH_LIMIT, Magnitude, ProtocolFilter, SortOrder, category_ids,
    nonnegative_int, parse_resolution, positive_int, size_to_bytes, split_nonempty_csv,
};
use crate::python::{python_int_text, python_repr, python_strip};
use crate::results::LaunchFilters;
use crate::titles::KindFilter;

// Treat a comma-separated category list as one clap value.
type CategoryIds = Vec<Magnitude>;

#[derive(Args, Debug, Clone)]
pub struct Arguments {
    #[arg(skip)]
    pub query: String,

    /// List recent releases instead of searching; takes no query and requires --categories.
    #[arg(short, long)]
    pub browse: bool,

    /// Maximum results to request from each indexer, independent of the displayed row cap.
    #[arg(long, default_value_t = Magnitude::from(DEFAULT_SEARCH_LIMIT), value_parser = positive_int, allow_negative_numbers = true)]
    pub limit: Magnitude,

    /// Maximum filtered results to display (default: 20 in CLI, or all filtered groups up to 500 in --tui).
    #[arg(short = 'n', long, value_parser = positive_int, allow_negative_numbers = true)]
    pub show: Option<Magnitude>,

    /// Exclude torrents below this seeder count (default: 5); unknown counts are exempt.
    #[arg(short = 's', long, value_parser = nonnegative_int, allow_negative_numbers = true)]
    pub min_seeders: Option<Magnitude>,

    /// Exclude releases larger than this size or of unknown size. Bare numbers mean GiB;
    /// B/K/M/G/T and KiB/MiB/GiB/TiB suffixes use binary units (e.g. 700M or 4.5GiB).
    #[arg(short = 'S', long = "max-size", value_name = "SIZE", value_parser = size_to_bytes, allow_negative_numbers = true)]
    pub max_size_bytes: Option<Magnitude>,

    /// Restrict the search to Prowlarr indexer names containing this text.
    #[arg(short, long, allow_negative_numbers = true)]
    pub indexer: Option<String>,

    /// Restrict results to torrent (default), usenet, or any protocol.
    #[arg(short = 'p', long = "protocol", value_name = "PROTOCOL")]
    pub protocol_filter: Option<ProtocolFilter>,

    /// Sort by quality, seeders, newest, oldest, largest, smallest, title, indexer,
    /// or prowlarr. Defaults to quality for a torrent search, seeders for a torrent
    /// or any-protocol browse, and newest otherwise.
    #[arg(long = "sort", value_name = "ORDER")]
    pub sort_order: Option<SortOrder>,

    /// Comma-separated Torznab category names or IDs, e.g. movies,tv or 2000,5000.
    #[arg(short, long, value_name = "LIST", value_parser = category_ids)]
    pub categories: Option<CategoryIds>,

    /// Grab displayed results, e.g. 1, 1-3,7, or all.
    #[arg(
        id = "grab",
        short = 'g',
        long = "grab",
        value_name = "SPEC",
        allow_negative_numbers = true
    )]
    pub grab_spec: Option<String>,

    /// Grab the first grabbable displayed result; use --max-size to cap unattended grabs.
    #[arg(short = 't', long)]
    pub grab_top: bool,

    /// Display results without an interactive selection prompt.
    #[arg(long)]
    pub list_only: bool,

    /// Keep only these resolutions: 2160p,1080p,720p,SD (comma-separated).
    #[arg(long, value_name = "LIST", value_parser = parse_resolution)]
    pub resolution: Option<BTreeSet<String>>,

    /// Show all releases, season packs, or episodes (default: all).
    #[arg(long, value_parser = kind_parser())]
    pub kind: Option<KindFilter>,

    /// Hide releases tagged with only non-English audio (unknown audio stays).
    #[arg(long, conflicts_with = "all_languages")]
    english_only: bool,

    /// Include all audio languages even if english_only is set.
    #[arg(long)]
    all_languages: bool,

    /// Show and allow grabbing suspect releases (archives such as .iso, or unaired episodes),
    /// which are hidden by default. JSON always includes them with a suspect reason.
    #[arg(long, conflicts_with = "hide_suspect")]
    include_suspect: bool,

    /// Hide suspect releases even if disabled in config (except in JSON).
    #[arg(long)]
    hide_suspect: bool,

    /// Skip confirmation for an explicit --grab or --grab-top action.
    #[arg(short = 'y', long = "yes")]
    pub assume_yes: bool,

    /// With --yes and --grab or --grab-top, accept incomplete search results
    /// after indexer failures, skipped rows, or a failed TVmaze air-date check.
    #[arg(long)]
    pub allow_incomplete: bool,

    /// Emit credential-safe JSON instead of a table.
    #[arg(short = 'j', long = "json")]
    pub json_output: bool,

    /// Disable terminal colors while retaining the formatted layout.
    #[arg(long)]
    pub no_color: bool,

    #[arg(short, long)]
    pub remote: bool,

    /// Open the keyboard UI. Search terms are optional; needs an interactive terminal.
    #[arg(long)]
    pub tui: bool,

    /// Create a private starter config.toml and print setup instructions.
    #[arg(long)]
    pub init_config: bool,

    /// Check configuration, Prowlarr connectivity, library roots, and terminal status.
    #[arg(long)]
    pub doctor: bool,
}

impl Arguments {
    pub fn wants_grab(&self) -> bool {
        self.grab_spec.is_some() || self.grab_top
    }

    pub fn resolve_filters(&self, config: &ConfigDefaults) -> LaunchFilters {
        LaunchFilters::resolve(
            &ConfigDefaults {
                min_seeders: self.min_seeders.clone(),
                max_size_bytes: self.max_size_bytes.clone(),
                resolution: self.resolution.clone(),
                protocol_filter: self.protocol_filter,
                sort_order: self.sort_order,
                english_only: (self.english_only || self.all_languages)
                    .then_some(self.english_only),
                hide_suspect: (self.hide_suspect || self.include_suspect)
                    .then_some(self.hide_suspect),
                categories: self.categories.clone(),
                ..ConfigDefaults::default()
            },
            config,
            self.browse,
            self.tui,
            self.kind,
        )
    }
}

fn kind_parser() -> impl TypedValueParser<Value = KindFilter> {
    const CHOICES: [(&str, KindFilter); 3] = [
        ("all", KindFilter::All),
        ("packs", KindFilter::Packs),
        ("episodes", KindFilter::Episodes),
    ];
    PossibleValuesParser::new(CHOICES.map(|(name, _)| name)).try_map(|value| {
        CHOICES
            .into_iter()
            .find_map(|(name, kind)| (name == value).then_some(kind))
            .ok_or("unknown release kind")
    })
}

const HELP_EPILOG: &str = "First run:
  trova --init-config    Create a private config, then edit it to add your API key
  trova --doctor         Check the connection without searching or grabbing

Examples:
  trova big buck bunny --list-only
  trova --tui
  trova ubuntu server --include-suspect --list-only
  trova big buck bunny --grab 1
  trova arch linux --categories apps --json | jq
  trova --browse -c movies
  trova --browse -c tv -s 50 --list-only

Exit codes:
  0  success (results shown, or every requested grab succeeded)
  1  no results, operational error, or a requested grab cancelled or failed
  2  usage or configuration error
  130  interrupted (Ctrl-C)
  141  broken output pipe during a requested grab";

fn command() -> Command {
    let config_path = default_config_path().map_or_else(
        |_| "~/.config/trova/config.toml".to_owned(),
        |path| {
            path.to_string_lossy()
                .chars()
                .map(|c| if printable(c) { c } else { ' ' })
                .collect()
        },
    );
    Arguments::augment_args(
        Command::new(env!("CARGO_PKG_NAME"))
            .bin_name(env!("CARGO_PKG_NAME"))
            .version(env!("CARGO_PKG_VERSION"))
            .disable_version_flag(true)
            .color(ColorChoice::Never)
            .args_override_self(true)
            .about(
                "Search Prowlarr, display ranked releases, and optionally send selected results \
                 to its configured Download Client.",
            )
            .arg(
                Arg::new("version")
                    .long("version")
                    .action(ArgAction::Version)
                    .help("Print version"),
            )
            .arg(
                Arg::new("query")
                    .value_name("QUERY")
                    .allow_negative_numbers(true)
                    .num_args(0..)
                    .help("Search terms; quotes are optional, e.g. big buck bunny"),
            )
            .after_help(HELP_EPILOG),
    )
    .group(ArgGroup::new("selection-action").args(["grab", "grab_top", "list_only"]))
    .mut_arg("remote", |arg| {
        arg.help(format!(
            "Target the remote_url from {config_path} instead of loopback (HTTPS required); \
             put api_key in that same file when no Prowlarr config.xml is available"
        ))
    })
}

/// argparse recognizes a numeric *prefix* (including Unicode decimal digits),
/// not just a complete ASCII negative number. It also treats an otherwise
/// unknown option containing a literal space as a word. Protect those words
/// before clap interprets the dash, without allowing arbitrary unknown flags.
fn cli_words(command: &Command, args: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    let mut args = args.into_iter();
    let mut words: Vec<_> = args.next().into_iter().collect();
    while let Some(arg) = args.next() {
        if arg == "--" {
            words.push(arg);
            // An empty final positional run still matters for the contiguous
            // query check (e.g. `q --no-color --` versus `--no-color q --`).
            let before = words.len();
            words.extend(args);
            if before == words.len() {
                words.push(OsString::new());
            }
            break;
        }
        let literal = arg
            .to_str()
            .and_then(|s| s.strip_prefix('-'))
            .is_some_and(|tail| {
                let numeric = tail
                    .strip_prefix('.')
                    .unwrap_or(tail)
                    .chars()
                    .next()
                    .and_then(crate::titles::decimal_digit)
                    .is_some();
                let spaced = tail.contains(' ')
                    && !command.get_arguments().any(|a| {
                        if let Some(long) = tail.strip_prefix('-') {
                            a.get_long() == Some(long.split('=').next().unwrap_or(long))
                        } else {
                            a.get_short().is_some_and(|short| tail.starts_with(short))
                        }
                    });
                numeric || spaced
            });
        if literal {
            // The parser trims query and filter words; a protective leading
            // space prevents clap from consuming this word as an option.
            let mut value = OsString::from(" ");
            value.push(arg);
            words.push(value);
        } else {
            words.push(arg);
        }
    }
    words
}

/// Project only the known actions before the first help/version action. Unlike
/// clap, argparse defers unknown words until ordinary parsing finishes, checks
/// a whole bundle's arity before running its actions, and checks conflicts as
/// actions run. Let clap validate the projected prefix without the exit flag.
fn early_exit_prefix(command: &Command, words: &[OsString]) -> Option<(Vec<OsString>, OsString)> {
    let mut input = words.iter();
    let mut prefix = vec![input.next()?.clone()];
    let mut input = input.peekable();
    let mut arity_error_end = None;
    while let Some(word) = input.next() {
        if word == "--" {
            break;
        }
        let text = word.to_string_lossy();
        let Some(mut tail) = text.strip_prefix('-') else {
            continue;
        };
        let is_long = tail.starts_with('-');
        if is_long {
            tail = &tail[1..];
        }
        let start = prefix.len();
        let mut exit = None;
        while let Some(short) = tail.chars().next() {
            let (arg, attached, spelling) = if is_long {
                let (name, value) = tail
                    .split_once('=')
                    .map_or((tail, None), |(name, value)| (name, Some(value)));
                (
                    command.get_arguments().find(|a| a.get_long() == Some(name)),
                    value,
                    word.clone(),
                )
            } else {
                tail = &tail[short.len_utf8()..];
                (
                    command
                        .get_arguments()
                        .find(|a| a.get_short() == Some(short)),
                    (!tail.is_empty()).then_some(tail),
                    OsString::from(format!("-{short}")),
                )
            };
            // Unknown short tails end the bundle but don't discard the known
            // actions already found (e.g. an exit before the unknown short).
            let Some(arg) = arg else { break };
            let action = arg.get_action();
            if exit.is_none() && matches!(action, ArgAction::Help | ArgAction::Version) {
                exit = Some(spelling.clone());
            }
            // Check a separate value *before* removing unknowns or later
            // actions; neither an option nor the separator can supply one.
            let takes_value = action.takes_values();
            let separate = (takes_value && attached.is_none())
                .then(|| input.next_if(|s| *s == "-" || !s.as_encoded_bytes().starts_with(b"-")))
                .flatten();
            let unexpected =
                attached.filter(|s| !takes_value && (is_long || s.starts_with(['=', '-'])));
            if unexpected.is_some() || (takes_value && attached.is_none() && separate.is_none()) {
                prefix.truncate(start);
                // Use the long spelling for an unwanted attached value: clap
                // checks it before acting on the switch, even for help.
                prefix.push(match (is_long, unexpected, arg.get_long()) {
                    (false, Some(value), Some(long)) => {
                        format!("--{long}={}", value.strip_prefix('=').unwrap_or(value)).into()
                    }
                    _ => spelling,
                });
                arity_error_end.get_or_insert(prefix.len());
                break;
            }
            if takes_value {
                if exit.is_none() {
                    // Keep the original spelling and bytes of attached values.
                    prefix.truncate(start);
                    prefix.push(word.clone());
                    prefix.extend(separate.cloned());
                }
                break;
            }
            if exit.is_none() {
                prefix.push(spelling);
            }
            if is_long {
                break;
            }
        }
        if let Some(exit) = exit {
            if let Some(end) = arity_error_end {
                prefix.truncate(end);
            }
            return Some((prefix, exit));
        }
    }
    None
}

/// Parse full argv, including the program name. Help and version are returned
/// as clap errors with exit code 0 and stdout as their destination.
pub fn parse_args<I, T>(args: I) -> Result<Arguments, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let mut command = command();
    command.build();
    let words = cli_words(&command, args.into_iter().map(Into::into));
    let mut matches = if let Some((prefix, exit)) = early_exit_prefix(&command, &words) {
        command.try_get_matches_from_mut(prefix)?;
        command.try_get_matches_from_mut([words[0].clone(), exit])
    } else {
        command.try_get_matches_from_mut(words)
    }?;
    // argparse consumes one contiguous run of positional search terms. Don't
    // silently search for a different title after an intervening option.
    if let Some(indices) = matches.indices_of("query") {
        let mut previous = None;
        for i in indices {
            if previous.is_some_and(|last| last + 1 != i) {
                return Err(command.error(
                    ErrorKind::UnknownArgument,
                    "unexpected query terms after an option; keep search terms together",
                ));
            }
            previous = Some(i);
        }
    }
    let limit_explicit =
        matches.value_source("limit") == Some(clap::parser::ValueSource::CommandLine);
    let mut args = Arguments::from_arg_matches_mut(&mut matches)?;
    args.query = matches
        .remove_many::<String>("query")
        .into_iter()
        .flatten()
        .map(|word| python_strip(&word).to_owned())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    args.grab_spec = args.grab_spec.map(|s| python_strip(&s).to_owned());
    args.indexer = args
        .indexer
        .map(|indexer| python_strip(&indexer).to_owned());

    let wants_grab = args.wants_grab();
    let has_search_or_filter_flags = args.browse
        || args.tui
        || wants_grab
        || args.list_only
        || args.assume_yes
        || args.allow_incomplete
        || args.json_output
        || args.indexer.is_some()
        || args.categories.is_some()
        || args.show.is_some()
        || args.min_seeders.is_some()
        || args.max_size_bytes.is_some()
        || args.protocol_filter.is_some()
        || args.sort_order.is_some()
        || args.resolution.is_some()
        || args.kind.is_some()
        || args.english_only
        || args.all_languages
        || args.include_suspect
        || args.hide_suspect
        || limit_explicit;
    let usage_error = if args.init_config && args.doctor {
        "--init-config cannot be combined with --doctor"
    } else if args.init_config && !args.query.is_empty() {
        "--init-config takes no query terms"
    } else if args.init_config && (args.remote || has_search_or_filter_flags) {
        "--init-config cannot be combined with search, grab, --tui, --json, or --remote options"
    } else if args.doctor && !args.query.is_empty() {
        "--doctor takes no query terms"
    } else if args.doctor && has_search_or_filter_flags {
        "--doctor cannot be combined with search, grab, --tui, or --json options"
    } else if args.browse && !args.query.is_empty() {
        "--browse lists recent releases and takes no query terms; drop the terms, or drop --browse to search for them"
    } else if args.browse && args.categories.is_none() {
        "--browse requires --categories, for example -c movies"
    } else if !args.browse
        && !args.tui
        && !args.init_config
        && !args.doctor
        && args.query.is_empty()
    {
        "query must not be empty. Try `trova --tui` or `trova big buck bunny --list-only`.\n\
         First run? Use `trova --init-config` to get started."
    } else if args.indexer.as_deref() == Some("") {
        "--indexer must not be empty"
    } else if args.tui && (wants_grab || args.list_only || args.assume_yes || args.json_output) {
        "--tui selects and confirms interactively, so it cannot be combined with --grab, --grab-top, --list-only, --yes or --json"
    } else if args.json_output && wants_grab {
        "--json cannot be combined with --grab or --grab-top"
    } else if args.allow_incomplete && (!args.assume_yes || !wants_grab) {
        "--allow-incomplete requires --yes with --grab or --grab-top"
    } else if args.assume_yes && !wants_grab {
        "--yes requires --grab or --grab-top"
    } else {
        if let Some(spec) = &args.grab_spec {
            selection_syntax(spec).map_err(|error| {
                command.error(
                    ErrorKind::ValueValidation,
                    format!("invalid --grab: {error}"),
                )
            })?;
        }
        return Ok(args);
    };
    Err(command.error(ErrorKind::ArgumentConflict, usage_error))
}

enum Selection {
    All,
    Ranges(Vec<(String, String)>),
}

/// Validate one-based syntax without expanding ranges or assuming a row count.
fn selection_syntax(spec: &str) -> Result<Selection, String> {
    if matches!(
        python_strip(spec).to_ascii_lowercase().as_str(),
        "all" | "a" | "*"
    ) {
        return Ok(Selection::All);
    }

    let mut ranges = Vec::new();
    for part in split_nonempty_csv(spec, "selection")? {
        let (low, high) = if let Some((low, high)) = part.split_once('-') {
            let endpoint = |text| {
                python_int_text(text).ok_or_else(|| format!("bad range: {}", python_repr(part)))
            };
            let (low, high) = (endpoint(low)?, endpoint(high)?);
            // The first '-' is the delimiter, so a valid low cannot be negative.
            // Normalized decimal strings compare exactly even far beyond usize.
            if high.starts_with('-') || (low.len(), &low) > (high.len(), &high) {
                return Err(format!("reversed range: {}", python_repr(part)));
            }
            (low, high)
        } else {
            let number =
                python_int_text(part).ok_or_else(|| format!("bad value: {}", python_repr(part)))?;
            (number.clone(), number)
        };
        if low == "0" {
            return Err("result 0 is out of range (numbering starts at 1)".into());
        }
        ranges.push((low, high));
    }
    Ok(Selection::Ranges(ranges))
}

/// Parse one-based displayed-row numbers into distinct indices in input order.
/// `count` is the actual number of displayed rows, not the requested cap.
pub fn parse_selection(spec: &str, count: usize) -> Result<Vec<usize>, String> {
    let Selection::Ranges(ranges) = selection_syntax(spec)? else {
        return Ok((0..count).collect());
    };
    let check = |number: &str| {
        number
            .parse::<usize>()
            .ok()
            .filter(|&n| (1..=count).contains(&n))
            .map(|n| n - 1)
            .ok_or_else(|| format!("result {number} is out of range (1-{count})"))
    };
    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    for (low, high) in ranges {
        let range = check(&low)?..=check(&high)?;
        selected.extend(range.filter(|&index| seen.insert(index)));
    }
    Ok(selected)
}
