import { readFileSync } from "node:fs";
import {
    ActionType,
    ArmorType,
    cdapi,
    FactoryType,
    GameApi,
    IniSection,
    LandType,
    LocomotorType,
    MovementZone,
    ObjectType,
    OrderType,
    OverlayRules,
    ProductionApi,
    QueueType,
    Replay,
    ReplayEventType,
    SideType,
    SpeedType,
    TechnoRules,
    TerrainRules,
    TerrainType,
    Tile,
    UpdateType,
    VeteranAbility,
} from "@chronodivide/game-api";
import { checksumRow, checksumState, EntityKey, ObservedUnit, QueueObservation } from "./stateChecksum.js";

const REFERENCE_VERSION = 1;
const SNAPSHOT_INTERVAL = 120;
const QUEUES = [QueueType.Structures, QueueType.Armory, QueueType.Infantry, QueueType.Vehicles, QueueType.Aircrafts,
    QueueType.Ships];
const TECHNO_TYPES = [ObjectType.Building, ObjectType.Infantry, ObjectType.Vehicle, ObjectType.Aircraft];
const TERRAIN_LAND: Record<TerrainType, LandType> = {
    [TerrainType.Default]: LandType.Clear,
    [TerrainType.Tunnel]: LandType.Cliff,
    [TerrainType.Railroad]: LandType.Railroad,
    [TerrainType.Rock1]: LandType.Rock,
    [TerrainType.Rock2]: LandType.Rock,
    [TerrainType.Water]: LandType.Water,
    [TerrainType.Shore]: LandType.Beach,
    [TerrainType.Pavement]: LandType.Road,
    [TerrainType.Dirt]: LandType.Road,
    [TerrainType.Clear]: LandType.Clear,
    [TerrainType.Rough]: LandType.Rough,
    [TerrainType.Cliff]: LandType.Cliff,
};
const POINT = (tile: { rx: number; ry: number }) => ({ x: tile.rx, y: tile.ry });

type Outcome = "win" | "loss" | "draw" | "timeout";

function engineRngSeed(replay: Replay): number {
    if (!Number.isNaN(Number(replay.gameId))) return Number(replay.gameId + replay.gameTimestamp) >>> 0;
    let crc = 0xffffffff;
    for (let i = 0; i < replay.gameId.length; i++) {
        crc ^= replay.gameId.charCodeAt(i) & 0xff;
        for (let bit = 0; bit < 8; bit++) crc = (crc >>> 1) ^ (crc & 1 ? 0xedb88320 : 0);
    }
    return (crc ^ 0xffffffff) >>> 0;
}

function readSmudgeRules(view: GameApi) {
    const ini = view.rules.getIni();
    return [...(view.rules.allObjectRules.get(ObjectType.Smudge)?.keys() ?? [])].map((name) => ini.getSection(name));
}

function readCraterSmudges(animation: IniSection, smudges: (IniSection | undefined)[]) {
    const craterSize = animation.getBool("ForceBigCraters") ? 2 : 1;
    return smudges.flatMap((smudge) => {
        if (!smudge) return [];
        const width = smudge.getNumber("Width", 1);
        const height = smudge.getNumber("Height", 1);
        const matches = (smudge.getBool("Crater") && width === craterSize && height === craterSize)
            || (animation.getBool("Scorch") && smudge.getBool("Burn"));
        return matches ? [[width, height]] : [];
    });
}

function readBlast(view: GameApi, name: string, damage: number, readTerrain = false) {
    const warhead = view.rules.getWarhead(name);
    const art = view.getArtIni();
    const smudges = readTerrain ? readSmudgeRules(view) : [];
    const terrainEffects = readTerrain ? warhead.animList.map((name) => {
        const animation = art.getSection(name);
        return animation?.getBool("Crater")
            ? { fixedOreLoss: name.startsWith("S_CLSN"), smudges: readCraterSmudges(animation, smudges) }
            : null;
    }) : undefined;
    return {
        damage,
        splash: warhead.cellSpread,
        splashEdge: warhead.percentAtMax,
        affectsAllies: warhead.affectsAllies,
        proneDamage: warhead.radiation || warhead.temporal ? 1 : warhead.proneDamage,
        terrainEffects,
        verses: Object.values(ArmorType)
            .filter((type): type is ArmorType => typeof type === "number")
            .map((type) => warhead.verses.get(type) ?? 1),
    };
}

type ExportedWeapon = ReturnType<typeof readBlast> & {
    name: string;
    [field: string]: unknown;
};

