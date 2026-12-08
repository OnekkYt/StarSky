//! Built-in Xaero's Minimap–style Waypoints & Minimap data model, storage, and preferences.
//!
//! Shared between the Android launcher (`ha_launcher`) and in-game (`game/interface/extras/waypoints.rs`).
//! Stored persistently in `<game_home>/waypoints.json` and configured via `horizon.txt`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// File name inside `game_home` storing all saved waypoints.
pub const FILE_NAME: &str = "waypoints.json";

/// Mod ID registered in `horizon-mods.txt` and the Star sky✨️ Launcher Mods catalog.
pub const MOD_ID: &str = "xaero-waypoints";

/// `horizon.txt` preference keys for the installable Waypoints & Minimap mod.
pub const PREF_ENABLED: &str = "waypointsEnabled";
pub const PREF_MINIMAP: &str = "waypointsMinimap";
pub const PREF_IN_WORLD: &str = "waypointsInWorld";
pub const PREF_AUTO_DEATH: &str = "waypointsAutoDeath";
pub const PREF_NETHER_LINK: &str = "waypointsNetherLink";

/// Classic Xaero's Minimap 16-color waypoint palette (`(name, 0xRRGGBB)`).
pub const XAERO_COLORS: &[(&str, u32)] = &[
    ("red", 0xFF4B4B),
    ("orange", 0xFF9234),
    ("gold", 0xFFD43B),
    ("yellow", 0xF7F752),
    ("lime", 0x69DB7C),
    ("green", 0x2F9E44),
    ("aqua", 0x3BC9DB),
    ("cyan", 0x15AABF),
    ("sky", 0x4DABF7),
    ("blue", 0x4263EB),
    ("indigo", 0x7048E8),
    ("purple", 0xAE3EC9),
    ("magenta", 0xE64980),
    ("pink", 0xF783AC),
    ("white", 0xF8F9FA),
    ("gray", 0xADB5BD),
];

/// Persistent configuration for the installable Waypoints & Minimap mod (`horizon-mods.txt` + `horizon.txt`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaypointsConfig {
    pub enabled: bool,
    pub minimap: bool,
    pub in_world: bool,
    pub auto_death: bool,
    pub nether_link: bool,
}

impl Default for WaypointsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            minimap: true,
            in_world: true,
            auto_death: true,
            nether_link: true,
        }
    }
}

