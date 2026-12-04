import { GameApi, StanceType } from "@chronodivide/game-api";

export type EntityKey = { player: number; name: string; ordinal: number };
export type ObservedUnit = { id: number; key: EntityKey };
export type QueueObservation = {
    queue: number;
    status: number;
    items: { name: string; quantity: number }[];
};

const VERSION = 1;

export function checksumState(
    view: GameApi,
    playerNames: readonly string[],
    units: readonly ObservedUnit[],
    production: readonly QueueObservation[][],
) {
    return {
        players: playerNames.map((name) => {
            const { credits, power } = view.getPlayerData(name);
            return [credits, power.total, power.drain, power.isLowPower, view.isPlayerDefeated(name)];
        }),
        units: [...units]
            .sort(
                ({ key: a }, { key: b }) =>
                    a.player - b.player ||
                    Buffer.compare(Buffer.from(a.name), Buffer.from(b.name)) ||
                    a.ordinal - b.ordinal,
            )
            .map(({ id, key }) => {
                const unit = view.getUnitData(id)!;
                return [
                    key.player,
                    key.name,
                    key.ordinal,
                    playerNames.indexOf(unit.owner),
                    unit.tile.rx,
                    unit.tile.ry,
                    Math.round(unit.hitPoints),
                    unit.stance === StanceType.Deployed,
                    (unit.harvestedOre ?? 0) + (unit.harvestedGems ?? 0),
                    unit.hasWrenchRepair ?? false,
                ];
            }),
        production: production.map((queues) =>
            queues.map(({ status, items }) => [status, items.map(({ name, quantity }) => [name, quantity])]),
        ),
        resources: view.map
            .getAllTilesResourceData()
            .filter(({ ore, gems }) => ore > 0 || gems > 0)
            .map(({ tile, ore, gems }) => [tile.rx, tile.ry, ore, gems])
            .sort((a, b) => a[0] - b[0] || a[1] - b[1]),
    };
}

export function checksumRow(tick: number, state: ReturnType<typeof checksumState>) {
    const sections = {
        players: digest(state.players),
        units: digest(state.units),
        production: digest(state.production),
        resources: digest(state.resources),
    };
    return {
        tick,
        checksum: digest([VERSION, tick, sections.players, sections.units, sections.production, sections.resources]),
        sections,
    };
}

function digest(value: unknown): string {
    let hash = 0xcbf29ce484222325n;
    for (const byte of Buffer.from(JSON.stringify(value), "utf8")) {
        hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x100000001b3n);
    }
    return hash.toString(16).padStart(16, "0");
}