function readWeapon(
    view: GameApi,
    name: string | undefined,
    muzzle?: { forward: number; lateral: number; height: number },
    turretOffset = 0,
    burstDelays?: readonly (number | undefined)[],
    seen: readonly string[] = [],
): ExportedWeapon | undefined {
    if (!name || seen.includes(name)) {
        return undefined;
    }
    const weapon = view.rules.getWeapon(name);
    const projectile = view.rules.getProjectile(weapon.projectile);
    const warhead = view.rules.getWarhead(weapon.warhead);
    const fragment = projectile.shrapnelCount > 0
        ? readWeapon(view, projectile.shrapnelWeapon, undefined, 0, undefined, [...seen, name])
        : undefined;
    const followsTarget = projectile.rot > 0 && !projectile.arcing && !projectile.vertical
        && !projectile.inviso && !weapon.limboLaunch && !weapon.spawner && !weapon.isLaser && !weapon.isElectricBolt
        && !warhead.sonic && !warhead.temporal && !warhead.ivanBomb && !warhead.bombDisarm
        && Number.isFinite(weapon.speed) && weapon.speed > 0 && projectile.acceleration > 0;
    return {
        name,
        projectile: weapon.projectile,
        ...readBlast(view, weapon.warhead, weapon.damage, projectile.vertical || projectile.arcing || followsTarget),
        range: weapon.range,
        minRange: weapon.minimumRange,
        cellRangefinding: weapon.cellRangefinding,
        foundationRangeBonus: !projectile.arcing && !projectile.vertical,
        subjectToElevation: projectile.subjectToElevation || undefined,
        ivanBomb: warhead.ivanBomb,
        bombDisarm: warhead.bombDisarm,
        temporal: warhead.temporal,
        cooldown: weapon.rof,
        burst: Math.max(1, weapon.burst),
        burstDelays: followsTarget && burstDelays?.some((delay) => delay !== undefined) ? burstDelays : undefined,
        antiGround: projectile.isAntiGround,
        antiAir: projectile.isAntiAir,
        omniFire: weapon.omniFire,
        shrapnel: fragment ? { count: projectile.shrapnelCount, weapon: fragment } : undefined,
        ballistic: projectile.arcing ? {
            gravity: view.rules.getIni().getSection("AudioVisual")?.getNumber("Gravity") ?? 0,
            walls: projectile.subjectToWalls,
            cliffs: projectile.subjectToCliffs,
            scatter: projectile.inaccurate ? view.rules.combatDamage.ballisticScatter : null,
            flakScatter: projectile.flakScatter
                ? view.rules.combatDamage.ballisticScatter * (projectile.inviso ? 2 : 1)
                : undefined,
            muzzle: muzzle ?? { forward: 0, lateral: 0, height: 0 },
            turretOffset,
        } : undefined,
        homing: followsTarget ? {
            speed: weapon.speed,
            acceleration: Math.min(weapon.speed, projectile.acceleration),
            turnRate: projectile.rot,
            iniRot: projectile.iniRot,
            courseLockTicks: projectile.courseLockDuration,
            level: projectile.level,
            walls: projectile.subjectToWalls,
            muzzle: muzzle ?? { forward: 0, lateral: 0, height: 0 },
            turretOffset,
        } : undefined,
        fallingBomb: projectile.vertical && !warhead.nukeMaker && weapon.speed > 0
            ? {
                  speed: weapon.speed,
                  acceleration: projectile.acceleration,
                  muzzle: muzzle ?? { forward: 0, lateral: 0, height: 0 },
              }
            : undefined,
        neverUse: weapon.neverUse,
        jumpAttack: weapon.limboLaunch && warhead.parasite,
        pounce: weapon.limboLaunch && warhead.parasite && projectile.rot > 0
            ? {
                  speed: weapon.speed,
                  acceleration: projectile.acceleration,
                  turnRate: projectile.rot,
                  courseLockTicks: projectile.courseLockDuration,
              }
            : undefined,
    };
}

function readDebris(view: GameApi, types: TechnoRules[]) {
    const rules = view.rules.getIni();
    const art = view.getArtIni();
    const audioVisual = rules.getSection("AudioVisual");
    const fallback = audioVisual?.getArray("MetallicDebris") ?? [];
    const animations = new Set(rules.getSection("Animations")?.entries.values());
    const smudges = readSmudgeRules(view);
    const sources = types.flatMap((type) => {
        if (type.maxDebris <= 0 || ![ObjectType.Building, ObjectType.Vehicle].includes(type.type)) return [];
        const names = type.type === ObjectType.Building ? type.debrisAnims : type.debrisTypes;
        return [[type.name, {
            min: type.minDebris,
            max: type.maxDebris,
            fragments: (names.length ? names : fallback).filter(
                (name) => view.rules.hasObject(name, ObjectType.VoxelAnim) || animations.has(name),
            ),
        }] as const];
    });
    const names = new Set(sources.flatMap(([, source]) => source.fragments));
    const fragments = Object.fromEntries([...names].map((name) => {
        const ini = (view.rules.hasObject(name, ObjectType.VoxelAnim) ? rules : art).getSection(name);
        const expireAnim = art.getSection(ini?.getString("ExpireAnim") ?? "");
        const warheadName = ini?.getString("Warhead");
        const warhead = warheadName ? view.rules.getWarhead(warheadName) : undefined;
        const smudgeDimensions = expireAnim?.getBool("Crater") ? readCraterSmudges(expireAnim, smudges) : [];
        return [name, {
            duration: ini?.getNumber("Duration") ?? 0,
            elasticity: Math.min(1, Math.max(0, ini?.getNumber("Elasticity", 0.75) ?? 0.75)),
            maxXySpeed: ini?.getNumber("MaxXYVel") ?? 0,
            minZSpeed: ini?.getNumber("MinZVel") ?? 0,
            maxZSpeed: ini?.getNumber("MaxZVel") ?? 0,
            damage: ini?.getNumber("Damage") ?? 0,
            radius: ini?.getNumber("DamageRadius") || (warhead?.cellSpread ?? 0) * 256,
            splashEdge: warhead?.percentAtMax ?? 1,
            proneDamage: warhead?.proneDamage ?? 1,
            verses: Object.values(ArmorType)
                .filter((type): type is ArmorType => typeof type === "number")
                .map((type) => warhead?.verses.get(type) ?? 0),
            smudgeChoices: smudgeDimensions.length,
            smudgeDimensions,
        }];
    }));
    return {
        idleActionFrequency: (audioVisual?.getNumber("IdleActionFrequency") ?? 0) * 60,
        sources: Object.fromEntries(sources),
        fragments,
    };
}

