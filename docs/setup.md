# Setup and Onboarding

## 1. Create a starter configuration

Generate a private starter `config.toml` at `$XDG_CONFIG_HOME/find-torrent/config.toml` (or `~/.config/find-torrent/config.toml`):

```sh
find-torrent --init-config
```

- The file is created exclusively with `0600` permissions on Unix (and refused on non-Unix platforms where `0600` cannot be enforced) and never overwrites an existing `config.toml`.
- No real credentials are written; credential and path fields start commented out.

## 2. Configure Prowlarr credentials

`find-torrent` resolves your Prowlarr API key in this order:

1. **Environment variable**:
   ```sh
   export PROWLARR_API_KEY="your-api-key"
   ```
2. **Prowlarr `config.xml`**:
   ```sh
   export PROWLARR_CONFIG_XML="/path/to/Prowlarr/config.xml"
   ```
   Reads the `<ApiKey>` element from Prowlarr's XML configuration.
3. **`config.toml`**:
   Uncomment `api_key = "..."` in your `config.toml`. The file must remain owner-only (`chmod 600`).

## 3. Target URL and remote access

- By default, `find-torrent` connects to `http://127.0.0.1:9696/`.
- Override with `PROWLARR_URL` (non-loopback URLs require `PROWLARR_ALLOW_REMOTE=1`, and plaintext HTTP to non-loopback hosts also requires `PROWLARR_ALLOW_INSECURE_HTTP=1`).
- For a remote HTTPS instance, set `remote_url = "https://prowlarr.example.invalid"` in `config.toml` and pass `--remote` (cannot be combined with `PROWLARR_URL`).

## 4. Optional library roots and defaults

Set `[library]` in `config.toml` (or `FIND_TORRENT_MOVIES_DIR` and `FIND_TORRENT_TV_DIR` in the environment) to enable local ownership matching:

```toml
[library]
movies_dir = "~/Movies"
tv_dir = "~/TV Shows"
```

## 5. Verify your setup

Run the diagnostic check:

```sh
find-torrent --doctor
```

Pass `--remote` to verify your `remote_url` target instead of the default profile:

```sh
find-torrent --doctor --remote
```

`--doctor` checks loaded settings, Prowlarr indexer connectivity (with a 5-second total deadline and usable indexer count), configured library root readability (bounded by the same deadline, without full indexing), and terminal status. Output is shareable: it reports target profile and scheme without exposing host/port, secrets, filesystem paths, or raw upstream errors, and never runs searches, grabs, or TVmaze requests.

> Note: `find-torrent doctor` and `find-torrent config init` (without `--`) remain ordinary search queries.
