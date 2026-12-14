use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prefs {
    pub privacy_blur: bool,
    pub notifications: bool,
    pub volume: f32,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            privacy_blur: false,
            notifications: true,
            volume: 1.0,
        }
    }
}

pub fn get_init_scripts(_prefs: &Prefs) -> Vec<String> {
    vec![
        include_str!("scripts/notification.js").to_string(),
        include_str!("scripts/overlay.js").to_string(),
        include_str!("scripts/privacy.js").to_string(),
        include_str!("scripts/agent.js").to_string(),
        include_str!("scripts/updater.js").to_string(),
    ]
}