function readType(view: GameApi, production: ProductionApi, rules: TechnoRules) {
    const placement = rules.type === ObjectType.Building ? view.getBuildingPlacementData(rules.name) : undefined;
    const art = view.getArtIni().getSection(rules.imageName);
    const offset = rules.refinery ? art?.getString("QueueingCell") : undefined;
    const crawls = art?.getBool("Crawls", true) ?? true;
    const [x, y] = offset?.split(",").map(Number) ?? [];
    const hasDrive =
        rules.locomotor === LocomotorType.Vehicle ||
        rules.locomotor === LocomotorType.Ship ||
        (rules.locomotor === LocomotorType.Chrono && rules.harvester && rules.teleporter);
    const ini = view.rules.getIni();
    const veteran = view.rules.general.veteran;
    const missile = view.rules.general.v3Rocket;
    const combatDamage = view.rules.combatDamage;
    const muzzle = (key: string, fallback?: string) => {
        const raw = art?.getString(key) || (fallback && art?.getString(fallback)) || "";
        const [forward, lateral, height] = raw.split(",").map(Number);
        return { forward: forward || 0, lateral: lateral || 0, height: height || 0 };
    };
    const jumpjet = rules.locomotor === LocomotorType.Jumpjet;
    const rocketLauncher = rules.spawns && rules.spawns === missile.type && rules.spawnsNumber === 1
        ? {
              aircraft: missile.type,
              reloadTicks: rules.spawnRegenRate,
              launchTicks: missile.tiltFrames + Math.max(0, missile.pauseFrames - 1),
              muzzle: muzzle("PrimaryFireFLH"),
              pitch: missile.pitchFinal * 90,
              acceleration: missile.acceleration,
              cruiseHeight: missile.altitude,
              bodyLength: missile.bodyLength,
              regular: readBlast(view, combatDamage.v3Warhead, missile.damage, true),
              elite: readBlast(view, combatDamage.v3EliteWarhead, missile.eliteDamage, true),
          }
        : undefined;
    const bonuses = (abilities: Set<VeteranAbility>) => ({
        speed: abilities.has(VeteranAbility.FASTER) ? veteran.veteranSpeed : 1,
        armor: abilities.has(VeteranAbility.STRONGER) ? veteran.veteranArmor : 1,
        damage: abilities.has(VeteranAbility.FIREPOWER) ? veteran.veteranCombat : 1,
        rateOfFire: abilities.has(VeteranAbility.ROF) ? veteran.veteranROF : 1,
        fearless: abilities.has(VeteranAbility.FEARLESS),
        selfHeal: abilities.has(VeteranAbility.SELF_HEAL),
    });
    const terrainSpeeds = hasDrive
        ? Array.from({ length: LandType.Cliff + 1 }, (_, land) => {
              const speedType = rules.speedType;
              if (speedType !== SpeedType.Track && speedType !== SpeedType.Wheel) {
                  return 1;
              }
              return ini.getSection(LandType[land])?.getNumber(SpeedType[speedType], 1) ?? 1;
          })
        : undefined;
    return {
        name: rules.name,
        type: rules.type,
        index: rules.index,
        queue: production.getQueueTypeForObject(rules),
        cost: rules.cost,
        hp: rules.strength,
        speed: rules.speed,
        drive: terrainSpeeds
            ? {
                  acceleration: rules.accelerates ? rules.accelerationFactor : undefined,
                  turnRate: rules.rot,
                  terrainSpeeds,
                  wheeled: rules.speedType === SpeedType.Wheel || undefined,
              }
            : undefined,
        fireUpTicks: art?.getNumber("FireUp") || art?.getNumber("DelayedFireDelay") || 0,
        proneSpeedMultiplier: rules.type === ObjectType.Infantry && !rules.fearless ? (crawls ? 0.5 : 2) : undefined,
        fraidycat: rules.fraidycat || undefined,
        garrisonable: rules.canBeOccupied || undefined,
        armor: rules.armor,
        sight: rules.sight,
        guardRange: rules.guardRange,
        guardScanRadius: rules.guardRange > 0
            ? rules.guardRange + 4 + (ini.getSection("ElevationModel")?.getNumber("ElevationBonusCap") ?? 0)
                + rules.airRangeBonus
            : undefined,
        defaultToGuardArea: rules.defaultToGuardArea,
        passiveTarget:
            !rules.civilian &&
            !rules.insignificant &&
            (rules.threatPosed > 1 ||
                (rules.specialThreatValue > 0 && rules.type !== ObjectType.Building) || rules.harvester),
        specialThreat: rules.specialThreatValue,
        canRetaliate: rules.canRetaliate,
        missileSpawn: rules.missileSpawn,
        rocketLauncher,
        jumpjet: jumpjet
            ? {
                  speed: rules.jumpjetSpeed,
                  climb: rules.jumpjetClimb,
                  turnRate: rules.jumpjetTurnRate,
                  height: rules.jumpjetHeight,
                  crashSpeed: rules.crashable ? 2 * rules.jumpjetCrash : 0,
                  hoverAttack: rules.hoverAttack,
                  balloonHover: rules.balloonHover,
              }
            : undefined,
        turretTurnRate: rules.turret || rules.isChargeTurret ? rules.rot : undefined,
        opportunityFire: rules.opportunityFire || undefined,
        canPassivelyAttack: rocketLauncher ? rules.canPassiveAquire : undefined,
        obstacleHeight: art?.getNumber("Height", rules.type === ObjectType.Building ? 2 : 1)
            ?? (rules.type === ObjectType.Building ? 2 : 1),
        awardsExperience: !rules.dontScore && !rules.insignificant,
        veteranBonuses: rules.trainable ? [bonuses(rules.veteranAbilities), bonuses(rules.eliteAbilities)] : undefined,
        power: rules.power,
        powered: rules.powered,
        adjacent: rules.adjacent,
        baseNormal: rules.baseNormal,
        factory: rules.factory,
        gdiBarracks: rules.factory === FactoryType.InfantryType && rules.gdiBarracks || undefined,
        nodBarracks: rules.factory === FactoryType.InfantryType && rules.nodBarracks || undefined,
        factoryDeployTicks: rules.factory === FactoryType.UnitType ? Math.floor(rules.deployTime * 900) + 1 : undefined,
        refinery: rules.refinery,
        capturableIncome: rules.capturable && rules.produceCashAmount > 0,
        queueingCell: Number.isInteger(x) && Number.isInteger(y) ? { x, y } : undefined,
        yard: rules.constructionYard,
        harvester: rules.harvester,
        teleporter: rules.teleporter,
        storage: rules.storage,
        combatant: rules.isSelectableCombatant,
        air: rules.movementZone === MovementZone.Fly || rules.type === ObjectType.Aircraft,
        crushable: rules.crushable,
        crusher: rules.crusher,
        repairable: rules.repairable,
        clickRepairable: rules.clickRepairable,
        deployer: rules.deployer,
        deploysInto: rules.deploysInto,
        undeploysInto: rules.undeploysInto,
        freeUnit: rules.freeUnit,
        techLevel: rules.techLevel,
        buildLimit: Number.isFinite(rules.buildLimit) ? rules.buildLimit : null,
        prerequisites: rules.prerequisite,
        prerequisiteOverride: rules.prerequisiteOverride,
        owners: rules.owner,
        width: placement?.foundation.width ?? 1,
        height: placement?.foundation.height ?? 1,
        vehicleImpassableWidth: placement
            ? (rules.numberImpassableRows || (placement.foundation.width - Number(rules.weaponsFactory))) ||
              placement.foundation.width
            : undefined,
        buildTimeMultiplier: rules.buildTimeMultiplier,
        wall: rules.wall,
        crewed: rules.crewed,
        selfHealing: rules.selfHealing,
        soylent: rules.soylent,
        primary: readWeapon(view, rules.weaponCount === 1 ? rules.getWeaponAtIndex(0) : rules.primary,
            rules.weaponCount ? muzzle("Weapon1FLH") : muzzle("PrimaryFireFLH"),
            art?.getNumber("TurretOffset"), rules.burstDelay),
        secondary: readWeapon(view, rules.secondary, muzzle("SecondaryFireFLH"), art?.getNumber("TurretOffset"),
            rules.burstDelay),
        elitePrimary: readWeapon(view, rules.weaponCount === 1 ? rules.getEliteWeaponAtIndex(0) : rules.elitePrimary,
            rules.weaponCount ? muzzle("Weapon1FLH") : muzzle("ElitePrimaryFireFLH", "PrimaryFireFLH"),
            art?.getNumber("TurretOffset"), rules.burstDelay),
        eliteSecondary: readWeapon(view, rules.eliteSecondary,
            muzzle("EliteSecondaryFireFLH", "SecondaryFireFLH"), art?.getNumber("TurretOffset"), rules.burstDelay),
    };
}

