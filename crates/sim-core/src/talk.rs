//! Spec 04 §5.15-§5.16: player conversations and promises.
//!
//! A conversation is an intent and a tone (and, for `Promise`, a typed promise), never
//! free text. Its topic comes from the player's situation, not a menu. How well it lands
//! depends on what he needs now (`need`), on how the intent fits that need (`fit`), on
//! his traits (`twist`), on whether it is believable (`sincerity`), on how often he has
//! heard it (`novelty`) and on his trust in the manager (`relation`), with a hidden draw.
//! The effect lands at his next weekly morale update, so a reload cannot retry it.
//!
//! Morale has no `respect` state yet, so the need vector has three dimensions: playing
//! time, trust and confidence.

use serde::{Deserialize, Serialize};

/// What the manager sets out to do in a conversation (spec 04 §5.16). `Offer` waits for
/// contracts and `Reconcile` for disputes; `Delegate` is the assistant's policy.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Intent {
    Reassure,
    Praise,
    Challenge,
    Warn,
    Explain,
    Listen,
    Promise,
    Refuse,
}

impl Intent {
    pub const ALL: [Self; 8] = [
        Self::Reassure,
        Self::Praise,
        Self::Challenge,
        Self::Warn,
        Self::Explain,
        Self::Listen,
        Self::Promise,
        Self::Refuse,
    ];

    /// What the intent offers on (playing time, trust, confidence): its signature, which
    /// the need it meets is compared with.
    fn signature(self) -> [f64; 3] {
        match self {
            Self::Reassure => [0.5, 0.3, 0.6],
            Self::Praise => [0.0, 0.2, 1.0],
            Self::Challenge => [-0.1, 0.1, 0.7],
            Self::Warn => [-0.4, -0.3, -0.3],
            Self::Explain => [0.5, 0.8, 0.0],
            Self::Listen => [0.4, 0.6, 0.2],
            Self::Promise => [1.0, 0.4, 0.2],
            Self::Refuse => [-0.7, 0.3, -0.2],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Reassure => "reassure",
            Self::Praise => "praise",
            Self::Challenge => "challenge",
            Self::Warn => "warn",
            Self::Explain => "explain",
            Self::Listen => "listen",
            Self::Promise => "promise",
            Self::Refuse => "refuse",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone {
    Gentle,
    Direct,
    Firm,
}

/// What a conversation is about: fixed by what prompted it (spec 04 §5.16).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Topic {
    /// An open request about playing time, or a strong grievance about it.
    PlayingTime,
    /// An open transfer request.
    Transfer,
    /// His confidence is low.
    Confidence,
    /// Nothing in particular.
    General,
}

/// A promise the manager can make (spec 04 §5.15's typed, checkable specs). Only playing
/// time so far: contracts, captaincy and sales wait for their systems.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Promise {
    /// He starts at least `starts` of the club's next `matches` league matches he is fit
    /// and eligible for.
    Starts { starts: u8, matches: u8 },
}

impl Promise {
    /// How much it matters to him, 0.3-1: the share of starts promised.
    pub fn importance(self) -> f64 {
        match self {
            Self::Starts { starts, matches } => {
                (f64::from(starts) / f64::from(matches.max(1))).clamp(0.3, 1.0)
            }
        }
    }
}

/// A conversation the manager held, as the save keeps it (in the managed plan's row).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Spoken {
    pub at: crate::SimInstant,
    pub person: crate::PersonId,
    pub intent: Intent,
    pub tone: Tone,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promise: Option<Promise>,
    /// The topic his situation set when he was spoken to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<Topic>,
}

/// What the conversation model reads about the player when he is spoken to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Listener {
    pub playing_time: f64,
    pub trust: f64,
    pub confidence: f64,
    /// His recent form against the grade scale, standardised (recent grades' mean).
    pub form: f64,
    pub ambition: f64,
    pub pressure: f64,
    pub professionalism: f64,
    pub temperament: f64,
    /// Broken-promise memory (spec 04 §5.13(b)), 0-1.
    pub broken: f64,
}

