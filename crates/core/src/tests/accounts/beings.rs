//! Beings: shown by `look`, answering `say` from authored lines (RFD 0045
//! B2 to B4). Every test runs on manual ticks.

use downdelving_content::{Being, Topic};

use super::*;
use crate::event::{Event, Voice};
use crate::table::Tag;

const ROOK: &str = "characters/rook";

/// The fixture policy's two `play` lines, with `say` listed under `play`.
const SAY_POLICY: &str = "commands play look go attach detach say wait\n\
                          base play character own\n\
                          base play character free\n";

fn policy() -> Option<Policy> {
    Some(Policy::parse(SAY_POLICY).unwrap())
}

fn being(id: &str, name: &str, called: &[&str], topics: &[(&[&str], &str)]) -> Being {
    Being {
        id: id.to_string(),
        name: name.to_string(),
        place: FIRST.to_string(),
        called: called.iter().map(|c| c.to_string()).collect(),
        idle: format!("{name} waits."),
        topics: topics
            .iter()
            .map(|(words, line)| Topic {
                words: words.iter().map(|w| w.to_string()).collect(),
                line: line.to_string(),
                asks: Vec::new(),
            })
            .collect(),
        description: format!("{name} sits on the trough's edge."),
    }
}

/// [`pool`] with Rook, and two beings in the first place: Orrin, who
/// knows the tally, and Old Orrin, who knows the wedges.
fn with_beings() -> World {
    let mut w = pool(1);
    w.characters.insert(
        ROOK.to_string(),
        Character {
            id: ROOK.to_string(),
            name: "Rook".to_string(),
            description: "A third.".to_string(),
        },
    );
    for b in [
        being(
            "beings/a-orrin",
            "Orrin",
            &["tallyman"],
            &[(&["tally"], "Every digger has a column.")],
        ),
        being(
            "beings/b-old-orrin",
            "Old Orrin",
            &[],
            &[(&["wedges"], "Driven from within.")],
        ),
    ] {
        w.beings.insert(b.id.clone(), b);
    }
    w
}

fn say(text: &str) -> Request {
    Request::Say {
        text: text.to_string(),
        to: None,
    }
}

fn say_to(to: &str, text: &str) -> Request {
    Request::Say {
        text: text.to_string(),
        to: Some(to.to_string()),
    }
}

/// The events of `s`'s `say` of `text`: its own result, the answer in it.
async fn said(w: &WorldHandle, s: SessionId, text: &str) -> Vec<Event> {
    ask(w, s, say(text)).await.events
}

async fn drain(w: &WorldHandle, s: SessionId) -> Vec<Event> {
    let mut all = Vec::new();
    loop {
        let a = ask(w, s, Request::Wait { timeout: 0 }).await;
        if a.events.is_empty() {
            return all;
        }
        all.extend(a.events);
    }
}

fn of_kind(events: &[Event], kind: Kind) -> Vec<&Event> {
    events.iter().filter(|e| e.kind == kind).collect()
}

/// The one answer in `events`: kind `answer`, tag in, the world voice, the
/// fixed words around the name, then the line quoted (B3).
fn the_answer(events: &[Event], name: &str) -> String {
    let answers = of_kind(events, Kind::Answer);
    assert_eq!(answers.len(), 1, "{}", render(events));
    let e = answers[0];
    assert_eq!(e.tag, Tag::In);
    assert_eq!(e.voice, Voice::World);
    assert_eq!(e.parts.len(), 2);
    assert_eq!(
        e.parts[0].text,
        format!("{name} answers, from lines written for it:")
    );
    assert!(!e.parts[0].quoted);
    assert!(e.parts[1].quoted);
    e.parts[1].text.clone()
}

