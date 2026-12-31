//! `sim-cli press`: the conference after a match, and the manager's answers.

use std::error::Error;
use std::path::PathBuf;

use sim_core::press::Tone;
use sim_store::PressCommand;
use sim_store::pages::press::{arrows, conference};

#[derive(clap::Args)]
pub struct PressArgs {
    career: PathBuf,
    /// Answer a question by its number: `--answer 2=calm`. As many as you like.
    #[arg(long, value_name = "N=TONE")]
    answer: Vec<String>,
    /// The conference as JSON.
    #[arg(long)]
    json: bool,
}

pub fn run(args: PressArgs) -> Result<(), Box<dyn Error>> {
    let mut career = sim_store::load(&args.career)?;
    let now = conference(&career.world)?;
    if args.json {
        println!("{}", serde_json::to_string(&now)?);
        return Ok(());
    }
    if args.answer.is_empty() {
        if now.view.questions.is_empty() {
            println!("Nobody is asking. The press come after your matches.");
        }
        for (n, (question, words)) in now.view.questions.iter().zip(&now.words).enumerate() {
            println!("{}. {}", n + 1, words.asked);
            for (answer, (said, note)) in question.answers.iter().zip(&words.said) {
                let given = if question.answered == Some(answer.tone) { "*" } else { " " };
                println!("  {given}{:<10} \u{201c}{said}\u{201d}", answer.tone.label());
                println!("   {:<10} {}{}", "", arrows(answer), note.as_ref().map_or_else(String::new, |n| format!("  {n}")));
            }
        }
        return Ok(());
    }
    // Read them all before giving any, so that a slip in the last leaves nothing said.
    let answers = args.answer.iter().map(|text| {
        let (n, tone) = text.split_once('=').ok_or("--answer: N=TONE, as in 2=calm")?;
        let question = n.trim().parse::<usize>().ok().and_then(|n| now.view.questions.get(n.checked_sub(1)?));
        let question = question.ok_or_else(|| format!("there is no question {n}"))?;
        let tone = Tone::ALL.into_iter().find(|t| t.label() == tone.trim()).ok_or_else(|| format!("{tone} is not a tone"))?;
        if question.answers.iter().all(|a| a.tone != tone) {
            return Err(format!("question {n} can't be answered with {}", tone.label()));
        }
        Ok((question.topic, question.person, tone))
    }).collect::<Result<Vec<_>, String>>()?;
    for (topic, person, tone) in answers {
        let (after, receipt) = sim_store::press(&args.career, PressCommand::new(topic, person, tone, career.revision)?)?;
        println!("Said. Everyone will have read it by {}.", crate::day(receipt.lands));
        career = after;
    }
    Ok(())
}
