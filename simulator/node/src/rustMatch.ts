import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import {
    AttackState,
    Bot,
    Box2,
    cdapi,
    CreateOfflineOpts,
    GameApi,
    GameInstanceApi,
    MovementZone,
    ObjectType,
    OrderType,
    PlayerData,
    PlayerStats,
    QueueType,
    StanceType,
    TechnoRules,
    Tile,
    Vector2,
    Vector3,
    WeaponData,
    ZoneType,
} from "@chronodivide/game-api";
import { readScenario } from "./reference.js";

export type NativeController = "idle" | "supalosa" | "infantry-rush" | "turtle" | "air" | "tank-mass";

export interface RustMatchOptions {
    seed: number;
    spawns: readonly [number, number];
    scenarioPath?: string;
    calibrationPath?: string;
    addonPath?: string;
    ticksPerUpdate?: number;
    nativeControllers?: readonly [NativeController | null, NativeController | null];
}

type Point = { x: number; y: number };
const NEUTRAL_SLOT = 2;
const NEUTRAL_PLAYER = "@@NEUTRAL@@";
type NativeUnit = [number, number, string, number, number, number, number, boolean, boolean, boolean, boolean, boolean?];
type NativeQueue = [number, [string, number][]];
type NativePlayer = {
    name: string;
    country: string;
    spawn: number;
    start: Point;
    credits: number;
    defeated: boolean;
    power: PlayerData["power"];
    available: [string, QueueType][];
    queues: NativeQueue[];
};
type Snapshot = {
    tick: number;
    finished: boolean;
    players: [NativePlayer, NativePlayer];
    units: NativeUnit[];
    vision: [number[], number[]];
    resources: (Point & { ore: number; gems: number })[];
};
type Addon = { open(input: string): object; call(handle: object, input: string): string; close(handle: object): void };
type RustUnit = Pick<
    import("@chronodivide/game-api").UnitData,
    | "id"
    | "owner"
    | "rules"
    | "type"
    | "name"
    | "tile"
    | "worldPosition"
    | "tileElevation"
    | "foundation"
    | "hitPoints"
    | "maxHitPoints"
    | "stance"
    | "isIdle"
    | "attackState"
    | "hasWrenchRepair"
    | "primaryWeapon"
    | "secondaryWeapon"
    | "zone"
>;

type RulesTemplate = {
    game: GameInstanceApi;
    rules: Map<string, TechnoRules>;
    countries: Map<string, PlayerStats["country"]>;
    neutralTiles: Map<string, Tile>;
};

const require = createRequire(import.meta.url);
const defaultAddon = fileURLToPath(new URL("../../target/release/chrono_rollout.node", import.meta.url));

class ScenarioBot extends Bot {
    get production() {
        return this.player.production;
    }
}

async function loadRules(options: CreateOfflineOpts) {
    const agents = options.agents.map(({ name, country }) => new ScenarioBot(name, country));
    const game = await cdapi.createGame({ ...options, agents });
    const rules = new Map<string, TechnoRules>();
    for (const category of ["buildingRules", "infantryRules", "vehicleRules", "aircraftRules"] as const) {
        for (const [name, rule] of game.gameApi.rules[category]) {
            rules.set(name, rule);
        }
    }
    const neutralTiles = new Map<string, Tile>();
    for (const id of game.gameApi.getNeutralUnits()) {
        const unit = game.gameApi.getUnitData(id);
        if (unit) neutralTiles.set(`${unit.tile.rx},${unit.tile.ry}`, unit.tile);
    }
    return {
        game,
        rules,
        production: () => agents[0].production,
        countries: new Map(game.getPlayerStats().map((player) => [player.country.name, player.country])),
        neutralTiles,
    };
}

