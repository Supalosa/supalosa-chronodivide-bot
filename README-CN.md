# Supalosa关于网页红警AI的实现

[English Version Doc](README.md)

[Chrono Divide](https://chronodivide.com/) 是一个在浏览器中重新构建的红色警戒2游戏。它目前已经具备完整的功能，并允许与其他玩家进行在线对战。

本仓库实现了 Chrono Divide 已集成的 AI 对手，面向刚开始玩红警的玩家。机器人逻辑位于 `packages/chronodivide-bot`，运行比赛、生成回放和调试图像的程序位于 `packages/chronodivide-bot-driver`。开发者可以参考[代码导航和贡献指南](AGENTS.md)及[后续开发计划](TODO.md)。

## 安装说明

本地开发和测试使用 Node.js 20.x（20.19 或更高版本）。以下命令在仓库根目录的 POSIX shell 中运行。

```sh
npm ci
npm run build
```

### 运行本地比赛

将 `MIX_DIR` 指向红色警戒 2 的游戏目录。例如，使用 `~/ra2-game-files` 时：

```sh
export MIX_DIR="$HOME/ra2-game-files"
mkdir -p packages/chronodivide-bot-driver/debug
npm start -w @supalosa/chronodivide-bot-driver
```

也可以将绝对路径写入驱动程序目录的 `.env` 文件。本地比赛时请勿设置 `ONLINE_MATCH`。驱动程序会在其目录下保存 `.rpl` 回放，并在 `debug/` 下生成 PNG 调试图像。回放可导入[游戏客户端](https://game.chronodivide.com/)。

### 运行测试

测试从驱动程序的 `data/` 读取游戏文件。请先解压仓库自带的温带地图资源：

```sh
unzip -nq packages/chronodivide-bot-driver/data/headless-mix.zip -d packages/chronodivide-bot-driver/data
npm test -w @supalosa/chronodivide-bot-driver -- --run
```

如果只使用随附的资源运行本地比赛，请先解压，将[驱动程序入口](packages/chronodivide-bot-driver/src/index.ts)中的 `mapName` 设为 `simple-1v1-no-preview.map`，然后执行 `npm run build`。创建上述 `debug` 目录后，在仓库根目录执行 `MIX_DIR=./data npm start -w @supalosa/chronodivide-bot-driver`。修改 TypeScript 后请重新构建，或使用 `npm run watch` 自动编译。

## 联机、调试和发布

联机比赛需要两个账号，分别用于机器人和玩家。配置方法见[联机说明](README.md#playing-against-the-bot)。回放调试、动作日志及快照设置见[调试说明](README.md#debugging)。发布通过 GitHub Actions 完成，版本和标签操作见[发布说明](README.md#publishing)。

## 天梯地图

以下是 CDR2 的部分 1v1 地图。详见[天梯地图配置](https://github.com/chronodivide/pvpgn-server/blob/26bbbe39613751cff696a73f087ce5b4cd938fc8/conf/bnmaps.conf.in#L321-L328)。

- `2_malibu_cliffs_le.map`
- `4_country_swing_le_v2.map`
- `mp01t4.map`
- `tn04t2.map`
- `mp10s4.map`
- `heckcorners.map`
- `4_montana_dmz_le.map`
- `barrel.map`

## 许可证

本项目的原创代码和文档采用 [MIT 许可证](LICENSE)。Chrono Divide Game API、源自上游 Playground 的内容以及驱动程序中的游戏资源包和地图不在本授权范围内。
