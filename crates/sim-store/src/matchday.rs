use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, params};
use sim_core::{
    Appearance, Club, EventId, Joined, Lineup, MatchCheckpoint, MatchdayState, PersonId, PlayedFixture,
    Player, Position, Shot, SimInstant, SubmittedLineup, TeamId,
    v2::{Plan, Takers, career::MatchEngine},
};

use crate::StoreError;

pub(crate) fn write_pack(conn: &Connection, state: &MatchdayState) -> Result<(), StoreError> {
    for club in state.clubs.values() {
        conn.execute(
            "INSERT INTO club(id, name, short_name, code) VALUES (?1, ?2, ?3, ?4)",
            params![club.id.0, club.name, club.short_name, club.code],
        )?;
    }
    conn.execute("INSERT INTO managed_club VALUES (1, ?1)", [state.managed.0])?;
    if let Some(source) = &state.league_source {
        conn.execute(
            "INSERT INTO league_source VALUES (1, ?1)",
            [serde_json::to_string(source)?],
        )?;
    }
    for (&edition, &engine) in &state.engines {
        write_engine(conn, edition, Some(engine))?;
    }
    write_plan(conn, state)?;
    for player in state.players.values().filter(|p| p.joined.is_none()) {
        let position = position_code(player.position);
        conn.execute(
            "INSERT INTO player(id, team_id, name, position, ability, estimate, estimated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                player.id.0,
                player.origin().0,
                player.name,
                position,
                player.ability,
                player.estimate,
                player.estimated_at.seconds()
            ],
        )?;
        if let Some(seeded) = &player.seeded {
            conn.execute(
                "INSERT INTO player_attr(player_id, record) VALUES (?1, ?2)",
                params![player.id.0, serde_json::to_string(seeded)?],
            )?;
        }
    }
    write_joiners(conn, state, crate::SCHEMA_VERSION)?;
    write_moves(conn, state, crate::SCHEMA_VERSION)?;
    write_contracts(conn, state, crate::SCHEMA_VERSION)?;
    Ok(())
}

/// Add the players who joined the career since the last commit (schema 11's
/// `player.joined_at`), as they were when they joined, at their first club.
pub(crate) fn write_joiners(conn: &Connection, state: &MatchdayState, schema: i32) -> Result<(), StoreError> {
    let joiners: Vec<&Player> = state.players.values().filter(|p| p.joined.is_some()).collect();
    if schema < 11 {
        return if joiners.is_empty() { Ok(()) } else { Err(StoreError::MigrationRequired) };
    }
    // Nobody is ever taken out, so with as many stored as have joined there is nothing to add.
    let stored: i64 =
        conn.query_row("SELECT COUNT(*) FROM player WHERE joined_at IS NOT NULL", [], |row| row.get(0))?;
    if stored == joiners.len() as i64 {
        return Ok(());
    }
    let mut insert = conn.prepare_cached(
        "INSERT INTO player(id, team_id, name, position, ability, estimate, estimated_at, joined_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) ON CONFLICT(id) DO NOTHING",
    )?;
    for player in joiners {
        let joined = player.joined.expect("filtered");
        insert.execute(params![
            player.id.0,
            player.origin().0,
            player.name,
            position_code(player.position),
            joined.ability,
            joined.estimate,
            joined.at.seconds(),
            joined.at.seconds(),
        ])?;
    }
    Ok(())
}

fn position_code(position: Position) -> &'static str {
    match position {
        Position::Goalkeeper => "GK",
        Position::Defender => "DEF",
        Position::Midfielder => "MID",
        Position::Forward => "FWD",
    }
}

/// Append the contracts signed since the last commit (schema 11's `contract`).
pub(crate) fn write_contracts(conn: &Connection, state: &MatchdayState, schema: i32) -> Result<(), StoreError> {
    if schema < 11 {
        return if state.contracts.is_empty() { Ok(()) } else { Err(StoreError::MigrationRequired) };
    }
    let stored: i64 = conn.query_row("SELECT COUNT(*) FROM contract", [], |row| row.get(0))?;
    for (seq, c) in state.contracts.iter().enumerate().skip(stored as usize) {
        conn.execute(
            "INSERT INTO contract(seq, player_id, team_id, signed_at, expires_at, weekly) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![seq as i64, c.person.0, c.team.0, c.signed.seconds(), c.expires.seconds(), c.weekly],
        )?;
    }
    Ok(())
}

