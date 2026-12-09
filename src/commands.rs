//! The command catalog: every command Ortho can run and every name it is reachable by.
//!
//! The hotkey registry, the tray menu, the IPC wire format and the command line all read this
//! one table, so a command is added or renamed in a single place.
use crate::config::HotkeysConfig;
use crate::tile::Action;

/// High-level window manager command triggered by a global hotkey, the tray menu or the CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Snap or cycle the focused window using a tiling [`Action`].
    Tile(Action),
    /// Restore the focused window to its pre-tiled floating bounds.
    Restore,
    /// Move the focused window to the previous monitor.
    PrevMonitor,
    /// Move the focused window to the next monitor.
    NextMonitor,
}

impl Command {
    /// The hotkey specification of this command in `cfg`, e.g. `"ctrl+alt+left"`.
    ///
    /// The match is exhaustive on purpose: a new command cannot be added without deciding
    /// which configuration field names its shortcut.
    #[must_use]
    pub fn spec(self, cfg: &HotkeysConfig) -> &str {
        match self {
            Self::Tile(Action::Left) => cfg.left.as_str(),
            Self::Tile(Action::Right) => cfg.right.as_str(),
            Self::Tile(Action::Top) => cfg.top.as_str(),
            Self::Tile(Action::Bottom) => cfg.bottom.as_str(),
            Self::Tile(Action::TopLeft) => cfg.top_left.as_str(),
            Self::Tile(Action::TopRight) => cfg.top_right.as_str(),
            Self::Tile(Action::BottomLeft) => cfg.bottom_left.as_str(),
            Self::Tile(Action::BottomRight) => cfg.bottom_right.as_str(),
            Self::Tile(Action::Almost) => cfg.almost.as_str(),
            Self::Tile(Action::Maximize) => cfg.maximize.as_str(),
            Self::Tile(Action::Center) => cfg.center.as_str(),
            Self::Restore => cfg.restore.as_str(),
            Self::PrevMonitor => cfg.prev_monitor.as_str(),
            Self::NextMonitor => cfg.next_monitor.as_str(),
        }
    }
}

/// High-level action selected from the system tray popup menu or IPC CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    /// Execute a window manager command on the active (or last active) window.
    Window(Command),
    /// Open `%APPDATA%\ortho\config.json` in the user's default editor.
    OpenConfig,
    /// Toggle `"Launch at Login"` in `HKCU\...\Run`.
    ToggleStartup,
    /// Exit the application cleanly.
    Quit,
}

/// Menu group; groups are separated by a separator line, `Quarters` is a submenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Halves,
    Quarters,
    Placement,
    Monitors,
    Settings,
    Quit,
}

impl Section {
    /// Every section in menu order.
    pub const ALL: [Self; 6] =
        [Self::Halves, Self::Quarters, Self::Placement, Self::Monitors, Self::Settings, Self::Quit];
}

/// One row of the command catalog.
pub struct Entry {
    /// Identifier carried in `wParam` of the tray command message; keep stable across versions.
    pub id: usize,
    pub event: TrayEvent,
    /// Lowercase CLI spellings accepted by `tray::parse_cli_arg`.
    pub aliases: &'static [&'static str],
    pub section: Section,
    /// Popup menu text; the shortcut and other suffixes are added when the menu is built.
    pub label: &'static str,
}

impl Entry {
    const fn new(
        id: usize,
        event: TrayEvent,
        aliases: &'static [&'static str],
        section: Section,
        label: &'static str,
    ) -> Self {
        Self { id, event, aliases, section, label }
    }
}

const fn tile(action: Action) -> TrayEvent {
    TrayEvent::Window(Command::Tile(action))
}

/// Every command reachable from the tray menu or the CLI, in menu order.
pub const COMMANDS: &[Entry] = &[
    Entry::new(101, tile(Action::Left), &["left", "l"], Section::Halves, "Left Half"),
    Entry::new(102, tile(Action::Right), &["right", "r"], Section::Halves, "Right Half"),
    Entry::new(103, tile(Action::Top), &["top", "up", "u"], Section::Halves, "Top Half"),
    Entry::new(104, tile(Action::Bottom), &["bottom", "down", "d"], Section::Halves, "Bottom Half"),
    Entry::new(
        105,
        tile(Action::TopLeft),
        &["top-left", "topleft", "tl"],
        Section::Quarters,
        "Top Left",
    ),
    Entry::new(
        106,
        tile(Action::TopRight),
        &["top-right", "topright", "tr"],
        Section::Quarters,
        "Top Right",
    ),
    Entry::new(
        107,
        tile(Action::BottomLeft),
        &["bottom-left", "bottomleft", "bl"],
        Section::Quarters,
        "Bottom Left",
    ),
    Entry::new(
        108,
        tile(Action::BottomRight),
        &["bottom-right", "bottomright", "br"],
        Section::Quarters,
        "Bottom Right",
    ),
    Entry::new(109, tile(Action::Almost), &["almost", "a"], Section::Placement, "Almost Maximize"),
    Entry::new(
        110,
        tile(Action::Maximize),
        &["maximize", "max", "m"],
        Section::Placement,
        "Maximize",
    ),
    Entry::new(111, tile(Action::Center), &["center", "c"], Section::Placement, "Center"),
    Entry::new(
        112,
        TrayEvent::Window(Command::Restore),
        &["restore", "back"],
        Section::Placement,
        "Restore",
    ),
    Entry::new(
        113,
        TrayEvent::Window(Command::NextMonitor),
        &["next-monitor", "next", "nm"],
        Section::Monitors,
        "Next Monitor",
    ),
    Entry::new(
        114,
        TrayEvent::Window(Command::PrevMonitor),
        &["prev-monitor", "prev", "pm"],
        Section::Monitors,
        "Previous Monitor",
    ),
    Entry::new(201, TrayEvent::OpenConfig, &["config", "cfg"], Section::Settings, "Open Config..."),
    Entry::new(
        202,
        TrayEvent::ToggleStartup,
        &["startup", "autostart"],
        Section::Settings,
        "Launch at Login",
    ),
    Entry::new(299, TrayEvent::Quit, &["quit", "exit", "stop", "q"], Section::Quit, "Quit Ortho"),
];

/// The window commands of the catalog, in catalog order.
pub fn window_commands() -> impl Iterator<Item = Command> {
    COMMANDS.iter().filter_map(|entry| match entry.event {
        TrayEvent::Window(cmd) => Some(cmd),
        _ => None,
    })
}
