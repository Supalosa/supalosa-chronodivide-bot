[![Publish Package](https://github.com/Supalosa/supalosa-chronodivide-bot/actions/workflows/npm-publish.yml/badge.svg)](https://github.com/Supalosa/supalosa-chronodivide-bot/actions/workflows/npm-publish.yml)

# Supalosa's Chrono Divide Bot

[中文版文档](README-CN.md)

Chrono Divide is a browser implementation of Red Alert 2. This repository contains the bot integrated into the game as a stable, performant opponent for newer players. The project began with the [Chrono Divide bot API playground](https://github.com/chronodivide/game-api-playground/blob/master/README.md).

The [bot workspace](packages/chronodivide-bot) contains the published AI. The [driver workspace](packages/chronodivide-bot-driver) runs matches, saves replays, renders debug snapshots and hosts the game tests. See the [agent guide](AGENTS.md) for the code layout and the [roadmap](TODO.md) for planned changes.

## Quick start

Use Node 20.19 or newer in the 20.x series for development. Run these commands from the repository root in a POSIX shell.

```sh
npm ci
npm run build
```

Use `npm run watch` during development so the driver picks up changes to the compiled bot.

### Run an offline match

Set `MIX_DIR` to your Red Alert 2 game directory. This example uses `~/ra2-game-files`.

```sh
export MIX_DIR="$HOME/ra2-game-files"
mkdir -p packages/chronodivide-bot-driver/debug
npm start -w @supalosa/chronodivide-bot-driver
```

You can also set `MIX_DIR` to an absolute path in `packages/chronodivide-bot-driver/.env`. Leave `ONLINE_MATCH` unset for offline play.

The default match uses two bots on `mp06t2.map`. The driver writes a `.rpl` file in its workspace and PNG heatmaps in `debug/`. Import the replay into the [game client](https://game.chronodivide.com/). Change the map, countries or visualisation options in the [driver entry point](packages/chronodivide-bot-driver/src/index.ts) and rebuild to apply them.

To run the driver with only the bundled assets, extract the archive as shown below, set `mapName` to `simple-1v1-no-preview.map` in the driver entry point, and run `npm run build`. With the debug directory created, launch from the repository root using the driver-relative data path.

```sh
MIX_DIR=./data npm start -w @supalosa/chronodivide-bot-driver
```

### Run the game tests

Extract the bundled files directly into the driver's data directory. The tests always load that directory, including when you have a separate game installation.

```sh
unzip -nq packages/chronodivide-bot-driver/data/headless-mix.zip -d packages/chronodivide-bot-driver/data
npm test -w @supalosa/chronodivide-bot-driver -- --run
```

## Playing against the bot

To host an online match with your own build, complete the offline setup above and configure the driver.

1. Create separate bot and human accounts in the [official client](https://game.chronodivide.com/).
2. Add the fields from the [environment template](packages/chronodivide-bot-driver/.env.template) to the driver's local `.env`. Set `ONLINE_BOT_NAME` and `ONLINE_BOT_PASSWORD` for the bot and `PLAYER_NAME` for the human account.
3. Use the server and client URLs from the template or set them for the region where the accounts are registered.

Start the match from the repository root.

```sh
ONLINE_MATCH=1 npm start -w @supalosa/chronodivide-bot-driver
```

The driver connects to the server and prints a join link.

```
You may use the following link(s) to join, after the game is created:

https://game.chronodivide.com/#/game/12345/supalosa


Press ENTER to create the game now...
```

Navigate to the link, **log in using the human credentials first**, then hit ENTER in the terminal so the bot can create the game.
Do not hit ENTER too early, as there is a very narrow window for the human to connect to the match.

## Debugging

With game files configured as above, start the compiled driver with the Node inspector from its workspace.

```sh
(cd packages/chronodivide-bot-driver && node --inspect-brk dist/index.js)
```

To log the bot's game actions, run this from the repository root.

```sh
DEBUG_LOGGING=action npm start -w @supalosa/chronodivide-bot-driver
```

Enable `.setDebugMode(true)` on a bot to save its global and unit debug text in the replay. When viewing the replay, enter `r.debug_text = true` in the game client's developer console. For PNG snapshots, adjust `VISUAL_DEBUG_OPTS` in the driver entry point.

## Publishing

The [publish workflow](.github/workflows/npm-publish.yml) runs the game tests, then publishes the bot using Node 24 and npm trusted publishing. Pushes to `master` publish a commit-suffixed version under `next`. Tags matching `v*` publish under `latest`.

Run version commands from the repository root. Include both workspace flags to keep the root and package versions in sync. The following command increments the patch version.

```
# usually will be `patch`, can be `minor`/`major` for bigger releases
npm version patch --workspaces --include-workspace-root --no-git-tag-version
```

For the first beta of a release, select the matching prerelease increment.

```
# prepatch: 0.6.0 -> 0.6.1-beta.0
# preminor: 0.6.0 -> 0.7.0-beta.0
# premajor: 0.6.0 -> 1.0.0-beta.0
npm version prepatch --preid=beta --workspaces --include-workspace-root --no-git-tag-version
```

For subsequent betas, increment the prerelease number.

```
npm version prerelease --workspaces --include-workspace-root --no-git-tag-version
```

After setting the version, refresh the lockfile, commit the package versions and push the release tag.

```sh
npm install
git add package.json package-lock.json packages/*/package.json
VERSION=$(npm pkg get version | tr -d '"')
git commit --message "$VERSION"
git tag "v$VERSION"
git push origin tag "v$VERSION"
```

## License

The project’s original software and documentation use the [MIT License](LICENSE). The Chrono Divide Game API, upstream playground material, and the driver’s game archive and maps fall outside this grant.

## Contributors

- use-strict: Making Chrono Divide
- Libi: Improvements to base structure placement performance
- Dogemoon: CN Documentation
