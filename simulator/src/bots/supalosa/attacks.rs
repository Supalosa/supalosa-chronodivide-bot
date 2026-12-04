use crate::Tick;
use serde::Deserialize;
use std::sync::LazyLock;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CompositionSpec {
    pub units: Vec<(String, u32)>,
    pub minimum_units: u32,
    pub maximum_units: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AttackPlan {
    pub attack_cooldown: Tick,
    pub unexplored_base_cooldown: Tick,
    pub compositions: Vec<CompositionSpec>,
}

pub(super) fn attack_plan() -> &'static AttackPlan {
    static PLAN: LazyLock<AttackPlan> = LazyLock::new(|| {
        serde_json::from_str(include_str!("attacks.json")).expect("valid scripted attack plan")
    });
    &PLAN
}
