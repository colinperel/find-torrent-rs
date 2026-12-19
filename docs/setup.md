# First-time setup

Start with a running Prowlarr instance and at least one enabled indexer.
You don't need a media library or a download client to list results.

## 1. Connect to Prowlarr

If you already supply credentials through your environment or Prowlarr's
XML file, skip to step 2. Otherwise, create a starter file:

```sh
find-torrent --init-config
```

On Unix this prints the file location and creates a private file (mode
`0600`) without credentials. It never overwrites an existing file. If the
file already exists, edit it instead. Initialization refuses to write on
platforms where it cannot enforce private permissions.

Open the file in an editor. Uncomment the top-level `api_key` and enter
your Prowlarr key there, not on the command line. Keep the file private.
For credential alternatives, library paths, or a server other than
`http://127.0.0.1:9696/`, see [configuration](configuration.md).

Before searching, review the top-level privacy switches. By default
`history = true` saves recent fullscreen queries locally, and
`airdates = true` allows show names to go to TVmaze for schedule checks.
Set either to `false` to opt out. Without air dates, unaired episodes
cannot be flagged and Up Next is unavailable.

## 2. Check connectivity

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

## 3. List releases without grabbing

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
