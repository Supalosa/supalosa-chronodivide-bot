//! Ready-to-use controllers for the simulator. Custom controllers implement [`Bot`].
use crate::Bot;
use serde::Deserialize;
use std::str::FromStr;

mod supalosa;
pub use supalosa::{ScriptedPersona, SupalosaBot};

/// Built-in choices for launchers. An empty slot can stay idle or accept external commands.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum Controller {
    #[default]
    Idle,
    Supalosa,
    Scripted(ScriptedPersona),
}

impl Controller {
    pub fn create(self) -> Option<Box<dyn Bot>> {
        match self {
            Self::Idle => None,
            Self::Supalosa => Some(Box::new(SupalosaBot::default())),
            Self::Scripted(persona) => Some(Box::new(SupalosaBot::default().with_persona(persona))),
        }
    }
}

impl FromStr for Controller {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "idle" => Ok(Self::Idle),
            "supalosa" => Ok(Self::Supalosa),
            _ => value.parse().map(Self::Scripted).map_err(|_| {
                format!(
                    "Unknown controller {value:?}, expected idle, supalosa, infantry-rush, turtle, air, or tank-mass"
                )
            }),
        }
    }
}
