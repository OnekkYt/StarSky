//! Horizon's extras in the game (`docs/extras.md`); a native mod's minimap
//! (`native_minimap`: its tiles, image and HUD) and zoom (`native_zoom`) on the camera; clicks
//! and frame times for mods (`native_clicks`, `native_frame_rate`).
//! Each hook does nothing while its extra is off and no mod uses it.
#[path = "extras/magbook.rs"]
pub(in crate::game) mod magbook;
#[path = "extras/mouse_tweaks.rs"]
pub(in crate::game) mod mouse_tweaks;
#[path = "extras/reconnect.rs"]
mod reconnect;
#[path = "extras/sorting.rs"]
mod sorting;
#[path = "extras/waypoints.rs"]
pub(in crate::game) mod waypoints;

use super::{Dim, Game, Screen};
use horizon_client::{
    extras::{Corner, Cps, FpsCounter, fov_target},
    extras_hud::{self, Corners},
    hud::{HudBatch, MINIMAP_SPRITE},
    macros::{MacroEntry, MacroRunner, MacroStep, MacroStore, TriggerOutcome, macro_token},
    minimap::{self, Layer, Minimap, View},
    reconnect::Tracker,
    text::Text,
};
use std::time::{Duration, Instant};
use winit::event::MouseButton;

#[derive(Default)]
pub(super) struct ExtrasState {
    fps: FpsCounter,
    /// Left and right mouse buttons: held, and their clicks.
    mouse: [bool; 2],
    cps: [Cps; 2],
    minimap: Minimap,
    /// The dimension the minimap's tiles belong to.
    minimap_dim: Option<Dim>,
    /// Auto-reconnect's attempts at the current server.
    reconnect: Tracker,
    /// Captured before pre listeners; shared by the draw and post listeners.
    pub(super) frame_partial_ticks: Option<(f32, f32)>,
    /// Lazily loaded persistent client macros (`horizon-macros.json`).
    pub(super) macros: Option<MacroStore>,
    /// Non-blocking step & repeat runner for active macros.
    pub(super) macro_runner: MacroRunner,
    /// Integrated Mag Book HD reader, cloud sync, and companion protocol state.
    pub(in crate::game) magbook: magbook::MagBookGameState,
    /// Built-in Xaero-style Waypoints & Minimap state.
    pub(in crate::game) waypoints: waypoints::WaypointsGameState,
}
/// CPU time the minimap's tiles may take per frame.
const MINIMAP_BUDGET: Duration = Duration::from_micros(300);