/// Append the moves made since the last commit (schema 10's `player_move`). Moves are
/// only ever added, in time order, so the stored rows are a prefix of the career's.
pub(crate) fn write_moves(conn: &Connection, state: &MatchdayState, schema: i32) -> Result<(), StoreError> {
    if schema < 10 {
        return if state.moves.is_empty() { Ok(()) } else { Err(StoreError::MigrationRequired) };
    }
    let stored: i64 = conn.query_row("SELECT COUNT(*) FROM player_move", [], |row| row.get(0))?;
    let team = |team: TeamId| (team != TeamId::NONE).then_some(team.0);
    for (seq, step) in state.moves.iter().enumerate().skip(stored as usize) {
        conn.execute(
            "INSERT INTO player_move(seq, player_id, at, from_team, to_team) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![seq as i64, step.person.0, step.at.seconds(), team(step.from), team(step.to)],
        )?;
    }
    Ok(())
}

pub(crate) fn write_engine(
    conn: &Connection,
    edition: u16,
    engine: Option<MatchEngine>,
) -> Result<(), StoreError> {
    let engine = match engine {
        None => return Ok(()),
        Some(MatchEngine::V1) => "v1",
        Some(MatchEngine::V2) => "v2",
    };
    conn.execute(
        "INSERT INTO season_engine(edition, engine) VALUES (?1, ?2)",
        params![edition, engine],
    )?;
    Ok(())
}

/// The managed plan's row: the plan with the set-piece takers in it, or the takers alone
/// while the plan is picked to fit each XI.
/// The managed club's settings: its plan, set-piece takers and (with the training rule)
/// its workloads, the manager's conversations, his contract offers, his business at the
/// transfer market, his job applications, his appeals, his scouting, the staff he took
/// on, his word on the academy's boys and the sponsors he took, which ride in the same row
/// under `workloads`, `talks`, `conferences`, `negotiations`, `market`, `jobs`, `appeals`, `scouting`,
/// `staff`, `youth` and `sponsors`;
/// so do the farewells of the players of every club, under `farewells`.
pub(crate) fn write_plan(conn: &Connection, state: &MatchdayState) -> Result<(), StoreError> {
    let (plan, takers) = (state.plan.as_ref(), &state.takers);
    let mut value = match plan {
        Some(plan) => serde_json::to_value(Plan { takers: *takers, ..*plan })?,
        None if !takers.is_empty() || !state.workloads.is_empty() || !state.talks.is_empty() || !state.press.is_empty()
            || !state.negotiations.is_empty() || !state.jobs.is_empty() || !state.market.is_empty()
            || !state.appeals.is_empty() || !state.scouting.is_empty() || !state.staff.is_empty()
            || !state.youth.is_empty() || !state.sponsors.is_empty() || !state.farewells.is_empty() =>
        {
            serde_json::json!({ "takers": takers })
        }
        None => {
            conn.execute("DELETE FROM managed_plan", [])?;
            return Ok(());
        }
    };
    if !state.workloads.is_empty() {
        value["workloads"] = serde_json::to_value(&state.workloads)?;
    }
    if !state.talks.is_empty() {
        value["talks"] = serde_json::to_value(&state.talks)?;
    }
    if !state.press.is_empty() {
        value["conferences"] = serde_json::to_value(&state.press)?;
    }
    if !state.negotiations.is_empty() {
        value["negotiations"] = serde_json::to_value(&state.negotiations)?;
    }
    if !state.market.is_empty() {
        value["market"] = serde_json::to_value(&state.market)?;
    }
    if !state.jobs.is_empty() {
        value["jobs"] = serde_json::to_value(&state.jobs)?;
    }
    if !state.scouting.is_empty() {
        value["scouting"] = serde_json::to_value(&state.scouting)?;
    }
    if !state.staff.is_empty() {
        value["staff"] = serde_json::to_value(&state.staff)?;
    }
    if !state.youth.is_empty() {
        value["youth"] = serde_json::to_value(&state.youth)?;
    }
    if !state.sponsors.is_empty() {
        value["sponsors"] = serde_json::to_value(&state.sponsors)?;
    }
    if !state.farewells.is_empty() {
        value["farewells"] = serde_json::to_value(&state.farewells)?;
    }
    if !state.appeals.is_empty() {
        value["appeals"] = serde_json::to_value(&state.appeals)?;
    }
    let json = value.to_string();
    conn.execute(
        "INSERT INTO managed_plan VALUES (1, ?1)
         ON CONFLICT(id) DO UPDATE SET plan = excluded.plan",
        [json],
    )?;
    Ok(())
}

