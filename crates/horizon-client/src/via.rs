//! Starling's built-in ViaVersion configuration and protocol resolution (1.20.2 - 26.3).
//!
//! Settings live in `horizon.txt` beside `options.txt` (`viaMode`, `viaAcceptOlderClients`) so
//! Android and desktop share one persistent store without needing environment variables, while
//! per-server overrides live in `servers.dat` (`viaProtocol`).
use horizon_protocol::{
    adapter::{ServerVersion, ViaMode},
    servers,
};
use std::{
    path::Path,
    sync::{Mutex, OnceLock},
};

const KEY_MODE: &str = "viaMode";
const KEY_OLDER_CLIENTS: &str = "viaAcceptOlderClients";

#[derive(Clone, Copy, Debug)]
struct State {
    mode: ViaMode,
    accept_older_clients: bool,
    loaded: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            mode: ViaMode::Auto,
            accept_older_clients: false,
            loaded: false,
        }
    }
}

fn store() -> &'static Mutex<State> {
    static STORE: OnceLock<Mutex<State>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(State::default()))
}

fn env_mode() -> Option<ViaMode> {
    let raw = std::env::var("HORIZON_OLDER_SERVERS").ok()?;
    let s = raw.trim();
    if s == "1" || s.eq_ignore_ascii_case("true") {
        Some(ViaMode::Auto)
    } else if s == "0" || s.eq_ignore_ascii_case("false") {
        Some(ViaMode::Off)
    } else {
        ViaMode::parse(s)
    }
}

/// Read an explicitly saved ViaVersion mode from `dir/horizon.txt`, if present.
pub fn saved_mode_in(dir: &Path) -> Option<ViaMode> {
    crate::ui_theme::preference(dir, KEY_MODE).and_then(|raw| ViaMode::parse(&raw))
}

/// Read the saved ViaVersion mode from `dir/horizon.txt`, falling back to `HORIZON_OLDER_SERVERS`
/// and finally `ViaMode::Auto`.
pub fn load_mode_from(dir: &Path) -> ViaMode {
    if let Some(parsed) = saved_mode_in(dir) {
        return parsed;
    }
    env_mode().unwrap_or(ViaMode::Auto)
}

/// Read an explicitly saved LAN ViaBackwards toggle from `dir/horizon.txt`, if present.
pub fn saved_accept_older_clients_in(dir: &Path) -> Option<bool> {
    crate::ui_theme::preference(dir, KEY_OLDER_CLIENTS)
        .map(|v| v.eq_ignore_ascii_case("true") || v == "1")
}

/// Read the saved LAN ViaBackwards toggle from `dir/horizon.txt` (default `false`).
pub fn load_accept_older_clients_from(dir: &Path) -> bool {
    saved_accept_older_clients_in(dir).unwrap_or(false)
}

fn ensure_loaded(state: &mut State) {
    if state.loaded {
        return;
    }
    if let Ok(dir) = std::env::current_dir() {
        state.mode = load_mode_from(&dir);
        state.accept_older_clients = load_accept_older_clients_from(&dir);
    } else if let Some(mode) = env_mode() {
        state.mode = mode;
    }
    state.loaded = true;
}

/// Current global ViaVersion mode (cached in memory, loaded from `horizon.txt` on first read).
pub fn mode() -> ViaMode {
    let mut state = store().lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded(&mut state);
    state.mode
}

/// Update the global ViaVersion mode in memory and persist it to `dir/horizon.txt`.
pub fn set_mode_in(dir: &Path, next: ViaMode) {
    crate::ui_theme::set_preference(dir, KEY_MODE, Some(next.as_config_value()));
    let mut state = store().lock().unwrap_or_else(|e| e.into_inner());
    state.mode = next;
    state.loaded = true;
}

/// Update the global ViaVersion mode in memory and persist it in the game folder (`current_dir`).
pub fn set_mode(next: ViaMode) {
    if let Ok(dir) = std::env::current_dir() {
        set_mode_in(&dir, next);
    } else {
        let mut state = store().lock().unwrap_or_else(|e| e.into_inner());
        state.mode = next;
        state.loaded = true;
    }
}

/// Whether local LAN worlds accept older clients (1.20.5 - 26.2) via `ClientSession`.
pub fn accept_older_clients() -> bool {
    let mut state = store().lock().unwrap_or_else(|e| e.into_inner());
    ensure_loaded(&mut state);
    state.accept_older_clients
}

