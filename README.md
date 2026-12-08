# find-torrent

A standalone Rust terminal client for searching Prowlarr and selecting releases to grab. This private crate is not published to a registry.

With stable Rust and just installed, use `just test`, `just lint`, and `just build` to run the tests, check formatting and Clippy, and build the release binary respectively.

## Configuration and requests

The standalone configuration starts with Prowlarr at `http://127.0.0.1:9696/`.
Supply the key through `PROWLARR_API_KEY`, an explicitly named
`PROWLARR_CONFIG_XML`, or `api_key` in
`$XDG_CONFIG_HOME/find-torrent/config.toml` (normally
`~/.config/find-torrent/config.toml`). Use `chmod 600` for a TOML file
containing a key. A broken explicit XML path is an error, not a fallback.
Host applications can pass `find_torrent::config::HostDefaults` to
`load_settings` to provide an optional Prowlarr XML path and a media root
containing `Movies` and `TV Shows`. No Python adapter is needed.

A non-loopback `PROWLARR_URL` requires `PROWLARR_ALLOW_REMOTE=1`;
plaintext HTTP there additionally requires `PROWLARR_ALLOW_INSECURE_HTTP=1`.
The separate remote profile uses an HTTPS `remote_url` in TOML and cannot
be combined with `PROWLARR_URL`. Neither service follows redirects or
uses ambient proxies. A grab whose delivery is uncertain is not replayed:
check Prowlarr history before attempting it again.

The optional TVmaze lookup sends the show name, not the release title or
Prowlarr key. Set `airdates = false` in TOML to turn it off. A missing,
ambiguous or unavailable schedule does not block an ordinary release search.

## Differences from the Python version

Integer options and sizes are 64-bit. Python accepts arbitrarily large integers; here a count, limit, or category ID above 18446744073709551615 and a size above 18446744073709551615 bytes are rejected with a `must be … or less` error instead of being sent on.

Integer text follows CPython's default 4300-digit limit; `PYTHONINTMAXSTRDIGITS` is not read. Display widths follow Rich 14.3.4, including its `UNICODE_VERSION` table choice, read once per process. Third-party notices for the adapted width tables and date parser are in `third_party/`.