pub(crate) fn write_sheet(
    conn: &Connection,
    fixture: EventId,
    at: SimInstant,
    lineup: &Lineup,
) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO team_sheet(event_id, submitted_at, lineup) VALUES (?1, ?2, ?3)
         ON CONFLICT(event_id) DO UPDATE SET submitted_at = excluded.submitted_at, lineup = excluded.lineup",
        params![fixture.0, at.seconds(), serde_json::to_string(lineup)?],
    )?;
    Ok(())
}

/// The players a match in Europe names from a club abroad, for the rows that refer to them.
/// They are never read back: the world makes them up again (`sim_core::guests`).
fn write_guests(conn: &Connection, state: &MatchdayState, played: &PlayedFixture) -> Result<(), StoreError> {
    for id in played.appearances.iter().map(|a| a.person).filter(|person| person.is_guest()) {
        let missing = || StoreError::InvalidSave(format!("guest player {} is unknown", id.0));
        let player = state.person(id).ok_or_else(missing)?;
        let club = state.side(player.team).ok_or_else(missing)?;
        conn.execute(
            "INSERT INTO club(id, name, short_name, code) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(id) DO NOTHING",
            // Codes are unique in the table and a guest's is not.
            params![club.id.0, club.name, club.short_name, format!("{}-{}", club.code, club.id.0)],
        )?;
        conn.execute(
            "INSERT INTO player(id, team_id, name, position, ability, estimate, estimated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(id) DO NOTHING",
            params![
                id.0, player.team.0, player.name, position_code(player.position), player.ability, player.estimate,
                player.estimated_at.seconds(),
            ],
        )?;
    }
    Ok(())
}

pub(crate) fn write_match(
    conn: &Connection,
    id: EventId,
    state: &MatchdayState,
) -> Result<(), StoreError> {
    let played = &state.played[&id];
    write_guests(conn, state, played)?;
    conn.execute("INSERT INTO played_match(event_id) VALUES (?1)", [id.0])?;
    if !played.substitutions.is_empty() {
        conn.execute(
            "INSERT INTO match_substitutions VALUES (?1, ?2)",
            params![id.0, serde_json::to_string(&played.substitutions)?],
        )?;
    }
    if !played.injuries.is_empty() {
        conn.execute(
            "INSERT INTO match_injuries VALUES (?1, ?2)",
            params![id.0, serde_json::to_string(&played.injuries)?],
        )?;
    }
    if let Some(plans) = &played.v2 {
        conn.execute(
            "INSERT INTO match_plans VALUES (?1, ?2)",
            params![id.0, serde_json::to_string(plans)?],
        )?;
    }
    let mut appearances = conn.prepare_cached(
        "INSERT INTO match_appearance(event_id, ordinal, person_id, team_id, minutes) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for (ordinal, appearance) in played.appearances.iter().enumerate() {
        appearances.execute(params![
            id.0,
            ordinal,
            appearance.person.0,
            appearance.team.0,
            appearance.minutes
        ])?;
    }
    let mut shots = conn.prepare_cached(
        "INSERT INTO match_shot(event_id, ordinal, second, team_id, shooter, goal, xg_milli, on_target)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for (ordinal, shot) in played.shots.iter().enumerate() {
        shots.execute(params![
            id.0,
            ordinal,
            shot.second,
            shot.team.0,
            shot.shooter.0,
            shot.goal,
            shot.xg_milli,
            shot.on_target
        ])?;
    }
    Ok(())
}

