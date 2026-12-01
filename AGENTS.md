# Working on the Chrono Divide bot

The bot ships in Chrono Divide as an opponent for newer players. Stable match behaviour and the cost of work on each game tick matter. The [roadmap](TODO.md) tracks planned gameplay changes.

## Where to make a change

- Start in [SupalosaBot](packages/chronodivide-bot/src/bot/bot.ts) to trace a game tick. On AI updates it refreshes match awareness. On eligible ticks it updates existing missions and then polls the strategy. The queue controller consumes the resulting production requests.
- For **when to scout, attack, defend or expand**, start with [DefaultStrategy](packages/chronodivide-bot/src/bot/strategy/defaultStrategy.ts). For **how units carry out an objective**, follow its mission factory into [missions and squads](packages/chronodivide-bot/src/bot/logic/mission/missions). The [mission controller](packages/chronodivide-bot/src/bot/logic/mission/missionController.ts) assigns units, resolves competing requests and batches orders.
- For **what to build and where**, start with [BaseBuildingMission](packages/chronodivide-bot/src/bot/logic/mission/missions/baseBuildingMission.ts) and its building rules. For **how a request becomes a production or placement order**, see [QueueController](packages/chronodivide-bot/src/bot/logic/building/queueController.ts).
- For **what the bot knows about the map**, start with [match awareness](packages/chronodivide-bot/src/bot/logic/awareness.ts). It maintains sector and build-space caches and indexes visible enemies.
- The bot package is consumed by the live game. Keep local match settings, filesystem access for replays and PNG rendering in the [Node driver](packages/chronodivide-bot-driver/src/index.ts).

## Build and verify

Use Node 20.19 or newer in the 20.x series and npm workspaces. Run these commands from the repository root.

```sh
npm ci
npm run build
unzip -nq packages/chronodivide-bot-driver/data/headless-mix.zip -d packages/chronodivide-bot-driver/data
npm test -w @supalosa/chronodivide-bot-driver -- --run
```

The driver and tests import the compiled bot from `dist`. Rebuild after bot changes or keep `npm run watch` running. The tests read the driver's `./data` directly, even when a local match uses a different `MIX_DIR`. For a focused check, append `src/test/behaviourTests.test.ts` to the test command. The [full-match tests](packages/chronodivide-bot-driver/src/test/fullMatch.test.ts) cover land matches for both factions and mark the water-map scenario as TODO.

Follow the [local match instructions](README.md#run-an-offline-match) for a replay or PNG snapshots. Local credentials and game paths belong in the driver's ignored `.env`.

## Source conventions

Edit TypeScript under the appropriate workspace's `src/`. Use camelCase filenames and include the emitted `.js` extension on relative imports in TypeScript. Match the four-space indentation and 120-column print width in the [Prettier configuration](.prettierrc).

For engine types and supported actions, consult the installed declarations starting at `node_modules/@chronodivide/game-api/dist/index.d.ts`. For random strategy choices, use the game API's `generateRandomInt`, as `DefaultStrategy` does.
