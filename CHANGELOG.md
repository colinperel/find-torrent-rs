# Changelog

This log tracks user-facing changes from the public-source preparation
onward. The application version in the root Cargo manifest identifies
the build line. For unreleased builds, include the Git revision too.
A manifest version is not evidence of a published artifact.

Use a patch increment for fixes, a minor increment for compatible features
and a major increment for intentionally incompatible CLI, configuration or
JSON changes. Document migrations here before release. Terminal layout and
Rust library internals are not stable automation interfaces.

## Unreleased

- Document GPL-3.0-or-later licensing for both workspace crates, GNU
  Readline requirements and the Rust 1.99 minimum.
