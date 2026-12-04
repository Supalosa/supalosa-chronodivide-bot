use super::attacks::CompositionSpec;
use crate::Tick;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, str::FromStr, sync::LazyLock};

/// Optional scripted opponents for native matches.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScriptedPersona {
    InfantryRush,
    Turtle,
    Air,
    TankMass,
}

impl FromStr for ScriptedPersona {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "infantry-rush" => Ok(Self::InfantryRush),
            "turtle" => Ok(Self::Turtle),
            "air" => Ok(Self::Air),
            "tank-mass" => Ok(Self::TankMass),
            _ => Err(format!("Unknown scripted persona {value:?}")),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Plan {
    pub opening: Vec<(usize, Vec<String>)>,
    pub waves: Vec<CompositionSpec>,
    pub attack_cooldown: Tick,
    pub initial_decay_delay: Tick,
}

static PLANS: LazyLock<BTreeMap<ScriptedPersona, Plan>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("personas.json")).expect("valid scripted personas")
});

impl ScriptedPersona {
    pub(super) fn plan(self) -> &'static Plan {
        &PLANS[&self]
    }
}