/// B2: `look`, `attach` and `go` show each being in the place after the
/// place, in identifier order, with the fixed words saying what it is; a
/// place without beings shows none.
#[tokio::test]
async fn beings_are_shown_with_their_place() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(with_beings(), &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    let attached = ask(&w, a, attach(WREN)).await;
    let looked = ask(&w, a, Request::Look).await;
    for shown in [&attached, &looked] {
        let kinds: Vec<Kind> = shown
            .events
            .iter()
            .skip_while(|e| e.kind != Kind::Place)
            .map(|e| e.kind)
            .collect();
        assert_eq!(
            kinds,
            [Kind::Place, Kind::Being, Kind::Being],
            "{}",
            text(shown)
        );
        let beings = of_kind(&shown.events, Kind::Being);
        for (e, name) in beings.iter().zip(["Orrin", "Old Orrin"]) {
            assert_eq!(e.tag, Tag::In);
            assert_eq!(e.voice, Voice::World);
            assert_eq!(
                e.parts[0].text,
                format!(
                    "{name} is here, a being of the world: its words are lines written for it, \
                     not a player's. Say its name, or give say with `to` and its name, to \
                     speak to it."
                )
            );
            assert_eq!(
                e.parts[1].text,
                format!("{name} sits on the trough's edge.")
            );
        }
    }
    let went = ask(
        &w,
        a,
        Request::Go {
            exit: "east".to_string(),
        },
    )
    .await;
    assert_eq!(went.status, Status::Done);
    assert!(
        of_kind(&went.events, Kind::Being).is_empty(),
        "{}",
        text(&went)
    );
    let back = ask(
        &w,
        a,
        Request::Go {
            exit: "west".to_string(),
        },
    )
    .await;
    assert_eq!(
        of_kind(&back.events, Kind::Being).len(),
        2,
        "{}",
        text(&back)
    );
}

/// B3: named, a being answers its topic in the `say`'s own result, after the
/// speech event, so the answer comes back with the question and not with
/// whatever the speaker does next. Nothing of it is left queued. Another
/// character present hears the question, not the answer.
#[tokio::test]
async fn a_named_being_answers_the_speaker_alone() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(with_beings(), &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    ask(&w, a, attach(WREN)).await;
    ask(&w, b, attach(ROOK)).await;
    drain(&w, a).await;
    drain(&w, b).await;

    let said = ask(&w, a, say("Orrin, who keeps the tally?")).await;
    assert_eq!(said.status, Status::Done);
    let kinds: Vec<Kind> = said.events.iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [Kind::Speech, Kind::Answer], "{}", text(&said));
    assert_eq!(
        the_answer(&said.events, "Orrin"),
        "Every digger has a column."
    );
    assert!(drain(&w, a).await.is_empty());
    assert_eq!(
        render(
            &of_kind(&said.events, Kind::Answer)
                .into_iter()
                .cloned()
                .collect::<Vec<_>>()
        ),
        "world in: Orrin answers, from lines written for it:\n.. > Every digger has a column.\n"
    );

    let heard = drain(&w, b).await;
    assert_eq!(of_kind(&heard, Kind::Speech).len(), 1);
    assert!(
        of_kind(&heard, Kind::Answer).is_empty(),
        "{}",
        render(&heard)
    );
}

/// B3: with others present, an unnamed topic is not answered; alone, it is.
/// Named with nothing it knows, a being gives its `idle`.
#[tokio::test]
async fn unnamed_a_being_answers_only_a_speaker_alone_with_it() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(with_beings(), &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    ask(&w, a, attach(WREN)).await;
    ask(&w, b, attach(ROOK)).await;
    drain(&w, a).await;

    let asked = said(&w, a, "Who keeps the tally?").await;
    assert!(of_kind(&asked, Kind::Answer).is_empty());
    assert!(of_kind(&drain(&w, a).await, Kind::Answer).is_empty());

    ask(&w, b, Request::Detach).await;
    drain(&w, a).await;
    assert_eq!(
        the_answer(&said(&w, a, "Who keeps the tally?").await, "Orrin"),
        "Every digger has a column."
    );

    assert_eq!(
        the_answer(&said(&w, a, "Good evening, tallyman.").await, "Orrin"),
        "Orrin waits."
    );

    let greeted = said(&w, a, "Good evening.").await;
    assert!(of_kind(&greeted, Kind::Answer).is_empty());
}

