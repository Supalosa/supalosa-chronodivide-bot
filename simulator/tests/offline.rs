use bot_simulator::bots::Controller;
use bot_simulator::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

fn rule(name: &str, object_type: u8) -> ObjectRule {
    ObjectRule {
        name: name.into(),
        object_type,
        queue: if object_type == BUILDING { 0 } else { 2 },
        cost: 50,
        build_time_multiplier: None,
        wall: false,
        crewed: false,
        self_healing: false,
        soylent: 0,
        hp: 50,
        speed: if object_type == BUILDING { 0.0 } else { 42.0 },
        drive: None,
        fire_up_ticks: 0,
        prone_speed_multiplier: None,
        fraidycat: false,
        garrisonable: false,
        armor: 0,
        sight: 3,
        guard_range: 0.0,
        guard_scan_radius: None,
        default_to_guard_area: false,
        passive_target: None,
        special_threat: 0.0,
        can_retaliate: false,
        missile_spawn: false,
        rocket_launcher: None,
        jumpjet: None,
        obstacle_height: 0.0,
        turret_turn_rate: None,
        opportunity_fire: false,
        can_passively_attack: None,
        awards_experience: false,
        veteran_bonuses: None,
        power: 0,
        powered: false,
        adjacent: 3,
        base_normal: object_type == BUILDING,
        factory: 0,
        gdi_barracks: false,
        nod_barracks: false,
        factory_deploy_ticks: None,
        refinery: false,
        queueing_cell: None,
        yard: false,
        harvester: false,
        capturable_income: false,
        teleporter: None,
        storage: 0,
        capturer: false,
        combatant: object_type != BUILDING,
        air: false,
        crushable: object_type == INFANTRY,
        crusher: false,
        repairable: object_type == BUILDING,
        click_repairable: None,
        deployer: false,
        deploys_into: String::new(),
        undeploys_into: String::new(),
        free_unit: String::new(),
        tech_level: 1,
        build_limit: None,
        prerequisites: Vec::new(),
        prerequisite_override: Vec::new(),
        owners: vec!["A".into(), "B".into()],
        width: 1,
        height: 1,
        vehicle_impassable_width: None,
        primary: None,
        secondary: None,
        elite_primary: None,
        elite_secondary: None,
    }
}

fn sample() -> (Scenario, OfflineOptions) {
    let tiles = (0..14)
        .flat_map(|y| {
            (0..22).map(move |x| TileSpec {
                point: Point::new(x, y),
                passable: true,
                infantry_passable: None,
                terrain_occupied_subcells: None,
                crushable_wall: None,
                land: 0,
                elevation: 0,
                slope: false,
                ramp_type: None,
            })
        })
        .collect();
    let map = MapSpec {
        name: "test".into(),
        digest: "test-grid".into(),
        width: 22,
        height: 14,
        isometric_row_offset: None,
        starts: vec![Point::new(3, 5), Point::new(19, 5)],
        tiles,
        resources: vec![ResourceSpec {
            point: Point::new(5, 8),
            ore: 10,
            gems: 0,
        }],
        ore_spawners: Vec::new(),
        neutral_units: Vec::new(),
    };
    let general = GeneralRules {
        build_speed: 0.7,
        build_up: 0.0,
        close_enough: None,
        normal_targeting_delay: None,
        guard_area_targeting_delay: None,
        ore_search_radius: None,
        harvester_too_far_distance: None,
        veterancy: None,
        elevation_range: None,
        threat: None,
        building_repair: BuildingRepairRules::default(),
        debris: None,
        production: None,
        crew: None,
        base_units: vec!["mcv".into()],
        prerequisite_groups: BTreeMap::from([("BARRACKS".into(), vec!["barracks".into()])]),
    };
    let mut mcv = rule("mcv", 7);
    mcv.deploys_into = "yard".into();
    let mut yard = rule("yard", BUILDING);
    yard.factory = 1;
    yard.yard = true;
    yard.width = 3;
    yard.height = 3;
    yard.undeploys_into = "mcv".into();
    let mut power = rule("power", BUILDING);
    power.power = 80;
    power.prerequisites = vec!["yard".into()];
    let mut barracks = rule("barracks", BUILDING);
    barracks.factory = 2;
    barracks.power = -30;
    barracks.prerequisites = vec!["power".into()];
    let mut infantry = rule("trooper", INFANTRY);
    infantry.prerequisites = vec!["Barracks".into()];
    infantry.deployer = true;
    infantry.primary = Some(WeaponRule {
        cell_rangefinding: false,
        foundation_range_bonus: false,
        subject_to_elevation: false,
        ivan_bomb: false,
        bomb_disarm: false,
        temporal: false,
        name: "rifle".into(),
        projectile: "bullet".into(),
        damage: 10,
        range: 3.0,
        min_range: 0.0,
        cooldown: 4,
        burst: 1,
        burst_delays: Vec::new(),
        anti_ground: true,
        anti_air: false,
        verses: vec![1.0],
        splash: 0.0,
        splash_edge: 0.0,
        affects_allies: false,
        prone_damage: None,
        never_use: false,
        jump_attack: false,
        pounce: None,
        shrapnel: None,
        falling_bomb: None,
        ballistic: None,
        homing: None,
        omni_fire: false,
        terrain_effects: Vec::new(),
    });
    infantry.secondary = infantry.primary.clone().map(|mut weapon| {
        weapon.damage = 20;
        weapon
    });
    let mut miner = rule("miner", 7);
    miner.harvester = true;
    miner.storage = 3;
    let mut refinery = rule("refinery", BUILDING);
    refinery.refinery = true;
    refinery.free_unit = "miner".into();
    let mut engineer = rule("engineer", INFANTRY);
    engineer.capturer = true;
    let mut options = OfflineOptions::new(
        42,
        [
            PlayerSpec {
                name: "A".into(),
                country: "A".into(),
                spawn: 0,
            },
            PlayerSpec {
                name: "B".into(),
                country: "B".into(),
                spawn: 1,
            },
        ],
    );
    options.starting_credits = 1000;
    (
        Scenario {
            map,
            general,
            rules: vec![
                mcv, yard, power, barracks, infantry, miner, refinery, engineer,
            ],
        },
        options,
    )
}

fn ready_for_build(game: &GameInstance, player: PlayerId, queue: usize) -> bool {
    game.game_api()
        .player(player)
        .unwrap()
        .production()
        .get_queue_data(queue)
        .unwrap()
        .status
        == QueueStatus::Ready
}

#[test]
fn native_scripted_controller_opens_from_either_slot() {
    for slot in 0..=1 {
        let (mut scenario, options) = sample();
        for rule in &mut scenario.rules {
            let scripted_name = match rule.name.as_str() {
                "power" => "GAPOWR",
                "barracks" => "GAPILE",
                _ => continue,
            };
            rule.name = scripted_name.into();
            for name in &mut rule.prerequisites {
                if name == "power" {
                    *name = "GAPOWR".into();
                }
            }
        }
        let mut controllers = [Controller::Idle; 2];
        controllers[slot as usize] = Controller::Supalosa;
        let mut game = create_game(scenario, options, controllers.map(Controller::create)).unwrap();
        for _ in 0..600 {
            game.step().unwrap();
            if game
                .game_api()
                .get_visible_units(slot, Relation::Own)
                .any(|unit| unit.rules.name == "GAPILE")
            {
                break;
            }
        }
        let api = game.game_api();
        let own: Vec<_> = api
            .get_visible_units(slot, Relation::Own)
            .map(|unit| unit.rules.name.as_str())
            .collect();
        assert!(
            own.contains(&"yard") && own.contains(&"GAPOWR") && own.contains(&"GAPILE"),
            "{own:?}"
        );
        let start = api.get_player_data(slot).unwrap().start_location;
        let power = api
            .get_visible_units(slot, Relation::Own)
            .find(|unit| unit.rules.name == "GAPOWR")
            .unwrap();
        assert_eq!(power.tile, Point::new(start.x - 3, start.y));
        let stub: Vec<_> = api
            .get_visible_units(1 - slot, Relation::Own)
            .map(|unit| unit.rules.name.as_str())
            .collect();
        assert_eq!(stub, vec!["mcv"]);
    }
}