impl Game<'_> {
    fn extras_now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }
    /// Mouse buttons while playing, for mods' clicks.
    pub(super) fn extras_mouse(&mut self, button: MouseButton, pressed: bool) {
        // Starling: the mods made for the old hooks hear it as a key (native_compat.rs).
        self.native_mouse_event(button, pressed);
        let i = match button {
            MouseButton::Left => 0,
            MouseButton::Right => 1,
            _ => return,
        };
        self.extras.mouse[i] = pressed;
        // For mods (`input.clicks-per-second`, `native_clicks`).
        if pressed {
            let now = self.extras_now();
            self.extras.cps[i].click(now);
        }
    }
    /// Once per frame: the frame's time, and keys let go behind screens.
    pub(super) fn extras_frame(&mut self, elapsed: Duration) {
        // Under agent control the window may lack focus without pausing.
        let focused = self.focused || self.control.is_some();
        let playing = self.screen == Screen::Playing && self.title.is_none() && focused;
        if !playing {
            self.extras.mouse = [false; 2];
        }
        self.tick_magbook();
        self.tick_starling_waypoints();
        if self.title.is_some() || self.player.is_none() {
            if self.extras.macro_runner.stop_all() {
                self.sync_macro_ui();
            }
        } else if playing {
            self.tick_macros();
        }
        self.update_minimap();
        // For mods (`render.frame-stats`, `native_frame_rate`).
        let now = self.extras_now();
        self.extras.fps.record(now, elapsed.as_secs_f32() * 1000.0);
        let (world_partial_tick, partial_tick) = self.frame_partial_ticks();
        self.extras.frame_partial_ticks = Some((world_partial_tick, partial_tick));
        self.native_render_frame_pre(elapsed, world_partial_tick, partial_tick);
        // Starling: the old hook, for the mods made for it (native_compat.rs).
        self.native_frame(elapsed);
        // A clear a mod asked for (in this frame's `RenderFrameEvent.Pre`, or after the last
        // frame was drawn) lands before this frame's particles are drawn, paused or not.
        self.apply_mod_particle_clear();
        self.pvp_frame();
        self.recipes_received_now();
    }

    pub(super) fn ensure_macros(&mut self) -> &mut MacroStore {
        self.extras.macros.get_or_insert_with(MacroStore::load)
    }

    pub(super) fn sync_macro_ui(&mut self) {
        #[cfg(target_os = "android")]
        {
            let macros = self.ensure_macros().macros.clone();
            let active_repeats = self.extras.macro_runner.active_repeat_ids();
            let hud_ids: Vec<String> = self
                .mobile
                .controls
                .settings
                .custom_buttons
                .iter()
                .filter_map(|btn| btn.key.strip_prefix("macro:").map(str::to_owned))
                .collect();
            self.mobile.ui.cached_macros = macros;
            self.mobile.ui.active_repeat_macros = active_repeats;
            self.mobile.ui.hud_macro_ids = hud_ids;
            self.mobile.ui.fullbright =
                self.settings.extras.fullbright && !self.settings.fullbright_held;
        }
    }

    pub(super) fn trigger_macro(&mut self, id_or_name: &str) -> bool {
        let Some(entry) = self.ensure_macros().find(id_or_name).cloned() else {
            return false;
        };
        let outcome = self.extras.macro_runner.trigger(&entry, Instant::now());
        match outcome {
            TriggerOutcome::Empty => {
                self.send_overlay_message(Text::literal(format!(
                    "Macro '{}' has no commands",
                    entry.name
                )));
            }
            TriggerOutcome::Ran => {
                self.send_overlay_message(Text::literal(format!("Macro: {}", entry.name)));
                self.tick_macros();
            }
            TriggerOutcome::RepeatStarted => {
                self.send_overlay_message(Text::literal(format!(
                    "Macro '{}': ON ({})",
                    entry.name,
                    entry.repeat_label()
                )));
                self.tick_macros();
            }
            TriggerOutcome::RepeatStopped => {
                self.send_overlay_message(Text::literal(format!("Macro '{}': OFF", entry.name)));
            }
        }
        self.sync_macro_ui();
        true
    }

    pub(super) fn stop_all_macros(&mut self) {
        if self.extras.macro_runner.stop_all() {
            self.send_overlay_message(Text::literal("Stopped all macros"));
        }
        self.sync_macro_ui();
    }

    pub(super) fn save_macro(
        &mut self,
        id: Option<&str>,
        name: String,
        commands: String,
        repeat_ms: u32,
    ) -> MacroEntry {
        let entry = self.ensure_macros().upsert(id, name, commands, repeat_ms);
        self.ensure_macros().save();
        // Keep any pinned HUD button label in sync with the edited macro name.
        #[cfg(target_os = "android")]
        {
            let tok = macro_token(&entry.id);
            let mut touched_hud = false;
            for btn in &mut self.mobile.controls.settings.custom_buttons {
                if btn.key == tok {
                    btn.custom_label = entry.name.clone();
                    touched_hud = true;
                }
            }
            if touched_hud {
                let _ = self.mobile.controls.settings.save();
                self.settings.touch = self.mobile.controls.settings.clone();
            }
        }
        if entry.repeat_ms == 0 {
            self.extras.macro_runner.stop(&entry.id);
        }
        self.sync_macro_ui();
        entry
    }

    pub(super) fn delete_macro(&mut self, id: &str) -> bool {
        let removed = self.ensure_macros().delete(id);
        if removed {
            self.ensure_macros().save();
            self.extras.macro_runner.stop(id);
            #[cfg(target_os = "android")]
            {
                let tok = macro_token(id);
                let before = self.mobile.controls.settings.custom_buttons.len();
                self.mobile
                    .controls
                    .settings
                    .custom_buttons
                    .retain(|b| b.key != tok);
                if self.mobile.controls.settings.custom_buttons.len() != before {
                    let _ = self.mobile.controls.settings.save();
                    self.settings.touch = self.mobile.controls.settings.clone();
                }
            }
            self.sync_macro_ui();
        }
        removed
    }

    pub(super) fn toggle_macro_hud_button(&mut self, id: &str) {
        let Some(entry) = self.ensure_macros().by_id(id).cloned() else {
            return;
        };
        #[cfg(target_os = "android")]
        {
            let tok = macro_token(&entry.id);
            if let Some(pos) = self
                .mobile
                .controls
                .settings
                .custom_buttons
                .iter()
                .position(|b| b.key == tok)
            {
                self.mobile.controls.settings.custom_buttons.remove(pos);
                let _ = self.mobile.controls.settings.save();
                self.settings.touch = self.mobile.controls.settings.clone();
                self.send_overlay_message(Text::literal(format!(
                    "Removed '{}' from HUD",
                    entry.name
                )));
            } else {
                let idx = self.mobile.controls.settings.custom_buttons.len();
                let mut btn = horizon_client::android_controls::CustomButton::new(tok, idx);
                btn.custom_label = entry.name.clone();
                self.mobile.controls.settings.custom_buttons.push(btn);
                let _ = self.mobile.controls.settings.save();
                self.settings.touch = self.mobile.controls.settings.clone();
                self.send_overlay_message(Text::literal(format!("Pinned '{}' to HUD", entry.name)));
            }
            self.sync_macro_ui();
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = (&entry, macro_token(&entry.id));
            self.send_overlay_message(Text::literal("HUD macro buttons are for Android touch."));
        }
    }

    pub(super) fn tick_macros(&mut self) {
        if self.extras.macros.is_none() {
            return;
        }
        let steps = {
            let store = self.extras.macros.as_ref().expect("loaded above");
            self.extras.macro_runner.poll(store, Instant::now())
        };
        for step in steps {
            match step {
                MacroStep::Chat(msg) => self.handle_chat_input(&msg),
                MacroStep::Fullbright => self.toggle_fullbright(),
                MacroStep::Slot(slot) => {
                    if slot < 9 {
                        self.selected = slot;
                    }
                }
                MacroStep::Token(tok) => {
                    #[cfg(target_os = "android")]
                    self.android_custom_token_tap(&tok);
                    #[cfg(not(target_os = "android"))]
                    self.run_macro_token_desktop(&tok);
                }
                MacroStep::Wait(_) => {}
            }
        }
    }

    #[cfg(not(target_os = "android"))]
    fn run_macro_token_desktop(&mut self, token: &str) {
        if token == "action:starling.fullbright" {
            self.toggle_fullbright();
            return;
        }
        let resolved = if let Some(mapping) = token.strip_prefix("action:") {
            horizon_client::keybinds::KeyBinds::default_of(mapping)
        } else {
            token
        };
        if let Some(key) = horizon_client::keybinds::key_code(resolved) {
            let _ = self.mapped_key(
                key,
                true,
                false,
                key,
                horizon_client::held::Source::Keyboard,
            );
            let _ = self.mapped_key(
                key,
                false,
                false,
                key,
                horizon_client::held::Source::Keyboard,
            );
        } else if let Some(button) = horizon_client::keybinds::mouse_button(resolved) {
            let _ = self.play_mouse(button, true);
            let _ = self.play_mouse(button, false);
        }
    }

    /// Client-side `/fullbright` (`/fb`) and `/macro` commands intercepted before sending to servers.
    pub(super) fn handle_starling_client_command(&mut self, message: &str) -> bool {
        let Some(rest) = message.strip_prefix('/') else {
            return false;
        };
        let mut parts = rest.split_whitespace();
        let Some(cmd) = parts.next() else {
            return false;
        };
        if cmd.eq_ignore_ascii_case("fullbright") || cmd.eq_ignore_ascii_case("fb") {
            self.toggle_fullbright();
            return true;
        }
        if cmd.eq_ignore_ascii_case("magbook")
            || cmd.eq_ignore_ascii_case("mangabook")
            || cmd.eq_ignore_ascii_case("mb")
        {
            let rest_args = rest[cmd.len()..].trim();
            self.handle_magbook_command(rest_args);
            return true;
        }
        if cmd.eq_ignore_ascii_case("wp") || cmd.eq_ignore_ascii_case("waypoints") {
            let rest_args = rest[cmd.len()..].trim();
            self.handle_waypoints_command(rest_args);
            return true;
        }
        if !cmd.eq_ignore_ascii_case("macro") && !cmd.eq_ignore_ascii_case("macros") {
            return false;
        }
        let sub = parts.next().unwrap_or("list");
        match sub.to_ascii_lowercase().as_str() {
            "list" => {
                let names: Vec<String> = self
                    .ensure_macros()
                    .macros
                    .iter()
                    .map(|m| {
                        if m.repeat_ms > 0 {
                            format!("{} [{}]: {}", m.name, m.repeat_label(), m.commands)
                        } else {
                            format!("{}: {}", m.name, m.commands)
                        }
                    })
                    .collect();
                let line = if names.is_empty() {
                    "No macros saved. Use /macro add <name> <commands>".to_owned()
                } else {
                    format!("Macros ({}): {}", names.len(), names.join(" | "))
                };
                self.system_message(Text::literal(line));
            }
            "stop" => {
                self.stop_all_macros();
            }
            "run" => {
                let target = parts.collect::<Vec<_>>().join(" ");
                if target.is_empty() {
                    self.system_message(Text::literal("Usage: /macro run <name>"));
                } else if !self.trigger_macro(&target) {
                    self.system_message(Text::literal(format!("Macro '{target}' not found.")));
                }
            }
            "add" => {
                let Some(name) = parts.next() else {
                    self.system_message(Text::literal("Usage: /macro add <name> <commands...>"));
                    return true;
                };
                let commands = parts.collect::<Vec<_>>().join(" ");
                if commands.is_empty() {
                    self.system_message(Text::literal("Usage: /macro add <name> <commands...>"));
                    return true;
                }
                let existing_id = self.ensure_macros().find(name).map(|m| m.id.clone());
                let saved = self.save_macro(existing_id.as_deref(), name.to_owned(), commands, 0);
                self.system_message(Text::literal(format!(
                    "Saved macro '{}': {}",
                    saved.name, saved.commands
                )));
            }
            "del" | "delete" | "remove" => {
                let target = parts.collect::<Vec<_>>().join(" ");
                let id = self.ensure_macros().find(&target).map(|m| m.id.clone());
                if let Some(id) = id
                    && self.delete_macro(&id)
                {
                    self.system_message(Text::literal(format!("Deleted macro '{target}'.")));
                } else {
                    self.system_message(Text::literal(format!("Macro '{target}' not found.")));
                }
            }
            "hud" => {
                let target = parts.collect::<Vec<_>>().join(" ");
                let id = self.ensure_macros().find(&target).map(|m| m.id.clone());
                if let Some(id) = id {
                    self.toggle_macro_hud_button(&id);
                } else {
                    self.system_message(Text::literal(format!("Macro '{target}' not found.")));
                }
            }
            other => {
                if !self.trigger_macro(other) {
                    self.system_message(Text::literal(
                        "Usage: /macro list | run <name> | add <name> <cmds> | del <name> | hud <name> | stop",
                    ));
                }
            }
        }
        true
    }
    /// The frame counter for mods: fps, min, 1% low.
    pub(super) fn frame_reading(&self) -> (u32, u32, u32) {
        let r = self.extras.fps.reading();
        (r.fps, r.min, r.low)
    }
    /// Attack and use clicks in the last second.
    pub(super) fn click_reading(&mut self) -> (u32, u32) {
        let now = self.extras_now();
        let [l, r] = &mut self.extras.cps;
        (l.per_second(now) as u32, r.per_second(now) as u32)
    }
    /// Whether the attack and use buttons are held.
    pub(super) fn mouse_held(&self) -> [bool; 2] {
        self.extras.mouse
    }
    /// The minimap a mod shows (`native_minimap`): its corner, its side
    /// in GUI pixels and its view of the player.
    fn minimap_shown(&self) -> Option<(Corner, f32, View)> {
        let p = self.player.as_ref()?;
        if self.title.is_some() || self.ui.hide_gui {
            return None;
        }
        let m = self.minimap_wanted()?;
        let view = View {
            x: p.position.x,
            z: p.position.z,
            yaw: self.yaw,
            rotate: m.rotate,
            blocks_per_pixel: m.blocks_per_pixel,
            round: m.round,
        };
        Some((m.corner, m.size, view))
    }
    /// The minimap shown: a native mod's (`native_minimap`), else the built-in Waypoints minimap.
    fn minimap_wanted(&self) -> Option<mod_api::Minimap> {
        self.native_minimap_now()
            .or_else(|| self.waypoints_minimap_spec())
    }
    /// Refresh the minimap's tiles within the frame budget, recompose its
    /// image when the view or a tile changed, and queue the upload.
    fn update_minimap(&mut self) {
        let Some((_, _, view)) = self.minimap_shown() else {
            if self.minimap_wanted().is_none() || self.player.is_none() {
                self.extras.minimap.clear();
                self.extras.minimap_dim = None;
            }
            return;
        };
        if self.extras.minimap_dim != Some(self.dim) {
            self.extras.minimap.clear();
            self.extras.minimap_dim = Some(self.dim);
        }
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let head = (p.position.y + f64::from(p.dimensions.eye_height)).floor() as i32;
        let (bx, bz) = (view.x.floor() as i32, view.z.floor() as i32);
        // Underground, under a roof or in the Nether: the floor around the player.
        let covered = self.world.light(bx, head, bz) >> 4 == 0;
        let layer = if self.world.shape.has_ceiling || covered {
            Layer::Below(head)
        } else {
            Layer::Surface
        };
        // The chunks the image can reach (its corners when it turns).
        let reach = minimap::SIZE as f32 / 2.0 * view.blocks_per_pixel * std::f32::consts::SQRT_2;
        let radius = ((reach / 16.0).ceil() as i32 + 1).min(self.settings.render_distance.max(2));
        self.extras.minimap.update(
            &self.world,
            self.res.facts(),
            (bx >> 4, bz >> 4),
            radius,
            layer,
            MINIMAP_BUDGET,
        );
        if !self.extras.minimap.compose(view) {
            return;
        }
        let Some(rect) = self.gui.atlas.sprites.get(MINIMAP_SPRITE).copied() else {
            return;
        };
        let (w, h) = (self.gui.atlas.width as f32, self.gui.atlas.height as f32);
        self.map_patches.push(horizon_client::font::Patch {
            x: (rect.u0 * w).round() as u32,
            y: (rect.v0 * h).round() as u32,
            width: minimap::SIZE as u32,
            height: minimap::SIZE as u32,
            rgba: self.extras.minimap.image.clone(),
        });
    }
    /// A mod's zoom in effect (`native_zoom`): (factor, smooth, turning
    /// scale); none is 1.
    fn zoom_now(&self) -> (f32, bool, f64) {
        self.native_zoom_now().map_or((1.0, true, 1.0), |z| {
            (z.factor, z.smooth, f64::from(z.turn))
        })
    }
    /// The field-of-view modifier target, divided by a smooth zoom.
    pub(super) fn zoomed_fov_target(&self, vanilla: f32) -> f32 {
        match self.zoom_now() {
            (factor, true, _) => fov_target(vanilla, factor),
            _ => vanilla,
        }
    }
    /// The field of view in degrees, divided by an instant zoom.
    pub(super) fn zoomed_fov_degrees(&self, fov: f32) -> f32 {
        match self.zoom_now() {
            (factor, false, _) => fov / factor,
            _ => fov,
        }
    }
    /// Mouse turning while zoomed.
    pub(super) fn zoom_turn_scale(&self) -> f64 {
        self.zoom_now().2
    }
    /// The minimap, 3D waypoints, and mods' corner panels, in the HUD layer (hidden with F1
    /// by the caller). The top left corner gives way to the debug screen.
    pub(super) fn draw_extras(&mut self, batch: &mut HudBatch) {
        // Draw 3D projected in-world waypoint beacons first so HUD corners sit cleanly above them.
        self.draw_waypoints_in_world(batch);
        let map = self.minimap_shown();
        let visible = |corner| !(self.debug && corner == Corner::TopLeft);
        let top_right = self.effect_rows_height();
        let mut corners = Corners::new(batch.width, batch.height, top_right);
        let mut minimap_placed = None;
        if let Some((map_corner, map_size, view)) = map
            && visible(map_corner)
            && !self.extras.minimap.image.is_empty()
            && let Some(image) = self.gui.atlas.sprites.get(MINIMAP_SPRITE).copied()
        {
            let (map_x, map_y) = Corners::new(batch.width, batch.height, top_right)
                .place(map_corner, map_size, map_size);
            let (arrow, north) = if view.rotate {
                (0.0, Some(view.north()))
            } else {
                (180.0 + view.yaw, None)
            };
            let look = extras_hud::MinimapLook {
                corner: map_corner,
                size: map_size,
                image,
                arrow,
                north,
            };
            extras_hud::draw_minimap(batch, &self.gui.atlas, &mut corners, &look);
            minimap_placed = Some((map_corner, map_x, map_y, map_size, view));
        }
        if let Some((map_corner, map_x, map_y, map_size, view)) = minimap_placed {
            self.draw_waypoints_minimap_overlay(
                batch,
                &mut corners,
                map_corner,
                map_x,
                map_y,
                map_size,
                view,
            );
        }
        self.draw_pvp_hud(batch, &mut corners);
        self.native_render_gui_post(batch, &mut corners);
        // Starling: the old hook, for the mods made for it (native_compat.rs).
        self.native_hud(batch, &mut corners);
    }
    /// The height the status effect icons take at the top right
    /// (`Hud.extractEffects`: beneficial at y 1, harmful at y 26).
    fn effect_rows_height(&self) -> f32 {
        let effects = &self.potions.effects.list;
        if effects.is_empty() || self.screen != Screen::Playing || self.pvp_effects_shown() {
            return 0.0;
        }
        let harmful = effects.iter().any(|e| {
            horizon_client::brewing::effect(e.id)
                .is_some_and(|d| d.category != horizon_client::brewing::Category::Beneficial)
        });
        if harmful { 50.0 } else { 25.0 }
    }
}