fn read_bool_pref(dir: &Path, key: &str) -> Option<bool> {
    let raw = crate::ui_theme::preference(dir, key)?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn write_bool_pref(dir: &Path, key: &str, value: bool) {
    crate::ui_theme::set_preference(dir, key, Some(if value { "true" } else { "false" }));
}

/// Returns whether the installable Xaero's Minimap & Waypoints mod is enabled in `horizon-mods.txt`.
pub fn is_mod_installed(dir: &Path) -> bool {
    let list = crate::mod_list::ModList::load(dir);
    list.enabled.contains(MOD_ID) && !list.disabled.contains(MOD_ID)
}

/// Installs or uninstalls the Xaero's Minimap & Waypoints mod in `horizon-mods.txt` and `horizon.txt`.
pub fn set_mod_installed(dir: &Path, installed: bool) {
    let mut list = crate::mod_list::ModList::load(dir);
    if installed {
        list.disabled.remove(MOD_ID);
        list.enabled.insert(MOD_ID.to_owned());
    } else {
        list.enabled.remove(MOD_ID);
        list.disabled.insert(MOD_ID.to_owned());
    }
    list.save(dir);
    write_bool_pref(dir, PREF_ENABLED, installed);
}

pub fn saved_enabled_in(dir: &Path) -> Option<bool> {
    let list = crate::mod_list::ModList::load(dir);
    if list.enabled.contains(MOD_ID) {
        return Some(!list.disabled.contains(MOD_ID));
    }
    if list.disabled.contains(MOD_ID) {
        return Some(false);
    }
    read_bool_pref(dir, PREF_ENABLED)
}

pub fn set_enabled_in(dir: &Path, enabled: bool) {
    set_mod_installed(dir, enabled);
}

pub fn load_config(dir: &Path) -> WaypointsConfig {
    let d = WaypointsConfig::default();
    WaypointsConfig {
        enabled: saved_enabled_in(dir).unwrap_or(d.enabled),
        minimap: read_bool_pref(dir, PREF_MINIMAP).unwrap_or(d.minimap),
        in_world: read_bool_pref(dir, PREF_IN_WORLD).unwrap_or(d.in_world),
        auto_death: read_bool_pref(dir, PREF_AUTO_DEATH).unwrap_or(d.auto_death),
        nether_link: read_bool_pref(dir, PREF_NETHER_LINK).unwrap_or(d.nether_link),
    }
}

pub fn save_config(dir: &Path, cfg: WaypointsConfig) {
    set_mod_installed(dir, cfg.enabled);
    write_bool_pref(dir, PREF_MINIMAP, cfg.minimap);
    write_bool_pref(dir, PREF_IN_WORLD, cfg.in_world);
    write_bool_pref(dir, PREF_AUTO_DEATH, cfg.auto_death);
    write_bool_pref(dir, PREF_NETHER_LINK, cfg.nether_link);
}

/// Normalize a dimension identifier (`"minecraft:overworld"` -> `"overworld"`).
pub fn normalize_dimension(dim: &str) -> String {
    let trimmed = dim.trim();
    trimmed
        .strip_prefix("minecraft:")
        .unwrap_or(trimmed)
        .to_ascii_lowercase()
}

/// Human-friendly dimension label for UI display.
pub fn dimension_label(dim: &str) -> String {
    match normalize_dimension(dim).as_str() {
        "overworld" => "Overworld".into(),
        "the_nether" => "Nether".into(),
        "the_end" => "The End".into(),
        other => other.to_owned(),
    }
}

/// Derive 1–2 uppercase initials from a waypoint name (Xaero's Minimap style).
pub fn derive_initials(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return "W".into();
    }
    let mut chars = trimmed.chars().filter(|c| !c.is_whitespace());
    let Some(first) = chars.next() else {
        return "W".into();
    };
    if first == '☠' || first == '★' || first == '✦' {
        return first.to_string();
    }
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if words.len() >= 2
        && let (Some(a), Some(b)) = (words[0].chars().next(), words[1].chars().next())
    {
        return format!("{}{}", a.to_uppercase(), b.to_uppercase());
    }
    first.to_uppercase().to_string()
}

/// Parse a named Xaero color (`"red"`, `"aqua"`, `"gold"`, ...) or hex (`"#FF8800"` / `"0xFF8800"`).
pub fn parse_color(input: &str) -> Option<u32> {
    let s = input.trim().to_ascii_lowercase();
    if let Some((_, rgb)) = XAERO_COLORS.iter().find(|(name, _)| *name == s) {
        return Some(*rgb);
    }
    let hex = s
        .strip_prefix('#')
        .or_else(|| s.strip_prefix("0x"))
        .unwrap_or(s.as_str());
    if hex.len() == 6 {
        u32::from_str_radix(hex, 16).ok()
    } else {
        None
    }
}

/// Cycle to the next Xaero preset color.
pub fn next_color(current: u32) -> u32 {
    let rgb = current & 0x00FF_FFFF;
    if let Some(idx) = XAERO_COLORS.iter().position(|(_, c)| *c == rgb) {
        XAERO_COLORS[(idx + 1) % XAERO_COLORS.len()].1
    } else {
        XAERO_COLORS[0].1
    }
}

/// Pick a pleasant default color based on waypoint count (so new waypoints stand out).
pub fn pick_color_for_index(idx: usize) -> u32 {
    XAERO_COLORS[idx % XAERO_COLORS.len()].1
}

