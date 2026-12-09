# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.0.0](https://github.com/outslept/ortho/compare/v0.1.0...v1.0.0) - 2026-12-09

### Added

- *(config)* log unknown keys found in config.json
- *(config)* log unknown keys found in config.json
- *(log)* rotate the log at 512 KiB and skip it without LOCALAPPDATA
- *(tile)* add helper to find the work area a rectangle overlaps most

### Changed

- *(main)* split the message loop into per-origin handlers
- *(tray)* split into modules and drive commands from one table
- *(build)* derive icon layout from constants
- *(hotkey)* plan bindings separately from registering them
- *(win)* identify tracked windows with a WindowId newtype
- *(win)* extract monitor_info from the monitor queries
- *(win)* compute Win32 structure sizes through one helper
- *(main)* share config refresh between hotkey and tray handlers

### Documentation

- *(readme)* document logging, CLI usage and build prerequisites

### Fixed

- *(app)* narrow IPC filter, honour StartupApproved, share catalog
- *(app)* show real shortcuts, drop CWD config, add CLI usage
- *(tray)* exit when the tray cannot be created
- *(win)* remove width sentinel and tolerate non-Unicode CLI args
- *(main)* log panics and report a failed instance mutex
- *(config)* report an invalid config at startup and recover from it
- *(win)* harden window identity, DWM guard and cloaked-window checks
- *(main)* do not retarget hotkeys to the last active window
- *(win)* evict the oldest restore entry after a slot is reused
- *(win)* restore windows onto the monitor they were saved on
- *(tile)* stop map_rect_between_screens panicking on empty targets

### Internal

- *(release)* set version to 1.0.0
- *(deps)* update serde and serde_json to patched releases
- *(lint)* document unsafe blocks in win
- *(cargo)* deny undocumented unsafe and unwrap in non-test code

## [0.1.0](https://github.com/outslept/ortho/releases/tag/v0.1.0) - 2026-11-26

### Added

- *(tile)* add vertical third cycles, 2-step maximize/center, and grid-aware monitor hops
- *(tray)* add dark-mode system tray menu, focus hook, and startup toggle
- *(core)* add JSON config with lazy mtime hot-reload and global hotkeys
- *(win)* add stack-allocated restore ring buffer for pre-tiled windows
- *(win)* add window filtering, DWM shadow compensation, and instant unmaximize
- *(tile)* add pure integer tiling geometry and 1/2-2/3-1/3 cycle

### Changed

- *(main)* use checked hotkey ID conversion and document Win32 safety
- *(tray)* document FFI safety invariants, uxtheme ordinals, and rustdoc
- *(win)* model restore history without sentinels and document Win32 safety
- *(hotkey)* avoid heap allocation in token parsing and document unsafe blocks
- *(tile)* replace boolean side flags with enums and add rustdoc
- *(config)* convert comments to rustdoc and document gap bounds

### Documentation

- *(readme)* expand usage, hotkeys, config, and cli documentation

### Fixed

- *(log,config,tray,win)* add file logger and harden win32 edge cases
- *(win,tile,tray)* harden win32 window placement, restore history, and tray ipc

### Internal

- add release workflow
- add release-plz configuration file
- update release binary size
- add ci workflow
- update settings
- remove unfulfilled lint expectation
- update project icon
- add dependabot configuration
- update root readme
- initial commit

### Other

- *(config)* fix clock-tick stamp collision in reload recovery test
- resolve clippy::same_item_push lint in icon generator
- add license
- *(release)* embed bento tray icon resource and configure windows subsystem