/// Update the LAN ViaBackwards setting in memory and persist it to `dir/horizon.txt`.
pub fn set_accept_older_clients_in(dir: &Path, enabled: bool) {
    crate::ui_theme::set_preference(
        dir,
        KEY_OLDER_CLIENTS,
        Some(if enabled { "true" } else { "false" }),
    );
    let mut state = store().lock().unwrap_or_else(|e| e.into_inner());
    state.accept_older_clients = enabled;
    state.loaded = true;
}

/// Update the LAN ViaBackwards setting in memory and persist it in the game folder (`current_dir`).
pub fn set_accept_older_clients(enabled: bool) {
    if let Ok(dir) = std::env::current_dir() {
        set_accept_older_clients_in(&dir, enabled);
    } else {
        let mut state = store().lock().unwrap_or_else(|e| e.into_inner());
        state.accept_older_clients = enabled;
        state.loaded = true;
    }
}

/// Look up any per-server `viaProtocol` override stored in `servers.dat` for `address`.
pub fn server_override_in(servers_dat: &Path, address: &str) -> Option<ViaMode> {
    let target = address.trim();
    if target.is_empty() {
        return None;
    }
    let _guard = servers::lock();
    let (shown, hidden) = servers::load_all(servers_dat);
    shown
        .into_iter()
        .chain(hidden)
        .find(|entry| entry.ip.eq_ignore_ascii_case(target))
        .and_then(|entry| entry.via_protocol)
}

/// Look up any per-server `viaProtocol` override in the active game folder's `servers.dat`.
pub fn server_override(address: &str) -> Option<ViaMode> {
    let dir = crate::logging::player_dir_override()
        .map(std::path::Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())?;
    server_override_in(&dir.join("servers.dat"), address)
}

/// Save a per-server `viaProtocol` override (`None` restores inheriting the global mode).
pub fn set_server_override(servers_dat: &Path, address: &str, mode: Option<ViaMode>) {
    let _guard = servers::lock();
    let (mut shown, mut hidden) = servers::load_all(servers_dat);
    let mut changed = false;
    for entry in shown
        .iter_mut()
        .chain(hidden.iter_mut())
        .filter(|e| e.ip.eq_ignore_ascii_case(address))
    {
        if entry.via_protocol != mode {
            entry.via_protocol = mode;
            changed = true;
        }
    }
    if changed {
        let _ = servers::save_all(servers_dat, &shown, &hidden);
    }
}

/// Effective ViaVersion mode for a specific server address: per-server override first, else global.
pub fn effective_mode_for(address: &str, explicit: Option<ViaMode>) -> ViaMode {
    explicit
        .or_else(|| server_override(address))
        .unwrap_or_else(mode)
}

/// Effective ViaVersion mode for a `ServerEntry` (without hitting disk).
pub fn effective_mode_for_entry(entry: &servers::ServerEntry) -> ViaMode {
    entry.via_protocol.unwrap_or_else(mode)
}

/// Compact badge text for a server running on a translated protocol version (e.g. `"Via 1.21.4"`).
pub fn version_badge(version: ServerVersion) -> String {
    format!("Via {}", version.name())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_and_older_clients_persist_in_horizon_txt() {
        let dir = std::env::temp_dir().join(format!("starling-via-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        assert_eq!(load_mode_from(&dir), ViaMode::Auto);
        assert!(!load_accept_older_clients_from(&dir));

        set_mode_in(&dir, ViaMode::Force(ServerVersion::V1_21_4));
        set_accept_older_clients_in(&dir, true);

        assert_eq!(
            load_mode_from(&dir),
            ViaMode::Force(ServerVersion::V1_21_4)
        );
        assert!(load_accept_older_clients_from(&dir));

        set_mode_in(&dir, ViaMode::Off);
        set_accept_older_clients_in(&dir, false);
        assert_eq!(load_mode_from(&dir), ViaMode::Off);
        assert!(!load_accept_older_clients_from(&dir));

        // Reset in-memory cache back to default for sibling tests.
        set_mode_in(&dir, ViaMode::Auto);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn per_server_override_round_trips_in_servers_dat() {
        let dir =
            std::env::temp_dir().join(format!("starling-via-servers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("servers.dat");
        servers::save(&file, &[servers::ServerEntry::new("SMP", "play.example.org")]).unwrap();

        assert_eq!(server_override_in(&file, "play.example.org"), None);
        set_server_override(
            &file,
            "play.example.org",
            Some(ViaMode::Force(ServerVersion::V1_21_8)),
        );
        assert_eq!(
            server_override_in(&file, "PLAY.EXAMPLE.ORG"),
            Some(ViaMode::Force(ServerVersion::V1_21_8))
        );
        set_server_override(&file, "play.example.org", None);
        assert_eq!(server_override_in(&file, "play.example.org"), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
