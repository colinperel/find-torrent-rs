# First-time setup

`find-torrent` is a terminal client for [Prowlarr](https://prowlarr.com/).
Start with a running Prowlarr instance and at least one enabled indexer. You
don't need a media library or a download client to list results; grabbing
releases requires an enabled download client configured in Prowlarr.

## 1. Review privacy defaults

Before your first search, note two defaults that can be turned off in
`config.toml` (`$XDG_CONFIG_HOME/find-torrent/config.toml`, default
`~/.config/find-torrent/config.toml`):

- `history = true` saves up to 200 recent fullscreen queries locally.
- `airdates = true` allows TV show names to be sent to TVmaze for unaired
  episode checks and Up Next.

Set either to `false` in `config.toml` to opt out, even if you supply your
Prowlarr API key via an environment variable or `config.xml` (create
`config.toml` with `find-torrent --init-config` or by hand if it does not
exist yet). Disabling air dates also disables unaired-episode checks and Up
Next. See [configuration and privacy](configuration.md) for full details.

## 2. Connect to Prowlarr

If you already supply credentials through `PROWLARR_API_KEY` or
`PROWLARR_CONFIG_XML`, skip to step 3. Otherwise, create a starter file:

```sh
find-torrent --init-config
```

On Unix this prints the file location and creates a private file (mode `0600`)
without credentials. It never overwrites an existing file. If the file already
exists, edit it instead. Initialization refuses to write on platforms where it
cannot enforce private permissions.

In Prowlarr's web interface, copy your API key from **Settings → General →
Security → API Key**. Open `config.toml` in an editor, uncomment the top-level
`api_key`, and paste your key there — not on the command line. Keep the file
private (`chmod 600`). For credential alternatives, library paths, or a server
other than `http://127.0.0.1:9696/`, see [configuration](configuration.md).

## 3. Check connectivity

```sh
find-torrent --doctor
```

Look for `prowlarr: ok` and a count of usable indexers. If discovery fails,
check the server address, credential source and enabled indexers. Use
`--doctor --remote` to check the alternate HTTPS profile.

The report shows profile and scheme, not the host, port, key, library paths
or raw server errors. It checks indexer discovery and configured library
roots concurrently, allowing five seconds per check. It does not index
your media, search for releases, submit grabs or contact TVmaze.

## 4. List releases without grabbing

```sh
find-torrent "Big Buck Bunny" --list-only
```

This sends the query to Prowlarr and prints matching releases without a
selection prompt. If you see no matches, check your indexers and
[filter defaults](configuration.md#example). Looking for Linux installation
images? The default suspect filter hides `.iso` files. To list them without
grabbing, try `find-torrent ubuntu server --include-suspect --list-only`.

Use the leading dashes for setup commands. `find-torrent doctor` and
`find-torrent config init` are ordinary searches.