export function readScenario(view: GameApi, production: ProductionApi, mapName: string) {
    const size = view.map.getRealMapSize();
    const theater = view.map.getTheaterType();
    const neutral = view.getNeutralUnits().sort((a, b) => a - b).flatMap((id) => {
        const unit = view.getUnitData(id);
        return unit ? [unit] : [];
    });
    const neutralTypes = new Set(neutral.map(({ rules }) => rules));
    const neutralFoundation = new Set<number>();
    const neutralBuildings = new Set<number>();
    for (const unit of neutral) {
        if (unit.type !== ObjectType.Building) continue;
        neutralBuildings.add(unit.id);
        for (const tile of view.map.getTilesInRect(unit.tile, unit.foundation)) {
            neutralFoundation.add(tile.rx + tile.ry * size.width);
        }
    }
    const ini = view.rules.getIni();
    const passableWithoutBlockers = (tile: Tile, landType: LandType, infantry: boolean, ignored?: number) => {
        const land = ini.getSection(LandType[landType]);
        if ((land?.getNumber("Track", 1) ?? 1) <= 0 || (infantry && (land?.getNumber("Foot", 1) ?? 1) <= 0)) {
            return false;
        }
        return view.map.getObjectsOnTile(tile).every((id) => {
            if (id === ignored || neutralBuildings.has(id)) return true;
            const object = view.getGameObjectData(id);
            if (!object || (!infantry && object.rules.crushable)) return true;
            if (object.type === ObjectType.Terrain) {
                return infantry && (object.rules as TerrainRules).getOccupiedSubCells(theater).length < 5;
            }
            if (object.type === ObjectType.Overlay) {
                const rules = object.rules as OverlayRules;
                return rules.tiberium || rules.crate || view.map.hasHighBridgeOnTile(tile);
            }
            return object.type !== ObjectType.Building;
        });
    };
    const passableWithoutNeutralBuildings = (tile: Tile, speed: SpeedType) => {
        const infantry = speed === SpeedType.Foot;
        return (
            view.map.isPassableTile(tile, speed, false, infantry) ||
            (neutralFoundation.has(tile.rx + tile.ry * size.width) &&
                passableWithoutBlockers(tile, tile.landType, infantry))
        );
    };
    const terrainOccupiedSubcells = new Map<number, number>();
    const oreSpawners = [];
    for (const id of view.getAllTerrainObjects()) {
        const object = view.getGameObjectData(id);
        if (!object) continue;
        const terrain = object.rules as TerrainRules;
        const occupied = terrain.getOccupiedSubCells(theater);
        const cell = object.tile.rx + object.tile.ry * size.width;
        // The first three bits follow infantry relocation order. Map infantry can spawn in subcell 1.
        const mask = [2, 4, 3, 1].reduce((mask, id, index) => mask | (Number(occupied.includes(id)) << index), 0);
        if (mask) terrainOccupiedSubcells.set(cell, (terrainOccupiedSubcells.get(cell) ?? 0) | mask);
        if (terrain.spawnsTiberium && terrain.animationProbability > 0) {
            oreSpawners.push({ ...POINT(object.tile), intervalTicks: Math.floor(1 / terrain.animationProbability) + 2 });
        }
    }
    const tiles = [];
    let isometricRowOffset: number | undefined;
    for (let y = 0; y < size.height; y++) {
        for (let x = 0; x < size.width; x++) {
            const tile = view.map.getTile(x, y);
            if (tile) {
                isometricRowOffset ??= tile.rx + tile.ry - tile.dy;
                const passable = passableWithoutNeutralBuildings(tile, SpeedType.Track);
                const infantryPassable = passableWithoutNeutralBuildings(tile, SpeedType.Foot);
                const wall = tile.landType === LandType.Wall
                    ? view.map.getObjectsOnTile(tile).find((id) => {
                          const object = view.getGameObjectData(id);
                          return (
                              object?.type === ObjectType.Overlay &&
                              object.rules.crushable &&
                              (object.rules as OverlayRules).wall
                          );
                      })
                    : undefined;
                const landUnderWall = TERRAIN_LAND[tile.terrainType];
                tiles.push({
                    x,
                    y,
                    passable,
                    infantryPassable: passable === infantryPassable ? undefined : infantryPassable,
                    terrainOccupiedSubcells: terrainOccupiedSubcells.get(x + y * size.width),
                    crushableWall: wall === undefined
                        ? undefined
                        : {
                              land: landUnderWall,
                              infantryPassable: passableWithoutBlockers(tile, landUnderWall, true, wall),
                          },
                    land: tile.landType,
                    elevation: tile.z,
                    slope: tile.rampType !== 0,
                    rampType: tile.rampType || undefined,
                });
            }
        }
    }
    const general = view.getGeneralRules();
    const elevation = ini.getSection("ElevationModel");
    const prereqNames = ["POWER", "FACTORY", "BARRACKS", "RADAR", "TECH", "PROC"];
    const rules = TECHNO_TYPES.flatMap((type) => [...(view.rules.allObjectRules.get(type)?.values() ?? [])])
        .filter((rule): rule is TechnoRules => "cost" in rule)
        .filter((rule) => neutralTypes.has(rule) || rule.owner.some((country) => country === "French" || country === "Arabs"));
    return {
        map: {
            name: mapName,
            digest: "",
            ...size,
            isometricRowOffset,
            starts: view.map.getStartingLocations().map(({ x, y }) => ({ x, y })),
            tiles,
            resources: view.map.getAllTilesResourceData().map(({ tile, ore, gems }) => ({ ...POINT(tile), ore, gems })),
            oreSpawners,
            neutralUnits: neutral.length ? neutral.map((unit) => ({
                name: unit.name,
                tile: POINT(unit.tile),
                hp: unit.hitPoints,
                offset: unit.type === ObjectType.Infantry ? [
                    unit.worldPosition.x / 256 - 0.5 - unit.tile.rx,
                    unit.worldPosition.z / 256 - 0.5 - unit.tile.ry,
                ] : undefined,
                heading: unit.direction,
            })) : undefined,
        },
        rules: rules.map((rule) => readType(view, production, rule)),
        general: {
            buildSpeed: general.buildSpeed,
            buildUp: general.buildupTime,
            closeEnough: general.closeEnough,
            normalTargetingDelay: general.normalTargetingDelay,
            guardAreaTargetingDelay: general.guardAreaTargetingDelay,
            oreSearchRadius: view.rules.ai.tiberiumFarScan,
            harvesterTooFarDistance: general.harvesterTooFarDistance,
            elevationRange: elevation ? {
                increment: elevation.getNumber("ElevationIncrement"),
                incrementBonus: elevation.getNumber("ElevationIncrementBonus", 1),
                bonusCap: elevation.getNumber("ElevationBonusCap"),
            } : undefined,
            debris: readDebris(view, rules),
            veterancy: {
                ratio: general.veteran.veteranRatio,
                cap: general.veteran.veteranCap,
            },
            threat: {
                myEffectiveness: general.threat.myEffectivenessCoefficientDefault,
                targetEffectiveness: general.threat.targetEffectivenessCoefficientDefault,
                special: general.threat.targetSpecialThreatCoefficientDefault,
                strength: general.threat.targetStrengthCoefficientDefault,
                distance: general.threat.targetDistanceCoefficientDefault,
            },
            buildingRepair: {
                rateMinutes: general.repair.repairRate,
                repairedFractionCost: general.repair.repairPercent,
                hitPointsPerPulse: Math.floor(general.repair.repairStep),
            },
            production: {
                multipleFactory: general.multipleFactory,
                lowPowerPenaltyModifier: general.lowPowerPenaltyModifier,
                minLowPowerSpeed: general.minLowPowerProductionSpeed,
                maxLowPowerSpeed: general.maxLowPowerProductionSpeed,
                wallBuildSpeedCoefficient: general.wallBuildSpeedCoefficient,
            },
            crew: {
                refundPercent: general.refundPercent,
                engineer: general.engineer,
                countries: Object.fromEntries(view.rules.getMultiplayerCountries().flatMap(({ name, side }) => {
                    const crew = general.crew;
                    switch (side) {
                        case SideType.GDI: return [[name, { infantry: crew.alliedCrew, divisor: crew.alliedSurvivorDivisor }]];
                        case SideType.Nod: return [[name, { infantry: crew.sovietCrew, divisor: crew.sovietSurvivorDivisor }]];
                        case SideType.ThirdSide: return [[name, { infantry: crew.thirdCrew, divisor: crew.thirdSurvivorDivisor }]];
                        default: return [];
                    }
                })),
            },
            baseUnits: general.baseUnit,
            prerequisiteGroups: Object.fromEntries(
                [...general.prereqCategories].map(([index, names]) => [prereqNames[index], names]),
            ),
        },
    };
}

