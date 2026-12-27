//! What a press does on key types with no press meaning of their own: a game action, or nothing.

use serde_json::Value;

use crate::style;

pub mod keys {
    pub const PRESS_KIND: &str = "press_kind";
    pub const PRESS_ACTION: &str = "press_action";
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PressSettings {
    pub kind: Option<String>,
    pub action: Option<String>,
}

impl PressSettings {
    #[must_use]
    pub fn from_settings(settings: &Value) -> Self {
        let owned = |key: &str| style::text(settings, key).map(str::to_owned);
        Self {
            kind: owned(keys::PRESS_KIND),
            action: owned(keys::PRESS_ACTION),
        }
    }

    /// Keyboard shortcuts are not dispatched (B3): a legacy
    /// `press_kind = "keys"` / `press_keys` setting is neutralised to
    /// [`PressAction::Nothing`] rather than sending synthetic input.
    /// Only an explicit `press_kind = "game"` fires: a lone stored
    /// `press_action` (the residue of a shortcut binding in saved
    /// edits, e.g. Health's old "v" — tester, 26 Dec 2026) is inert,
    /// never inferred as a chosen game action.
    #[must_use]
    pub fn action(&self) -> PressAction {
        match self.kind.as_deref() {
            Some("game") => self
                .action
                .clone()
                .map_or(PressAction::Nothing, PressAction::Game),
            // Absent, "keys" (legacy shortcut), "none", unknown.
            _ => PressAction::Nothing,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PressAction {
    Nothing,
    Game(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn legacy_shortcut_settings_are_neutralised() {
        let action = |settings| PressSettings::from_settings(&settings).action();
        assert_eq!(action(json!({})), PressAction::Nothing);
        assert_eq!(
            action(json!({ "press_action": "v_lights" })),
            PressAction::Nothing,
            "a lone press_action with no explicit game kind is legacy residue"
        );
        assert_eq!(
            action(json!({ "press_action": "v" })),
            PressAction::Nothing,
            "Health's old V binding, lone-field form"
        );
        assert_eq!(
            action(json!({ "press_kind": "game", "press_action": "v_lights" })),
            PressAction::Game("v_lights".to_owned())
        );
        // The shipped V binding and every other legacy shortcut: inert,
        // whether the kind names it, the keys stand alone, or a game
        // action also happens to be stored beside them.
        for settings in [
            json!({ "press_keys": "v" }),
            json!({ "press_keys": "Ctrl+F5" }),
            json!({ "press_kind": "keys", "press_keys": "v" }),
            json!({ "press_kind": "keys", "press_action": "v_lights", "press_keys": "v" }),
            json!({ "press_kind": "none", "press_action": "v_lights" }),
            json!({ "press_kind": "bogus", "press_action": "v_lights", "press_keys": "v" }),
        ] {
            assert_eq!(action(settings.clone()), PressAction::Nothing, "{settings}");
        }
    }
}