#[test]
fn typescript_bot_random_stream_is_shared_in_slot_order() {
    struct RandomBot([u32; 2]);

    impl Bot for RandomBot {
        fn on_game_start(&mut self, context: &mut BotContext<'_>) {
            for expected in self.0 {
                assert_eq!(
                    context.generate_random(),
                    f64::from(expected) / 4_294_967_296.0
                );
            }
        }
    }

    let (scenario, mut options) = sample();
    options.bot_random_mode = BotRandomMode::TypeScript;
    create_game(
        scenario,
        options,
        [
            Some(Box::new(RandomBot([2_581_720_956, 1_925_393_290]))),
            Some(Box::new(RandomBot([3_661_312_704, 2_876_485_805]))),
        ],
    )
    .unwrap();
}

fn tick(game: &mut GameInstance, ticks: usize) {
    for _ in 0..ticks {
        game.step().unwrap();
    }
}

fn start(name: &str, player: PlayerId, tile: Point) -> StartingUnit {
    StartingUnit {
        key: EntityKey {
            player,
            name: name.into(),
            ordinal: 1,
        },
        tile,
        hp: 50,
    }
}

fn order(
    game: &mut GameInstance,
    player: PlayerId,
    id: UnitId,
    order: OrderType,
    target: Option<OrderTarget>,
) {
    game.enqueue(
        player,
        Command::Order {
            order,
            units: vec![id],
            target,
            queued: false,
        },
    )
    .unwrap();
}