function readCommands(replay: Replay, ids: Map<number, EntityKey>, ruleNames: Map<string, string>) {
    const selected: number[][] = [[], []];
    const find = (type: ObjectType, index: number) => ruleNames.get(`${type}:${index}`) ?? `unmapped:${type}:${index}`;
    const ref = (id: number) => ({ id, key: ids.get(id) });
    const output: { tick: number; player: number; command: object }[] = [];
    for (const event of replay.events) {
        if (event.type !== ReplayEventType.TurnActions) {
            continue;
        }
        for (const { playerId, actions } of event.payload.playerActions) {
            for (const action of actions) {
                let command: object | undefined;
                switch (action.type) {
                    case ActionType.SelectUnits:
                        selected[playerId] = action.payload.unitIds;
                        break;
                    case ActionType.OrderUnits:
                        command = {
                            kind: "order",
                            order: OrderType[action.payload.orderType],
                            units: selected[playerId].map(ref),
                            tile: action.payload.target ? POINT(action.payload.target.tile) : undefined,
                            target:
                                action.payload.target?.objectId === undefined
                                    ? undefined
                                    : ref(action.payload.target.objectId),
                            queued: action.payload.queue ?? false,
                        };
                        break;
                    case ActionType.UpdateQueue: {
                        const { queueType, updateType, item } = action.payload;
                        command = {
                            kind: "production",
                            queue: queueType,
                            update: UpdateType[updateType],
                            item: item ? find(item.type, item.id) : undefined,
                            quantity: item?.quantity ?? 0,
                        };
                        break;
                    }
                    case ActionType.PlaceBuilding:
                        command = {
                            kind: "place",
                            item: find(ObjectType.Building, action.payload.buildingId),
                            tile: POINT(action.payload.tile),
                        };
                        break;
                    case ActionType.ToggleRepair:
                        command = { kind: "repair", unit: ref(action.payload.buildingId) };
                        break;
                    case ActionType.SellObject:
                        command = { kind: "sell", unit: ref(action.payload.objectId) };
                        break;
                    case ActionType.ToggleAlliance:
                        command = { kind: "alliance", other: action.payload.playerId, enabled: action.payload.toggle };
                        break;
                    case ActionType.ResignGame:
                    case ActionType.DropPlayer:
                        command = { kind: "resign" };
                        break;
                    case ActionType.NoAction:
                    case ActionType.DebugCommand:
                    case ActionType.PingLocation:
                        break;
                    default:
                        command = { kind: "unsupported", name: ActionType[action.type] };
                }
                if (command) {
                    output.push({ tick: event.tick, player: playerId, command });
                }
            }
        }
    }
    return output;
}

