//! Project tasks for NeoBar: `cargo xtask install`, `install --from stable`,
//! `uninstall`, `icons`, `package` and `manifest`. See `neo_xtask`.

use std::process::ExitCode;

use neo_theme::{Color, icons};
use neo_xtask::{AppInfo, Project};

const APPS: &[AppInfo] = &[
    AppInfo { bin: "neo-bar", id: "org.neo.Bar", name: "NeoBar", former: "NeoBar", glyph: icons::LAYOUT_PANEL_TOP, top: Color::hex(0x8A9BB5), bottom: Color::hex(0x3B4A66), ink: Color::WHITE, background: true },
];

fn main() -> ExitCode {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("xtask lives in the workspace").to_path_buf();
    neo_xtask::main(Project { root, apps: APPS, repository: env!("CARGO_PKG_REPOSITORY") })
}
