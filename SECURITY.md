# Reporting a vulnerability

Use **Security → Report a vulnerability** on this repository on GitHub
([private reporting instructions](https://docs.github.com/en/code-security/security-advisories/guidance-on-reporting-and-writing-information-about-vulnerabilities/privately-reporting-a-security-vulnerability)).
If the button is missing, ask the maintainer to enable private reporting
without describing the issue publicly.

Include the commit or version, operating system, terminal and relevant
options, the impact, and steps to reproduce with invented data and a
loopback service. Do not send API keys, configuration files, real indexer
URLs, download links, query history, library paths, or raw terminal logs.
If a key has been exposed, rotate it at the service.

Security fixes target the current default branch. There is no separate
maintenance commitment for older snapshots.

## What to report privately

Examples include a grab sent without authorization, credentials sent to
the wrong origin, terminal control sequences injected by a search result,
or sensitive state exposed to other users. See [configuration and
privacy](docs/configuration.md) for intended network and local storage
behavior.