type TraceUnit = { key: EntityKey; tile: { x: number; y: number }; hp: number };
type TracePlayer = { name: string; country: string; spawn: number };
type TickObserver = (
    view: GameApi,
    players: readonly string[],
    units: readonly ObservedUnit[],
    production: readonly QueueObservation[][],
) => void;

class ReferenceRecorder {
    private scenario?: ReturnType<typeof readScenario>;
    private players: TracePlayer[] = [];
    private ids = new Map<number, EntityKey>();
    private counters = new Map<string, number>();
    private births: { tick: number; key: EntityKey; tile: { x: number; y: number } }[] = [];
    private lastIds = new Set<number>();
    private lastCargo = new Map<number, number>();
    private income: { tick: number; player: number }[] = [];
    private removals = new Map<number, { tick: number; key: EntityKey }>();
    private snapshots: { tick: number; players: unknown[]; units: TraceUnit[] }[] = [];
    private queues: { tick: number; production: QueueObservation[][] }[] = [];
    private lastQueues = "";
    private initialUnits: TraceUnit[] = [];

    constructor(private readonly onTick?: TickObserver) {}

    initialize(players: TracePlayer[], view: GameApi, production: (name: string) => ProductionApi, mapName: string) {
        this.players = players;
        this.scenario = readScenario(view, production(players[0].name), mapName);
    }

