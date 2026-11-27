//! Persistent client macros (`horizon-macros.json`) and non-blocking step runner.
//!
//! Each macro runs one or more `;` / newline-separated steps:
//! - Normal chat or `/commands` (e.g. `/home`, `/spawn`, `gg`)
//! - `@fullbright` / `@fb` — toggle Fullbright
//! - `@slot:1`..`@slot:9` — select a hotbar slot
//! - `@wait:<ms>` — pause between steps (10..=60000 ms) without blocking gameplay
//! - `@attack`, `@use`, `@jump`, `@sneak`, `@sprint`, `@swap`, `@drop`, `@inv`, `@f1`, `@f3`, `@f5`
//! - `@key:<token>` — fire any `android_controls` key, mouse, or `action:` token
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    time::{Duration, Instant},
};

pub const FILE_NAME: &str = "horizon-macros.json";
pub const REPEAT_PRESETS_MS: [u32; 6] = [0, 250, 500, 1000, 2000, 5000];
const MAX_STEPS_PER_POLL: usize = 16;
const MAX_QUEUED_STEPS: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroEntry {
    pub id: String,
    pub name: String,
    pub commands: String,
    /// `0` = one-shot, `> 0` = toggleable repeating interval in milliseconds.
    #[serde(default)]
    pub repeat_ms: u32,
}

impl MacroEntry {
    pub fn token(&self) -> String {
        macro_token(&self.id)
    }

    pub fn repeat_label(&self) -> String {
        repeat_label(self.repeat_ms)
    }
}

pub fn macro_token(id: &str) -> String {
    format!("macro:{id}")
}

pub fn repeat_label(ms: u32) -> String {
    if ms == 0 {
        "Once".to_owned()
    } else if ms < 1000 {
        format!("{ms}ms")
    } else if ms.is_multiple_of(1000) {
        format!("{}s", ms / 1000)
    } else {
        format!("{:.2}s", ms as f32 / 1000.0)
    }
}

