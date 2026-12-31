//! The desktop's commands over a pipe, so the interface can be looked at in a plain browser on a
//! real career (`DESK=save.sqlite npm run dev`, then `?desk`). A line in is
//! `{"id":1,"cmd":"page","args":{..}}`, as the app calls Tauri; a line out has the answer or the error.
use std::{error::Error, io::{BufRead, Write}, path::Path};

use serde_json::{Value, json};
use sim_core::Until;
use sim_store::{AdvanceCommand, JobCommand, LineupCommand, PlanCommand, Session, SubstituteCommand, TakersCommand};

fn read<T: serde::de::DeserializeOwned>(args: &Value, name: &str) -> Result<T, Box<dyn Error>> {
    Ok(serde_json::from_value(args[name].clone()).map_err(|error| format!("{name}: {error}"))?)
}

fn career(session: &mut Session) -> Result<Value, Box<dyn Error>> {
    let mut view = serde_json::to_value(sim_store::pages::career(session.career()?)?)?;
    view["slot"] = json!(1);
    Ok(view)
}

fn answer(session: &mut Session, cmd: &str, args: &Value) -> Result<Value, Box<dyn Error>> {
    let id = || -> Result<u64, Box<dyn Error>> { Ok(read::<String>(args, "commandId")?.parse()?) };
    let revision = args["revision"].as_u64().unwrap_or(0);
    match cmd {
        "load_career" => {}
        "page" => return Ok(sim_store::pages::answer(session.career()?, &read(args, "ask")?)?),
        "match_feed" => return Ok(serde_json::to_value(session.career()?.world.match_feed(read(args, "fixture")?)?)?),
        "set_piece_book" => return Ok(serde_json::to_value(session.career()?.world.set_piece_book()?)?),
        "suggested_takers" => return Ok(serde_json::to_value(session.career()?.world.suggested_takers()?)?),
        "opposition_brief" => return Ok(serde_json::to_value(session.career()?.world.brief()?)?),
        "plan_preview" => return Ok(serde_json::to_value(sim_core::v2::preview::preview(&read(args, "plan")?))?),
        "act" => {
            let note = session.act(id()?, revision, read(args, "act")?)?;
            return Ok(json!({ "career": career(session)?, "note": serde_json::to_value(note)? }));
        }
        "advance_career" => {
            let until = if args["fullTime"] == json!(true) { Until::FullTime } else { Until::NextStop };
            session.advance(AdvanceCommand { id: id()?, until, seen_revision: Some(revision) }, sim_core::WorkerCount::all())?;
        }
        "submit_team_sheet" => {
            session.submit_lineup(LineupCommand { id: id()?, fixture: read(args, "fixture")?, lineup: read(args, "lineup")?, seen_revision: Some(revision) })?;
        }
        "make_substitution" => {
            session.substitute(SubstituteCommand { id: id()?, fixture: read(args, "fixture")?, change: read(args, "change")?, seen_revision: revision })?;
        }
        "set_plan" => { session.set_plan(PlanCommand { id: id()?, plan: read(args, "plan")?, seen_revision: revision })?; }
        "set_takers" => { session.set_takers(TakersCommand { id: id()?, takers: read(args, "takers")?, seen_revision: revision })?; }
        "job_command" => { session.job(JobCommand { id: id()?, club: read(args, "club")?, accept: read(args, "accept")?, seen_revision: revision })?; }
        _ => return Err(format!("the desk has no command called {cmd}").into()),
    }
    career(session)
}

pub fn run(save: &Path) -> Result<(), Box<dyn Error>> {
    let mut session = Session::open(save)?;
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let asked: Value = serde_json::from_str(&line?)?;
        let said = match answer(&mut session, asked["cmd"].as_str().unwrap_or(""), &asked["args"]) {
            Ok(value) => json!({ "id": asked["id"], "ok": value }),
            Err(error) => json!({ "id": asked["id"], "error": error.to_string() }),
        };
        writeln!(out, "{said}")?;
        out.flush()?;
    }
    Ok(())
}
