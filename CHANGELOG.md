# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- **Row highlight**: Subtle full-width background highlight on the selected row for better visual tracking
- **Search functionality**: Press `/` to search sessions by title or project (case-insensitive)
- **Comprehensive test suite**: 59 tests covering core logic, UI, and database operations
- **Modular architecture**: Split CLI into `core`, `ui`, and `db` modules for maintainability
- **Architecture documentation**: Added `ARCHITECTURE.md` with detailed technical docs
- **Contributing guide**: Added `CONTRIBUTING.md` for contributors
- **TypeScript types**: Full type safety with explicit types throughout

### Changed
- **Default filter is now the current directory**: The CLI shows only the current directory's sessions by default (interactive and `--list`). Use the new `--all`/`-a` flag to show all projects; press `a` in interactive mode to toggle. `--current`/`-c` is kept as a backward-compatible alias of the default.
- **Refactored CLI**: Separated business logic, UI, and database concerns into modules
- **Improved separator calculation**: Separators now recalculate correctly after search
- **Better state management**: Introduced `ViewState` type for cleaner state handling

### Fixed
- **Question tool waiting state**: Sessions where the agent uses OpenCode's native `question` tool now surface as waiting-for-user (same as permission prompts — waiting state with priority) instead of staying busy. Hooks the `question.asked` / `question.v2.asked` events and routes them through the same fact-writer as `permission.asked`.
- **Search filter bug**: Fixed issue where clearing search query didn't show results
- **Separator indexing**: Fixed separators appearing at wrong positions in filtered views

## [0.1.0] - 2026-07-06

### Added
- Initial release
- OpenCode plugin for automatic session tracking
- Interactive CLI with vim-style keybindings
- Status cycling: open → stash → closed → reopen
- Project filtering
- Custom commands: `/archive-session`, `/stash-session`
- SQLite database for session persistence
- Scroll indicators for long session lists
- Confirmation prompts for opening sessions
- Alternate screen buffer for clean terminal UX

[Unreleased]: https://github.com/Ithril-Laydec/opencode-session-tracker/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/Ithril-Laydec/opencode-session-tracker/releases/tag/v0.1.0
