# First-time setup

`trova` is a terminal client for [Prowlarr](https://prowlarr.com/).
To explore with fictional listings, [try the local demo](../README.md#try-it-without-prowlarr).
For real searches, start with a running Prowlarr instance and at least one enabled indexer. You
don't need a media library or a download client to list results; grabbing
releases requires an enabled download client configured in Prowlarr.

## 1. Review privacy defaults

Searches go to Prowlarr. By default, fullscreen query recall lasts only for
the session, and trova does not contact TVmaze. To opt in, set either of
these at the top of `$XDG_CONFIG_HOME/trova/config.toml` (default
`~/.config/trova/config.toml`), before any tables:

- `history = true` saves up to 200 recent fullscreen queries locally.
- `airdates = true` allows inferred show names to be sent to TVmaze. Without
  it, Up Next is unavailable and even unattended grabs skip unaired-episode
  checks.

Existing explicit settings still apply. If you already have a configuration,
check it before searching. See [configuration and privacy](configuration.md).

## 2. Connect to Prowlarr

If you already supply credentials through `PROWLARR_API_KEY` or
`PROWLARR_CONFIG_XML`, skip to step 3. Otherwise, create a starter file:

```sh
trova --init-config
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
trova --doctor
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
trova "Big Buck Bunny" --list-only
```

This sends the query to Prowlarr and prints matching releases without a
selection prompt. If you see no matches, check your indexers and
[filter defaults](configuration.md#example). Looking for Linux installation
images? The default suspect filter hides `.iso` files. To list them without
grabbing, try `trova ubuntu server --include-suspect --list-only`.

Use the leading dashes for setup commands. `trova doctor` and
`trova config init` are ordinary searches.