pub(crate) fn write_checkpoint(
    conn: &Connection,
    checkpoint: Option<&MatchCheckpoint>,
) -> Result<(), StoreError> {
    if let Some(checkpoint) = checkpoint {
        conn.execute("INSERT INTO match_checkpoint VALUES (1, ?1) ON CONFLICT(id) DO UPDATE SET checkpoint = excluded.checkpoint", [serde_json::to_string(checkpoint)?])?;
    } else {
        conn.execute("DELETE FROM match_checkpoint WHERE id = 1", [])?;
    }
    Ok(())
}

pub(crate) fn read_pack(
    conn: &Connection,
    schema: i32,
) -> Result<Option<MatchdayState>, StoreError> {
    let managed: Option<u64> = conn
        .query_row("SELECT club_id FROM managed_club WHERE id = 1", [], |row| {
            row.get(0)
        })
        .optional()?;
    let Some(managed) = managed else {
        if conn.prepare("SELECT 1 FROM club LIMIT 1")?.exists([])? {
            return Err(StoreError::InvalidSave(
                "clubs exist without a managed club".into(),
            ));
        }
        return Ok(None);
    };
    let mut statement = conn.prepare("SELECT id, name, short_name, code FROM club")?;
    let clubs = statement
        .query_map([], |row| {
            let id = TeamId(row.get(0)?);
            Ok((
                id,
                Club {
                    id,
                    name: row.get(1)?,
                    short_name: row.get(2)?,
                    code: row.get(3)?,
                },
            ))
        })?
        .filter(|row| row.as_ref().map_or(true, |(id, _): &(TeamId, Club)| !id.is_guest()))
        .collect::<rusqlite::Result<_>>()?;
    let mut statement = conn.prepare(if schema >= 11 {
        "SELECT id, team_id, name, position, ability, estimate, estimated_at, joined_at FROM player"
    } else {
        "SELECT id, team_id, name, position, ability, estimate, estimated_at, NULL FROM player"
    })?;
    let mut rows = statement.query([])?;
    let mut players = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let id = PersonId(row.get(0)?);
        if id.is_guest() {
            continue;
        }
        let code: String = row.get(3)?;
        let position = match code.as_str() {
            "GK" => Position::Goalkeeper,
            "DEF" => Position::Defender,
            "MID" => Position::Midfielder,
            "FWD" => Position::Forward,
            _ => {
                return Err(StoreError::InvalidSave(format!(
                    "unknown player position {code}"
                )));
            }
        };
        players.insert(
            id,
            Player {
                id,
                team: TeamId(row.get(1)?),
                name: row.get(2)?,
                position,
                ability: row.get(4)?,
                estimate: row.get(5)?,
                estimated_at: SimInstant::from_seconds(row.get(6)?),
                seeded: None,
                origin: None,
                joined: row.get::<_, Option<i64>>(7)?.map(|at| -> rusqlite::Result<Joined> {
                    Ok(Joined { at: SimInstant::from_seconds(at), ability: row.get(4)?, estimate: row.get(5)? })
                }).transpose()?,
            },
        );
    }
    if schema >= 9 {
        let mut statement = conn.prepare("SELECT player_id, record FROM player_attr")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let id = PersonId(row.get(0)?);
            let record: String = row.get(1)?;
            let player = players.get_mut(&id).ok_or_else(|| {
                StoreError::InvalidSave(format!("attributes for unknown player {}", id.0))
            })?;
            player.seeded = Some(Box::new(serde_json::from_str(&record)?));
        }
    }
    let mut statement = conn.prepare("SELECT event_id, submitted_at, lineup FROM team_sheet")?;
    let mut rows = statement.query([])?;
    let mut lineups = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let lineup: String = row.get(2)?;
        lineups.insert(
            EventId(row.get(0)?),
            SubmittedLineup {
                at: SimInstant::from_seconds(row.get(1)?),
                lineup: serde_json::from_str(&lineup)?,
            },
        );
    }
    let league_source = if schema >= 4 {
        let json: Option<String> = conn
            .query_row("SELECT source FROM league_source WHERE id = 1", [], |row| {
                row.get(0)
            })
            .optional()?;
        json.as_deref().map(serde_json::from_str).transpose()?
    } else {
        None
    };
    let paused = if schema >= 5 {
        let source: Option<String> = conn
            .query_row(
                "SELECT checkpoint FROM match_checkpoint WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        source.as_deref().map(serde_json::from_str).transpose()?
    } else {
        None
    };
    let mut engines = BTreeMap::new();
    let mut plan = None;
    let mut takers = Takers::default();
    let mut workloads = Vec::new();
    let mut talks = Vec::new();
    let mut press = Vec::new();
    let mut negotiations = sim_core::contract::Negotiations::default();
    let mut market = sim_core::market::Dealings::default();
    let mut jobs = sim_core::jobs::Jobs::default();
    let mut appeals = Vec::new();
    let mut scouting = sim_core::scouting::Desk::default();
    let mut staff = Vec::new();
    let mut youth = Vec::new();
    let mut sponsors = Vec::new();
    let mut farewells = Vec::new();
    if schema >= 8 {
        let mut statement = conn.prepare("SELECT edition, engine FROM season_engine")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let engine: String = row.get(1)?;
            let engine = match engine.as_str() {
                "v1" => MatchEngine::V1,
                "v2" => MatchEngine::V2,
                _ => return Err(StoreError::InvalidSave(format!("unknown engine {engine}"))),
            };
            engines.insert(row.get(0)?, engine);
        }
        let json: Option<String> = conn
            .query_row("SELECT plan FROM managed_plan WHERE id = 1", [], |row| row.get(0))
            .optional()?;
        if let Some(json) = json {
            let mut value: serde_json::Value = serde_json::from_str(&json)?;
            if let Some(stored) = value.as_object_mut().and_then(|o| o.remove("workloads")) {
                workloads = serde_json::from_value(stored)?;
            }
            if let Some(stored) = value.as_object_mut().and_then(|o| o.remove("talks")) {
                talks = serde_json::from_value(stored)?;
            }
            if let Some(stored) = value.as_object_mut().and_then(|o| o.remove("conferences")) {
                press = serde_json::from_value(stored)?;
            }
            if let Some(stored) = value.as_object_mut().and_then(|o| o.remove("negotiations")) {
                negotiations = serde_json::from_value(stored)?;
            }
            if let Some(stored) = value.as_object_mut().and_then(|o| o.remove("market")) {
                market = serde_json::from_value(stored)?;
            }
            if let Some(stored) = value.as_object_mut().and_then(|o| o.remove("jobs")) {
                jobs = serde_json::from_value(stored)?;
            }
            if let Some(stored) = value.as_object_mut().and_then(|o| o.remove("scouting")) {
                scouting = serde_json::from_value(stored)?;
            }
            if let Some(stored) = value.as_object_mut().and_then(|o| o.remove("staff")) {
                staff = serde_json::from_value(stored)?;
            }
            if let Some(stored) = value.as_object_mut().and_then(|o| o.remove("youth")) {
                youth = serde_json::from_value(stored)?;
            }
            if let Some(stored) = value.as_object_mut().and_then(|o| o.remove("sponsors")) {
                sponsors = serde_json::from_value(stored)?;
            }
            if let Some(stored) = value.as_object_mut().and_then(|o| o.remove("farewells")) {
                farewells = serde_json::from_value(stored)?;
            }
            if let Some(stored) = value.as_object_mut().and_then(|o| o.remove("appeals")) {
                appeals = serde_json::from_value(stored)?;
            }
            if value.get("formation").is_some() {
                let stored: Plan = serde_json::from_value(value)?;
                takers = stored.takers;
                plan = Some(Plan { takers: Takers::default(), ..stored });
            } else {
                takers = serde_json::from_value(value["takers"].take())?;
            }
        }
    }
    let mut state = MatchdayState {
        managed: TeamId(managed),
        clubs,
        players,
        lineups,
        played: read_matches(conn, schema)?,
        league_source,
        paused,
        engines,
        plan,
        takers,
        workloads,
        talks,
        press,
        negotiations,
        market,
        moves: Vec::new(),
        contracts: Vec::new(),
        jobs,
        appeals,
        scouting,
        staff,
        youth,
        sponsors,
        farewells,
        spells: Vec::new(),
        guests: Default::default(),
    };
    if schema >= 11 {
        let mut statement = conn.prepare(
            "SELECT player_id, team_id, signed_at, expires_at, weekly FROM contract ORDER BY seq",
        )?;
        state.contracts = statement
            .query_map([], |row| {
                Ok(sim_core::contract::Contract {
                    person: PersonId(row.get(0)?),
                    team: TeamId(row.get(1)?),
                    signed: SimInstant::from_seconds(row.get(2)?),
                    expires: SimInstant::from_seconds(row.get(3)?),
                    weekly: row.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
    }
    if schema >= 10 {
        let mut statement = conn.prepare("SELECT player_id, at, from_team, to_team FROM player_move ORDER BY seq")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let person = PersonId(row.get(0)?);
            let at = SimInstant::from_seconds(row.get(1)?);
            let from = TeamId(row.get::<_, Option<u64>>(2)?.unwrap_or(0));
            let to = TeamId(row.get::<_, Option<u64>>(3)?.unwrap_or(0));
            if state.players.get(&person).map(|player| player.team) != Some(from) {
                return Err(StoreError::InvalidSave(format!("move of player {} from a club he was not at", person.0)));
            }
            state.move_player(person, to, at).map_err(|error| StoreError::InvalidSave(error.to_string()))?;
        }
    }
    Ok(Some(state))
}

/// Each row's event and its JSON, the text collected first and parsed on every core.
fn read_json<T: serde::de::DeserializeOwned + Send>(conn: &Connection, sql: &str) -> Result<Vec<(EventId, T)>, StoreError> {
    let mut statement = conn.prepare(sql)?;
    let (ids, json): (Vec<u64>, Vec<String>) = statement
        .query_map([], |row| Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .unzip();
    Ok(ids.into_iter().map(EventId).zip(crate::parse_all(&json)?).collect())
}

fn read_matches(
    conn: &Connection,
    schema: i32,
) -> Result<BTreeMap<EventId, PlayedFixture>, StoreError> {
    let mut statement = conn.prepare("SELECT event_id FROM played_match")?;
    let mut played: BTreeMap<_, _> = statement
        .query_map([], |row| {
            Ok((
                EventId(row.get(0)?),
                PlayedFixture {
                    appearances: Vec::new(),
                    shots: Vec::new(),
                    substitutions: Vec::new(),
                    injuries: Vec::new(),
                    v2: None,
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut statement = conn.prepare(
        "SELECT event_id, person_id, team_id, minutes FROM match_appearance ORDER BY event_id, ordinal",
    )?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let id = EventId(row.get(0)?);
        played
            .get_mut(&id)
            .ok_or_else(|| StoreError::InvalidSave("appearance without a match".into()))?
            .appearances
            .push(Appearance {
                person: PersonId(row.get(1)?),
                team: TeamId(row.get(2)?),
                minutes: row.get(3)?,
            });
    }
    let mut statement = conn.prepare(if schema >= 6 {
        "SELECT event_id, second, team_id, shooter, goal, xg_milli, on_target FROM match_shot ORDER BY event_id, ordinal"
    } else {
        "SELECT event_id, second, team_id, shooter, goal, NULL, NULL FROM match_shot ORDER BY event_id, ordinal"
    })?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        let id = EventId(row.get(0)?);
        played
            .get_mut(&id)
            .ok_or_else(|| StoreError::InvalidSave("shot without a match".into()))?
            .shots
            .push(Shot {
                second: row.get(1)?,
                team: TeamId(row.get(2)?),
                shooter: PersonId(row.get(3)?),
                goal: row.get(4)?,
                xg_milli: row.get(5)?,
                on_target: row.get(6)?,
            });
    }
    if schema >= 5 {
        for (id, value) in read_json(conn, "SELECT event_id, substitutions FROM match_substitutions")? {
            played
                .get_mut(&id)
                .ok_or_else(|| StoreError::InvalidSave("substitutions without a match".into()))?
                .substitutions = value;
        }
    }
    if schema >= 8 {
        for (id, value) in read_json(conn, "SELECT event_id, plans FROM match_plans")? {
            played
                .get_mut(&id)
                .ok_or_else(|| StoreError::InvalidSave("plans without a match".into()))?
                .v2 = Some(value);
        }
    }
    if schema >= 7 {
        for (id, value) in read_json(conn, "SELECT event_id, injuries FROM match_injuries")? {
            played
                .get_mut(&id)
                .ok_or_else(|| StoreError::InvalidSave("injuries without a match".into()))?
                .injuries = value;
        }
    }
    Ok(played)
}
