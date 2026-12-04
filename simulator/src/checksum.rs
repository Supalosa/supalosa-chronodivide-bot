use crate::{GameApi, NEUTRAL_PLAYER, PlayerId, QUEUE_COUNT, Tick};
use serde::Serialize;
use std::array;

const VERSION: u8 = 1;

#[derive(Serialize)]
pub struct ChecksumState<'a> {
    players: [PlayerState; 2],
    units: Vec<UnitState<'a>>,
    production: [[QueueState<'a>; QUEUE_COUNT]; 2],
    resources: Vec<ResourceState>,
}

#[derive(Serialize)]
struct PlayerState(u32, i32, i32, bool, bool);

#[derive(Serialize)]
struct UnitState<'a>(
    PlayerId,
    &'a str,
    u32,
    PlayerId,
    i32,
    i32,
    i32,
    bool,
    u32,
    bool,
);

#[derive(Serialize)]
struct QueueState<'a>(u8, Vec<(&'a str, u32)>);

#[derive(Serialize)]
struct ResourceState(i32, i32, u32, u32);

#[derive(Serialize)]
pub struct ChecksumRow {
    pub tick: Tick,
    pub checksum: String,
    pub sections: ChecksumSections,
}

#[derive(Serialize)]
pub struct ChecksumSections {
    pub players: String,
    pub units: String,
    pub production: String,
    pub resources: String,
}

impl<'a> ChecksumState<'a> {
    pub fn from_game(view: GameApi<'a>) -> Self {
        let players = array::from_fn(|slot| {
            let player = view
                .get_player_data(slot as PlayerId)
                .expect("valid player slot");
            PlayerState(
                player.credits,
                player.power.total,
                player.power.drain,
                player.power.is_low_power,
                player.defeated,
            )
        });
        let mut units: Vec<_> = view
            .get_all_units()
            .filter(|unit| unit.owner != NEUTRAL_PLAYER)
            .collect();
        units.sort_unstable_by(|a, b| a.key.cmp(b.key));
        let units = units
            .into_iter()
            .map(|unit| {
                UnitState(
                    unit.key.player,
                    &unit.key.name,
                    unit.key.ordinal,
                    unit.owner,
                    unit.tile.x,
                    unit.tile.y,
                    unit.hit_points,
                    unit.deployed,
                    unit.harvest_bails,
                    unit.has_wrench_repair,
                )
            })
            .collect();
        let production = array::from_fn(|slot| {
            let player = view.player(slot as PlayerId).expect("valid player slot");
            let manager = player.production();
            array::from_fn(|queue| {
                let data = manager.get_queue_data(queue).expect("valid queue");
                QueueState(
                    data.status as u8,
                    data.items
                        .into_iter()
                        .map(|item| (item.rules.name.as_str(), item.quantity))
                        .collect(),
                )
            })
        });
        let mut resources: Vec<_> = view
            .map()
            .get_all_tiles_resource_data()
            .iter()
            .filter(|tile| tile.ore > 0 || tile.gems > 0)
            .map(|tile| ResourceState(tile.point.x, tile.point.y, tile.ore, tile.gems))
            .collect();
        resources.sort_unstable_by_key(|tile| (tile.0, tile.1));
        Self {
            players,
            units,
            production,
            resources,
        }
    }

    pub fn at_tick(&self, tick: Tick) -> ChecksumRow {
        let sections = ChecksumSections {
            players: digest(&self.players),
            units: digest(&self.units),
            production: digest(&self.production),
            resources: digest(&self.resources),
        };
        let checksum = digest(&(
            VERSION,
            tick,
            &sections.players,
            &sections.units,
            &sections.production,
            &sections.resources,
        ));
        ChecksumRow {
            tick,
            checksum,
            sections,
        }
    }
}

fn digest(value: &impl Serialize) -> String {
    let bytes = serde_json::to_vec(value).expect("checksum state is JSON-serializable");
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_javascript_checksum_vector() {
        let state = ChecksumState {
            players: [
                PlayerState(10_000, 0, 0, false, false),
                PlayerState(250, 50, 100, true, true),
            ],
            units: vec![UnitState(1, "DOG", 2, 1, 60, 40, 100, false, 0, false)],
            production: array::from_fn(|slot| {
                array::from_fn(|queue| match (slot, queue) {
                    (1, 0) => QueueState(1, vec![("NAPOWR", 1)]),
                    _ => QueueState(0, Vec::new()),
                })
            }),
            resources: vec![ResourceState(18, 22, 5, 0)],
        };
        let row = state.at_tick(858);
        assert_eq!(row.checksum, "95d16c529190e927");
        assert_eq!(row.sections.players, "ce30f07a26f91d95");
        assert_eq!(row.sections.units, "f75ec1888a0fb23e");
        assert_eq!(row.sections.production, "523139a102a78a50");
        assert_eq!(row.sections.resources, "e84f85a229944b9f");
    }
}