    record(view: GameApi, manager: (name: string) => ProductionApi, final: boolean) {
        const tick = view.getCurrentTick();
        const players = this.players;
        const units = view
            .getAllUnits()
            .sort((a, b) => a - b)
            .flatMap((id) => {
                const unit = view.getUnitData(id);
                if (!unit) return [];
                const player = players.findIndex(({ name }) => name === unit.owner);
                if (player === -1) return [];
                if (unit.rules.harvester) {
                    const cargo = (unit.harvestedOre ?? 0) + (unit.harvestedGems ?? 0);
                    if (cargo < (this.lastCargo.get(id) ?? 0)) this.income.push({ tick, player });
                    this.lastCargo.set(id, cargo);
                }
                let key = this.ids.get(id);
                if (!key) {
                    const group = `${player}:${unit.name}`;
                    const ordinal = (this.counters.get(group) ?? 0) + 1;
                    this.counters.set(group, ordinal);
                    key = { player, name: unit.name, ordinal };
                    this.ids.set(id, key);
                    this.births.push({ tick, key, tile: POINT(unit.tile) });
                }
                this.removals.delete(id);
                return [{ id, key, tile: POINT(unit.tile), hp: unit.hitPoints }];
            });
        if (tick === 0) {
            this.initialUnits = units.map(({ key, tile, hp }) => ({ key, tile, hp }));
        }
        const activeIds = new Set(units.map(({ id }) => id));
        for (const id of this.lastIds) {
            if (!activeIds.has(id)) {
                this.removals.set(id, { tick, key: this.ids.get(id)! });
                this.lastCargo.delete(id);
            }
        }
        this.lastIds = activeIds;

