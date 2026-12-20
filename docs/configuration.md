# Configuration

For the standalone program the only required setting is how to authenticate
to Prowlarr. No library, Python environment, database or running download
client is required to list results. A grab needs an enabled download client
in Prowlarr.

## Connect

The default server is `http://127.0.0.1:9696/`. Use `PROWLARR_URL` to
change it. Include the URL base if there is one. Use the final address:
redirects and system proxies are disabled. Do not put credentials in URLs.

Ordinary CLI discovery and per-indexer searches allow 180 seconds of read
inactivity and at most 12 minutes per GET attempt, even if bytes keep
arriving. Fullscreen discovery uses shorter limits (5 seconds idle, 20
total). This is a per-request limit, not a deadline for the full search.
A bulk TVmaze request has a five-second idle limit and a 20-second total
limit; the optional lookup during a normal search has the shorter overall
limit described below.

Choose one credential source, in descending precedence:

1. `PROWLARR_API_KEY` supplied through your environment.
2. `PROWLARR_CONFIG_XML` pointing at a readable Prowlarr config.xml.
3. A top-level `api_key` in the TOML file below.

TOML and Prowlarr XML must be regular files no larger than 4 MiB each.
An explicitly set but invalid source is an error. Do not paste credentials
into commands, bug reports or screenshots. If using TOML, create the file
privately before entering a key: on Unix, group and other users must have
no permissions on it, even if another source takes precedence.

A non-loopback `PROWLARR_URL` requires `PROWLARR_ALLOW_REMOTE=1`.
Prefer HTTPS. Non-loopback HTTP also requires
`PROWLARR_ALLOW_INSECURE_HTTP=1` and exposes credentials to anyone who
can observe that connection. For an alternate HTTPS endpoint, set
`remote_url` in TOML and use `--remote` with `PROWLARR_URL` unset. It uses
the **same credential**; set it only for a trusted endpoint.

## Example

The file is `$XDG_CONFIG_HOME/trova/config.toml`, by default
`~/.config/trova/config.toml`. All settings are optional. Unknown
keys are errors. Put top-level keys before the tables.

```toml
history = false
airdates = false
# remote_url = "https://prowlarr.example.invalid/"

[library]
# movies_dir = "/media/Movies"
# tv_dir = "/media/TV Shows"

[defaults]
# Built-in defaults:
protocol = "torrent"
min_seeders = 5
hide_suspect = true
hide_in_library = true
season_only = true
# Optional overrides (unset by default):
# max_size = "8GiB"
# categories = ["movies", 5000]
# resolution = ["2160p", "1080p"]
# english_only = true
# sort = "seeders"
```

Explicit command-line options override the corresponding defaults.
`protocol` accepts `torrent`, `usenet` or `any`. Unknown seeder counts
survive the minimum, but unknown sizes do not survive a maximum. Bare
sizes mean GiB. Use `--help` for sort orders and units. Leave `sort` unset
to use mode-specific ranking. The English-only filter defaults on in
fullscreen and off in the CLI; unknown audio stays eligible in either case.
`hide_in_library` and `season_only` refine the fullscreen table, not CLI
output. JSON includes suspect rows with reasons even when hidden in the
terminal. Do not reuse positions from one search as stable identifiers in
another.

## Ranking

These optional settings change ordering, not eligibility. The booleans and
sizes below show the built-in defaults. The commented lists are examples.
Upgrade the binary before adding `[ranking]`; remove the table before
rolling back to an older version that rejects unknown settings.

```toml
[ranking]
prefer_english = true
penalize_yts = true
movie_min_1080p = "2GiB"
movie_min_2160p = "8GiB"
# resolution_order = ["1080p", "2160p"]
# codec_order = ["H.264", "HEVC"]
```

`prefer_english` puts known non-English-only audio last in automatic search
sorts, not browse or explicit sorts. It does not override `english_only`;
set that filter to false or use `--all-languages` to see those rows in
fullscreen. `--english-only` does the reverse. Likewise `--hide-suspect`
and `--include-suspect` override `hide_suspect` for one run. JSON still
includes suspect results with their reasons.

The remaining settings affect quality sort only, including explicit
`--sort quality`. List preferred labels first, without duplicates (case
insensitive). Unlisted labels follow in their usual order. Resolution
(`2160p`, `1080p`, `720p`, `SD`) still precedes codec (`AV1` and `HEVC` tied,
then `H.264`, unknown, `XviD`). Omit a list to keep the built-in order.

Known sizes strictly below the corresponding movie minimum rank lower
within that resolution, except for episode-shaped titles. Use positive
size strings as for `max_size`. The YTS penalty breaks quality ties against
titles with a whole YTS or YIFY token, before seeder count.

## Library and privacy

`TROVA_MOVIES_DIR` and `TROVA_TV_DIR` override the
corresponding directories, including an empty value to disable one.
Point them at paths visible to **this client**, not necessarily the paths on
the server. Movies match immediate `Title (Year)` folders. TV uses series
folders with episode filenames like `Example Show S01E02.mkv`, directly
inside or one subdirectory deeper. A movie folder alone counts as a match;
the scan does not inspect video contents. Press `L` in results to rescan.
The CLI overlaps the optional scan with search. It uses a scan already
finished when the results arrive. Otherwise it waits only until five seconds
from scan start, then warns and omits library annotations.
CLI row selection is independent of these annotations.

Search text goes to Prowlarr. Both privacy settings default to `false`.
With `airdates = true`, a TV query can also send an inferred show name to
TVmaze, not the full release title or Prowlarr key.
Ordinary searches allow five seconds for this optional lookup and continue
listing results with a warning if it fails or times out. An unattended
grab then requires [explicit consent](compatibility.md#unattended-grabs).
In Up Next (`Ctrl+N`), `r` checks
remaining library series names with TVmaze and `R` refreshes them. Opening
the dialog alone does not send them. Set `airdates = false` to disable
these lookups and Up Next. This also disables checks for unaired episodes.
A disabled check is not a lookup failure: it does not block unattended grabs.

With `history = true`, the fullscreen UI saves the last 200 distinct
queries in `history`. Otherwise recall is limited to the current session. If the
snapshot exceeds 1 MiB, saving fails with a warning and the last saved file
stays intact. Recall still works in memory. Concurrent sessions add their
queries to the shared file, serialized through the empty `history.lock`
beside it; a session recalls only what it loaded plus its own queries.
Exit waits at most 2 seconds for pending saves, then warns on stderr
that history may not have been saved.

Up Next caches confirmed schedule lookups in `tvmaze-cache.json` for 18
hours. If reading the cache takes longer than two seconds, the refresh
can still show results but skips writing them to avoid overwriting existing
entries. Both the cache and history live under `$XDG_STATE_HOME/trova/` (default
`~/.local/state/trova/`). Disabling a feature does not erase prior files.
To clear state, close all sessions and remove the corresponding file.
Clipboard links may contain tracker passkeys; keep them private.