/// With others present, unnamed speech that a being here knows a topic
/// of gets no answer, and the speaker is told out of character who would
/// have answered and how to reach it. Speech no being knows, and speech
/// that names another character, gets no such notice. Nobody else is
/// shown it.
#[tokio::test]
async fn unanswered_because_not_alone_says_who_would_answer() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(with_beings(), &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    ask(&w, a, attach(WREN)).await;
    ask(&w, b, attach(ROOK)).await;
    drain(&w, a).await;
    drain(&w, b).await;

    let asked = said(&w, a, "Who keeps the tally?").await;
    assert!(
        of_kind(&asked, Kind::Answer).is_empty(),
        "{}",
        render(&asked)
    );
    let notices = of_kind(&asked, Kind::Notice);
    assert_eq!(notices.len(), 1, "{}", render(&asked));
    assert_eq!(notices[0].tag, Tag::Out);
    assert_eq!(notices[0].voice, Voice::Server);
    assert_eq!(
        notices[0]
            .parts
            .iter()
            .map(|p| p.text.as_str())
            .collect::<String>(),
        "Orrin knows of that, but answers unnamed speech only when nobody else is here. \
         Say its name, or give say with `to` and its name."
    );
    let heard = drain(&w, b).await;
    assert!(
        of_kind(&heard, Kind::Notice).is_empty(),
        "{}",
        render(&heard)
    );

    for quiet in ["Good evening.", "Rook, who keeps the tally?"] {
        let asked = said(&w, a, quiet).await;
        assert!(
            of_kind(&asked, Kind::Notice).is_empty(),
            "{quiet}: {}",
            render(&asked)
        );
    }
}

/// Speech that names another character, and no being, is meant for that
/// character: a being keeps quiet even to a speaker alone with it, whether
/// or not the one named is present. The speaker's own name does not count,
/// and a being named as well still answers.
#[tokio::test]
async fn unnamed_a_being_keeps_quiet_when_another_character_is_named() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(with_beings(), &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WREN)).await;
    drain(&w, a).await;

    for text in ["Rook, who keeps the tally?", "Rook, are you an AI?"] {
        let asked = said(&w, a, text).await;
        assert!(of_kind(&asked, Kind::Answer).is_empty(), "{text}");
    }
    assert_eq!(
        the_answer(
            &said(&w, a, "I'm Wren. Who keeps the tally?").await,
            "Orrin"
        ),
        "Every digger has a column."
    );
    assert_eq!(
        the_answer(
            &said(&w, a, "Rook, Orrin: who keeps the tally?").await,
            "Orrin"
        ),
        "Every digger has a column."
    );
}

/// B3: one answer to a `say`, from the being named by the longest phrase:
/// "Old Orrin" reaches Old Orrin, not Orrin.
#[tokio::test]
async fn the_longest_naming_phrase_chooses_who_answers() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(with_beings(), &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WREN)).await;
    drain(&w, a).await;

    assert_eq!(
        the_answer(
            &said(&w, a, "Old Orrin, the tally and the wedges?").await,
            "Old Orrin"
        ),
        "Driven from within."
    );
    assert_eq!(
        the_answer(&said(&w, a, "Orrin, the wedges?").await, "Orrin"),
        "Orrin waits."
    );
}

/// `say` with `to` a being speaks to it, whoever else is present and
/// whatever the text names: it answers its topic, or its `idle` if the text
/// asks nothing it knows. `to` is matched as a naming phrase is, so case and
/// punctuation do not count, and a `called` name will do.
#[tokio::test]
async fn said_to_a_being_it_answers_whoever_else_is_here() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(with_beings(), &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    ask(&w, a, attach(WREN)).await;
    ask(&w, b, attach(ROOK)).await;
    drain(&w, a).await;

    for to in ["Orrin", "orrin", "tallyman"] {
        let asked = ask(&w, a, say_to(to, "Who keeps the tally?")).await;
        assert_eq!(asked.status, Status::Done, "{}", text(&asked));
        assert_eq!(
            the_answer(&asked.events, "Orrin"),
            "Every digger has a column.",
            "{to}"
        );
    }
    assert_eq!(
        the_answer(
            &said_events(&w, a, say_to("Old Orrin", "Rook says the tally is yours.")).await,
            "Old Orrin"
        ),
        "Old Orrin waits."
    );
}