export async function createRustMatch(options: CreateOfflineOpts, config: RustMatchOptions): Promise<RustMatch> {
    const { seed, spawns, scenarioPath, calibrationPath, addonPath, ticksPerUpdate = 1, nativeControllers } = config;
    if (
        options.agents.length !== 2 ||
        !options.agents.every(({ country }) => country === "French" || country === "Arabs") ||
        options.agents[0].name === options.agents[1].name ||
        !Number.isSafeInteger(seed) || seed < 0 ||
        !spawns.every((spawn) => Number.isInteger(spawn) && spawn >= 0) || spawns[0] === spawns[1] ||
        !Number.isInteger(ticksPerUpdate) || ticksPerUpdate < 1 || ticksPerUpdate > 120
    ) {
        throw new Error("Expected two distinct France or Iraq players and spawn indices, a seed, and 1–120 ticks per update");
    }
    if (
        options.unitCount !== 0 || options.cratesAppear || options.superWeapons || options.buildOffAlly ||
        options.destroyableBridges || options.multiEngineer || options.noDogEngiKills ||
        options.instantCapture === false || options.delayedOils
    ) {
        throw new Error("Expected standard offline settings with only an MCV at each start");
    }
    const addon: Addon = require(addonPath ?? defaultAddon);
    const template = await loadRules(options);
    let handle: object | undefined;
    try {
        const scenario = scenarioPath ?? readScenario(template.game.gameApi, template.production(), options.mapName);
        handle = addon.open(JSON.stringify({
            scenario,
            calibration: calibrationPath,
            seed,
            startingCredits: options.credits,
            tickRate: template.game.getTickRate(),
            shortGame: options.shortGame,
            mcvRepacks: options.mcvRepacks,
            players: options.agents.map(({ name, country }, slot) => ({ name, country, spawn: spawns[slot] })),
            nativeControllers,
        }));
        const bots = options.agents.map((bot, slot) => nativeControllers?.[slot] ? undefined : bot);
        return new RustMatch(addon, handle, template, bots, ticksPerUpdate);
    } catch (error) {
        if (handle) addon.close(handle);
        template.game.dispose();
        throw error;
    }
}

export class RustMatch {
    private snapshot: Snapshot;
    private units = new Map<number, RustUnit>();
    private commands: [object[], object[]] = [[], []];
    private readonly names: string[];
    private readonly bases: PlayerData[];
    private readonly weapons = new Map<string, WeaponData | undefined>();
    private disposed = false;
    readonly gameApi: GameApi;

    constructor(
        private readonly addon: Addon,
        private readonly handle: object,
        private readonly template: RulesTemplate,
        private readonly bots: readonly (Bot | undefined)[],
        private readonly ticksPerUpdate: number,
    ) {
        this.snapshot = this.request<Snapshot>({ op: "snapshot" });
        this.names = this.snapshot.players.map(({ name }) => name);
        this.bases = this.snapshot.players.map((player) => ({
            name: player.name,
            country: template.countries.get(player.country),
            startLocation: new Vector2(player.start.x, player.start.y),
            credits: player.credits,
            power: player.power,
            isObserver: false,
            isAi: false,
            isCombatant: !player.defeated,
            radarDisabled: false,
        }));
        if (this.bases.some((player) => !player.country)) {
            throw new Error("Native rollout has an unrecognized player country");
        }
        this.gameApi = this.createView();
        this.refresh(this.snapshot);
        bots.forEach((bot, slot) => {
            if (!bot) return;
            const name = this.names[slot];
            const player = {
                name,
                getPlayerData: () => this.bases[slot],
                production: this.production(slot),
                actions: this.actions(slot),
            };
            // The upstream GameInstanceApi normally installs this BotContext before the lifecycle callbacks.
            Object.assign(bot, { context: { game: this.gameApi, player, logger: { info() {} } } });
            bot.onGameInit(this.gameApi);
        });
        bots.forEach((bot) => bot?.onGameStart(this.gameApi));
    }

    private request<T>(request: object): T {
        const reply = JSON.parse(this.addon.call(this.handle, JSON.stringify(request)));
        if (reply.error) {
            throw new Error(`Rust simulator: ${reply.error}`);
        }
        return reply.value;
    }

    private rule(name: string): TechnoRules {
        const rule = this.template.rules.get(name);
        if (!rule) throw new Error(`Unknown native unit rule ${name}`);
        return rule;
    }

    private weapon(name: string | undefined): WeaponData | undefined {
        if (!name) return undefined;
        if (!this.weapons.has(name)) {
            const rules = this.template.game.gameApi.rules;
            const weapon = rules.getWeapon(name);
            const projectileRules = rules.getProjectile(weapon.projectile);
            this.weapons.set(name, { maxRange: weapon.range, rules: weapon, projectileRules } as WeaponData);
        }
        return this.weapons.get(name);
    }