struct DeployBot(Arc<Mutex<Vec<&'static str>>>);

impl Bot for DeployBot {
    fn on_game_init(&mut self, context: &mut BotContext<'_>) {
        self.0.lock().unwrap().push("init");
        assert_eq!(context.game.get_current_tick(), 0);
        assert_eq!(context.generate_random_int(8, 8), Some(8));
    }

    fn on_game_start(&mut self, context: &mut BotContext<'_>) {
        self.0.lock().unwrap().push("start");
        let id = context
            .player
            .get_visible_units(Relation::Own)
            .next()
            .unwrap()
            .id;
        context
            .actions
            .order_units(vec![id], OrderType::DeploySelected, None);
    }

    fn on_game_event(&mut self, event: &GameEvent, _: &mut BotContext<'_>) {
        if event.kind == EventKind::Spawn && event.key.name == "yard" {
            self.0.lock().unwrap().push("yard");
        }
    }
}

#[test]
fn native_bot_lifecycle_visibility_and_deployment() {
    let history = Arc::new(Mutex::new(Vec::new()));
    let (scenario, options) = sample();
    let mut game = create_game(
        scenario,
        options,
        [Some(Box::new(DeployBot(history.clone()))), None],
    )
    .unwrap();
    assert_eq!(
        game.game_api()
            .get_visible_units(0, Relation::Enemy)
            .count(),
        0
    );
    assert!(
        game.game_api()
            .map()
            .get_reachability_map()
            .is_reachable(Point::new(3, 5), Point::new(19, 5))
    );
    tick(&mut game, 27);
    assert_eq!(&*history.lock().unwrap(), &["init", "start", "yard"]);
    let view = game.game_api();
    let yard = view.get_visible_units(0, Relation::Own).next().unwrap();
    assert_eq!(yard.rules.name, "yard");
    assert_eq!(yard.tile, Point::new(2, 4));
    assert!(
        view.player(0)
            .unwrap()
            .production()
            .is_available_for_production("power")
    );
    assert!(
        !view
            .player(0)
            .unwrap()
            .production()
            .is_available_for_production("barracks")
    );
}

#[test]
fn moving_a_construction_yard_repacks_and_refunds_its_production() {
    let (mut scenario, mut options) = sample();
    scenario.general.build_up = 0.06;
    options.initial_units = Some(vec![
        StartingUnit {
            hp: 35,
            ..start("yard", 0, Point::new(2, 4))
        },
        start("mcv", 1, Point::new(19, 5)),
    ]);
    let initial_credits = options.starting_credits;
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    let yard = unit_named(&game, "yard").id;
    game.enqueue(
        0,
        Command::Production {
            queue: 0,
            update: QueueUpdate::Add,
            item: Some("power".into()),
            quantity: 1,
        },
    )
    .unwrap();
    let move_yard = |tile| Command::Order {
        order: OrderType::Move,
        units: vec![yard],
        target: Some(OrderTarget::Tile(tile)),
        queued: false,
    };
    game.enqueue(0, move_yard(Point::new(2, 10))).unwrap();
    tick(&mut game, 12);
    let destination = Point::new(8, 5);
    game.enqueue(0, move_yard(destination)).unwrap();
    tick(&mut game, 42);
    assert_eq!(unit_named(&game, "yard").id, yard);
    assert!(game.get_player_stats()[0].credits < initial_credits);

    tick(&mut game, 1);
    let game_api = game.game_api();
    assert!(game_api.get_unit_data(yard).is_none());
    let mcv = game_api.get_visible_units(0, Relation::Own).next().unwrap();
    assert_eq!(mcv.rules.name, "mcv");
    assert_eq!(mcv.tile, Point::new(3, 5));
    assert_eq!(mcv.hit_points, 35);
    assert_eq!(game.get_player_stats()[0].credits, initial_credits);
    let id = mcv.id;

    tick(&mut game, 40);
    assert_eq!(game.game_api().get_unit_data(id).unwrap().tile, destination);
}

#[test]
fn paid_repairs_start_on_activation_and_keep_fractional_healing() {
    let (scenario, mut options) = sample();
    options.initial_units = Some(vec![
        StartingUnit {
            hp: 20,
            ..start("yard", 0, Point::new(2, 4))
        },
        start("power", 0, Point::new(5, 4)),
        start("mcv", 1, Point::new(19, 5)),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    let view = game.game_api();
    let yard = view
        .get_visible_units(0, Relation::Own)
        .find(|unit| unit.rules.name == "yard")
        .unwrap()
        .id;
    let power = view
        .get_visible_units(0, Relation::Own)
        .find(|unit| unit.rules.name == "power")
        .unwrap()
        .id;
    game.enqueue(0, Command::Repair(power)).unwrap();
    game.enqueue(0, Command::Repair(yard)).unwrap();
    game.step().unwrap();
    assert!(
        !game
            .game_api()
            .get_unit_data(power)
            .unwrap()
            .has_wrench_repair
    );
    assert_eq!(game.game_api().get_unit_data(yard).unwrap().hit_points, 26);
    assert_eq!(game.get_player_stats()[0].credits, 999);
    tick(&mut game, 15);
    assert_eq!(game.game_api().get_unit_data(yard).unwrap().hit_points, 26);
    game.step().unwrap();
    assert_eq!(game.game_api().get_unit_data(yard).unwrap().hit_points, 33);
    assert_eq!(game.get_player_stats()[0].credits, 998);
}

#[test]
fn a_reissued_attack_move_restarts_after_finishing_the_waypoint() {
    let (scenario, mut options) = sample();
    options.initial_units = Some(vec![
        start("yard", 0, Point::new(2, 4)),
        start("mcv", 1, Point::new(19, 5)),
        start("trooper", 0, Point::new(8, 5)),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    let trooper = game
        .game_api()
        .get_visible_units(0, Relation::Own)
        .find(|unit| unit.rules.name == "trooper")
        .unwrap()
        .id;
    let destination = Some(OrderTarget::Tile(Point::new(15, 5)));
    order(&mut game, 0, trooper, OrderType::AttackMove, destination);
    tick(&mut game, 8);
    order(&mut game, 0, trooper, OrderType::AttackMove, destination);
    game.step().unwrap();
    assert_eq!(
        game.game_api().get_unit_data(trooper).unwrap().position,
        (9.0, 5.0)
    );
    game.step().unwrap();
    assert!(game.game_api().get_unit_data(trooper).unwrap().position.0 > 9.0);
}

#[test]
fn an_infantry_attack_move_redirect_finishes_the_current_step() {
    let (scenario, mut options) = sample();
    options.initial_units = Some(vec![
        start("yard", 0, Point::new(2, 4)),
        start("mcv", 1, Point::new(19, 5)),
        start("trooper", 0, Point::new(8, 5)),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    let trooper = game
        .game_api()
        .get_visible_units(0, Relation::Own)
        .find(|unit| unit.rules.name == "trooper")
        .unwrap()
        .id;
    order(
        &mut game,
        0,
        trooper,
        OrderType::AttackMove,
        Some(OrderTarget::Tile(Point::new(15, 5))),
    );
    tick(&mut game, 3);
    order(
        &mut game,
        0,
        trooper,
        OrderType::AttackMove,
        Some(OrderTarget::Tile(Point::new(9, 10))),
    );
    tick(&mut game, 5);
    assert_eq!(
        game.game_api().get_unit_data(trooper).unwrap().position,
        (9.0, 5.0)
    );
    game.step().unwrap();
    let (x, y) = game.game_api().get_unit_data(trooper).unwrap().position;
    assert_eq!(x, 9.0);
    assert!(y > 5.0);
}

#[test]
fn a_weapon_with_a_windup_does_not_damage_the_target_until_it_fires() {
    let (mut scenario, mut options) = sample();
    scenario
        .rules
        .iter_mut()
        .find(|rule| rule.name == "trooper")
        .unwrap()
        .fire_up_ticks = 6;
    options.initial_units = Some(vec![
        start("yard", 0, Point::new(2, 4)),
        start("mcv", 1, Point::new(19, 5)),
        start("trooper", 0, Point::new(8, 5)),
        start("trooper", 1, Point::new(10, 5)),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    let target = game
        .game_api()
        .get_visible_units(1, Relation::Own)
        .find(|unit| unit.rules.name == "trooper")
        .unwrap()
        .id;
    tick(&mut game, 7);
    assert_eq!(
        game.game_api().get_unit_data(target).unwrap().hit_points,
        50
    );
    game.step().unwrap();
    assert_eq!(
        game.game_api().get_unit_data(target).unwrap().hit_points,
        40
    );
}

#[test]
fn cell_range_uses_the_attackers_tile_center() {
    for (cell_rangefinding, expected_hp) in [(false, 40), (true, 50)] {
        let (mut scenario, mut options) = sample();
        let weapon = scenario
            .rules
            .iter_mut()
            .find(|rule| rule.name == "trooper")
            .unwrap()
            .primary
            .as_mut()
            .unwrap();
        weapon.cell_rangefinding = cell_rangefinding;
        weapon.range = 1.38;
        options
            .calibration
            .production_ticks
            .insert("trooper".into(), 1);
        options.initial_units = Some(vec![
            start("yard", 0, Point::new(2, 4)),
            start("power", 0, Point::new(5, 5)),
            start("barracks", 0, Point::new(7, 4)),
            start("mcv", 1, Point::new(19, 5)),
            start("engineer", 1, Point::new(8, 4)),
        ]);
        let mut game = create_game(scenario, options, [None, None]).unwrap();
        let target = game
            .game_api()
            .get_all_units()
            .find(|unit| unit.rules.name == "engineer")
            .unwrap()
            .id;
        game.enqueue(
            0,
            Command::Production {
                queue: 2,
                update: QueueUpdate::Add,
                item: Some("trooper".into()),
                quantity: 1,
            },
        )
        .unwrap();
        tick(&mut game, 11);
        assert_eq!(
            game.game_api().get_unit_data(target).unwrap().hit_points,
            expected_hp
        );
    }
}

#[test]
fn attack_move_stays_on_route_when_enemies_are_beyond_weapon_range() {
    let (mut scenario, mut options) = sample();
    let trooper = scenario
        .rules
        .iter_mut()
        .find(|rule| rule.name == "trooper")
        .unwrap();
    trooper.primary.as_mut().unwrap().range = 1.0;
    options.initial_units = Some(vec![
        start("yard", 0, Point::new(2, 4)),
        start("mcv", 1, Point::new(19, 5)),
        start("trooper", 0, Point::new(8, 5)),
        start("trooper", 1, Point::new(8, 7)),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    let trooper = game
        .game_api()
        .get_visible_units(0, Relation::Own)
        .find(|unit| unit.rules.name == "trooper")
        .unwrap()
        .id;
    order(
        &mut game,
        0,
        trooper,
        OrderType::AttackMove,
        Some(OrderTarget::Tile(Point::new(15, 5))),
    );
    game.step().unwrap();
    let (x, y) = game.game_api().get_unit_data(trooper).unwrap().position;
    assert!(x > 8.0);
    assert_eq!(y, 5.0);
}

#[test]
fn default_area_guard_pursues_targets_found_by_its_scanner() {
    let (mut scenario, mut options) = sample();
    let trooper = scenario
        .rules
        .iter_mut()
        .find(|rule| rule.name == "trooper")
        .unwrap();
    trooper.default_to_guard_area = true;
    let rifle = trooper.primary.as_mut().unwrap();
    rifle.range = 1.5;
    let mut scanner = rifle.clone();
    scanner.range = 5.0;
    scanner.never_use = true;
    trooper.secondary = Some(scanner);
    options.initial_units = Some(vec![
        start("yard", 0, Point::new(2, 4)),
        start("mcv", 1, Point::new(19, 5)),
        start("trooper", 0, Point::new(8, 5)),
        start("engineer", 1, Point::new(14, 5)),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    let attacker = game
        .game_api()
        .get_all_units()
        .find(|unit| unit.rules.name == "trooper")
        .unwrap()
        .id;
    game.step().unwrap();
    assert_eq!(
        game.game_api().get_unit_data(attacker).unwrap().position,
        (8.0, 5.0)
    );
    game.step().unwrap();
    let rifleman = game.game_api().get_unit_data(attacker).unwrap();
    assert!(rifleman.position.0 > 8.0);
    assert!(!rifleman.just_fired);
}

#[test]
fn placement_accepts_footprints_that_touch_the_adjacency_boundary() {
    let (scenario, mut options) = sample();
    options.initial_units = Some(vec![
        start("yard", 0, Point::new(6, 5)),
        start("mcv", 1, Point::new(19, 5)),
    ]);
    let game = create_game(scenario, options, [None, None]).unwrap();
    let view = game.game_api();
    for (x, allowed) in [(1, false), (2, true), (12, true), (13, false)] {
        assert_eq!(
            view.can_place_building(0, "power", Point::new(x, 5)),
            allowed
        );
    }
}

#[test]
fn a_placed_defense_waits_for_build_up_and_observes_its_first_shot_cooldown() {
    let (mut scenario, mut options) = sample();
    scenario.general.build_up = 0.006;
    let rifle = scenario
        .rules
        .iter()
        .find(|rule| rule.name == "trooper")
        .unwrap()
        .primary
        .clone();
    scenario
        .rules
        .iter_mut()
        .find(|rule| rule.name == "power")
        .unwrap()
        .primary = rifle;
    options.initial_units = Some(vec![
        start("yard", 0, Point::new(2, 4)),
        start("mcv", 1, Point::new(7, 4)),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    let target = game
        .game_api()
        .get_all_units()
        .find(|unit| unit.rules.name == "mcv")
        .unwrap()
        .id;
    let health = |game: &GameInstance| game.game_api().get_unit_data(target).unwrap().hit_points;
    game.enqueue(
        0,
        Command::Production {
            queue: 0,
            update: QueueUpdate::Add,
            item: Some("power".into()),
            quantity: 1,
        },
    )
    .unwrap();
    for _ in 0..100 {
        if ready_for_build(&game, 0, 0) {
            break;
        }
        game.step().unwrap();
    }
    assert!(ready_for_build(&game, 0, 0));
    game.enqueue(
        0,
        Command::Place {
            item: "power".into(),
            tile: Point::new(5, 4),
        },
    )
    .unwrap();
    tick(&mut game, 6);
    assert_eq!(health(&game), 50);
    game.step().unwrap();
    assert_eq!(health(&game), 40);
    tick(&mut game, 4);
    assert_eq!(health(&game), 40);
    game.step().unwrap();
    assert_eq!(health(&game), 30);
}

#[test]
fn production_pauses_and_requires_valid_placement() {
    let (scenario, mut options) = sample();
    options.initial_units = Some(vec![
        start("yard", 0, Point::new(2, 4)),
        start("mcv", 1, Point::new(19, 5)),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    let add = |name: &str| Command::Production {
        queue: 0,
        update: QueueUpdate::Add,
        item: Some(name.into()),
        quantity: 1,
    };
    game.enqueue(0, add("barracks")).unwrap();
    game.step().unwrap();
    assert_eq!(
        game.command_results()[0].result,
        Err(Rejection::ItemUnavailable)
    );
    game.enqueue(0, add("power")).unwrap();
    tick(&mut game, 5);
    game.enqueue(
        0,
        Command::Production {
            queue: 0,
            update: QueueUpdate::Pause,
            item: None,
            quantity: 0,
        },
    )
    .unwrap();
    tick(&mut game, 30);
    assert!(!ready_for_build(&game, 0, 0));
    game.enqueue(
        0,
        Command::Production {
            queue: 0,
            update: QueueUpdate::Resume,
            item: None,
            quantity: 0,
        },
    )
    .unwrap();
    tick(&mut game, 30);
    assert!(ready_for_build(&game, 0, 0));
    for (tile, expected) in [
        (Point::new(2, 4), Err(Rejection::InvalidPlacement)),
        (Point::new(5, 4), Ok(())),
    ] {
        game.enqueue(
            0,
            Command::Place {
                item: "power".into(),
                tile,
            },
        )
        .unwrap();
        game.step().unwrap();
        assert_eq!(game.command_results()[0].result, expected);
    }
    assert_eq!(game.get_player_stats()[0].credits, 950);
    assert_eq!(game.get_player_stats()[0].power.total, 80);
    assert!(
        game.game_api()
            .player(0)
            .unwrap()
            .production()
            .is_available_for_production("barracks")
    );
}

#[test]
fn produced_infantry_clears_the_factory_before_following_orders() {
    for (width, blocked_exit, expected) in [
        (2, false, Point::new(8, 6)),
        (2, true, Point::new(7, 6)),
        (3, false, Point::new(7, 6)),
    ] {
        let (mut scenario, mut options) = sample();
        let barracks = scenario
            .rules
            .iter_mut()
            .find(|rule| rule.name == "barracks")
            .unwrap();
        barracks.width = width;
        barracks.height = 2;
        let trooper = scenario
            .rules
            .iter_mut()
            .find(|rule| rule.name == "trooper")
            .unwrap();
        trooper.speed = 20.48;
        if blocked_exit {
            let tile = scenario
                .map
                .tiles
                .iter_mut()
                .find(|tile| tile.point == Point::new(8, 5))
                .unwrap();
            tile.passable = false;
        }
        options
            .calibration
            .production_ticks
            .insert("trooper".into(), 1);
        options.initial_units = Some(vec![
            start("power", 0, Point::new(3, 5)),
            start("barracks", 0, Point::new(6, 4)),
            start("mcv", 1, Point::new(19, 5)),
        ]);
        let mut game = create_game(scenario, options, [None, None]).unwrap();
        game.enqueue(
            0,
            Command::Production {
                queue: 2,
                update: QueueUpdate::Add,
                item: Some("trooper".into()),
                quantity: 1,
            },
        )
        .unwrap();
        tick(&mut game, 2);
        let unit = game
            .game_api()
            .get_all_units()
            .find(|unit| unit.rules.name == "trooper")
            .unwrap();
        assert_eq!(unit.tile, Point::new(7, 5));
        assert_eq!(unit.position, (7.25, 4.75));
        assert!(!unit.is_idle);
        let id = unit.id;
        order(
            &mut game,
            0,
            id,
            OrderType::Move,
            Some(OrderTarget::Tile(Point::new(expected.x + 4, 10))),
        );
        tick(&mut game, if expected.x == 8 { 21 } else { 15 });
        let unit = game.game_api().get_unit_data(id).unwrap();
        assert_eq!(unit.tile, expected);
        assert_eq!(unit.position, (f64::from(expected.x) + 0.25, 5.75));
        tick(&mut game, 19);
        let unit = game.game_api().get_unit_data(id).unwrap();
        assert_eq!(unit.tile, Point::new(expected.x + 1, expected.y + 1));
        let waypoint = (f64::from(expected.x) + 1.25, 6.75);
        assert_eq!(unit.position, waypoint);
        tick(&mut game, 1);
        assert_eq!(
            game.game_api().get_unit_data(id).unwrap().position,
            waypoint
        );
        tick(&mut game, 1);
        assert_ne!(
            game.game_api().get_unit_data(id).unwrap().position,
            waypoint
        );
    }
}

#[test]
fn losing_a_prerequisite_refunds_paid_jobs_in_other_queues() {
    let (mut scenario, mut options) = sample();
    let mut factory = rule("vehicle_factory", BUILDING);
    factory.factory = 3;
    let mut tank = rule("tank", 7);
    tank.queue = 3;
    tank.prerequisites = vec!["Barracks".into()];
    let mut truck = rule("truck", 7);
    truck.queue = 3;
    let mut scout = rule("scout", 7);
    scout.queue = 3;
    scenario.rules.extend([factory, tank, truck, scout]);
    options.calibration.production_ticks =
        BTreeMap::from([("tank".into(), 20), ("trooper".into(), 20)]);
    options.initial_units = Some(vec![
        start("yard", 0, Point::new(2, 4)),
        start("power", 0, Point::new(5, 4)),
        start("barracks", 0, Point::new(6, 4)),
        start("vehicle_factory", 0, Point::new(7, 4)),
        start("mcv", 1, Point::new(19, 5)),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    let barracks = game
        .game_api()
        .get_all_units()
        .find(|unit| unit.rules.name == "barracks")
        .unwrap()
        .id;
    for (queue, name, quantity) in [
        (2, "trooper", 1),
        (3, "tank", 2),
        (3, "truck", 1),
        (3, "scout", 1),
    ] {
        game.enqueue(
            0,
            Command::Production {
                queue,
                update: QueueUpdate::Add,
                item: Some(name.into()),
                quantity,
            },
        )
        .unwrap();
    }
    tick(&mut game, 2);
    assert_eq!(game.get_player_stats()[0].credits, 990);
    for queue in [2, 3] {
        game.enqueue(
            0,
            Command::Production {
                queue,
                update: QueueUpdate::Pause,
                item: None,
                quantity: 0,
            },
        )
        .unwrap();
    }
    game.enqueue(0, Command::Sell(barracks)).unwrap();
    game.step().unwrap();

    assert!(
        game.command_results()
            .iter()
            .all(|command| command.result.is_ok())
    );
    assert_eq!(game.get_player_stats()[0].credits, 1025);
    let player = game.game_api().player(0).unwrap();
    let production = player.production();
    let infantry = production.get_queue_data(2).unwrap();
    assert_eq!(infantry.status, QueueStatus::Idle);
    assert!(infantry.items.is_empty());
    let vehicles = production.get_queue_data(3).unwrap();
    assert_eq!(vehicles.status, QueueStatus::OnHold);
    assert_eq!(
        vehicles
            .items
            .iter()
            .map(|job| job.rules.name.as_str())
            .collect::<Vec<_>>(),
        ["truck", "scout"],
    );
}

#[test]
fn an_accelerating_miner_builds_speed_from_rest() {
    let (mut scenario, mut options) = sample();
    let miner = scenario
        .rules
        .iter_mut()
        .find(|rule| rule.name == "miner")
        .unwrap();
    miner.speed = 16.0;
    miner.drive = Some(DriveRule {
        acceleration: Some(0.03),
        turn_rate: 7.0,
        terrain_speeds: vec![1.0],
        wheeled: false,
    });
    options.initial_units = Some(vec![
        start("yard", 0, Point::new(2, 4)),
        start("mcv", 1, Point::new(19, 5)),
        start("refinery", 0, Point::new(4, 8)),
        start("miner", 0, Point::new(5, 11)),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    let miner = game
        .game_api()
        .get_all_units()
        .find(|unit| unit.rules.name == "miner")
        .unwrap()
        .id;
    game.step().unwrap();
    assert_eq!(
        game.game_api().get_unit_data(miner).unwrap().position,
        (5.0, 11.0)
    );
    tick(&mut game, 3);
    let position = game.game_api().get_unit_data(miner).unwrap().position;
    assert_eq!(position.0, 5.0);
    assert!((position.1 - (11.0 - (0.48 + 0.96 + 1.0) / 256.0)).abs() < 1e-12);
}

#[test]
fn harvesting_returns_ore_income() {
    let (scenario, mut options) = sample();
    options.initial_units = Some(vec![
        start("yard", 0, Point::new(2, 4)),
        start("mcv", 1, Point::new(19, 5)),
        start("refinery", 0, Point::new(4, 8)),
        start("miner", 0, Point::new(5, 8)),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    tick(&mut game, 120);
    assert!(game.get_player_stats()[0].credits >= 1075);
    assert!(
        game.game_api()
            .map()
            .get_tile_resource_data(Point::new(5, 8))
            .unwrap()
            .ore
            < 10
    );
}

#[test]
fn refinery_releases_its_miner_after_build_up() {
    let (mut scenario, mut options) = sample();
    scenario.general.build_up = 0.06;
    scenario
        .rules
        .iter_mut()
        .find(|rule| rule.name == "refinery")
        .unwrap()
        .height = 2;
    scenario.map.resources.push(ResourceSpec {
        point: Point::new(4, 4),
        ore: 10,
        gems: 0,
    });
    options.initial_units = Some(vec![
        start("yard", 0, Point::new(1, 4)),
        start("mcv", 1, Point::new(19, 5)),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    game.enqueue(
        0,
        Command::Production {
            queue: 0,
            update: QueueUpdate::Add,
            item: Some("refinery".into()),
            quantity: 1,
        },
    )
    .unwrap();
    tick(&mut game, 30);
    assert!(ready_for_build(&game, 0, 0));
    game.enqueue(
        0,
        Command::Place {
            item: "refinery".into(),
            tile: Point::new(5, 4),
        },
    )
    .unwrap();
    game.step().unwrap();
    assert_eq!(game.command_results()[0].result, Ok(()));
    let miners = |game: &GameInstance| {
        game.game_api()
            .get_visible_units(0, Relation::Own)
            .filter(|unit| unit.rules.harvester)
            .count()
    };
    tick(&mut game, 52);
    assert_eq!(miners(&game), 0);
    game.step().unwrap();
    assert_eq!(miners(&game), 1);
    let miner = game
        .game_api()
        .get_visible_units(0, Relation::Own)
        .find(|unit| unit.rules.harvester)
        .unwrap();
    assert_eq!(miner.tile, Point::new(4, 5));
}

#[test]
fn clearing_last_visible_ore_does_not_add_a_bail() {
    let (mut scenario, mut options) = sample();
    scenario.map.resources[0].ore = 2;
    let ore_tile = Point::new(5, 8);
    options.initial_units = Some(vec![
        start("mcv", 1, Point::new(19, 5)),
        start("refinery", 0, Point::new(4, 8)),
        start("miner", 0, ore_tile),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    for (ticks, ore) in [(1, 1), (16, 0)] {
        tick(&mut game, ticks);
        let view = game.game_api();
        assert_eq!(
            view.map().get_tile_resource_data(ore_tile).unwrap().ore,
            ore
        );
        let miner = view
            .get_visible_units(0, Relation::Own)
            .find(|unit| unit.rules.harvester)
            .unwrap();
        assert_eq!((miner.harvest_bails, miner.cargo), (1, 25));
    }
}

#[test]
fn ore_drills_reseed_a_depleted_field_and_restore_mining_income() {
    let (mut scenario, mut options) = sample();
    let depleted = Point::new(5, 8);
    let drill = Point::new(6, 7);
    let first_spawn = Point::new(7, 8);
    scenario.map.resources[0].ore = 2;
    scenario.map.ore_spawners.push(OreSpawnerSpec {
        point: drill,
        interval_ticks: 30,
    });
    options.starting_credits = 0;
    options.initial_units = Some(vec![
        start("mcv", 1, Point::new(19, 5)),
        start("refinery", 0, Point::new(4, 8)),
        start("miner", 0, depleted),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    assert!(!game.game_api().map().is_passable_tile(drill, false));

    tick(&mut game, 29);
    let map = game.game_api().map();
    assert_eq!(map.get_tile_resource_data(depleted).unwrap().ore, 0);
    assert!(map.get_tile_resource_data(first_spawn).is_none());

    game.step().unwrap();
    assert_eq!(
        game.game_api()
            .map()
            .get_tile_resource_data(first_spawn)
            .unwrap()
            .ore,
        4
    );
    tick(&mut game, 240);
    assert!(game.get_player_stats()[0].credits > 25);
}

#[test]
fn ground_miner_drives_to_refinery_and_unloads_after_docking() {
    let (mut scenario, mut options) = sample();
    let ore_tile = Point::new(10, 9);
    scenario.map.resources[0].point = ore_tile;
    scenario.map.resources[0].ore = 2;
    let refinery = scenario
        .rules
        .iter_mut()
        .find(|rule| rule.refinery)
        .unwrap();
    refinery.width = 4;
    refinery.height = 3;
    refinery.queueing_cell = Some(Point::new(4, 1));
    let miner = scenario
        .rules
        .iter_mut()
        .find(|rule| rule.harvester)
        .unwrap();
    miner.teleporter = Some(false);
    miner.storage = 1;
    options.initial_units = Some(vec![
        start("mcv", 1, Point::new(19, 5)),
        start("refinery", 0, Point::new(4, 8)),
        start("miner", 0, ore_tile),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    let mut walked_into_dock = false;
    for _ in 0..400 {
        game.step().unwrap();
        let view = game.game_api();
        let miner = view
            .get_visible_units(0, Relation::Own)
            .find(|unit| unit.rules.harvester)
            .unwrap();
        if miner.position == (7.0, 9.0) && miner.harvest_bails == 1 {
            walked_into_dock = true;
            assert_eq!(game.get_player_stats()[0].credits, 1_000);
        }
        if game.get_player_stats()[0].credits > 1_000 {
            assert!(walked_into_dock);
            assert_eq!(miner.position, (7.0, 9.0));
            assert_eq!(miner.harvest_bails, 0);
            assert_eq!(game.get_player_stats()[0].credits, 1_025);
            return;
        }
    }
    panic!("ground miner did not deliver its cargo");
}

#[test]
fn stance_changes_combat_and_capture_triggers_defeat() {
    let (scenario, mut options) = sample();
    options.initial_units = Some(vec![
        start("yard", 0, Point::new(2, 4)),
        start("yard", 1, Point::new(14, 4)),
        start("trooper", 0, Point::new(8, 5)),
        start("trooper", 1, Point::new(11, 5)),
        start("engineer", 0, Point::new(13, 4)),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    let view = game.game_api();
    let trooper = view
        .get_visible_units(0, Relation::Own)
        .find(|unit| unit.rules.name == "trooper")
        .unwrap()
        .id;
    let enemy = view
        .get_all_units()
        .find(|unit| unit.owner == 1 && unit.rules.name == "trooper")
        .unwrap()
        .id;
    let engineer = view
        .get_visible_units(0, Relation::Own)
        .find(|unit| unit.rules.name == "engineer")
        .unwrap()
        .id;
    let yard = view
        .get_all_units()
        .find(|unit| unit.owner == 1 && unit.rules.yard)
        .unwrap()
        .id;
    order(&mut game, 0, trooper, OrderType::DeploySelected, None);
    tick(&mut game, 13);
    assert!(game.game_api().get_unit_data(trooper).unwrap().deployed);
    assert!(game.game_api().get_unit_data(enemy).is_none());
    order(
        &mut game,
        0,
        engineer,
        OrderType::Capture,
        Some(OrderTarget::Unit(yard)),
    );
    tick(&mut game, 4);
    assert_eq!(game.outcome(0), Some(Outcome::Win));
    assert_eq!(game.game_api().get_unit_data(yard).unwrap().owner, 0);
    assert_eq!(game.step(), Err(Rejection::Finished));
}

#[test]
fn an_empty_neutral_garrison_blocks_ground_until_it_is_destroyed() {
    let (mut scenario, mut options) = sample();
    let tile = Point::new(6, 5);
    let mut farm = rule("farm", BUILDING);
    farm.garrisonable = true;
    farm.primary = scenario
        .rules
        .iter()
        .find(|rule| rule.name == "trooper")
        .unwrap()
        .primary
        .clone();
    scenario.rules.push(farm);
    scenario.map.neutral_units.push(NeutralUnitSpec {
        name: "farm".into(),
        tile,
        hp: 50,
        offset: [0.0, 0.0],
        heading: 0.0,
    });
    options.initial_units = Some(vec![
        start("mcv", 0, Point::new(3, 5)),
        start("mcv", 1, Point::new(19, 5)),
        start("trooper", 0, Point::new(4, 5)),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    let view = game.game_api();
    let farm = view.get_neutral_units().next().unwrap().id;
    let trooper = view
        .get_visible_units(0, Relation::Own)
        .find(|unit| unit.rules.name == "trooper")
        .unwrap()
        .id;
    assert!(
        view.get_visible_units(0, Relation::Hostile)
            .any(|unit| unit.id == farm)
    );
    assert!(
        !view
            .get_visible_units(0, Relation::Enemy)
            .any(|unit| unit.id == farm)
    );
    assert!(!view.map().is_passable_tile(tile, false));
    tick(&mut game, 16);
    assert_eq!(
        game.game_api().get_unit_data(trooper).unwrap().hit_points,
        50
    );
    assert_eq!(game.game_api().get_unit_data(farm).unwrap().hit_points, 50);
    order(
        &mut game,
        0,
        trooper,
        OrderType::Attack,
        Some(OrderTarget::Unit(farm)),
    );
    tick(&mut game, 30);
    let view = game.game_api();
    assert!(view.get_unit_data(farm).is_none());
    assert!(view.map().is_passable_tile(tile, false));
}

#[test]
fn resignation_clears_units_before_periodic_defeat_check() {
    let (scenario, options) = sample();
    let mut game = create_game(scenario, options, [None, None]).unwrap();
    tick(&mut game, 60);
    game.enqueue(0, Command::Resign).unwrap();
    game.step().unwrap();
    assert_eq!(
        game.game_api().get_visible_units(0, Relation::Own).count(),
        0
    );
    assert!(!game.is_finished());
    tick(&mut game, 3);
    assert_eq!(game.get_current_tick(), 64);
    assert_eq!(game.outcome(0), Some(Outcome::Loss));
}

#[test]
fn independent_runs_finish_at_the_same_tick_and_validate_buffers() {
    let run = || {
        let (scenario, mut options) = sample();
        options.tick_limit = 52;
        let mut game = create_game(scenario, options, [None, None]).unwrap();
        let enemy = game
            .game_api()
            .get_visible_units(1, Relation::Own)
            .next()
            .unwrap()
            .id;
        assert_eq!(
            game.enqueue(2, Command::Resign),
            Err(Rejection::InvalidPlayer)
        );
        order(&mut game, 0, enemy, OrderType::DeploySelected, None);
        game.step().unwrap();
        assert_eq!(
            game.command_results()[0].result,
            Err(Rejection::WrongOwner(enemy))
        );
        while !game.is_finished() {
            game.step().unwrap();
        }
        (
            game.get_current_tick(),
            game.outcome(0),
            game.game_api()
                .get_all_units()
                .map(|unit| (unit.id, unit.tile))
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(run(), run());
    assert_eq!(run().1, Some(Outcome::Timeout));
}

fn fixture_weapon(scenario: &Scenario) -> WeaponRule {
    let mut weapon = scenario
        .rules
        .iter()
        .find(|rule| rule.name == "trooper")
        .unwrap()
        .primary
        .clone()
        .unwrap();
    weapon.cooldown = 50;
    weapon.range = 10.0;
    weapon
}

fn advanced_match(
    scenario: Scenario,
    mut options: OfflineOptions,
    mut units: Vec<StartingUnit>,
) -> GameInstance {
    units.push(start("mcv", 0, Point::new(2, 2)));
    units.push(start("mcv", 1, Point::new(19, 10)));
    options.initial_units = Some(units);
    create_game(scenario, options, [None, None]).unwrap()
}

fn unit_named<'a>(game: &'a GameInstance, name: &str) -> UnitData<'a> {
    game.game_api()
        .get_all_units()
        .find(|unit| unit.key.name == name)
        .expect("named test unit")
}

fn attack(game: &mut GameInstance, shooter: &str, target: &str) {
    let unit = unit_named(game, shooter);
    let (owner, id) = (unit.owner, unit.id);
    let target = unit_named(game, target).id;
    order(
        game,
        owner,
        id,
        OrderType::Attack,
        Some(OrderTarget::Unit(target)),
    );
}

fn balloon(speed: f64, climb: f64, height: f64, hover_attack: bool) -> JumpjetRule {
    JumpjetRule {
        speed,
        climb,
        height,
        hover_attack,
        turn_rate: 12.0,
        crash_speed: 24.0,
        balloon_hover: true,
    }
}

#[test]
fn homing_missiles_apply_each_burst_shot_on_arrival() {
    let (mut scenario, options) = sample();
    for tile in &mut scenario.map.tiles {
        tile.elevation = 4;
    }
    let mut launcher = rule("missile carrier", VEHICLE);
    launcher.can_passively_attack = Some(false);
    let mut weapon = fixture_weapon(&scenario);
    weapon.burst = 2;
    weapon.burst_delays = vec![Some(4)];
    weapon.splash = 0.5;
    weapon.homing = Some(HomingRule {
        speed: 128.0,
        acceleration: 32.0,
        turn_rate: 45.0,
        ini_rot: 1.0,
        course_lock_ticks: 0,
        level: false,
        walls: false,
        muzzle: Muzzle::default(),
        turret_offset: 0.0,
    });
    launcher.primary = Some(weapon);
    scenario.rules.extend([launcher, rule("target", VEHICLE)]);

    let mut game = advanced_match(
        scenario,
        options,
        vec![
            start("missile carrier", 0, Point::new(7, 6)),
            start("target", 1, Point::new(11, 6)),
        ],
    );
    attack(&mut game, "missile carrier", "target");
    let mut hit_ticks = Vec::new();
    let mut previous_hp = unit_named(&game, "target").hit_points;
    for tick in 1..=25 {
        game.step().unwrap();
        let hp = unit_named(&game, "target").hit_points;
        if hp != previous_hp {
            assert_eq!(previous_hp - hp, 10);
            hit_ticks.push(tick);
            previous_hp = hp;
        }
    }
    assert_eq!(hit_ticks.len(), 2);
    assert!(hit_ticks[0] > 8);
    assert_eq!(hit_ticks[1] - hit_ticks[0], 4);
}

#[test]
fn a_launcher_spawns_a_separate_rocket_and_reloads_after_takeoff() {
    let (mut scenario, options) = sample();
    let mut launcher = rule("launcher", VEHICLE);
    launcher.can_passively_attack = Some(false);
    let mut weapon = fixture_weapon(&scenario);
    weapon.damage = 1;
    weapon.min_range = 3.0;
    launcher.primary = Some(weapon.clone());
    let mut blast = BlastRule::from(&weapon);
    blast.damage = 20.0;
    launcher.rocket_launcher = Some(RocketLauncherRule {
        aircraft: "rocket".into(),
        launch_ticks: 3,
        reload_ticks: 55,
        muzzle: Muzzle::default(),
        pitch: 45.0,
        acceleration: 20.0,
        cruise_height: 280.0,
        body_length: 0.0,
        regular: blast.clone(),
        elite: blast,
    });
    let mut rocket = rule("rocket", 1);
    rocket.air = true;
    rocket.speed = 98.0;
    rocket.missile_spawn = true;
    let mut interceptor = rule("interceptor", INFANTRY);
    interceptor.can_passively_attack = Some(false);
    weapon.anti_air = true;
    weapon.anti_ground = false;
    weapon.damage = 60;
    interceptor.primary = Some(weapon);
    scenario
        .rules
        .extend([launcher, rocket, interceptor, rule("target", BUILDING)]);
    let mut game = advanced_match(
        scenario,
        options,
        vec![
            start("launcher", 0, Point::new(4, 5)),
            start("target", 1, Point::new(9, 5)),
            start("interceptor", 1, Point::new(4, 9)),
        ],
    );
    tick(&mut game, 3);
    assert!(
        !game
            .game_api()
            .get_all_units()
            .any(|unit| unit.key.name == "rocket")
    );
    attack(&mut game, "launcher", "target");
    tick(&mut game, 1);
    assert!(!unit_named(&game, "rocket").airborne);
    assert_eq!(unit_named(&game, "target").hit_points, 50);
    tick(&mut game, 3);
    assert!(unit_named(&game, "rocket").airborne);
    assert_eq!(unit_named(&game, "target").hit_points, 50);
    tick(&mut game, 45);
    assert!(
        !game
            .game_api()
            .get_all_units()
            .any(|unit| unit.key.name == "rocket")
    );
    assert_eq!(unit_named(&game, "target").hit_points, 30);
    tick(&mut game, 13);
    assert_eq!(unit_named(&game, "rocket").key.ordinal, 2);
    for _ in 0..20 {
        if unit_named(&game, "rocket").altitude > 160.0 {
            break;
        }
        tick(&mut game, 1);
    }
    attack(&mut game, "interceptor", "rocket");
    tick(&mut game, 1);
    assert!(
        !game
            .game_api()
            .get_all_units()
            .any(|unit| unit.key.name == "rocket")
    );
    assert_eq!(unit_named(&game, "target").hit_points, 30);
}

#[test]
fn prism_fragments_damage_enemy_units_near_the_primary_impact() {
    let (mut scenario, options) = sample();
    let mut tank = rule("prism", VEHICLE);
    let mut weapon = fixture_weapon(&scenario);
    let mut fragment = weapon.clone();
    fragment.damage = 5;
    fragment.range = 2.0;
    weapon.shrapnel = Some(ShrapnelRule {
        count: 2,
        weapon: Box::new(fragment),
    });
    tank.primary = Some(weapon);
    scenario.rules.extend([
        tank,
        rule("target", VEHICLE),
        rule("secondary", VEHICLE),
        rule("distant", VEHICLE),
    ]);
    let mut game = advanced_match(
        scenario,
        options,
        vec![
            start("prism", 0, Point::new(4, 5)),
            start("target", 1, Point::new(9, 5)),
            start("secondary", 1, Point::new(10, 5)),
            start("distant", 1, Point::new(14, 5)),
        ],
    );
    attack(&mut game, "prism", "target");
    tick(&mut game, 1);
    assert_eq!(unit_named(&game, "target").hit_points, 40);
    assert_eq!(unit_named(&game, "secondary").hit_points, 45);
    assert_eq!(unit_named(&game, "distant").hit_points, 50);
}

#[test]
fn produced_rocketeers_take_off_from_inside_the_barracks() {
    let (mut scenario, mut options) = sample();
    let barracks = scenario
        .rules
        .iter_mut()
        .find(|rule| rule.name == "barracks")
        .unwrap();
    barracks.width = 3;
    barracks.height = 2;
    barracks.gdi_barracks = true;
    let mut rocketeer = rule("rocketeer", INFANTRY);
    rocketeer.speed = 0.0;
    rocketeer.air = true;
    rocketeer.jumpjet = Some(balloon(30.0, 20.0, 500.0, true));
    scenario.rules.push(rocketeer);
    options
        .calibration
        .production_ticks
        .insert("rocketeer".into(), 1);
    options.initial_units = Some(vec![
        start("power", 0, Point::new(3, 5)),
        start("barracks", 0, Point::new(6, 4)),
        start("mcv", 1, Point::new(19, 5)),
    ]);
    let mut game = create_game(scenario, options, [None, None]).unwrap();

    game.enqueue(
        0,
        Command::Production {
            queue: 2,
            update: QueueUpdate::Add,
            item: Some("rocketeer".into()),
            quantity: 1,
        },
    )
    .unwrap();
    tick(&mut game, 2);
    let unit = unit_named(&game, "rocketeer");
    assert_eq!(unit.tile, Point::new(7, 5));
    assert_eq!(unit.position, (7.25, 4.75));
    assert!(!unit.airborne);

    tick(&mut game, 1);
    assert!(unit_named(&game, "rocketeer").airborne);
    assert_eq!(unit_named(&game, "rocketeer").altitude, 20.0);
}

#[test]
fn rocketeers_climb_into_the_air_and_fire_at_airborne_targets() {
    let (mut scenario, options) = sample();
    let mut rocketeer = rule("rocketeer", INFANTRY);
    rocketeer.air = true;
    rocketeer.jumpjet = Some(balloon(30.0, 100.0, 500.0, true));
    let mut weapon = fixture_weapon(&scenario);
    weapon.anti_air = true;
    rocketeer.primary = Some(weapon);
    let mut airship = rule("airship", VEHICLE);
    airship.air = true;
    airship.jumpjet = Some(balloon(5.0, 100.0, 750.0, false));
    scenario.rules.extend([rocketeer, airship]);
    let mut game = advanced_match(
        scenario,
        options,
        vec![
            start("rocketeer", 0, Point::new(4, 5)),
            start("airship", 1, Point::new(9, 5)),
        ],
    );
    let id = unit_named(&game, "airship").id;
    order(
        &mut game,
        1,
        id,
        OrderType::Move,
        Some(OrderTarget::Tile(Point::new(10, 5))),
    );
    attack(&mut game, "rocketeer", "airship");
    tick(&mut game, 4);
    assert!(unit_named(&game, "rocketeer").airborne);
    assert_eq!(unit_named(&game, "airship").hit_points, 50);
    tick(&mut game, 3);
    assert_eq!(unit_named(&game, "rocketeer").altitude, 500.0);
    assert_eq!(unit_named(&game, "airship").hit_points, 40);
}

#[test]
fn cannon_damage_lands_after_the_shell_reaches_the_target() {
    let (mut scenario, options) = sample();
    let mut tank = rule("tank", VEHICLE);
    tank.can_passively_attack = Some(false);
    let mut weapon = fixture_weapon(&scenario);
    weapon.splash = 0.3;
    weapon.ballistic = Some(BallisticRule {
        gravity: 6.0,
        walls: true,
        cliffs: true,
        scatter: None,
        flak_scatter: None,
        muzzle: Muzzle::default(),
        turret_offset: 0.0,
    });
    tank.primary = Some(weapon);
    scenario.rules.extend([tank, rule("target", VEHICLE)]);
    let mut game = advanced_match(
        scenario,
        options,
        vec![
            start("tank", 0, Point::new(4, 5)),
            start("target", 1, Point::new(8, 5)),
        ],
    );
    attack(&mut game, "tank", "target");
    tick(&mut game, 1);
    assert!(unit_named(&game, "tank").just_fired);
    tick(&mut game, 9);
    assert_eq!(unit_named(&game, "target").hit_points, 50);
    tick(&mut game, 1);
    assert_eq!(unit_named(&game, "target").hit_points, 40);
}

#[test]
fn cannon_shell_passes_above_units_on_lower_terrain() {
    let (mut scenario, options) = sample();
    for tile in &mut scenario.map.tiles {
        if tile.point.x <= 4 || tile.point.x >= 8 {
            tile.elevation = 4;
        }
    }
    let mut tank = rule("tank", VEHICLE);
    tank.can_passively_attack = Some(false);
    let mut weapon = fixture_weapon(&scenario);
    weapon.splash = 0.3;
    weapon.ballistic = Some(BallisticRule {
        gravity: 6.0,
        walls: true,
        cliffs: true,
        scatter: None,
        flak_scatter: None,
        muzzle: Muzzle::default(),
        turret_offset: 0.0,
    });
    tank.primary = Some(weapon);
    scenario
        .rules
        .extend([tank, rule("obstacle", INFANTRY), rule("target", VEHICLE)]);
    let mut game = advanced_match(
        scenario,
        options,
        vec![
            start("tank", 0, Point::new(4, 5)),
            start("obstacle", 1, Point::new(6, 5)),
            start("target", 1, Point::new(8, 5)),
        ],
    );
    attack(&mut game, "tank", "target");
    tick(&mut game, 11);
    assert_eq!(unit_named(&game, "obstacle").hit_points, 50);
    assert_eq!(unit_named(&game, "target").hit_points, 40);
}

#[test]
fn a_bomb_falls_before_damaging_its_ground_impact_area() {
    let (mut scenario, options) = sample();
    let mut airship = rule("airship", VEHICLE);
    airship.air = true;
    airship.jumpjet = Some(balloon(10.0, 150.0, 750.0, false));
    let mut weapon = fixture_weapon(&scenario);
    weapon.splash = 1.5;
    weapon.splash_edge = 0.5;
    weapon.falling_bomb = Some(FallingBombRule {
        speed: 40.0,
        acceleration: 3.0,
        muzzle: Muzzle::default(),
    });
    airship.primary = Some(weapon);
    scenario.rules.extend([airship, rule("target", BUILDING)]);
    let mut game = advanced_match(
        scenario,
        options,
        vec![
            start("airship", 0, Point::new(4, 5)),
            start("target", 1, Point::new(4, 5)),
        ],
    );
    attack(&mut game, "airship", "target");
    for _ in 0..10 {
        tick(&mut game, 1);
        if unit_named(&game, "airship").just_fired {
            break;
        }
    }
    assert!(unit_named(&game, "airship").just_fired);
    assert_eq!(unit_named(&game, "target").hit_points, 50);
    tick(&mut game, 1);
    assert_eq!(unit_named(&game, "target").hit_points, 40);
}

#[test]
fn anti_air_sends_an_airship_into_a_crash_before_its_ground_blast() {
    let (mut scenario, options) = sample();
    let mut airship = rule("airship", VEHICLE);
    airship.air = true;
    airship.jumpjet = Some(balloon(6.0, 120.0, 500.0, false));
    let mut bomb = fixture_weapon(&scenario);
    bomb.splash = 2.0;
    bomb.splash_edge = 1.0;
    bomb.falling_bomb = Some(FallingBombRule {
        speed: 40.0,
        acceleration: 3.0,
        muzzle: Muzzle::default(),
    });
    airship.primary = Some(bomb);
    let mut flak = rule("flak", INFANTRY);
    flak.can_passively_attack = Some(false);
    let mut weapon = fixture_weapon(&scenario);
    weapon.anti_ground = false;
    weapon.anti_air = true;
    weapon.damage = 60;
    flak.primary = Some(weapon);
    scenario
        .rules
        .extend([airship, flak, rule("target", BUILDING)]);
    let mut game = advanced_match(
        scenario,
        options,
        vec![
            start("airship", 0, Point::new(4, 5)),
            start("flak", 1, Point::new(8, 5)),
            start("target", 1, Point::new(4, 5)),
        ],
    );
    let id = unit_named(&game, "airship").id;
    order(
        &mut game,
        0,
        id,
        OrderType::Move,
        Some(OrderTarget::Tile(Point::new(5, 5))),
    );
    tick(&mut game, 4);
    attack(&mut game, "flak", "airship");
    tick(&mut game, 1);
    assert!(unit_named(&game, "airship").is_crashing);
    assert_eq!(unit_named(&game, "target").hit_points, 50);
    tick(&mut game, 30);
    assert!(game.game_api().get_unit_data(id).is_none());
    assert_eq!(unit_named(&game, "target").hit_points, 40);
}