/// The context the manager speaks in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Context {
    pub topic: Topic,
    /// Conversations with the same intent to him in the last 30 days.
    pub repeats: u32,
    /// Another conversation with him in the last 7 days.
    pub recent: bool,
    /// The opposite message (praise after a warning, or the reverse) in the last 7 days.
    pub contradicts: bool,
    /// For a promise: the staff's depth chart makes it unlikely to be kept.
    pub unfeasible: bool,
    /// The hidden draw for this conversation, standard normal.
    pub noise: f64,
}

/// What a conversation does to his three states, applied at the next weekly update.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Effect {
    pub playing_time: f64,
    pub trust: f64,
    pub confidence: f64,
    /// How well it went, about −1.5 to 1.5: positive helped.
    pub quality: f64,
}

/// Spec 04 §5.16's per-conversation bounds on (playing time, trust, confidence).
const BOUNDS: [f64; 3] = [0.25, 0.12, 0.30];
/// The hidden draw's spread on a conversation's quality.
const NOISE: f64 = 0.15;
/// The manager's rapport with a player until spec 09's staff relations exist.
const RAPPORT: f64 = 0.5;

/// What he needs now, from his state and the topic (spec 04 §5.16 `need_vector`): playing
/// time when he is short of minutes, trust when it is low, confidence when it is low.
/// The topic weighs its own dimension up. A contented player needs a little of each.
pub fn need(listener: &Listener, topic: Topic) -> [f64; 3] {
    let mut need = [
        (-listener.playing_time).max(0.0),
        (2.0 * (0.5 - listener.trust)).max(0.0) + 0.5 * listener.broken,
        (-listener.confidence).max(0.0),
    ];
    let weigh = match topic {
        Topic::PlayingTime => Some(0),
        Topic::Transfer => Some(1),
        Topic::Confidence => Some(2),
        Topic::General => None,
    };
    if let Some(k) = weigh {
        need[k] = 1.5 * need[k] + 0.3;
    }
    for value in &mut need {
        *value += 0.05;
    }
    need
}

fn cosine(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dot: f64 = a.iter().zip(b).map(|(x, y)| x * y).sum();
    let norm = |v: [f64; 3]| v.iter().map(|x| x * x).sum::<f64>().sqrt();
    let n = norm(a) * norm(b);
    if n == 0.0 { 0.0 } else { (dot / n).clamp(-1.0, 1.0) }
}

/// The trait twist (spec 04 §5.16, ±0.3): ambitious players respond to a firm tone and
/// volatile ones resent it; fragile players (low pressure handling) want it gentle;
/// professionals respond to a challenge; praise from a manager he does not trust rings
/// hollow.
fn twist(listener: &Listener, intent: Intent, tone: Tone) -> f64 {
    let mut twist = match tone {
        Tone::Firm => 0.6 * (listener.ambition - 0.5) - 0.6 * (0.5 - listener.temperament),
        Tone::Gentle => 0.4 * (0.5 - listener.pressure) - 0.3 * (listener.ambition - 0.5),
        Tone::Direct => 0.0,
    };
    if intent == Intent::Challenge {
        twist += 0.6 * (listener.professionalism - 0.5);
    }
    if intent == Intent::Praise && listener.trust < 0.3 {
        twist -= 0.2;
    }
    twist.clamp(-0.3, 0.3)
}

/// How believable it is (spec 04 §5.16): praise for poor form, a promise the depth chart
/// contradicts and a message that contradicts last week's all cost credibility.
fn sincerity(listener: &Listener, intent: Intent, context: &Context) -> f64 {
    let praise_mismatch = if intent == Intent::Praise { (-listener.form).clamp(0.0, 1.0) } else { 0.0 };
    let unfeasible = if intent == Intent::Promise && context.unfeasible { 1.0 } else { 0.0 };
    let inconsistent = if context.contradicts { 1.0 } else { 0.0 };
    (1.0 - 0.5 * praise_mismatch - 0.4 * unfeasible - 0.3 * inconsistent).max(0.0)
}