        const production = players.map(({ name }) =>
            QUEUES.map((queue) => {
                const data = manager(name).getQueueData(queue);
                return {
                    queue,
                    status: data.status,
                    items: data.items.map(({ rules, quantity }) => ({ name: rules.name, quantity })),
                };
            }),
        );
        const signature = JSON.stringify(production);
        if (this.lastQueues !== signature) {
            this.queues.push({ tick, production });
            this.lastQueues = signature;
        }
        if (tick % SNAPSHOT_INTERVAL === 0 || final) {
            this.snapshots.push({
                tick,
                players: players.map(({ name }) => {
                    const data = view.getPlayerData(name);
                    return { credits: data.credits, power: data.power, defeated: view.isPlayerDefeated(name) };
                }),
                units: units.map(({ key, tile, hp }) => ({ key, tile, hp })),
            });
        }
        this.onTick?.(
            view,
            players.map(({ name }) => name),
            units,
            production,
        );
    }

    assemble(
        replay: Replay,
        gameApiVersion: string,
        result: { seed: number; engineSeed: number; ticks: number; outcome: Outcome },
        learner: number,
    ) {
        const scenario = this.scenario;
        if (!scenario) throw new Error("Reference collection requires observed game state");
        if (replay.gameOpts.humanPlayers.some(({ name }, slot) => this.players[slot]?.name !== name)) {
            throw new Error("Replay and live player order differ");
        }
        scenario.map.digest = replay.gameOpts.mapDigest;
        const ruleNames = new Map(scenario.rules.map((rule) => [`${rule.type}:${rule.index}`, rule.name]));
        return {
            scenario,
            trace: {
                version: REFERENCE_VERSION,
                gameApiVersion,
                engineVersion: replay.engineVersion,
                mapDigest: scenario.map.digest,
                seed: result.seed,
                engineSeed: result.engineSeed,
                engineRngSeed: engineRngSeed(replay),
                players: this.players,
                initialUnits: this.initialUnits,
                snapshots: this.snapshots,
                queues: this.queues,
                births: this.births,
                removals: [...this.removals.values()],
                income: this.income,
                commands: readCommands(replay, this.ids, ruleNames),
                endTick: result.ticks,
                outcome: result.outcome,
                learner,
            },
        };
    }
}

export async function checksumReplay(path: string, gameApiVersion: string) {
    const replay = Replay.parse(readFileSync(path, "utf8"));
    const options = replay.gameOpts;
    if (
        options.humanPlayers.length !== 2 ||
        options.aiPlayers.some(Boolean) ||
        options.credits !== 10_000 ||
        options.unitCount !== 0 ||
        !options.shortGame ||
        !options.mcvRepacks ||
        options.superWeapons ||
        options.buildOffAlly ||
        options.cratesAppear ||
        options.balanceChanges ||
        options.multiEngineer ||
        !options.instantCapture ||
        options.delayedOils ||
        options.noDogEngiKills
    ) {
        throw new Error("Replay settings are outside the supported two-player offline format");
    }
    const playback = await cdapi.loadReplay(replay);
    try {
        const view = playback.gameApi;
        const starts = view.map.getStartingLocations();
        const players = options.humanPlayers.map(({ name }) => {
            const { country, startLocation, isObserver } = view.getPlayerData(name);
            const spawn = starts.findIndex(({ x, y }) => x === startLocation.x && y === startLocation.y);
            if (isObserver || !country || !["French", "Arabs"].includes(country.name) || spawn < 0) {
                throw new Error(`Unsupported player in replay: ${name}`);
            }
            return { name, country: country.name, spawn };
        });
        const production = new Map(players.map(({ name }) => [name, playback.getPlayer(name).production]));
        const manager = (name: string) => production.get(name)!;
        const checksums: ReturnType<typeof checksumRow>[] = [];
        const recorder = new ReferenceRecorder((game, names, units, queues) => {
            const tick = game.getCurrentTick();
            checksums.push(checksumRow(tick, checksumState(game, names, units, queues)));
        });
        recorder.initialize(players, view, manager, options.mapName);
        const lastTick = replay.endTick;
        for (let tick = 0; tick <= lastTick; tick++) {
            if (playback.getCurrentTick() !== tick) throw new Error(`Replay did not reach tick ${tick}`);
            recorder.record(view, manager, tick === replay.endTick);
            if (tick < lastTick) {
                if (playback.isFinished()) throw new Error(`Replay ended early at tick ${tick}`);
                await playback.update();
            }
        }
        const [first, second] = players.map(({ name }) => view.isPlayerDefeated(name));
        const outcome = first === second ? (first ? "draw" : "timeout") : first ? "loss" : "win";
        const engineSeed = replay.gameTimestamp;
        const reference = recorder.assemble(
            replay,
            gameApiVersion,
            {
                seed: engineSeed,
                engineSeed,
                outcome,
                ticks: replay.endTick,
            },
            0,
        );
        return { ...reference, checksums };
    } finally {
        playback.dispose();
    }
}
