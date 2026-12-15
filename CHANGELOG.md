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

- Show recent searches when history is enabled and offer Up Next only
  when the TV library is ready. Use Ctrl+G to leave the query over SSH.
- Keep release names, active filters, sort order and the visible row range
  on screen. Distinguish pending search changes from live filters.
- Keep the cursor visible when scrolling with the mouse wheel. Details
  and keyboard actions follow the cursor to the nearest visible row.
- Restore picks and the previous view when a replacement search is
  cancelled or its error dismissed.
- Analyze incoming results off the fullscreen event loop so large replies
  no longer hold up input while their titles are parsed.
- Require a displayed grab confirmation and warn about repeated or
  uncertain submissions in the same session.
- Merge concurrent query history updates and warn on exit if pending
  writes could not be confirmed.
- Use typed episode status for Up Next so display wording no longer
  determines how shows are grouped.
- Document GPL-3.0-or-later licensing for both workspace crates, GNU
  Readline requirements and the Rust 1.99 minimum.