    private refresh(snapshot: Snapshot): void {
        this.snapshot = snapshot;
        this.units = new Map(
            snapshot.units.map(([id, slot, name, x, y, hp, maxHp, deployed, idle, fired, repair, airborne]) => {
                const rules = this.rule(name);
                const source = this.template.game.gameApi;
                const owner = slot === NEUTRAL_SLOT ? NEUTRAL_PLAYER : this.names[slot];
                const tile = source.map.getTile(x, y) ?? (slot === NEUTRAL_SLOT
                    ? this.template.neutralTiles.get(`${x},${y}`) : undefined);
                if (!tile || !owner) throw new Error(`Invalid native unit ${id} at ${x},${y}`);
                const foundation =
                    rules.type === ObjectType.Building
                        ? source.getBuildingPlacementData(name).foundation
                        : { width: 1, height: 1 };
                return [
                    id,
                    {
                        id,
                        name,
                        type: rules.type,
                        rules,
                        tile,
                        owner,
                        foundation,
                        hitPoints: hp,
                        maxHitPoints: maxHp,
                        tileElevation: tile.z,
                        worldPosition: new Vector3(x, y, tile.z),
                        isIdle: idle,
                        hasWrenchRepair: repair,
                        stance: deployed ? StanceType.Deployed : StanceType.None,
                        attackState: fired ? AttackState.JustFired : undefined,
                        zone: (airborne ?? (rules.movementZone === MovementZone.Fly)) ? ZoneType.Air : ZoneType.Ground,
                        primaryWeapon: this.weapon(rules.weaponCount === 1 ? rules.getWeaponAtIndex(0) : rules.primary),
                        secondaryWeapon: this.weapon(rules.secondary),
                    },
                ];
            }),
        );
        snapshot.players.forEach((player, slot) =>
            Object.assign(this.bases[slot], {
                credits: player.credits,
                power: player.power,
                isCombatant: !player.defeated,
            }),
        );
    }

    private createView(): GameApi {
        const source = this.template.game.gameApi;
        const sourceMap = source.map;
        const { width } = sourceMap.getRealMapSize();
        const visible = (tile: Tile, player: string) => {
            const index = tile.ry * width + tile.rx;
            const slot = this.names.indexOf(player);
            return !!(this.snapshot.vision[slot]?.[index >>> 5] & (1 << (index & 31)));
        };
        const resource = ({ x, y, ore, gems }: Snapshot["resources"][number]) => ({
            tile: sourceMap.getTile(x, y),
            ore,
            gems,
            spawnsOre: false,
        });
        const map = {
            getRealMapSize: sourceMap.getRealMapSize.bind(sourceMap),
            getStartingLocations: sourceMap.getStartingLocations.bind(sourceMap),
            getTile: sourceMap.getTile.bind(sourceMap),
            getTilesInRect: sourceMap.getTilesInRect.bind(sourceMap),
            isPassableTile: sourceMap.isPassableTile.bind(sourceMap),
            getReachabilityMap: sourceMap.getReachabilityMap.bind(sourceMap),
            isVisibleTile: visible,
            getAllTilesResourceData: () => this.snapshot.resources.map(resource),
            getTileResourceData: (tile: Tile) => {
                const entry = this.snapshot.resources.find(({ x, y }) => x === tile.rx && y === tile.ry);
                return entry && resource(entry);
            },
        };
        const select = (filter: (unit: RustUnit) => boolean) =>
            [...this.units.values()].filter(filter).map(({ id }) => id);
        return {
            map,
            mapApi: map,
            rules: source.rules,
            rulesApi: source.rules,
            getGeneralRules: source.getGeneralRules.bind(source),
            getBuildingPlacementData: source.getBuildingPlacementData.bind(source),
            getCurrentTick: () => this.getCurrentTick(),
            getTickRate: () => this.template.game.getTickRate(),
            getBaseTickRate: () => 15,
            generateRandom: () => Math.random(),
            generateRandomInt: (min: number, max: number) => min + Math.floor(Math.random() * (max - min + 1)),
            getPlayers: () => this.names.slice(),
            getPlayerData: (player: string) => player === NEUTRAL_PLAYER
                ? source.getPlayerData(player) : this.bases[this.names.indexOf(player)],
            isPlayerDefeated: (player: string) => this.snapshot.players[this.names.indexOf(player)]?.defeated,
            areAlliedPlayers: (first: string, second: string) => first === second,
            getUnitData: (id: number) => this.units.get(id),
            getGameObjectData: (id: number) => this.units.get(id),
            getAllUnits: (filter?: (rules: TechnoRules) => boolean) => select((unit) => !filter || filter(unit.rules)),
            getNeutralUnits: (filter?: (rules: TechnoRules) => boolean) =>
                select((unit) => unit.owner === NEUTRAL_PLAYER && (!filter || filter(unit.rules))),
            getVisibleUnits: (player: string, relation: string, filter?: (rules: TechnoRules) => boolean) =>
                select(
                    (unit) =>
                        (relation === "self" || relation === "allied"
                            ? unit.owner === player
                            : unit.owner !== player && (relation !== "enemy" || unit.owner !== NEUTRAL_PLAYER) &&
                                visible(unit.tile, player)) &&
                        (!filter || filter(unit.rules)),
                ),
            getUnitsInArea: ({ min, max }: Box2) =>
                select(({ tile }) => tile.rx >= min.x && tile.rx <= max.x && tile.ry >= min.y && tile.ry <= max.y),
            canPlaceBuilding: (player: string, item: string, { rx, ry }: Tile) =>
                this.request<boolean>({
                    op: "canPlace",
                    slot: this.names.indexOf(player),
                    item,
                    tile: { x: rx, y: ry },
                }),
        } as unknown as GameApi;
    }