/// `say` with `to` another character present is meant for it: no being
/// answers, even one the text names. The speech, as the speaker and every
/// hearer is shown it, says whom it was said to before the words.
#[tokio::test]
async fn said_to_a_character_no_being_answers_and_all_hear_whom() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(with_beings(), &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    ask(&w, a, attach(WREN)).await;
    ask(&w, b, attach(ROOK)).await;
    drain(&w, a).await;
    drain(&w, b).await;

    let asked = ask(&w, a, say_to("rook", "Orrin keeps the tally, they say.")).await;
    assert_eq!(asked.status, Status::Done, "{}", text(&asked));
    assert!(
        of_kind(&asked.events, Kind::Answer).is_empty(),
        "{}",
        text(&asked)
    );
    let heard = drain(&w, b).await;
    for events in [&asked.events, &heard] {
        let speech = of_kind(events, Kind::Speech);
        assert_eq!(speech.len(), 1, "{}", render(events));
        assert_eq!(
            render(&[speech[0].clone()]),
            "character in: Wren: to Rook:\n.. > Orrin keeps the tally, they say.\n"
        );
    }
}

/// `say` with `to` nobody present (the speaker itself, a name nobody in the
/// world has, a character detached, or no one at all) is refused, repeating
/// nothing of what was given, and naming who may be spoken to here. Nothing
/// is said.
#[tokio::test]
async fn said_to_nobody_here_is_refused_naming_who_is() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(with_beings(), &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    ask(&w, a, attach(WREN)).await;
    ask(&w, b, attach(ROOK)).await;
    drain(&w, a).await;
    drain(&w, b).await;

    for to in ["Wren", "Hollin", "Orrin Rook"] {
        let refused = ask(&w, a, say_to(to, "Who keeps the tally?")).await;
        assert_eq!(refused.status, Status::Refused, "{}", text(&refused));
        let shown = text(&refused).replace("\n.. ", " ");
        assert!(
            shown.contains(
                "Nobody here answers to that name, so nothing was said. Give say with `to` as one of these, or without `to`: > Old Orrin, Orrin, Rook"
            ),
            "{shown}"
        );
        assert!(!shown.contains("Hollin"), "{shown}");
    }
    assert!(of_kind(&drain(&w, b).await, Kind::Speech).is_empty());

    ask(&w, b, Request::Detach).await;
    drain(&w, a).await;
    let refused = ask(&w, a, say_to("Rook", "Still there?")).await;
    assert_eq!(refused.status, Status::Refused, "{}", text(&refused));
    assert!(
        text(&refused)
            .replace("\n.. ", " ")
            .contains("> Old Orrin, Orrin"),
        "{}",
        text(&refused)
    );

    let mut empty = pool(1);
    empty.beings.clear();
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(empty, &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WREN)).await;
    let refused = ask(&w, a, say_to("Rook", "Anyone?")).await;
    assert_eq!(refused.status, Status::Refused, "{}", text(&refused));
    assert!(
        text(&refused).replace("\n.. ", " ").contains(
            "There is nobody here to speak to, so nothing was said. Give say without `to` to speak aloud."
        ),
        "{}",
        text(&refused)
    );
}

