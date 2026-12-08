//! Built-in Xaero's Minimap–style Waypoints & Minimap in-game integration:
//! - Live terrain corner minimap with clamped directional waypoint pins and coordinate bar
//! - 3D in-world projected waypoint beacons, colored initials badges, names, and live distances
//! - Automatic Death Waypoints on death in singleplayer and multiplayer
//! - Overworld ↔ Nether 8:1 coordinate linking
//! - Client-side `/wp` (`/waypoints`) chat commands and Control Hub UI sync

use super::super::{Game, Screen};
#[cfg(target_os = "android")]
use horizon_client::android_control_ui::WaypointUiItem;
use horizon_client::{
    extras::Corner,
    extras_hud::Corners,
    hud::{HudBatch, rgba},
    minimap::View,
    text::Text,
    waypoints::{
        self, Waypoint, WaypointsConfig, WaypointsStore, dimension_label, format_distance,
        normalize_dimension, parse_color,
    },
};
use std::path::PathBuf;

#[derive(Default)]
pub(in crate::game) struct WaypointsGameState {
    config: Option<WaypointsConfig>,
    store: Option<WaypointsStore>,
    was_dead: bool,
    last_world_key: Option<String>,
}

fn waypoints_home_dir() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn rgb_to_hud(rgb: u32, alpha: u8) -> u32 {
    let r = ((rgb >> 16) & 0xFF) as u8;
    let g = ((rgb >> 8) & 0xFF) as u8;
    let b = (rgb & 0xFF) as u8;
    rgba(r, g, b, alpha)
}

