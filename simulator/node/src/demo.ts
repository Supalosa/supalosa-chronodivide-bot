import { fileURLToPath } from "node:url";
import { Bot, cdapi, ObjectType, OrderType, QueueStatus, QueueType } from "@chronodivide/game-api";
import { createRustMatch, RustMatch } from "./rustMatch.js";

class BuildPower extends Bot {
    private queued = false;
    private placed = false;

    onGameStart(): void {
        const mcv = this.game.getVisibleUnits(this.name, "self", (rules) => rules.name.endsWith("MCV"))[0];
        if (mcv === undefined) throw new Error(`${this.name} has no starting MCV`);
        this.player.actions.orderUnits([mcv], OrderType.Deploy);
    }

    onGameTick(): void {
        if (this.placed) return;
        const power = this.country === "French" ? "GAPOWR" : "NAPOWR";
        const production = this.player.production;
        if (!this.queued) {
            if (production.getAvailableObjects(QueueType.Structures).some((rules) => rules.name === power)) {
                this.player.actions.queueForProduction(QueueType.Structures, power, ObjectType.Building, 1);
                this.queued = true;
            }
            return;
        }

        if (production.getQueueData(QueueType.Structures).status !== QueueStatus.Ready) return;
        const start = this.player.getPlayerData().startLocation;
        for (let y = start.y - 6; y <= start.y + 6; y++) {
            for (let x = start.x - 6; x <= start.x + 6; x++) {
                const tile = this.game.map.getTile(x, y);
                if (tile && this.game.canPlaceBuilding(this.name, power, tile)) {
                    this.player.actions.placeBuilding(power, x, y);
                    this.placed = true;
                    return;
                }
            }
        }
        throw new Error(`${this.name} could not place ${power} near its base`);
    }
}

function powerPlants(match: RustMatch) {
    return match.gameApi.getAllUnits((rules) => rules.name === "GAPOWR" || rules.name === "NAPOWR")
        .map((id) => {
            const { name, owner, tile } = match.gameApi.getUnitData(id)!;
            return { player: owner, building: name, tile: { x: tile.rx, y: tile.ry } };
        });
}

async function main() {
    const args = process.argv.slice(2);
    const useNative = args.includes("--native");
    const mapName = args.find((arg) => arg !== "--native") ?? "simple-1v1-no-preview.map";
    const Agent = useNative ? Bot : BuildPower;
    await cdapi.init(process.env.MIX_DIR ?? fileURLToPath(new URL("../../../packages/chronodivide-bot-driver/data/", import.meta.url)));
    const match = await createRustMatch({
        mapName,
        gameMode: cdapi.getAvailableGameModes(mapName)[0],
        credits: 10_000,
        gameSpeed: 6,
        unitCount: 0,
        shortGame: true,
        mcvRepacks: true,
        cratesAppear: false,
        superWeapons: false,
        buildOffAlly: false,
        agents: [new Agent("Demo France", "French"), new Agent("Demo Iraq", "Arabs")],
    }, {
        seed: 42,
        spawns: [0, 1],
        ticksPerUpdate: 12,
        nativeControllers: useNative ? ["supalosa", "supalosa"] : undefined,
    });
    try {
        while (match.getCurrentTick() < 600 && !match.isFinished()) {
            await match.update();
            const buildings = powerPlants(match);
            if (buildings.length === 2) {
                console.log(JSON.stringify({ tick: match.getCurrentTick(), buildings }, null, 2));
                return;
            }
        }
        throw new Error("The demo stopped before both power plants were placed");
    } finally {
        match.dispose();
    }
}

main().catch((error: unknown) => {
    console.error(error);
    process.exitCode = 1;
});