/// The effect of a conversation (spec 04 §5.16 `conversation_effect`). Its quality is
/// `(fit + twist)·sincerity·novelty·relation + noise`; a good conversation moves the
/// states he needs moved in his favour, in proportion to the need, and a bad one moves
/// them the other way, each within the spec's bounds. A refusal or warning that lands
/// well still does not give him minutes: it moves trust and confidence only.
pub fn effect(listener: &Listener, intent: Intent, tone: Tone, context: &Context) -> Effect {
    let need = need(listener, context.topic);
    let fit = cosine(intent.signature(), need);
    let novelty = 0.5_f64.powi(context.repeats as i32) * if context.recent { 0.3 } else { 1.0 };
    let relation = 0.6 + 0.4 * RAPPORT * if listener.trust >= 0.3 { 1.0 } else { 0.6 };
    let quality = (fit + twist(listener, intent, tone)) * sincerity(listener, intent, context)
        * novelty
        * relation
        + NOISE * context.noise * novelty;
    let top = need.iter().copied().fold(0.0, f64::max).max(1e-9);
    let mut moves = [0.0; 3];
    for k in 0..3 {
        let mut weight = need[k] / top;
        if k == 0 && quality > 0.0 && matches!(intent, Intent::Refuse | Intent::Warn) {
            weight = 0.0;
        }
        moves[k] = (BOUNDS[k] * quality * weight).clamp(-BOUNDS[k], BOUNDS[k]);
    }
    Effect { playing_time: moves[0], trust: moves[1], confidence: moves[2], quality }
}

/// The assistant's conservative best fit for a topic (spec 04 §5.16 delegation): the
/// gentle or direct `Reassure`, `Explain` or `Listen` that fits his need best. It never
/// promises, praises or warns.
pub fn assistant(listener: &Listener, topic: Topic) -> (Intent, Tone) {
    let need = need(listener, topic);
    let mut best = (Intent::Listen, Tone::Gentle);
    let mut score = f64::NEG_INFINITY;
    for intent in [Intent::Reassure, Intent::Explain, Intent::Listen] {
        for tone in [Tone::Gentle, Tone::Direct] {
            let s = cosine(intent.signature(), need) + twist(listener, intent, tone);
            if s > score {
                score = s;
                best = (intent, tone);
            }
        }
    }
    best
}

/// A promise kept: trust rises with diminishing returns, half as much after a broken
/// one (spec 04 §5.15).
pub fn kept(trust: f64, broken: f64) -> f64 {
    0.08 * (1.0 - trust) * if broken > 0.3 { 0.5 } else { 1.0 }
}

