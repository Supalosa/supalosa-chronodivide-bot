import { execFile } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { performance } from "node:perf_hooks";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { Bot, cdapi, CreateOfflineOpts, GameInstanceApi, PlayerStats } from "@chronodivide/game-api";
import { readScenario } from "./reference.js";
import { createRustMatch } from "./rustMatch.js";

const TICK_LIMIT = 18_000;
const MAP = "simple-1v1-no-preview.map";
const FRANCE = "French";
const IRAQ = "Arabs";
const SIMULATOR = fileURLToPath(new URL("../../target/release/bot-simulator", import.meta.url));
const runSimulator = promisify(execFile);
const adapterMatches = [
    { mode: "typescriptInRust", nativeControllers: [null, null] },
    { mode: "typescriptFranceRustIraq", nativeControllers: [null, "supalosa"] },
    { mode: "rustFranceTypescriptIraq", nativeControllers: ["supalosa", null] },
] as const;

type Match = Pick<GameInstanceApi, "update" | "isFinished" | "getCurrentTick" | "getPlayerStats">;
type Sample = { seed: number; ticks: number; seconds: number; outcome: "win" | "loss" | "draw" | "timeout" };
type TypeScriptBot = new (name: string, country: string, allies: string[], logging: boolean) => Bot;
type BenchOptions<T extends Bot> = CreateOfflineOpts & { agents: [T, T] };

function seededRandom(seed: number): () => number {
    return () => {
        seed = (seed + 0x6d2b79f5) | 0;
        let value = Math.imul(seed ^ (seed >>> 15), seed | 1);
        value ^= value + Math.imul(value ^ (value >>> 7), value | 61);
        return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
    };
}

async function withRandom<T>(random: () => number, run: () => Promise<T>): Promise<T> {
    const original = Math.random;
    Math.random = random;
    try {
        return await run();
    } finally {
        Math.random = original;
    }
}

function outcome([first, second]: PlayerStats[]): Sample["outcome"] {
    if (first.defeated && second.defeated) return "draw";
    if (first.defeated) return "loss";
    if (second.defeated) return "win";
    return "timeout";
}

async function measure(match: Match, seed: number, random: () => number): Promise<Sample> {
    return withRandom(random, async () => {
        const start = performance.now();
        while (!match.isFinished() && match.getCurrentTick() < TICK_LIMIT) await match.update();
        const seconds = (performance.now() - start) / 1000;
        const ticks = match.getCurrentTick();
        if (ticks < 1 || ticks > TICK_LIMIT) throw new Error(`Unexpected tick count ${ticks}`);
        return { seed, ticks, seconds, outcome: outcome(match.getPlayerStats()) };
    });
}

async function typescriptMatch<T extends Bot>(options: () => BenchOptions<T>, trial: number) {
    for (let attempt = 0; attempt < 32; attempt++) {
        const seed = 1_700_000_000 + trial * 32 + attempt;
        const random = seededRandom(seed);
        const { game, agents } = await withRandom(random, async () => {
            const now = Date.now;
            Date.now = () => seed * 1000;
            try {
                const settings = options();
                return { game: await cdapi.createGame(settings), agents: settings.agents };
            } finally {
                Date.now = now;
            }
        });
        const [first, second] = game.getPlayerStats();
        if (
            first.country.name === FRANCE &&
            first.startLocation === 0 &&
            second.country.name === IRAQ &&
            second.startLocation === 1
        ) {
            return { game, agents, seed, random };
        }
        game.dispose();
    }
    throw new Error(`Could not assign paired starting positions for trial ${trial}`);
}

async function main() {
    const repeats = Number(process.argv[2] ?? 5);
    if (!Number.isInteger(repeats) || repeats < 1 || repeats > 100) throw new Error("Expected 1–100 measured matches");
    const botModule = new URL("./benchmark-bot/bot/bot.js", import.meta.url).href;
    const { SupalosaBot } = (await import(botModule)) as { SupalosaBot: TypeScriptBot };
    class BenchmarkBot extends SupalosaBot {
        get production() {
            return this.player.production;
        }
    }
    const options = (): BenchOptions<BenchmarkBot> => ({
        mapName: MAP,
        gameMode: cdapi.getAvailableGameModes(MAP)[0],
        credits: 10_000,
        gameSpeed: 6,
        unitCount: 0,
        shortGame: true,
        mcvRepacks: true,
        cratesAppear: false,
        superWeapons: false,
        buildOffAlly: false,
        agents: [new BenchmarkBot("France", FRANCE, [], false), new BenchmarkBot("Iraq", IRAQ, [], false)],
    });
    await cdapi.init(
        process.env.MIX_DIR ??
            fileURLToPath(new URL("../../../packages/chronodivide-bot-driver/data/", import.meta.url)),
    );
    const directory = mkdtempSync(join(tmpdir(), "chrono-benchmark-"));
    const scenarioPath = join(directory, "scenario.json");
    const samples = {
        typescriptInTypescript: [] as Sample[],
        typescriptInRust: [] as Sample[],
        typescriptFranceRustIraq: [] as Sample[],
        rustFranceTypescriptIraq: [] as Sample[],
        rustInRust: [] as Sample[],
    };
    try {
        for (let trial = 0; trial <= repeats; trial++) {
            const { game, agents, seed, random } = await typescriptMatch(options, trial);
            let typescript: Sample;
            let ticksPerUpdate: number;
            try {
                if (game.getTickRate() !== 60)
                    throw new Error("The benchmark expects both engines to use game speed 6");
                ticksPerUpdate = Math.ceil(game.getTickRate() / 5);
                if (trial === 0) {
                    const scenario = readScenario(game.gameApi, agents[0].production, MAP);
                    writeFileSync(scenarioPath, JSON.stringify(scenario));
                }
                typescript = await measure(game, seed, random);
            } finally {
                game.dispose();
            }
            for (const { mode, nativeControllers } of adapterMatches) {
                const rustRandom = seededRandom(seed);
                const adapter = await withRandom(rustRandom, () =>
                    createRustMatch(options(), {
                        seed,
                        spawns: [0, 1],
                        scenarioPath,
                        ticksPerUpdate,
                        nativeControllers,
                    }),
                );
                try {
                    const sample = await measure(adapter, seed, rustRandom);
                    if (trial > 0) samples[mode].push(sample);
                } finally {
                    adapter.dispose();
                }
            }
            const { stdout } = await runSimulator(
                SIMULATOR,
                ["bot-match", scenarioPath, String(seed), FRANCE, "supalosa", IRAQ, "supalosa"],
                { encoding: "utf8" },
            );
            const { ticks, seconds, outcome: nativeOutcome } = JSON.parse(stdout) as Sample;
            const native: Sample = { seed, ticks, seconds, outcome: nativeOutcome };
            if (trial > 0) {
                samples.typescriptInTypescript.push(typescript);
                samples.rustInRust.push(native);
            }
        }
        const results = Object.fromEntries(
            Object.entries(samples).map(([mode, rows]) => {
                const seconds = rows.reduce((sum, row) => sum + row.seconds, 0);
                const ticks = rows.reduce((sum, row) => sum + row.ticks, 0);
                return [
                    mode,
                    { ticksPerSecond: ticks / seconds, meanMatchSeconds: seconds / rows.length, samples: rows },
                ];
            }),
        );
        console.log(JSON.stringify({ map: MAP, tickLimit: TICK_LIMIT, repeats, results }, null, 2));
    } finally {
        rmSync(directory, { recursive: true, force: true });
    }
}

main().catch((error: unknown) => {
    console.error(error);
    process.exitCode = 1;
});
