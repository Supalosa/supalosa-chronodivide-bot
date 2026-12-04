import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { cdapi } from "@chronodivide/game-api";
import { checksumReplay } from "./reference.js";

async function main() {
    const [recording, directory] = process.argv.slice(2);
    if (!recording || !directory) throw new Error("Usage: exportReplay <match.rpl> <output-directory>");
    const apiPackage = new URL("../node_modules/@chronodivide/game-api/package.json", import.meta.url);
    const { version } = JSON.parse(readFileSync(apiPackage, "utf8")) as { version: string };
    await cdapi.init(process.env.MIX_DIR ?? fileURLToPath(new URL("../../../packages/chronodivide-bot-driver/data/", import.meta.url)));
    const { scenario, trace, checksums } = await checksumReplay(recording, version);
    mkdirSync(directory, { recursive: true });
    for (const [file, data] of [
        ["scenario.json", scenario],
        ["trace.json", trace],
        ["javascript-checksums.json", checksums],
    ] as const) {
        writeFileSync(join(directory, file), JSON.stringify(data) + "\n");
    }
}

main().catch((error: unknown) => {
    console.error(error);
    process.exitCode = 1;
});