pub fn next_repeat_ms(current: u32) -> u32 {
    let idx = REPEAT_PRESETS_MS
        .iter()
        .position(|&v| v == current)
        .map_or(0, |i| (i + 1) % REPEAT_PRESETS_MS.len());
    REPEAT_PRESETS_MS[idx]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MacroStep {
    Chat(String),
    Fullbright,
    Slot(usize),
    Wait(u32),
    Token(String),
}

/// Parses a semicolon- or newline-separated macro command script into executable steps.
pub fn parse_steps(commands: &str) -> Vec<MacroStep> {
    let mut out = Vec::new();
    for raw in commands.split([';', '\n']) {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        if let Some(directive) = part.strip_prefix('@') {
            let trimmed = directive.trim();
            let lower = trimmed.to_ascii_lowercase();
            if lower == "fullbright" || lower == "fb" {
                out.push(MacroStep::Fullbright);
            } else if let Some(rest) = lower.strip_prefix("wait:") {
                if let Ok(ms) = rest.trim().parse::<u32>() {
                    out.push(MacroStep::Wait(ms.clamp(10, 60_000)));
                }
            } else if let Some(rest) = lower.strip_prefix("slot:") {
                if let Ok(slot) = rest.trim().parse::<usize>()
                    && (1..=9).contains(&slot)
                {
                    out.push(MacroStep::Slot(slot - 1));
                }
            } else if trimmed.len() >= 4 && trimmed[..4].eq_ignore_ascii_case("key:") {
                let tok = trimmed[4..].trim();
                if !tok.is_empty() {
                    out.push(MacroStep::Token(tok.to_owned()));
                }
            } else {
                let mapped = match lower.as_str() {
                    "attack" | "lmb" => Some("action:key.attack"),
                    "use" | "rmb" => Some("action:key.use"),
                    "jump" => Some("action:key.jump"),
                    "sneak" | "crouch" => Some("action:key.sneak"),
                    "sprint" => Some("action:key.sprint"),
                    "swap" | "offhand" => Some("action:key.swapOffhand"),
                    "drop" => Some("action:key.drop"),
                    "inv" | "inventory" => Some("action:key.inventory"),
                    "f1" | "hud" => Some("action:key.toggleGui"),
                    "f3" | "debug" => Some("action:key.debug.overlay"),
                    "f5" | "perspective" => Some("action:key.togglePerspective"),
                    "pick" => Some("action:key.pickItem"),
                    _ => None,
                };
                if let Some(tok) = mapped {
                    out.push(MacroStep::Token(tok.to_owned()));
                }
            }
        } else {
            out.push(MacroStep::Chat(part.to_owned()));
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroStore {
    pub macros: Vec<MacroEntry>,
}

impl Default for MacroStore {
    fn default() -> Self {
        Self {
            macros: vec![
                MacroEntry {
                    id: "fullbright".into(),
                    name: "Fullbright".into(),
                    commands: "@fullbright".into(),
                    repeat_ms: 0,
                },
                MacroEntry {
                    id: "perspective".into(),
                    name: "Perspective".into(),
                    commands: "@f5".into(),
                    repeat_ms: 0,
                },
                MacroEntry {
                    id: "home".into(),
                    name: "Home".into(),
                    commands: "/home".into(),
                    repeat_ms: 0,
                },
                MacroEntry {
                    id: "spawn".into(),
                    name: "Spawn".into(),
                    commands: "/spawn".into(),
                    repeat_ms: 0,
                },
                MacroEntry {
                    id: "gg".into(),
                    name: "GG".into(),
                    commands: "gg".into(),
                    repeat_ms: 0,
                },
            ],
        }
    }
}

impl MacroStore {
    pub fn load() -> Self {
        Self::load_in(Path::new("."))
    }

    pub fn load_in(dir: &Path) -> Self {
        let path = dir.join(FILE_NAME);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str::<Self>(&text).unwrap_or_default()
    }

    pub fn save(&self) {
        self.save_in(Path::new("."));
    }

    pub fn save_in(&self, dir: &Path) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(dir.join(FILE_NAME), json);
        }
    }

    pub fn by_id(&self, id: &str) -> Option<&MacroEntry> {
        self.macros.iter().find(|m| m.id == id)
    }

    pub fn find(&self, id_or_name: &str) -> Option<&MacroEntry> {
        let needle = id_or_name.trim();
        self.macros
            .iter()
            .find(|m| m.id.eq_ignore_ascii_case(needle) || m.name.eq_ignore_ascii_case(needle))
    }

    fn next_id(&self, name: &str) -> String {
        let base: String = name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
            .take(16)
            .collect();
        let prefix = if base.is_empty() {
            "macro".to_owned()
        } else {
            base
        };
        if self.by_id(&prefix).is_none() {
            return prefix;
        }
        for n in 2..=9999 {
            let candidate = format!("{prefix}_{n}");
            if self.by_id(&candidate).is_none() {
                return candidate;
            }
        }
        format!("{prefix}_{}", self.macros.len() + 1)
    }

    pub fn upsert(
        &mut self,
        id: Option<&str>,
        name: String,
        commands: String,
        repeat_ms: u32,
    ) -> MacroEntry {
        let clean_name = name.trim();
        let final_name = if clean_name.is_empty() {
            "Macro".to_owned()
        } else {
            clean_name.to_owned()
        };
        let final_commands = commands.trim().to_owned();
        if let Some(existing_id) = id
            && let Some(entry) = self.macros.iter_mut().find(|m| m.id == existing_id)
        {
            entry.name = final_name;
            entry.commands = final_commands;
            entry.repeat_ms = repeat_ms;
            return entry.clone();
        }
        let new_id = self.next_id(&final_name);
        let entry = MacroEntry {
            id: new_id,
            name: final_name,
            commands: final_commands,
            repeat_ms,
        };
        self.macros.push(entry.clone());
        entry
    }

    pub fn delete(&mut self, id: &str) -> bool {
        let before = self.macros.len();
        self.macros.retain(|m| m.id != id);
        self.macros.len() != before
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerOutcome {
    Empty,
    Ran,
    RepeatStarted,
    RepeatStopped,
}

#[derive(Default)]
pub struct MacroRunner {
    queue: VecDeque<MacroStep>,
    next_step_at: Option<Instant>,
    repeats: BTreeMap<String, Instant>,
}

impl MacroRunner {
    pub fn trigger(&mut self, entry: &MacroEntry, now: Instant) -> TriggerOutcome {
        let steps = parse_steps(&entry.commands);
        if steps.is_empty() {
            return TriggerOutcome::Empty;
        }
        if entry.repeat_ms > 0 {
            if self.repeats.remove(&entry.id).is_some() {
                return TriggerOutcome::RepeatStopped;
            }
            self.enqueue(steps);
            self.repeats.insert(
                entry.id.clone(),
                now + Duration::from_millis(u64::from(entry.repeat_ms.max(50))),
            );
            return TriggerOutcome::RepeatStarted;
        }
        self.enqueue(steps);
        TriggerOutcome::Ran
    }

    fn enqueue(&mut self, steps: Vec<MacroStep>) {
        for step in steps {
            if self.queue.len() >= MAX_QUEUED_STEPS {
                break;
            }
            self.queue.push_back(step);
        }
    }

    pub fn stop(&mut self, id: &str) {
        self.repeats.remove(id);
    }

    pub fn stop_all(&mut self) -> bool {
        let had = !self.repeats.is_empty() || !self.queue.is_empty();
        self.repeats.clear();
        self.queue.clear();
        self.next_step_at = None;
        had
    }

    pub fn is_repeating(&self, id: &str) -> bool {
        self.repeats.contains_key(id)
    }

    pub fn active_repeat_ids(&self) -> Vec<String> {
        self.repeats.keys().cloned().collect()
    }

    pub fn has_active_repeats(&self) -> bool {
        !self.repeats.is_empty()
    }

    pub fn poll(&mut self, store: &MacroStore, now: Instant) -> Vec<MacroStep> {
        // Schedule any due repeating macros whose entries still exist.
        let due: Vec<String> = self
            .repeats
            .iter()
            .filter_map(|(id, &at)| (now >= at).then(|| id.clone()))
            .collect();
        for id in due {
            let Some(entry) = store.by_id(&id) else {
                self.repeats.remove(&id);
                continue;
            };
            if entry.repeat_ms == 0 {
                self.repeats.remove(&id);
                continue;
            }
            let steps = parse_steps(&entry.commands);
            if steps.is_empty() {
                self.repeats.remove(&id);
                continue;
            }
            self.enqueue(steps);
            self.repeats.insert(
                id,
                now + Duration::from_millis(u64::from(entry.repeat_ms.max(50))),
            );
        }

        let mut ready = Vec::new();
        while ready.len() < MAX_STEPS_PER_POLL {
            if let Some(until) = self.next_step_at {
                if now < until {
                    break;
                }
                self.next_step_at = None;
            }
            let Some(step) = self.queue.pop_front() else {
                break;
            };
            if let MacroStep::Wait(ms) = step {
                self.next_step_at = Some(now + Duration::from_millis(u64::from(ms)));
                break;
            }
            ready.push(step);
        }
        ready
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chat_commands_actions_slots_and_waits() {
        let steps = parse_steps("/home; @wait:250; @slot:3; @use; @fullbright; @key:key.keyboard.f; gg");
        assert_eq!(
            steps,
            vec![
                MacroStep::Chat("/home".into()),
                MacroStep::Wait(250),
                MacroStep::Slot(2),
                MacroStep::Token("action:key.use".into()),
                MacroStep::Fullbright,
                MacroStep::Token("key.keyboard.f".into()),
                MacroStep::Chat("gg".into()),
            ]
        );
    }

    #[test]
    fn runner_respects_wait_and_toggles_repeats() {
        let mut store = MacroStore::default();
        let delayed = store.upsert(
            None,
            "Combo".into(),
            "@slot:1; @wait:100; @use".into(),
            0,
        );
        let loop_entry = store.upsert(None, "Ping".into(), "/ping".into(), 200);
        let mut runner = MacroRunner::default();
        let t0 = Instant::now();

        assert_eq!(runner.trigger(&delayed, t0), TriggerOutcome::Ran);
        assert_eq!(runner.poll(&store, t0), vec![MacroStep::Slot(0)]);
        assert!(runner.poll(&store, t0 + Duration::from_millis(50)).is_empty());
        assert_eq!(
            runner.poll(&store, t0 + Duration::from_millis(120)),
            vec![MacroStep::Token("action:key.use".into())]
        );

        assert_eq!(
            runner.trigger(&loop_entry, t0),
            TriggerOutcome::RepeatStarted
        );
        assert!(runner.is_repeating(&loop_entry.id));
        assert_eq!(runner.poll(&store, t0), vec![MacroStep::Chat("/ping".into())]);
        assert!(runner.poll(&store, t0 + Duration::from_millis(100)).is_empty());
        assert_eq!(
            runner.poll(&store, t0 + Duration::from_millis(250)),
            vec![MacroStep::Chat("/ping".into())]
        );
        assert_eq!(
            runner.trigger(&loop_entry, t0 + Duration::from_millis(260)),
            TriggerOutcome::RepeatStopped
        );
        assert!(!runner.is_repeating(&loop_entry.id));
    }

    #[test]
    fn store_persists_and_deletes_in_directory() {
        let dir = std::env::temp_dir().join(format!("starling-macros-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut store = MacroStore::load_in(&dir);
        assert!(store.by_id("fullbright").is_some());
        let added = store.upsert(None, "Warp Shop".into(), "/warp shop".into(), 0);
        store.save_in(&dir);

        let reloaded = MacroStore::load_in(&dir);
        assert_eq!(reloaded.by_id(&added.id), Some(&added));
        let mut edited = reloaded;
        assert!(edited.delete(&added.id));
        edited.save_in(&dir);
        assert!(MacroStore::load_in(&dir).by_id(&added.id).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