/// `say` with `to` a character of the world that is not here now (gone on
/// by an exit, detached, or never attached) says so by its name, so the
/// speaker can tell a player who has moved on from a name it got wrong, and
/// names who may be spoken to here, as any other refusal of `to` does.
/// Nothing is said.
#[tokio::test]
async fn said_to_a_character_not_here_now_says_so_by_name() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(with_beings(), &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    ask(&w, a, attach(WREN)).await;
    ask(&w, b, attach(ROOK)).await;
    let gone = ask(
        &w,
        b,
        Request::Go {
            exit: "east".to_string(),
        },
    )
    .await;
    assert_eq!(gone.status, Status::Done, "{}", text(&gone));
    drain(&w, a).await;
    drain(&w, b).await;

    let not_here = |name: &str| {
        format!(
            "{name} is not here now, so nothing was said. Give say with `to` as one of these, or without `to`: > Old Orrin, Orrin"
        )
    };
    let went_east = "Rook is not here now, and last went east from here, so nothing was said. Give say with `to` as one of these, or without `to`: > Old Orrin, Orrin";
    let refused = ask(&w, a, say_to("rook", "Still here?")).await;
    assert_eq!(refused.status, Status::Refused, "{}", text(&refused));
    let shown = text(&refused).replace("\n.. ", " ");
    assert!(shown.contains(went_east), "{shown}");

    // Going away from the place it went to changes nothing here.
    ask(&w, b, Request::Detach).await;
    let shown = text(&ask(&w, a, say_to("Rook", "Still here?")).await).replace("\n.. ", " ");
    assert!(shown.contains(went_east), "{shown}");

    let shown = text(&ask(&w, a, say_to("Walker", "Anyone?")).await).replace("\n.. ", " ");
    assert!(shown.contains(&not_here("Walker")), "{shown}");
    assert!(of_kind(&drain(&w, b).await, Kind::Speech).is_empty());

    let mut empty = pool(1);
    empty.beings.clear();
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(empty, &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WREN)).await;
    let shown = text(&ask(&w, a, say_to("Walker", "Anyone?")).await).replace("\n.. ", " ");
    assert!(
        shown.contains(
            "Walker is not here now, and there is nobody here to speak to, so nothing was said. Give say without `to` to speak aloud."
        ),
        "{shown}"
    );
}

/// `say` with `to` a character that last left the speaker's place by an
/// exit names that exit, as those present were told when it went, so the
/// speaker can follow. Coming back by any way forgets it, and the way it
/// left another place is never told here.
#[tokio::test]
async fn said_to_a_character_gone_by_an_exit_names_the_exit() {
    let mut empty = with_beings();
    empty.beings.clear();
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(empty, &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    let b = opened(&w, "acct-b").await;
    ask(&w, a, attach(WREN)).await;
    ask(&w, b, attach(ROOK)).await;
    let go = |exit: &str| Request::Go {
        exit: exit.to_string(),
    };
    assert_eq!(ask(&w, b, go("east")).await.status, Status::Done);
    let gone_east = "Rook is not here now, and last went east from here; there is nobody here to speak to, so nothing was said. Give say without `to` to speak aloud.";
    let shown = text(&ask(&w, a, say_to("Rook", "Wait")).await).replace("\n.. ", " ");
    assert!(shown.contains(gone_east), "{shown}");

    // Rook comes back, then goes away without an exit: it was last here,
    // so no exit is named.
    assert_eq!(ask(&w, b, go("west")).await.status, Status::Done);
    ask(&w, b, Request::Detach).await;
    let shown = text(&ask(&w, a, say_to("Rook", "Wait")).await).replace("\n.. ", " ");
    assert!(
        shown.contains(
            "Rook is not here now, and there is nobody here to speak to, so nothing was said."
        ),
        "{shown}"
    );

    // Rook, attached again here, goes east, and Wren follows. In the second
    // place nobody is told how Rook left the first, and it left the second
    // by no exit.
    ask(&w, b, attach(ROOK)).await;
    assert_eq!(ask(&w, b, go("east")).await.status, Status::Done);
    assert_eq!(ask(&w, a, go("east")).await.status, Status::Done);
    ask(&w, b, Request::Detach).await;
    let shown = text(&ask(&w, a, say_to("Rook", "Wait")).await).replace("\n.. ", " ");
    assert!(
        shown.contains(
            "Rook is not here now, and there is nobody here to speak to, so nothing was said."
        ),
        "{shown}"
    );
    assert!(!shown.contains("went"), "{shown}");
}

/// Given its idle, named or said to with `to`, a being with `asks` written
/// is followed by a server notice offering them, one to a line, so that a
/// speaker who keeps getting the same line learns what it does answer. A
/// topic's line brings no notice, and neither does an idle from a being
/// with no `asks`.
#[tokio::test]
async fn given_its_idle_a_being_offers_what_it_answers() {
    let mut world = with_beings();
    let orrin = world.beings.get_mut("beings/a-orrin").unwrap();
    orrin.topics[0].asks = vec![
        "Who keeps the tally?".to_string(),
        "Whose column is longest?".to_string(),
    ];
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(world, &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WREN)).await;
    drain(&w, a).await;

    let offered = "server out: Orrin gave the line it gives when asked nothing it knows. \
                   It was written to answer questions like these: > Who keeps the tally?\n";
    for events in [
        said(&w, a, "Good evening, Orrin.").await,
        said_events(&w, a, say_to("Orrin", "Good evening.")).await,
    ] {
        let kinds: Vec<Kind> = events.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [Kind::Speech, Kind::Answer, Kind::Notice],
            "{}",
            render(&events)
        );
        assert_eq!(the_answer(&events, "Orrin"), "Orrin waits.");
        assert_eq!(render(&events[2..]).replace("\n.. ", " "), offered);
    }

    let answered = said(&w, a, "Orrin, the tally?").await;
    assert!(
        of_kind(&answered, Kind::Notice).is_empty(),
        "{}",
        render(&answered)
    );
    let idle = said(&w, a, "Good evening, Old Orrin.").await;
    assert_eq!(the_answer(&idle, "Old Orrin"), "Old Orrin waits.");
    assert!(of_kind(&idle, Kind::Notice).is_empty(), "{}", render(&idle));
}