/// Format distance in meters like Xaero's Minimap (`42m`, `1.4km`).
pub fn format_distance(meters: f64) -> String {
    if !meters.is_finite() || meters < 0.0 {
        return "0m".into();
    }
    if meters >= 1000.0 {
        format!("{:.1}km", meters / 1000.0)
    } else {
        format!("{}m", meters.round() as i64)
    }
}

/// A single saved Xaero-style waypoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waypoint {
    pub id: String,
    pub world_key: String,
    pub dimension: String,
    pub name: String,
    pub initials: String,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub color: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub is_death: bool,
    #[serde(default)]
    pub temporary: bool,
}

fn default_true() -> bool {
    true
}

impl Waypoint {
    /// Display initials (falls back to derived initials if blank).
    pub fn display_initials(&self) -> String {
        if self.is_death && self.initials.trim().is_empty() {
            return "X".into();
        }
        let t = self.initials.trim();
        if t.is_empty() {
            derive_initials(&self.name)
        } else {
            t.chars().take(2).collect()
        }
    }
}

/// A waypoint projected into the viewer's current dimension (supporting Overworld ↔ Nether 8:1).
#[derive(Clone, Debug)]
pub struct ResolvedWaypoint {
    pub waypoint: Waypoint,
    pub eff_x: f64,
    pub eff_y: f64,
    pub eff_z: f64,
    pub cross_dim: bool,
}

/// Persistent collection of waypoints stored in `waypoints.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WaypointsStore {
    #[serde(default = "default_schema")]
    pub schema: u32,
    #[serde(default)]
    pub waypoints: Vec<Waypoint>,
}

fn default_schema() -> u32 {
    1
}

impl WaypointsStore {
    pub fn store_path(game_home: &Path) -> PathBuf {
        game_home.join(FILE_NAME)
    }

    pub fn load(game_home: &Path) -> Self {
        let path = Self::store_path(game_home);
        let Ok(bytes) = std::fs::read(&path) else {
            return Self {
                schema: 1,
                waypoints: Vec::new(),
            };
        };
        serde_json::from_slice(&bytes).unwrap_or_else(|_| Self {
            schema: 1,
            waypoints: Vec::new(),
        })
    }