/// A promise broken: the trust it costs (spec 04 §5.15).
pub fn broken_cost(importance: f64, ambition: f64, loyalty: f64) -> f64 {
    (0.15 + 0.1 * importance) * (0.8 + 0.4 * ambition) * (1.2 - 0.4 * loyalty)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listener(playing_time: f64, trust: f64, confidence: f64) -> Listener {
        Listener {
            playing_time,
            trust,
            confidence,
            form: 0.0,
            ambition: 0.5,
            pressure: 0.5,
            professionalism: 0.5,
            temperament: 0.5,
            broken: 0.0,
        }
    }

    fn quiet(topic: Topic) -> Context {
        Context { topic, repeats: 0, recent: false, contradicts: false, unfeasible: false, noise: 0.0 }
    }

    /// The right intent for the need helps and the wrong one hurts, within the bounds.
    #[test]
    fn fitting_intents_help_and_others_hurt() {
        let benched = listener(-0.8, 0.5, 0.0);
        let explain = effect(&benched, Intent::Explain, Tone::Direct, &quiet(Topic::PlayingTime));
        let warn = effect(&benched, Intent::Warn, Tone::Firm, &quiet(Topic::PlayingTime));
        assert!(explain.playing_time > 0.05 && explain.quality > 0.0, "{explain:?}");
        assert!(warn.playing_time < 0.0 && warn.quality < 0.0, "{warn:?}");
        for e in [explain, warn] {
            assert!(e.playing_time.abs() <= 0.25 && e.trust.abs() <= 0.12 && e.confidence.abs() <= 0.30);
        }
        // Low confidence wants praise or reassurance, not an explanation of selection.
        let shaken = listener(0.2, 0.5, -0.7);
        let praise = effect(&shaken, Intent::Praise, Tone::Gentle, &quiet(Topic::Confidence));
        let refuse = effect(&shaken, Intent::Refuse, Tone::Direct, &quiet(Topic::Confidence));
        assert!(praise.confidence > 0.1 && praise.confidence > refuse.confidence, "{praise:?}");
    }

    /// Spec 04 §5.16's anti-gaming test: a bot that always says "Praise, gently" to the
    /// same player falls to at most 0.3× its first effect within five uses.
    #[test]
    fn repeating_praise_wears_off() {
        let shaken = listener(0.0, 0.5, -0.6);
        let first = effect(&shaken, Intent::Praise, Tone::Gentle, &quiet(Topic::Confidence));
        let fifth = effect(
            &shaken,
            Intent::Praise,
            Tone::Gentle,
            &Context { repeats: 4, ..quiet(Topic::Confidence) },
        );
        assert!(fifth.confidence <= 0.3 * first.confidence, "{first:?} {fifth:?}");
    }

    /// Spec 04 §5.16's second gaming test: the best intent for each topic, learned on one
    /// set of players, gains at most 1.5× what a random sensible policy gains on another.
    #[test]
    fn the_best_learned_policy_is_not_much_better_than_a_sensible_one() {
        let people: Vec<Listener> = (0..200)
            .map(|k| {
                let u = |salt: u64| {
                    let mut x = (k as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ salt;
                    x ^= x >> 31;
                    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
                    x ^= x >> 29;
                    (x >> 11) as f64 / (1_u64 << 53) as f64
                };
                Listener {
                    playing_time: -u(1),
                    trust: 0.2 + 0.6 * u(2),
                    confidence: 1.2 * u(3) - 0.8,
                    form: 2.0 * u(4) - 1.0,
                    ambition: u(5),
                    pressure: u(6),
                    professionalism: u(7),
                    temperament: u(8),
                    broken: 0.0,
                }
            })
            .collect();
        let gain = |e: Effect| e.playing_time + e.trust + e.confidence;
        let topics = [Topic::PlayingTime, Topic::Transfer, Topic::Confidence];
        let sensible = [Intent::Reassure, Intent::Explain, Intent::Listen, Intent::Praise];
        let tones = [Tone::Gentle, Tone::Direct, Tone::Firm];
        let (train, test) = people.split_at(100);
        let mut total = [0.0; 2];
        for topic in topics {
            // The single best (intent, tone) for the topic on the training players.
            let best = Intent::ALL
                .iter()
                .flat_map(|&i| tones.iter().map(move |&t| (i, t)))
                .max_by(|a, b| {
                    let score = |(i, t): (Intent, Tone)| -> f64 {
                        train.iter().map(|p| gain(effect(p, i, t, &quiet(topic)))).sum()
                    };
                    score(*a).total_cmp(&score(*b))
                })
                .expect("intents");
            for (n, person) in test.iter().enumerate() {
                total[0] += gain(effect(person, best.0, best.1, &quiet(topic)));
                let (i, t) = (sensible[n % sensible.len()], tones[n % 2]);
                total[1] += gain(effect(person, i, t, &quiet(topic)));
            }
        }
        println!("best {:.2} vs sensible {:.2}", total[0], total[1]);
        assert!(total[1] > 0.0, "{total:?}");
        assert!(total[0] <= 1.5 * total[1], "best {:.2} vs sensible {:.2}", total[0], total[1]);
    }

    /// The assistant never promises and picks something that helps.
    #[test]
    fn the_assistant_is_conservative() {
        let benched = listener(-0.7, 0.4, -0.2);
        let (intent, tone) = assistant(&benched, Topic::PlayingTime);
        assert!(matches!(intent, Intent::Reassure | Intent::Explain | Intent::Listen));
        assert!(effect(&benched, intent, tone, &quiet(Topic::PlayingTime)).quality > 0.0);
    }

    #[test]
    fn broken_promises_cost_more_than_kept_ones_earn() {
        assert!(broken_cost(1.0, 0.5, 0.5) > 3.0 * kept(0.5, 0.0));
        assert!(kept(0.5, 0.5) < kept(0.5, 0.0));
    }
}