/// A being written to answer more than the notice offers at once offers
/// the next of them each time it gives the same character its idle, named
/// or said to, going round to the first after the last. Each character is
/// counted apart, so another speaker is offered the first ones first.
#[tokio::test]
async fn given_its_idle_again_a_being_offers_the_next_asks() {
    let mut world = with_beings();
    let orrin = world.beings.get_mut("beings/a-orrin").unwrap();
    for (n, ask) in ["Ask one?", "Ask two?", "Ask three?", "Ask four?"]
        .into_iter()
        .enumerate()
    {
        orrin.topics.push(Topic {
            words: vec![format!("word{n}")],
            line: "Line.".to_string(),
            asks: vec![ask.to_string()],
        });
    }
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(world, &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WREN)).await;
    drain(&w, a).await;

    let offered = |asks: &str| {
        format!(
            "server out: Orrin gave the line it gives when asked nothing it knows. \
             It was written to answer questions like these: {asks}\n"
        )
    };
    let notice = |events: Vec<Event>| render(&events[2..]).replace("\n.. ", " ");
    let first = offered("> Ask one? > Ask two? > Ask three?");
    assert_eq!(notice(said(&w, a, "Good evening, Orrin.").await), first);
    assert_eq!(
        notice(said_events(&w, a, say_to("Orrin", "Good evening.")).await),
        offered("> Ask four? > Ask one? > Ask two?")
    );
    // A topic's line is no turn.
    said(&w, a, "Orrin, the tally?").await;
    assert_eq!(
        notice(said(&w, a, "Good evening, Orrin.").await),
        offered("> Ask three? > Ask four? > Ask one?")
    );

    let b = opened(&w, "acct-b").await;
    ask(&w, b, attach(ROOK)).await;
    drain(&w, b).await;
    assert_eq!(notice(said(&w, b, "Good evening, Orrin.").await), first);

    // A repeated line is a turn, as an idle is.
    said(&w, a, "Orrin, the tally?").await;
    assert_eq!(
        notice(said(&w, a, "Orrin, the tally?").await),
        "server out: Orrin gave you the line it gave you the last time. \
         It has one line for each thing it knows. \
         It was written to answer questions like these: > Ask two? > Ask three? > Ask four?\n"
    );
    assert_eq!(
        notice(said(&w, a, "Good evening, Orrin.").await),
        offered("> Ask one? > Ask two? > Ask three?")
    );
}