    pub fn save(&self, game_home: &Path) -> Result<(), String> {
        let _ = std::fs::create_dir_all(game_home);
        let path = Self::store_path(game_home);
        let tmp = game_home.join("waypoints.json.tmp");
        let body = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, body).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })
    }

    /// Generate a unique ID for a new waypoint.
    pub fn next_id(&self, name: &str) -> String {
        let slug: String = name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(16)
            .collect::<String>()
            .to_ascii_lowercase();
        let prefix = if slug.is_empty() { "wp" } else { &slug };
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let mut candidate = format!("{prefix}_{stamp}");
        let mut n = 1u32;
        while self.waypoints.iter().any(|w| w.id == candidate) {
            candidate = format!("{prefix}_{stamp}_{n}");
            n += 1;
        }
        candidate
    }

    /// Add a new waypoint and return a clone of it.
    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &mut self,
        world_key: String,
        dimension: &str,
        name: String,
        initials: Option<String>,
        x: i32,
        y: i32,
        z: i32,
        color: Option<u32>,
        is_death: bool,
    ) -> Waypoint {
        let clean_name = if name.trim().is_empty() {
            format!("Waypoint {}", self.waypoints.len() + 1)
        } else {
            name.trim().to_owned()
        };
        let clean_initials = initials
            .map(|s| s.trim().chars().take(2).collect::<String>())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if is_death {
                    "X".into()
                } else {
                    derive_initials(&clean_name)
                }
            });
        let rgb = color.unwrap_or_else(|| {
            if is_death {
                0xFF4B4B
            } else {
                pick_color_for_index(self.waypoints.len())
            }
        });
        let wp = Waypoint {
            id: self.next_id(&clean_name),
            world_key,
            dimension: normalize_dimension(dimension),
            name: clean_name,
            initials: clean_initials,
            x,
            y,
            z,
            color: rgb & 0x00FF_FFFF,
            enabled: true,
            is_death,
            temporary: false,
        };
        self.waypoints.push(wp.clone());
        wp
    }

    /// Upsert the automatic `"Latest Death"` waypoint for a world/dimension.
    pub fn record_death(
        &mut self,
        world_key: &str,
        dimension: &str,
        x: i32,
        y: i32,
        z: i32,
    ) -> Waypoint {
        let dim = normalize_dimension(dimension);
        if let Some(existing) = self
            .waypoints
            .iter_mut()
            .find(|w| w.world_key == world_key && w.dimension == dim && w.is_death)
        {
            existing.x = x;
            existing.y = y;
            existing.z = z;
            existing.enabled = true;
            return existing.clone();
        }
        self.add(
            world_key.to_owned(),
            &dim,
            "Latest Death".into(),
            Some("X".into()),
            x,
            y,
            z,
            Some(0xFF4B4B),
            true,
        )
    }

    /// Find a waypoint by ID or case-insensitive name within `world_key` (or globally if `world_key` is None).
    pub fn find_index(&self, world_key: Option<&str>, query: &str) -> Option<usize> {
        let q = query.trim();
        if q.is_empty() {
            return None;
        }
        self.waypoints
            .iter()
            .position(|w| {
                world_key.is_none_or(|k| w.world_key == k)
                    && (w.id == q || w.name.eq_ignore_ascii_case(q))
            })
            .or_else(|| {
                let ql = q.to_ascii_lowercase();
                self.waypoints.iter().position(|w| {
                    world_key.is_none_or(|k| w.world_key == k)
                        && w.name.to_ascii_lowercase().contains(&ql)
                })
            })
    }

    /// Toggle visibility of a waypoint by ID. Returns new enabled state.
    pub fn toggle(&mut self, id: &str) -> Option<bool> {
        let wp = self.waypoints.iter_mut().find(|w| w.id == id)?;
        wp.enabled = !wp.enabled;
        Some(wp.enabled)
    }

    /// Cycle color of a waypoint by ID. Returns new RGB color.
    pub fn cycle_color(&mut self, id: &str) -> Option<u32> {
        let wp = self.waypoints.iter_mut().find(|w| w.id == id)?;
        wp.color = next_color(wp.color);
        Some(wp.color)
    }

    /// Remove a waypoint by ID.
    pub fn delete(&mut self, id: &str) -> bool {
        let before = self.waypoints.len();
        self.waypoints.retain(|w| w.id != id);
        self.waypoints.len() != before
    }

    /// Remove temporary waypoints for a world (called on disconnect / world unload).
    pub fn clear_temporary(&mut self, world_key: &str) -> bool {
        let before = self.waypoints.len();
        self.waypoints
            .retain(|w| !(w.world_key == world_key && w.temporary));
        self.waypoints.len() != before
    }

    /// All waypoints belonging to `world_key`, sorted with enabled first and then by name.
    pub fn for_world(&self, world_key: &str) -> Vec<&Waypoint> {
        self.waypoints
            .iter()
            .filter(|w| w.world_key == world_key)
            .collect()
    }

    /// Active (enabled) waypoints visible in `(world_key, current_dim)`, including optional
    /// Xaero-style Overworld ↔ Nether 8:1 coordinate linking.
    pub fn visible_in_dimension(
        &self,
        world_key: &str,
        current_dim: &str,
        nether_link: bool,
    ) -> Vec<ResolvedWaypoint> {
        let cur = normalize_dimension(current_dim);
        let mut out = Vec::new();
        for wp in &self.waypoints {
            if !wp.enabled || wp.world_key != world_key {
                continue;
            }
            if wp.dimension == cur {
                out.push(ResolvedWaypoint {
                    waypoint: wp.clone(),
                    eff_x: f64::from(wp.x) + 0.5,
                    eff_y: f64::from(wp.y) + 0.5,
                    eff_z: f64::from(wp.z) + 0.5,
                    cross_dim: false,
                });
            } else if nether_link && cur == "the_nether" && wp.dimension == "overworld" {
                out.push(ResolvedWaypoint {
                    waypoint: wp.clone(),
                    eff_x: f64::from(wp.x) / 8.0 + 0.5,
                    eff_y: f64::from(wp.y) + 0.5,
                    eff_z: f64::from(wp.z) / 8.0 + 0.5,
                    cross_dim: true,
                });
            } else if nether_link && cur == "overworld" && wp.dimension == "the_nether" {
                out.push(ResolvedWaypoint {
                    waypoint: wp.clone(),
                    eff_x: f64::from(wp.x) * 8.0 + 0.5,
                    eff_y: f64::from(wp.y) + 0.5,
                    eff_z: f64::from(wp.z) * 8.0 + 0.5,
                    cross_dim: true,
                });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "starsky-waypoints-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::create_dir_all(&p);
        p
    }

    #[test]
    fn store_roundtrip_and_nether_linking() {
        let dir = scratch();
        let mut store = WaypointsStore::default();
        let home = store.add(
            "mp:play.example.com".into(),
            "minecraft:overworld",
            "Main Base".into(),
            None,
            800,
            64,
            -1600,
            parse_color("aqua"),
            false,
        );
        assert_eq!(home.initials, "MB");
        assert_eq!(home.color, 0x3BC9DB);

        let death = store.record_death("mp:play.example.com", "overworld", 12, 70, 34);
        assert!(death.is_death);
        // Second death updates existing death waypoint rather than duplicating it.
        let death2 = store.record_death("mp:play.example.com", "overworld", 99, 65, -20);
        assert_eq!(death2.id, death.id);
        assert_eq!((death2.x, death2.y, death2.z), (99, 65, -20));
        assert_eq!(store.waypoints.len(), 2);

        store.save(&dir).unwrap();
        let loaded = WaypointsStore::load(&dir);
        assert_eq!(loaded.waypoints.len(), 2);

        // Overworld -> Nether 8:1 scaling.
        let in_nether = loaded.visible_in_dimension("mp:play.example.com", "the_nether", true);
        assert_eq!(in_nether.len(), 2);
        let base_in_nether = in_nether.iter().find(|r| r.waypoint.id == home.id).unwrap();
        assert!(base_in_nether.cross_dim);
        assert!((base_in_nether.eff_x - 100.5).abs() < 1e-6);
        assert!((base_in_nether.eff_z - (-199.5)).abs() < 1e-6);

        // Without nether_link, Overworld waypoints are hidden in Nether.
        assert!(
            loaded
                .visible_in_dimension("mp:play.example.com", "the_nether", false)
                .is_empty()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_preferences_roundtrip() {
        let dir = scratch();
        assert!(!is_mod_installed(&dir));
        assert!(!load_config(&dir).enabled);
        let cfg = WaypointsConfig {
            enabled: true,
            minimap: false,
            in_world: true,
            auto_death: false,
            nether_link: true,
        };
        save_config(&dir, cfg);
        assert!(is_mod_installed(&dir));
        assert_eq!(load_config(&dir), cfg);
        assert_eq!(saved_enabled_in(&dir), Some(true));
        set_enabled_in(&dir, false);
        assert!(!is_mod_installed(&dir));
        assert_eq!(saved_enabled_in(&dir), Some(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn color_parsing_and_distance_formatting() {
        assert_eq!(parse_color("gold"), Some(0xFFD43B));
        assert_eq!(parse_color("#12AB34"), Some(0x12AB34));
        assert_eq!(parse_color("notacolor"), None);
        assert_eq!(format_distance(42.4), "42m");
        assert_eq!(format_distance(1500.0), "1.5km");
    }
}