    private production(slot: number) {
        return {
            getAvailableObjects: (queue?: QueueType) =>
                this.snapshot.players[slot].available
                    .filter(([, lane]) => queue === undefined || lane === queue)
                    .map(([name]) => this.rule(name)),
            getQueueData: (type: QueueType) => {
                const [status, queued] = this.snapshot.players[slot].queues[type];
                const items = queued.map(([name, quantity]) => ({ rules: this.rule(name), quantity }));
                return { type, status, items, size: items.length };
            },
        };
    }

    private actions(slot: number) {
        const add = (command: object) => this.commands[slot].push(command);
        const produce = (queue: number, update: string, item?: string, quantity = 0) =>
            add({ kind: "production", queue, update, item, quantity });
        return {
            orderUnits: (units: number[], order: OrderType, x?: number, y?: number) =>
                add({ kind: "order", units, order: OrderType[order], target: y === undefined ? x : { x, y } }),
            queueForProduction: (queue: number, item: string, _type: ObjectType, quantity: number) =>
                produce(queue, "Add", item, quantity),
            unqueueFromProduction: (queue: number, item: string, _type: ObjectType, quantity: number) =>
                produce(queue, "Cancel", item, quantity),
            pauseProduction: (queue: number) => produce(queue, "Pause"),
            resumeProduction: (queue: number) => produce(queue, "Resume"),
            placeBuilding: (item: string, x: number, y: number) => add({ kind: "place", item, tile: { x, y } }),
            toggleRepairWrench: (unit: number) => add({ kind: "repair", unit }),
            quitGame: () => add({ kind: "resign" }),
            setUnitDebugText() {},
            setGlobalDebugText() {},
            sayAll() {},
        };
    }

    async update(): Promise<void> {
        if (this.disposed) throw new Error("Simulator is disposed");
        if (this.isFinished()) return;
        const commands = this.commands;
        this.commands = [[], []];
        this.refresh(this.request<Snapshot>({ op: "advance", steps: this.ticksPerUpdate, commands }));
        if (!this.isFinished()) this.bots.forEach((bot) => bot?.onGameTick(this.gameApi));
    }

    getCurrentTick(): number {
        return this.snapshot.tick;
    }
    isFinished(): boolean {
        return this.snapshot.finished;
    }
    getPlayerStats(): PlayerStats[] {
        return this.snapshot.players.map((player, slot) => ({
            name: player.name,
            country: this.bases[slot].country!,
            ai: true,
            defeated: player.defeated,
            credits: player.credits,
            startLocation: player.spawn,
        }));
    }
    dispose(): void {
        if (this.disposed) return;
        this.disposed = true;
        this.addon.close(this.handle);
        this.template.game.dispose();
    }
}