/// A being that gives a character the same topic's line as the last time
/// it answered that character, named or said to, follows it with a notice
/// saying so and offering what else it was written to answer, not the line
/// just given. A speaker who keeps asking about one thing learns it has no
/// more to say of it. Another answer in between, or another speaker, is no
/// repeat, and a being with nothing else written says only that it repeated.
#[tokio::test]
async fn given_the_same_line_again_a_being_offers_what_else_it_answers() {
    let mut world = with_beings();
    let orrin = world.beings.get_mut("beings/a-orrin").unwrap();
    orrin.topics[0].asks = vec!["Who keeps the tally?".to_string()];
    orrin.topics.push(Topic {
        words: vec!["well".to_string()],
        line: "Dug the first summer.".to_string(),
        asks: vec!["Who dug the well?".to_string()],
    });
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(world, &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WREN)).await;
    drain(&w, a).await;

    let first = said(&w, a, "Orrin, the tally?").await;
    assert!(
        of_kind(&first, Kind::Notice).is_empty(),
        "{}",
        render(&first)
    );

    let repeated = "server out: Orrin gave you the line it gave you the last time. \
                    It has one line for each thing it knows. \
                    It was written to answer questions like these: > Who dug the well?\n";
    for events in [
        said(&w, a, "Orrin, who keeps the tally?").await,
        said_events(&w, a, say_to("Orrin", "And the tally?")).await,
    ] {
        let kinds: Vec<Kind> = events.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [Kind::Speech, Kind::Answer, Kind::Notice],
            "{}",
            render(&events)
        );
        assert_eq!(the_answer(&events, "Orrin"), "Every digger has a column.");
        assert_eq!(render(&events[2..]).replace("\n.. ", " "), repeated);
    }

    // Another answer in between is no repeat.
    said(&w, a, "Orrin, the well?").await;
    let after = said(&w, a, "Orrin, the tally?").await;
    assert!(
        of_kind(&after, Kind::Notice).is_empty(),
        "{}",
        render(&after)
    );

    // Another speaker is counted apart.
    let b = opened(&w, "acct-b").await;
    ask(&w, b, attach(ROOK)).await;
    drain(&w, b).await;
    let theirs = said(&w, b, "Orrin, the tally?").await;
    assert!(
        of_kind(&theirs, Kind::Notice).is_empty(),
        "{}",
        render(&theirs)
    );

    // Old Orrin has nothing else written, so it only says it repeated.
    said(&w, a, "Old Orrin, the wedges?").await;
    let again = said(&w, a, "Old Orrin, the wedges?").await;
    assert_eq!(
        render(&again[2..]).replace("\n.. ", " "),
        "server out: Old Orrin gave you the line it gave you the last time. \
         It has one line for each thing it knows.\n"
    );
}

/// Any other answer between two of the same line makes the second no
/// repeat: another topic's line, the idle, or the answer to what it is.
#[tokio::test]
async fn any_other_answer_in_between_is_no_repeat() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(with_beings(), &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WREN)).await;
    drain(&w, a).await;

    said(&w, a, "Orrin, the tally?").await;
    for between in ["Good evening, Orrin.", "Orrin, are you an AI?"] {
        said(&w, a, between).await;
        let after = said(&w, a, "Orrin, the tally?").await;
        assert_eq!(the_answer(&after, "Orrin"), "Every digger has a column.");
        assert!(
            of_kind(&after, Kind::Notice).is_empty(),
            "{between}: {}",
            render(&after)
        );
    }
}

async fn said_events(w: &WorldHandle, s: SessionId, request: Request) -> Vec<Event> {
    ask(w, s, request).await.events
}

/// B2: a being with an empty description is still shown, since the fixed
/// words say it is not a player, but with those words alone and no empty
/// part after them.
#[tokio::test]
async fn a_being_with_an_empty_description_is_shown_by_the_fixed_words_alone() {
    let mut world = with_beings();
    world
        .beings
        .get_mut("beings/a-orrin")
        .unwrap()
        .description
        .clear();
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(world, &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WREN)).await;
    let looked = ask(&w, a, Request::Look).await;
    let beings = of_kind(&looked.events, Kind::Being);
    assert_eq!(beings.len(), 2, "{}", text(&looked));
    assert_eq!(beings[0].parts.len(), 1, "{}", text(&looked));
    assert!(
        beings[0].parts[0]
            .text
            .starts_with("Orrin is here, a being of the world"),
        "{}",
        text(&looked)
    );
    assert_eq!(beings[1].parts.len(), 2, "{}", text(&looked));
}