impl Game<'_> {
    pub(in crate::game) fn waypoints_config(&mut self) -> WaypointsConfig {
        if let Some(cfg) = self.extras.waypoints.config {
            return cfg;
        }
        let cfg = waypoints::load_config(&waypoints_home_dir());
        self.extras.waypoints.config = Some(cfg);
        cfg
    }

    pub(in crate::game) fn waypoints_config_cached(&self) -> WaypointsConfig {
        self.extras
            .waypoints
            .config
            .unwrap_or_else(|| waypoints::load_config(&waypoints_home_dir()))
    }

    fn set_waypoints_config(&mut self, cfg: WaypointsConfig) {
        self.extras.waypoints.config = Some(cfg);
        waypoints::save_config(&waypoints_home_dir(), cfg);
        self.sync_waypoints_ui();
    }

    pub(in crate::game) fn ensure_waypoints(&mut self) -> &mut WaypointsStore {
        let home = waypoints_home_dir();
        self.extras
            .waypoints
            .store
            .get_or_insert_with(|| WaypointsStore::load(&home))
    }

    fn save_waypoints(&mut self) {
        let home = waypoints_home_dir();
        let store = self.ensure_waypoints().clone();
        if let Err(err) = store.save(&home) {
            log::warn!("Waypoints: failed to save waypoints.json: {err}");
        }
    }

    /// Unique key identifying the current singleplayer world or multiplayer server.
    pub(in crate::game) fn waypoint_world_key(&self) -> String {
        if let Some(remote) = self.remote.as_ref() {
            let addr = remote.session.address.trim().to_ascii_lowercase();
            let clean = addr.strip_suffix(":25565").unwrap_or(&addr);
            return format!("mp:{clean}");
        }
        let folder = self
            .world_root
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if self.level.name.is_empty() {
                    "world"
                } else {
                    self.level.name.as_str()
                }
            });
        format!("sp:{folder}")
    }

    fn current_player_block_pos(&self) -> Option<(i32, i32, i32)> {
        let p = self.player.as_ref()?;
        Some((
            p.position.x.floor() as i32,
            p.position.y.floor() as i32,
            p.position.z.floor() as i32,
        ))
    }

    fn waypoints_chat(&mut self, msg: impl Into<String>) {
        self.system_message(Text::literal(format!("[Waypoints] {}", msg.into())));
    }

    /// Built-in Xaero-style minimap spec used when no native mod supplies one.
    pub(super) fn waypoints_minimap_spec(&self) -> Option<mod_api::Minimap> {
        let cfg = self.waypoints_config_cached();
        if !cfg.enabled || !cfg.minimap {
            return None;
        }
        Some(mod_api::Minimap {
            corner: Corner::TopRight,
            size: 82.0,
            rotate: true,
            blocks_per_pixel: 1.0,
            round: false,
        })
    }

    /// Runs once per frame: detects world switches and auto-records Death Waypoints.
    pub(super) fn tick_starling_waypoints(&mut self) {
        if self.title.is_some() || self.player.is_none() {
            self.extras.waypoints.was_dead = false;
            if let Some(prev) = self.extras.waypoints.last_world_key.take() {
                let changed = self.ensure_waypoints().clear_temporary(&prev);
                if changed {
                    self.save_waypoints();
                }
            }
            return;
        }
        let key = self.waypoint_world_key();
        if self.extras.waypoints.last_world_key.as_deref() != Some(key.as_str()) {
            if let Some(prev) = self.extras.waypoints.last_world_key.replace(key) {
                let changed = self.ensure_waypoints().clear_temporary(&prev);
                if changed {
                    self.save_waypoints();
                }
            }
            self.sync_waypoints_ui();
        }

        let is_dead = self.screen == Screen::Dead;
        if is_dead && !self.extras.waypoints.was_dead {
            self.extras.waypoints.was_dead = true;
            let cfg = self.waypoints_config();
            if cfg.enabled
                && cfg.auto_death
                && let Some((x, y, z)) = self.current_player_block_pos()
            {
                let world_key = self.waypoint_world_key();
                let dim = self.dim.id().to_owned();
                let wp = self
                    .ensure_waypoints()
                    .record_death(&world_key, &dim, x, y, z);
                self.save_waypoints();
                self.sync_waypoints_ui();
                self.waypoints_chat(format!(
                    "Saved {} at {} {} {} ({}) — use /wp to manage.",
                    wp.name,
                    wp.x,
                    wp.y,
                    wp.z,
                    dimension_label(&wp.dimension)
                ));
            }
        } else if !is_dead {
            self.extras.waypoints.was_dead = false;
        }
    }

    /// Draws waypoint pins over the corner minimap and the Xaero-style coordinates & dimension bar.
    pub(super) fn draw_waypoints_minimap_overlay(
        &mut self,
        batch: &mut HudBatch,
        corners: &mut Corners,
        corner: Corner,
        map_x: f32,
        map_y: f32,
        map_size: f32,
        view: View,
    ) {
        let cfg = self.waypoints_config();
        if !cfg.enabled || !cfg.minimap {
            return;
        }
        let world_key = self.waypoint_world_key();
        let dim_id = self.dim.id().to_owned();
        let resolved =
            self.ensure_waypoints()
                .visible_in_dimension(&world_key, &dim_id, cfg.nether_link);
        let player_block = self.current_player_block_pos();
        let atlas = &self.gui.atlas;

        // Subtle 1px dark frame around the minimap, Xaero's style.
        let frame = rgba(12, 12, 18, 220);
        batch.fill(atlas, map_x - 1.0, map_y - 1.0, map_size + 2.0, 1.0, frame);
        batch.fill(
            atlas,
            map_x - 1.0,
            map_y + map_size,
            map_size + 2.0,
            1.0,
            frame,
        );
        batch.fill(atlas, map_x - 1.0, map_y, 1.0, map_size, frame);
        batch.fill(atlas, map_x + map_size, map_y, 1.0, map_size, frame);

        let cx = map_x + map_size * 0.5;
        let cy = map_y + map_size * 0.5;
        let half = map_size * 0.5 - 3.5;
        let bpp = view.blocks_per_pixel.max(0.1);
        let scale = map_size / horizon_client::minimap::SIZE as f32;
        // Match minimap.rs rotation: when `rotate`, player facing is UP (-Y).
        let (sin_r, cos_r) = if view.rotate {
            (view.yaw + 180.0).to_radians().sin_cos()
        } else {
            (0.0_f32, 1.0_f32)
        };

        for rw in &resolved {
            let dx = (rw.eff_x - view.x) as f32 / bpp * scale;
            let dz = (rw.eff_z - view.z) as f32 / bpp * scale;
            let (mut mx, mut my) = if view.rotate {
                (dx * cos_r + dz * sin_r, -dx * sin_r + dz * cos_r)
            } else {
                (dx, dz)
            };
            // Clamp distant waypoints onto the minimap border so direction is always visible.
            let max_axis = mx.abs().max(my.abs());
            let clamped = max_axis > half && max_axis > 0.001;
            if clamped {
                let f = half / max_axis;
                mx *= f;
                my *= f;
            }
            let px = (cx + mx).round();
            let py = (cy + my).round();
            let pin_r = if clamped { 2.5 } else { 3.5 };
            let fill = rgb_to_hud(rw.waypoint.color, 255);
            let border = rgba(10, 10, 14, 240);
            batch.fill(
                atlas,
                px - pin_r - 1.0,
                py - pin_r - 1.0,
                (pin_r + 1.0) * 2.0,
                (pin_r + 1.0) * 2.0,
                border,
            );
            batch.fill(
                atlas,
                px - pin_r,
                py - pin_r,
                pin_r * 2.0,
                pin_r * 2.0,
                fill,
            );
            if !clamped {
                let init: String = rw.waypoint.display_initials().chars().take(1).collect();
                let tw = HudBatch::text_width(atlas, &init);
                batch.text(
                    atlas,
                    &init,
                    (px - tw * 0.5).round(),
                    (py - 4.0).round(),
                    rgba(255, 255, 255, 255),
                    true,
                );
            }
        }

        // Xaero-style coordinates + dimension readout bar directly underneath the minimap.
        if let Some((bx, by, bz)) = player_block {
            let coords = format!("{bx}, {by}, {bz}");
            let dim_text = dimension_label(&dim_id);
            let w = map_size.max(
                HudBatch::text_width(atlas, &coords).max(HudBatch::text_width(atlas, &dim_text))
                    + 8.0,
            );
            let h = 21.0;
            let (bx_pos, by_pos) = corners.place(corner, w, h);
            batch.fill(atlas, bx_pos, by_pos, w, h, rgba(10, 10, 16, 165));
            let cw = HudBatch::text_width(atlas, &coords);
            batch.text(
                atlas,
                &coords,
                (bx_pos + (w - cw) * 0.5).round(),
                by_pos + 2.0,
                rgba(245, 245, 255, 255),
                true,
            );
            let dw = HudBatch::text_width(atlas, &dim_text);
            let dim_col = match normalize_dimension(&dim_id).as_str() {
                "the_nether" => rgba(255, 130, 110, 255),
                "the_end" => rgba(210, 160, 255, 255),
                _ => rgba(165, 225, 175, 255),
            };
            batch.text(
                atlas,
                &dim_text,
                (bx_pos + (w - dw) * 0.5).round(),
                by_pos + 11.5,
                dim_col,
                true,
            );
        }
    }

    /// Draws 3D projected in-world waypoint beacons, colored initials badges, and distance labels.
    pub(super) fn draw_waypoints_in_world(&mut self, batch: &mut HudBatch) {
        if self.title.is_some()
            || self.ui.hide_gui
            || !matches!(self.screen, Screen::Playing | Screen::Dead)
            || self.book.is_some()
            || self.sign_edit.is_some()
        {
            return;
        }
        let cfg = self.waypoints_config();
        if !cfg.enabled || !cfg.in_world {
            return;
        }
        let Some(cam_pos) = self.native_camera_frame.as_ref().map(|c| c.position) else {
            return;
        };
        let world_key = self.waypoint_world_key();
        let dim_id = self.dim.id().to_owned();
        let mut items: Vec<_> = self
            .ensure_waypoints()
            .visible_in_dimension(&world_key, &dim_id, cfg.nether_link)
            .into_iter()
            .map(|rw| {
                let dx = rw.eff_x - cam_pos[0];
                let dy = rw.eff_y - cam_pos[1];
                let dz = rw.eff_z - cam_pos[2];
                let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                (rw, dist)
            })
            .collect();
        if items.is_empty() {
            return;
        }
        // Sort back-to-front so closer waypoints draw cleanly over distant ones.
        items.sort_by(|a, b| b.1.total_cmp(&a.1));

        let atlas = &self.gui.atlas;
        let sw = batch.width;
        let sh = batch.height;
        let cx_screen = sw * 0.5;
        let cy_screen = sh * 0.5;

        for (rw, dist) in items {
            let anchor = [rw.eff_x, rw.eff_y + 0.9, rw.eff_z];
            let Some([ndc_x, ndc_y, _ndc_z]) = self.project(anchor) else {
                continue;
            };
            if ndc_x.abs() > 1.08 || ndc_y.abs() > 1.08 {
                continue;
            }
            let sx = (ndc_x * 0.5 + 0.5) * sw;
            let sy = (0.5 - ndc_y * 0.5) * sh;

            // Vertical colored beacon beam (Xaero's style) when not standing right inside it.
            if dist >= 3.0
                && let Some([top_x, top_y, _]) = self.project([rw.eff_x, rw.eff_y + 44.0, rw.eff_z])
            {
                let tx = (top_x * 0.5 + 0.5) * sw;
                let ty = (0.5 - top_y * 0.5) * sh;
                let beam_top = ty.clamp(0.0, sy);
                let beam_h = (sy - beam_top).max(0.0);
                if beam_h > 4.0 && (tx - sx).abs() < 36.0 {
                    let beam_alpha = if dist < 12.0 { 52 } else { 72 };
                    batch.fill(
                        atlas,
                        (sx - 1.0).round(),
                        beam_top,
                        2.0,
                        beam_h,
                        rgb_to_hud(rw.waypoint.color, beam_alpha),
                    );
                }
            }

            // Iconic colored initials badge with dark outline.
            let initials = rw.waypoint.display_initials();
            let init_w = HudBatch::text_width(atlas, &initials);
            let badge_w = (init_w + 6.0).max(13.0);
            let badge_h = 13.0;
            let bx = (sx - badge_w * 0.5).round();
            let by = (sy - badge_h * 0.5).round();
            batch.fill(
                atlas,
                bx - 1.0,
                by - 1.0,
                badge_w + 2.0,
                badge_h + 2.0,
                rgba(10, 10, 14, 225),
            );
            batch.fill(
                atlas,
                bx,
                by,
                badge_w,
                badge_h,
                rgb_to_hud(rw.waypoint.color, 235),
            );
            batch.text(
                atlas,
                &initials,
                (bx + (badge_w - init_w) * 0.5).round(),
                (by + 2.5).round(),
                rgba(255, 255, 255, 255),
                true,
            );

            // Show full name + distance pill underneath (emphasize name when near crosshair or close).
            let near_crosshair =
                ((sx - cx_screen).powi(2) + (sy - cy_screen).powi(2)).sqrt() < 85.0;
            let dist_str = format_distance(dist);
            let label = if near_crosshair || dist < 180.0 || rw.waypoint.is_death {
                if rw.cross_dim {
                    format!(
                        "{} [{}] ({dist_str})",
                        rw.waypoint.name,
                        dimension_label(&rw.waypoint.dimension)
                    )
                } else {
                    format!("{} ({dist_str})", rw.waypoint.name)
                }
            } else {
                dist_str
            };
            let lw = HudBatch::text_width(atlas, &label);
            let pill_w = lw + 6.0;
            let pill_x = (sx - pill_w * 0.5).round();
            let pill_y = by + badge_h + 2.0;
            batch.fill(atlas, pill_x, pill_y, pill_w, 10.5, rgba(10, 10, 16, 165));
            batch.text(
                atlas,
                &label,
                (pill_x + 3.0).round(),
                pill_y + 1.5,
                rgba(248, 248, 255, 255),
                true,
            );
        }
    }

    /// Mirrors waypoints + live distances + toggles into the Control Hub UI state.
    pub(in crate::game) fn sync_waypoints_ui(&mut self) {
        #[cfg(target_os = "android")]
        {
            let cfg = self.waypoints_config();
            let world_key = self.waypoint_world_key();
            let cur_dim = normalize_dimension(self.dim.id());
            let p_pos = self.player.as_ref().map(|p| p.position);
            let list: Vec<Waypoint> = self
                .ensure_waypoints()
                .for_world(&world_key)
                .into_iter()
                .cloned()
                .collect();
            let items: Vec<WaypointUiItem> = list
                .into_iter()
                .map(|w| {
                    let dist = p_pos.map_or_else(
                        || "-".to_owned(),
                        |p| {
                            let (ex, ez) = if w.dimension == cur_dim {
                                (f64::from(w.x) + 0.5, f64::from(w.z) + 0.5)
                            } else if cur_dim == "the_nether" && w.dimension == "overworld" {
                                (f64::from(w.x) / 8.0 + 0.5, f64::from(w.z) / 8.0 + 0.5)
                            } else if cur_dim == "overworld" && w.dimension == "the_nether" {
                                (f64::from(w.x) * 8.0 + 0.5, f64::from(w.z) * 8.0 + 0.5)
                            } else {
                                (f64::from(w.x) + 0.5, f64::from(w.z) + 0.5)
                            };
                            let dx = ex - p.x;
                            let dy = (f64::from(w.y) + 0.5) - p.y;
                            let dz = ez - p.z;
                            format_distance((dx * dx + dy * dy + dz * dz).sqrt())
                        },
                    );
                    WaypointUiItem {
                        id: w.id.clone(),
                        name: w.name.clone(),
                        initials: w.display_initials(),
                        coords: format!("{}, {}, {}", w.x, w.y, w.z),
                        dimension: dimension_label(&w.dimension),
                        distance: dist,
                        color: w.color,
                        enabled: w.enabled,
                        is_death: w.is_death,
                    }
                })
                .collect();
            self.mobile.ui.waypoints_enabled = cfg.enabled;
            self.mobile.ui.waypoints_minimap = cfg.minimap;
            self.mobile.ui.waypoints_in_world = cfg.in_world;
            self.mobile.ui.waypoints_auto_death = cfg.auto_death;
            self.mobile.ui.waypoints_nether_link = cfg.nether_link;
            self.mobile.ui.waypoints = items;
        }
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(in crate::game) fn quick_add_waypoint_here(
        &mut self,
        name: String,
        initials: Option<String>,
        color: Option<u32>,
    ) -> Option<Waypoint> {
        let (x, y, z) = self.current_player_block_pos()?;
        let world_key = self.waypoint_world_key();
        let dim = self.dim.id().to_owned();
        let wp = self
            .ensure_waypoints()
            .add(world_key, &dim, name, initials, x, y, z, color, false);
        self.save_waypoints();
        self.sync_waypoints_ui();
        Some(wp)
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(in crate::game) fn toggle_waypoint_enabled(&mut self, id: &str) {
        if self.ensure_waypoints().toggle(id).is_some() {
            self.save_waypoints();
            self.sync_waypoints_ui();
        }
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(in crate::game) fn cycle_waypoint_color(&mut self, id: &str) {
        if self.ensure_waypoints().cycle_color(id).is_some() {
            self.save_waypoints();
            self.sync_waypoints_ui();
        }
    }

    pub(in crate::game) fn delete_waypoint(&mut self, id: &str) {
        if self.ensure_waypoints().delete(id) {
            self.save_waypoints();
            self.sync_waypoints_ui();
        }
    }

    pub(in crate::game) fn teleport_to_waypoint(&mut self, id: &str) {
        let wp = self
            .ensure_waypoints()
            .waypoints
            .iter()
            .find(|w| w.id == id)
            .cloned();
        let Some(wp) = wp else {
            return;
        };
        let cmd = format!("/tp @s {} {} {}", wp.x, wp.y, wp.z);
        self.handle_chat_input(&cmd);
        self.waypoints_chat(format!(
            "Teleporting to '{}' ({} {} {})...",
            wp.name, wp.x, wp.y, wp.z
        ));
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(in crate::game) fn toggle_waypoints_master(&mut self) {
        let mut cfg = self.waypoints_config();
        cfg.enabled = !cfg.enabled;
        self.set_waypoints_config(cfg);
        self.waypoints_chat(if cfg.enabled {
            "Waypoints & Minimap enabled."
        } else {
            "Waypoints & Minimap disabled."
        });
    }

    pub(in crate::game) fn toggle_waypoints_minimap(&mut self) {
        let mut cfg = self.waypoints_config();
        cfg.minimap = !cfg.minimap;
        self.set_waypoints_config(cfg);
        self.waypoints_chat(if cfg.minimap {
            "Corner Minimap ON."
        } else {
            "Corner Minimap OFF."
        });
    }

    pub(in crate::game) fn toggle_waypoints_in_world(&mut self) {
        let mut cfg = self.waypoints_config();
        cfg.in_world = !cfg.in_world;
        self.set_waypoints_config(cfg);
        self.waypoints_chat(if cfg.in_world {
            "3D Waypoint Beacons ON."
        } else {
            "3D Waypoint Beacons OFF."
        });
    }

    pub(in crate::game) fn toggle_waypoints_auto_death(&mut self) {
        let mut cfg = self.waypoints_config();
        cfg.auto_death = !cfg.auto_death;
        self.set_waypoints_config(cfg);
        self.waypoints_chat(if cfg.auto_death {
            "Auto Death Waypoints ON."
        } else {
            "Auto Death Waypoints OFF."
        });
    }

    pub(in crate::game) fn toggle_waypoints_nether_link(&mut self) {
        let mut cfg = self.waypoints_config();
        cfg.nether_link = !cfg.nether_link;
        self.set_waypoints_config(cfg);
        self.waypoints_chat(if cfg.nether_link {
            "Nether <-> Overworld 8:1 Link ON."
        } else {
            "Nether <-> Overworld 8:1 Link OFF."
        });
    }

    pub(in crate::game) fn open_waypoints_hub(&mut self) {
        self.sync_waypoints_ui();
        #[cfg(target_os = "android")]
        {
            self.mobile.ui.floating_menu = true;
            self.mobile.ui.hub_tab = 6;
            self.mobile.ui.hub_scroll = 0.0;
            self.capture(false);
        }
        #[cfg(not(target_os = "android"))]
        {
            self.handle_waypoints_command("list");
        }
    }

    /// Handles `/wp` and `/waypoints` client-side chat commands before reaching any server.
    pub(super) fn handle_waypoints_command(&mut self, args: &str) {
        let mut parts = args.split_whitespace();
        let Some(sub) = parts.next() else {
            self.open_waypoints_hub();
            return;
        };
        match sub.to_ascii_lowercase().as_str() {
            "enable" | "on" => {
                let mut cfg = self.waypoints_config();
                cfg.enabled = true;
                self.set_waypoints_config(cfg);
                self.waypoints_chat("Enabled! Use /wp to manage waypoints or /wp add <name>.");
            }
            "disable" | "off" => {
                let mut cfg = self.waypoints_config();
                cfg.enabled = false;
                self.set_waypoints_config(cfg);
                self.waypoints_chat(
                    "Disabled. Re-enable anytime in Launcher Settings or with /wp enable.",
                );
            }
            "minimap" | "map" => self.toggle_waypoints_minimap(),
            "beacons" | "3d" | "world" => self.toggle_waypoints_in_world(),
            "death" => self.toggle_waypoints_auto_death(),
            "link" | "nether" => self.toggle_waypoints_nether_link(),
            "menu" | "ui" | "open" => self.open_waypoints_hub(),
            "list" => {
                let key = self.waypoint_world_key();
                let p_pos = self.player.as_ref().map(|p| p.position);
                let items: Vec<String> = self
                    .ensure_waypoints()
                    .for_world(&key)
                    .into_iter()
                    .map(|w| {
                        let dist = p_pos.map_or_else(
                            || String::new(),
                            |p| {
                                let d = ((f64::from(w.x) + 0.5 - p.x).powi(2)
                                    + (f64::from(w.y) + 0.5 - p.y).powi(2)
                                    + (f64::from(w.z) + 0.5 - p.z).powi(2))
                                .sqrt();
                                format!(" ({})", format_distance(d))
                            },
                        );
                        let state = if w.enabled { "" } else { " [hidden]" };
                        format!(
                            "{} [{}, {}, {} {}]{}{}",
                            w.name,
                            w.x,
                            w.y,
                            w.z,
                            dimension_label(&w.dimension),
                            dist,
                            state
                        )
                    })
                    .collect();
                if items.is_empty() {
                    self.waypoints_chat(
                        "No waypoints here yet. Use /wp add <name> or tap H → Waypoints.",
                    );
                } else {
                    self.waypoints_chat(format!("({}): {}", items.len(), items.join(" | ")));
                }
            }
            "add" | "new" | "set" => {
                let tokens: Vec<&str> = parts.collect();
                if tokens.is_empty() {
                    self.waypoints_chat("Usage: /wp add <name> [x y z] [color]");
                    return;
                }
                let Some((px, py, pz)) = self.current_player_block_pos() else {
                    self.waypoints_chat("Enter a world first to add a waypoint.");
                    return;
                };
                // Parse optional trailing color and optional trailing x y z coordinates.
                let mut end = tokens.len();
                let mut color = None;
                if end >= 2
                    && let Some(c) = parse_color(tokens[end - 1])
                {
                    color = Some(c);
                    end -= 1;
                }
                let (x, y, z) = if end >= 4
                    && let (Ok(tx), Ok(ty), Ok(tz)) = (
                        tokens[end - 3].parse::<i32>(),
                        tokens[end - 2].parse::<i32>(),
                        tokens[end - 1].parse::<i32>(),
                    ) {
                    end -= 3;
                    (tx, ty, tz)
                } else {
                    (px, py, pz)
                };
                let name = tokens[..end].join(" ");
                let world_key = self.waypoint_world_key();
                let dim = self.dim.id().to_owned();
                let wp = self
                    .ensure_waypoints()
                    .add(world_key, &dim, name, None, x, y, z, color, false);
                self.save_waypoints();
                self.sync_waypoints_ui();
                self.waypoints_chat(format!(
                    "Added '{}' [{}] at {} {} {} ({}).",
                    wp.name,
                    wp.initials,
                    wp.x,
                    wp.y,
                    wp.z,
                    dimension_label(&wp.dimension)
                ));
            }
            "del" | "delete" | "remove" | "rm" => {
                let query = parts.collect::<Vec<_>>().join(" ");
                let key = self.waypoint_world_key();
                let found = self
                    .ensure_waypoints()
                    .find_index(Some(&key), &query)
                    .map(|idx| {
                        let wp = &self.ensure_waypoints().waypoints[idx];
                        (wp.id.clone(), wp.name.clone())
                    });
                if let Some((id, name)) = found {
                    self.delete_waypoint(&id);
                    self.waypoints_chat(format!("Deleted waypoint '{name}'."));
                } else {
                    self.waypoints_chat(format!("Waypoint '{query}' not found."));
                }
            }
            "toggle" => {
                let query = parts.collect::<Vec<_>>().join(" ");
                if query.is_empty() {
                    self.toggle_waypoints_in_world();
                    return;
                }
                let key = self.waypoint_world_key();
                let found = self
                    .ensure_waypoints()
                    .find_index(Some(&key), &query)
                    .map(|idx| {
                        let wp = &self.ensure_waypoints().waypoints[idx];
                        (wp.id.clone(), wp.name.clone())
                    });
                if let Some((id, name)) = found {
                    let now = self.ensure_waypoints().toggle(&id).unwrap_or(false);
                    self.save_waypoints();
                    self.sync_waypoints_ui();
                    self.waypoints_chat(format!(
                        "Waypoint '{name}' is now {}.",
                        if now { "visible" } else { "hidden" }
                    ));
                } else {
                    self.waypoints_chat(format!("Waypoint '{query}' not found."));
                }
            }
            "tp" | "teleport" => {
                let query = parts.collect::<Vec<_>>().join(" ");
                let key = self.waypoint_world_key();
                let found = self
                    .ensure_waypoints()
                    .find_index(Some(&key), &query)
                    .map(|idx| self.ensure_waypoints().waypoints[idx].id.clone());
                if let Some(id) = found {
                    self.teleport_to_waypoint(&id);
                } else {
                    self.waypoints_chat(format!("Waypoint '{query}' not found."));
                }
            }
            _ => {
                self.waypoints_chat(
                    "Usage: /wp [add <name> [x y z] [color] | del <name> | toggle [name] | tp <name> | list | minimap | beacons | death | link | enable | disable]",
                );
            }
        }
    }
}
