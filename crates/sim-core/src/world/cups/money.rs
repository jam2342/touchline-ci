//! What a cup tie does to the two clubs' money under the cups rule: the gate they share,
//! the prizes, and what a forecast may count on once a tie is drawn (`planning/m8-cups-plan.md`,
//! sources in `planning/rules/cups.md`). The FA Cup's share and prizes are older and the same
//! in every career.

use chrono::NaiveDate;

use super::*;
use crate::cups::{Gate, Prize};
use crate::finance::command::Command;
use crate::finance::ledger::{Line, Party, Reason};
use crate::world::finance::{
    CUP_GATE_SHARE_PERCENT, CUP_PRIZE_LOSE, CupTie, EFL, MATCHDAY_COST_PERCENT, THE_FA, Tie, request, to_pence,
};

impl Gate {
    /// The visitor's part of a gate once staging is paid, and the organiser's, in pence;
    /// `away_won` is who won the tie.
    pub(crate) fn shares(self, net: i128, away_won: bool) -> (i128, i128) {
        match self {
            Gate::Host | Gate::None => (0, 0),
            Gate::Shared { visitor, organiser } => (net * i128::from(visitor) / 100, net * i128::from(organiser) / 100),
            Gate::Winner(part) => (net * i128::from(if away_won { part } else { 100 - part }) / 100, 0),
        }
    }
}

impl Prize {
    /// What a club in the tie gets whatever happens: for taking part, once a tie, and the
    /// lesser of the two prizes on the day it is decided.
    pub(crate) fn sure(self, first: bool, last: bool) -> i128 {
        self.part * i128::from(first) + self.won.min(self.lost) * i128::from(last)
    }
}

/// What is left of a gate once its staging is paid.
fn net(gate: i128) -> i128 {
    gate - gate * MATCHDAY_COST_PERCENT / 100
}

impl World {
    /// Who pays the prizes: the EFL, and elsewhere the federation.
    fn cup_payer(&self) -> Party {
        if self.at_home() { EFL } else { THE_FA }
    }

    /// The part of the pack's gate that a home league match earns, in thousandths: the rest
    /// is what the country's cup is expected to bring (`Cup::in_pack`).
    pub(in crate::world) fn league_part(&self, division: Option<u8>) -> i128 {
        let cup = self.national_cup().zip(division);
        cup.and_then(|(cup, d)| cup.in_pack.get(usize::from(d) - 1)).map_or(1_000, |&part| 1_000 - i128::from(part))
    }

    /// Hand over the visitor's part of a cup tie's gate, and the organiser's.
    pub(in crate::world) fn share_gate(&mut self, event: EventId, day: NaiveDate, (home, away): (u32, u32), tie: Tie, gate: i128)
        -> Result<(), WorldError> {
        let books = self.books().expect("books");
        let (visitor, organiser, whose) = match tie {
            // FA Cup rounds before Wembley, net of the cost of staging (spec 07 §5.6).
            Tie::Cup(_) => (net(gate) * CUP_GATE_SHARE_PERCENT / 100, 0, "an FA Cup gate".to_string()),
            Tie::National(_, round) => {
                let fixture = Fixture { home: TeamId(home.into()), away: TeamId(away.into()) };
                let away_won = self.tie_winner(&(event, fixture)) == Some(fixture.away);
                let (visitor, organiser) = round.gate.shares(net(gate), away_won);
                (visitor, organiser, format!("the gate, {}", round.title))
            }
            _ => return Ok(()),
        };
        let mut posts = Vec::new();
        if visitor > 0 && books.schedule_at(away, day).is_some() {
            let share = to_pence(visitor)?;
            let theirs = whose.replacen("an FA", "the home club's FA", 1);
            posts.push((home, "share", Reason::Payment, format!("the away club's share of {whose}"),
                vec![Line::debit(4200, share), Line::credit(1000, share)]));
            posts.push((away, "share", Reason::Receipt, format!("share of {theirs}"),
                vec![Line::debit(1000, share), Line::credit(4200, share)]));
        }
        if organiser > 0 {
            let part = to_pence(organiser)?;
            posts.push((home, "organiser", Reason::Payment, format!("the organiser's part of {whose}"),
                vec![Line::debit(4200, part), Line::credit(1000, part)]));
        }
        for (club, what, reason, memo, lines) in posts {
            let request = request(format!("matchday/{}/{club}/{what}", event.0), club, day, reason, memo, lines);
            self.post(Command::Post { request })?;
        }
        Ok(())
    }

    /// The prizes of a tie: for taking part, with the first leg, and for winning or losing it,
    /// with the last.
    pub(in crate::world) fn post_national_prize(&mut self, event: EventId, day: NaiveDate, place: Place, round: &Round,
        fixture: Fixture) -> Result<(), WorldError> {
        let payer = self.cup_payer();
        let last = usize::from(place.leg) + 1 == round.legs.len();
        let winner = if last { self.tie_winner(&(event, fixture)) } else { None };
        for club in [fixture.home, fixture.away] {
            let decided = winner.map_or(0, |winner| if winner == club { round.prize.won } else { round.prize.lost });
            let amount = decided + if place.leg == 0 { round.prize.part } else { 0 };
            self.raise_prize(event, day, club.0 as u32, amount, payer, format!("prize money, {}", round.title))?;
        }
        Ok(())
    }

    /// What `club` can count on from a tie that is drawn, and the days it comes: its gate less
    /// staging and what it hands over, or its journey less its share of the host's gate, and
    /// the prizes nobody can take from it. `gate` prices a club's usual gate and hospitality.
    pub(in crate::world) fn cup_tie_money(&self, tie: &CupTie, travel: i128, gate: impl Fn(u32) -> [i128; 2], club: u32) -> (i128, i128) {
        let (share, sure) = match tie.tie {
            Tie::Cup(round) => (
                (net(gate(if tie.at_home { club } else { tie.other })[0]) * CUP_GATE_SHARE_PERCENT / 100, 0),
                CUP_PRIZE_LOSE[usize::from(round)],
            ),
            Tie::National(place, round) => {
                let net = net(gate(if tie.at_home { club } else { tie.other })[0]);
                // It may lose: then the other side has the winner's part.
                let last = usize::from(place.leg) + 1 == round.legs.len();
                (round.gate.shares(net, tie.at_home), round.prize.sure(place.leg == 0, last))
            }
            _ => return (0, 0),
        };
        let day = if tie.tie.neutral() {
            0
        } else if tie.at_home {
            let [gate, hospitality] = gate(club);
            let cost = (gate + hospitality) * MATCHDAY_COST_PERCENT / 100;
            gate + hospitality - cost - share.0 - share.1
        } else {
            share.0 - travel
        };
        (day, sure)
    }
}