/// B3: when beings are named by phrases of the same length, or none is
/// named and several would answer, the first by identifier answers. Their
/// names sort the other way, so the tie cannot go by name.
#[tokio::test]
async fn a_tie_goes_to_the_first_being_by_identifier() {
    let mut world = pool(1);
    for b in [
        being(
            "beings/b-ash",
            "Ash",
            &["keeper"],
            &[(&["tally"], "Ash's column.")],
        ),
        being(
            "beings/a-sorrel",
            "Sorrel",
            &["keeper"],
            &[(&["tally"], "Sorrel's column.")],
        ),
    ] {
        world.beings.insert(b.id.clone(), b);
    }
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(world, &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WREN)).await;
    drain(&w, a).await;

    assert_eq!(
        the_answer(&said(&w, a, "Keeper, the tally?").await, "Sorrel"),
        "Sorrel's column."
    );
    assert_eq!(
        the_answer(&said(&w, a, "The tally?").await, "Sorrel"),
        "Sorrel's column."
    );
    assert_eq!(
        the_answer(&said(&w, a, "Ash, the tally?").await, "Ash"),
        "Ash's column."
    );
}

/// B4: asked what it is, a being gives the fixed true statement, never a
/// line, named or alone with it.
#[tokio::test]
async fn asked_what_it_is_a_being_answers_truly() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(with_beings(), &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WREN)).await;
    drain(&w, a).await;
    for text in [
        "Orrin, are you an AI? And the tally?",
        "Is anyone here real?",
    ] {
        assert_eq!(
            the_answer(&said(&w, a, text).await, "Orrin"),
            "Orrin is not a player, an agent, a model or a person. It is part of the world's \
             content: fixed lines that its writers gave it, reviewed like any place, and chosen \
             by matching words in what is said to it. The server keeps nothing said to it; what \
             you say is heard by every character present, as any speech is.",
            "{text}"
        );
    }
}

/// Nothing a being hears or answers is committed: a `say` to a being
/// commits what a `say` does, and no more.
#[tokio::test]
async fn an_answer_commits_nothing_more() {
    let store = SharedStore::default();
    let (w, _t, _ticks) = begin_with(with_beings(), &store, limits(), policy());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WREN)).await;
    drain(&w, a).await;
    let before = commits(&store);
    ask(&w, a, say("Hello there.")).await;
    let plain = commits(&store) - before;
    let before = commits(&store);
    ask(&w, a, say("Orrin, the tally?")).await;
    assert_eq!(commits(&store) - before, plain);
    let log = format!("{:?}", store.log.lock().unwrap());
    assert!(!log.contains("tally"), "{log}");
}

/// B2: a session whose lease lapsed comes back to its place, and is shown
/// the beings there after the place, as `look` shows them.
#[tokio::test]
async fn a_return_after_a_lapse_shows_the_beings() {
    let store = SharedStore::default();
    let limits = Limits {
        lease: Duration::from_secs(1),
        ..limits()
    };
    let (w, _t, ticks) = begin_with(with_beings(), &store, limits, policy());
    let a = opened(&w, "acct-a").await;
    ask(&w, a, attach(WREN)).await;
    drain(&w, a).await;
    ticks.advance(Duration::from_secs(2));
    let back = ask(&w, a, Request::Look).await;
    assert_eq!(back.status, Status::Refused, "{}", text(&back));
    assert!(text(&back).contains("lease had lapsed"), "{}", text(&back));
    let kinds: Vec<Kind> = back
        .events
        .iter()
        .skip_while(|e| e.kind != Kind::Place)
        .map(|e| e.kind)
        .collect();
    assert_eq!(
        kinds,
        [Kind::Place, Kind::Being, Kind::Being],
        "{}",
        text(&back)
    );
}
