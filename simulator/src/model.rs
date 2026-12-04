use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type UnitId = u32;
pub type PlayerId = u8;
pub type Tick = u32;

pub const NEUTRAL_PLAYER: PlayerId = 2;
pub const TICK_LIMIT: Tick = 18_000;
pub const BASE_TICK_RATE: u32 = 15;
pub const AIRCRAFT: u8 = 1;
pub const BUILDING: u8 = 2;
pub const INFANTRY: u8 = 3;
pub const VEHICLE: u8 = 7;
pub const QUEUE_COUNT: usize = 6;

#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    pub fn distance_squared(self, other: Self) -> i64 {
        let dx = i64::from(self.x) - i64::from(other.x);
        let dy = i64::from(self.y) - i64::from(other.y);
        dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scenario {
    pub map: MapSpec,
    pub rules: Vec<ObjectRule>,
    pub general: GeneralRules,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MapSpec {
    pub name: String,
    pub digest: String,
    pub width: i32,
    pub height: i32,
    #[serde(
        default,
        rename = "isometricRowOffset",
        skip_serializing_if = "Option::is_none"
    )]
    pub isometric_row_offset: Option<i32>,
    pub starts: Vec<Point>,
    pub tiles: Vec<TileSpec>,
    pub resources: Vec<ResourceSpec>,
    #[serde(default, rename = "oreSpawners", skip_serializing_if = "Vec::is_empty")]
    pub ore_spawners: Vec<OreSpawnerSpec>,
    #[serde(
        default,
        rename = "neutralUnits",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub neutral_units: Vec<NeutralUnitSpec>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct NeutralUnitSpec {
    pub name: String,
    pub tile: Point,
    pub hp: i32,
    #[serde(default)]
    pub offset: [f64; 2],
    #[serde(default)]
    pub heading: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OreSpawnerSpec {
    #[serde(flatten)]
    pub point: Point,
    pub interval_ticks: Tick,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrushableWallSpec {
    pub land: u8,
    pub infantry_passable: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct TileSpec {
    #[serde(flatten)]
    pub point: Point,
    pub passable: bool,
    #[serde(
        default,
        rename = "infantryPassable",
        skip_serializing_if = "Option::is_none"
    )]
    pub infantry_passable: Option<bool>,
    #[serde(
        default,
        rename = "terrainOccupiedSubcells",
        skip_serializing_if = "Option::is_none"
    )]
    pub terrain_occupied_subcells: Option<u8>,
    #[serde(
        default,
        rename = "crushableWall",
        skip_serializing_if = "Option::is_none"
    )]
    pub crushable_wall: Option<CrushableWallSpec>,
    pub land: u8,
    #[serde(default)]
    pub elevation: i16,
    #[serde(default)]
    pub slope: bool,
    #[serde(default, rename = "rampType", skip_serializing_if = "Option::is_none")]
    pub ramp_type: Option<u8>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct ResourceSpec {
    #[serde(flatten)]
    pub point: Point,
    pub ore: u32,
    pub gems: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeneralRules {
    pub build_speed: f64,
    pub build_up: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_enough: Option<f64>,
    #[serde(default)]
    pub normal_targeting_delay: Option<Tick>,
    #[serde(default)]
    pub guard_area_targeting_delay: Option<Tick>,
    #[serde(default)]
    pub ore_search_radius: Option<i32>,
    #[serde(default)]
    pub harvester_too_far_distance: Option<f64>,
    #[serde(default)]
    pub veterancy: Option<VeterancyRules>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elevation_range: Option<ElevationRangeRules>,
    #[serde(default)]
    pub threat: Option<ThreatWeights>,
    #[serde(default)]
    pub building_repair: BuildingRepairRules,
    #[serde(default)]
    pub debris: Option<DebrisRules>,
    #[serde(default)]
    pub production: Option<ProductionRules>,
    #[serde(default)]
    pub crew: Option<CrewRules>,
    pub base_units: Vec<String>,
    pub prerequisite_groups: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ElevationRangeRules {
    pub increment: f64,
    pub increment_bonus: f64,
    pub bonus_cap: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrewRules {
    pub refund_percent: f64,
    pub engineer: String,
    pub countries: BTreeMap<String, CountryCrew>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CountryCrew {
    pub infantry: String,
    pub divisor: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionRules {
    pub multiple_factory: f64,
    pub low_power_penalty_modifier: f64,
    pub min_low_power_speed: f64,
    pub max_low_power_speed: f64,
    pub wall_build_speed_coefficient: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DebrisRules {
    pub idle_action_frequency: f64,
    pub sources: BTreeMap<String, DebrisSource>,
    pub fragments: BTreeMap<String, DebrisFragmentRule>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DebrisSource {
    pub min: u32,
    pub max: u32,
    pub fragments: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DebrisFragmentRule {
    pub duration: Tick,
    pub elasticity: f64,
    pub max_xy_speed: f64,
    pub min_z_speed: f64,
    pub max_z_speed: f64,
    pub damage: f64,
    pub radius: f64,
    pub splash_edge: f64,
    pub prone_damage: f64,
    pub verses: Vec<f64>,
    pub smudge_choices: usize,
    #[serde(default)]
    pub smudge_dimensions: Vec<[i32; 2]>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildingRepairRules {
    pub rate_minutes: f64,
    pub repaired_fraction_cost: f64,
    pub hit_points_per_pulse: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreatWeights {
    pub my_effectiveness: f64,
    pub target_effectiveness: f64,
    pub special: f64,
    pub strength: f64,
    pub distance: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct VeterancyRules {
    pub ratio: f64,
    pub cap: u8,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VeteranBonuses {
    pub speed: f64,
    pub armor: f64,
    pub damage: f64,
    pub rate_of_fire: f64,
    pub fearless: bool,
    #[serde(default)]
    pub self_heal: bool,
}

impl Default for VeteranBonuses {
    fn default() -> Self {
        Self {
            speed: 1.0,
            armor: 1.0,
            damage: 1.0,
            rate_of_fire: 1.0,
            fearless: false,
            self_heal: false,
        }
    }
}

impl Default for BuildingRepairRules {
    fn default() -> Self {
        Self {
            rate_minutes: 0.016,
            repaired_fraction_cost: 0.15,
            hit_points_per_pulse: 8,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Calibration {
    #[serde(default)]
    pub production_ticks: BTreeMap<String, Tick>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObjectRule {
    pub name: String,
    #[serde(rename = "type")]
    pub object_type: u8,
    pub queue: usize,
    pub cost: u32,
    #[serde(default)]
    pub build_time_multiplier: Option<f64>,
    #[serde(default)]
    pub wall: bool,
    #[serde(default)]
    pub crewed: bool,
    #[serde(default)]
    pub self_healing: bool,
    #[serde(default)]
    pub soylent: u32,
    pub hp: i32,
    pub speed: f64,
    #[serde(default)]
    pub drive: Option<DriveRule>,
    #[serde(default)]
    pub fire_up_ticks: Tick,
    #[serde(default)]
    pub prone_speed_multiplier: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub fraidycat: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub garrisonable: bool,
    pub armor: usize,
    pub sight: i32,
    #[serde(default)]
    pub guard_range: f64,
    #[serde(default)]
    pub guard_scan_radius: Option<f64>,
    #[serde(default)]
    pub default_to_guard_area: bool,
    #[serde(default)]
    pub passive_target: Option<bool>,
    #[serde(default)]
    pub special_threat: f64,
    #[serde(default)]
    pub can_retaliate: bool,
    #[serde(default)]
    pub missile_spawn: bool,
    #[serde(default)]
    pub rocket_launcher: Option<RocketLauncherRule>,
    #[serde(default)]
    pub jumpjet: Option<JumpjetRule>,
    #[serde(default)]
    pub obstacle_height: f64,
    #[serde(default)]
    pub turret_turn_rate: Option<f64>,
    #[serde(default)]
    pub opportunity_fire: bool,
    #[serde(default)]
    pub can_passively_attack: Option<bool>,
    #[serde(default)]
    pub awards_experience: bool,
    #[serde(default)]
    pub veteran_bonuses: Option<[VeteranBonuses; 2]>,
    pub power: i32,
    pub powered: bool,
    pub adjacent: i32,
    pub base_normal: bool,
    pub factory: u8,
    #[serde(default)]
    pub gdi_barracks: bool,
    #[serde(default)]
    pub nod_barracks: bool,
    #[serde(default)]
    pub factory_deploy_ticks: Option<Tick>,
    pub refinery: bool,
    #[serde(default)]
    pub queueing_cell: Option<Point>,
    pub yard: bool,
    pub harvester: bool,
    #[serde(default)]
    pub capturable_income: bool,
    #[serde(default)]
    pub teleporter: Option<bool>,
    #[serde(default)]
    pub storage: u32,
    #[serde(default)]
    pub capturer: bool,
    pub combatant: bool,
    pub air: bool,
    pub crushable: bool,
    pub crusher: bool,
    pub repairable: bool,
    #[serde(default)]
    pub click_repairable: Option<bool>,
    pub deployer: bool,
    pub deploys_into: String,
    pub undeploys_into: String,
    pub free_unit: String,
    pub tech_level: i32,
    pub build_limit: Option<i32>,
    pub prerequisites: Vec<String>,
    pub prerequisite_override: Vec<String>,
    pub owners: Vec<String>,
    pub width: i32,
    pub height: i32,
    #[serde(default)]
    pub vehicle_impassable_width: Option<i32>,
    pub primary: Option<WeaponRule>,
    pub secondary: Option<WeaponRule>,
    #[serde(default)]
    pub elite_primary: Option<WeaponRule>,
    #[serde(default)]
    pub elite_secondary: Option<WeaponRule>,
}

impl ObjectRule {
    pub(crate) fn bonuses(&self, level: u8) -> VeteranBonuses {
        self.veteran_bonuses
            .and_then(|ranks| ranks.get(usize::from(level).wrapping_sub(1)).copied())
            .unwrap_or_default()
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveRule {
    pub acceleration: Option<f64>,
    pub turn_rate: f64,
    pub terrain_speeds: Vec<f64>,
    #[serde(default)]
    pub wheeled: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WeaponRule {
    pub name: String,
    #[serde(default)]
    pub projectile: String,
    pub damage: i32,
    #[serde(deserialize_with = "finite_range")]
    pub range: f64,
    pub min_range: f64,
    #[serde(default)]
    pub cell_rangefinding: bool,
    #[serde(default)]
    pub foundation_range_bonus: bool,
    #[serde(default)]
    pub subject_to_elevation: bool,
    #[serde(default)]
    pub ivan_bomb: bool,
    #[serde(default)]
    pub bomb_disarm: bool,
    #[serde(default)]
    pub temporal: bool,
    pub cooldown: u32,
    pub burst: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub burst_delays: Vec<Option<Tick>>,
    pub anti_ground: bool,
    pub anti_air: bool,
    pub verses: Vec<f64>,
    pub splash: f64,
    pub splash_edge: f64,
    pub affects_allies: bool,
    #[serde(default)]
    pub prone_damage: Option<f64>,
    #[serde(default)]
    pub never_use: bool,
    #[serde(default)]
    pub jump_attack: bool,
    #[serde(default)]
    pub pounce: Option<PounceRule>,
    #[serde(default)]
    pub shrapnel: Option<ShrapnelRule>,
    #[serde(default)]
    pub falling_bomb: Option<FallingBombRule>,
    #[serde(default)]
    pub ballistic: Option<BallisticRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homing: Option<HomingRule>,
    #[serde(default)]
    pub omni_fire: bool,
    #[serde(default)]
    pub terrain_effects: Vec<Option<TerrainEffect>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RocketLauncherRule {
    pub aircraft: String,
    pub reload_ticks: Tick,
    pub muzzle: Muzzle,
    pub launch_ticks: Tick,
    pub pitch: f64,
    pub acceleration: f64,
    pub cruise_height: f64,
    pub body_length: f64,
    pub regular: BlastRule,
    pub elite: BlastRule,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlastRule {
    pub damage: f64,
    pub splash: f64,
    pub splash_edge: f64,
    pub affects_allies: bool,
    pub prone_damage: f64,
    pub verses: Vec<f64>,
    #[serde(default)]
    pub terrain_effects: Vec<Option<TerrainEffect>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerrainEffect {
    pub fixed_ore_loss: bool,
    pub smudges: Vec<[i32; 2]>,
}

impl From<&WeaponRule> for BlastRule {
    fn from(weapon: &WeaponRule) -> Self {
        Self {
            damage: f64::from(weapon.damage),
            splash: weapon.splash,
            splash_edge: weapon.splash_edge,
            affects_allies: weapon.affects_allies,
            prone_damage: weapon.prone_damage.unwrap_or(1.0),
            verses: weapon.verses.clone(),
            terrain_effects: weapon.terrain_effects.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JumpjetRule {
    pub speed: f64,
    pub climb: f64,
    pub turn_rate: f64,
    pub height: f64,
    pub crash_speed: f64,
    pub hover_attack: bool,
    pub balloon_hover: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShrapnelRule {
    pub count: u32,
    pub weapon: Box<WeaponRule>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FallingBombRule {
    pub speed: f64,
    pub acceleration: f64,
    pub muzzle: Muzzle,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BallisticRule {
    pub gravity: f64,
    pub walls: bool,
    pub cliffs: bool,
    pub scatter: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flak_scatter: Option<f64>,
    pub muzzle: Muzzle,
    pub turret_offset: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HomingRule {
    pub speed: f64,
    pub acceleration: f64,
    pub turn_rate: f64,
    pub ini_rot: f64,
    pub course_lock_ticks: Tick,
    pub level: bool,
    pub walls: bool,
    pub muzzle: Muzzle,
    pub turret_offset: f64,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
pub struct Muzzle {
    pub forward: f64,
    pub lateral: f64,
    pub height: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PounceRule {
    pub speed: f64,
    pub acceleration: f64,
    pub turn_rate: f64,
    pub course_lock_ticks: Tick,
}

fn finite_range<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    Ok(Option::<f64>::deserialize(deserializer)?.unwrap_or(0.0))
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PlayerSpec {
    pub name: String,
    pub country: String,
    pub spawn: usize,
}

#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct EntityKey {
    pub player: PlayerId,
    pub name: String,
    pub ordinal: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StartingUnit {
    pub key: EntityKey,
    pub tile: Point,
    pub hp: i32,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PowerData {
    pub total: i32,
    pub drain: i32,
    pub is_low_power: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum OrderType {
    Move,
    ForceMove,
    Attack,
    ForceAttack,
    AttackMove,
    Guard,
    GuardArea,
    Capture,
    Deploy,
    DeploySelected,
    Stop,
    Gather,
    Scatter,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OrderTarget {
    Tile(Point),
    Unit(UnitId),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum QueueUpdate {
    Add,
    Cancel,
    Pause,
    Resume,
    AddNext,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum QueueStatus {
    Idle = 0,
    Active = 1,
    OnHold = 2,
    Ready = 3,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Command {
    Order {
        order: OrderType,
        units: Vec<UnitId>,
        target: Option<OrderTarget>,
        queued: bool,
    },
    Production {
        queue: usize,
        update: QueueUpdate,
        item: Option<String>,
        quantity: u32,
    },
    Place {
        item: String,
        tile: Point,
    },
    Repair(UnitId),
    Sell(UnitId),
    Alliance {
        other: PlayerId,
        enabled: bool,
    },
    Debug(DebugMessage),
    Resign,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DebugMessage {
    Chat(String),
    Global(Option<String>),
    Unit { unit: UnitId, text: Option<String> },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Rejection {
    Finished,
    InvalidPlayer,
    InvalidQueue,
    InvalidQuantity,
    InvalidTarget,
    InvalidPlacement,
    MissingUnit(UnitId),
    WrongOwner(UnitId),
    ItemUnavailable,
    QueueNotReady,
    Unsupported,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EventKind {
    Spawn,
    Unspawn,
    Destroy,
    OwnerChange { old: PlayerId, new: PlayerId },
    Income { player: PlayerId, amount: u32 },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GameEvent {
    pub tick: Tick,
    pub unit: UnitId,
    pub key: EntityKey,
    pub tile: Point,
    pub kind: EventKind,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Win,
    Loss,
    Draw,
    Timeout,
}
