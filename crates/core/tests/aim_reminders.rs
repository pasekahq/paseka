//! Reminders of the core's goals in the goal nudges' channel (ADR-0143, "Core goals in the
//! channel"): the host's `goals_context` and `goals_nudged` over goals created through the store,
//! with a fake clock. Synthetic data only.

#![allow(missing_docs, clippy::unwrap_used)]

mod common;

use std::path::PathBuf;
use std::sync::Arc;

use common::inbox::{inbox_event, serve_inbox};
use common::{
    AIM_AT, DAY, Scratch, aim, aim_host, cause, entry, goal, mail, offered_aim, stage_goal_gap,
    turned_on_before_today,
};
use paseka_contracts::generated::c12::RefusalCode;
use paseka_contracts::plugin_client::{
    AimWhy, GoalNudgedAim, GoalNudgedItem, GoalsNone, GoalsNudgedOutcome,
};
use paseka_core::plugins::aims::{Actor, Aims, By, NewAim, State, Step, Who};
use paseka_core::plugins::host::now;
use paseka_core::plugins::{Host, Settings, mcp};
use serde_json::{Value, json};

const HOUR: i64 = 3_600;

#[test]
fn a_step_the_owner_owns_reminds_one_two_and_four_days_after_it_was_set_then_weekly() {
    let scratch = Scratch::new();
    let t = AIM_AT;
    let (host, mut store) = aim_host(&scratch, t);
    let step = Step {
        text: "call the synthetic bank".to_owned(),
        who: Who::Owner,
    };
    let new = NewAim {
        next_step: Some(&step),
        ..aim("a synthetic account is open")
    };
    let by = By::Actor(Actor::Owner);
    let id = store
        .create(&new, &cause(by, "the user set it", 0), None)
        .unwrap()
        .id;
    for days in [1, 2, 4, 11, 18] {
        let at = t + days * DAY;
        assert_eq!(
            host.goals_context(at - HOUR / 2, "en").none,
            Some(GoalsNone::NoGaps),
            "before day {days}"
        );
        let (offer, goal) = offered_aim(&host, at);
        assert_eq!((goal.id, goal.why), (id, AimWhy::Step), "day {days}");
        assert_eq!(
            goal.next_step.map(|s| s.text).as_deref(),
            Some("call the synthetic bank")
        );
        let used = host.goals_nudged(&offer, true, at + 60).unwrap();
        assert_eq!(
            used.items,
            [GoalNudgedItem::Aim(GoalNudgedAim {
                id,
                why: AimWhy::Step,
                outcome: GoalsNudgedOutcome::Used
            })]
        );
    }
}

#[test]
fn a_due_day_reminds_the_day_before_and_on_the_day() {
    let scratch = Scratch::new();
    let t = AIM_AT;
    let (host, mut store) = aim_host(&scratch, t);
    let due = host.day_of(t + 2 * DAY);
    let new = NewAim {
        due: Some(&due),
        ..aim("a synthetic form is filed")
    };
    let letter = mail(1);
    let id = store
        .create(
            &new,
            &cause(By::Source(&letter), "the letter names a day", 0),
            None,
        )
        .unwrap()
        .id;
    assert_eq!(
        host.goals_context(t, "en").none,
        Some(GoalsNone::NoGaps),
        "two days before"
    );
    for days in [1, 2] {
        let at = t + days * DAY;
        let (offer, goal) = offered_aim(&host, at);
        assert_eq!(
            (goal.id, goal.why, goal.due.as_deref()),
            (id, AimWhy::Due, Some(due.as_str())),
            "day {days}"
        );
        host.goals_nudged(&offer, true, at + 60).unwrap();
        assert_eq!(
            host.goals_context(at + 5 * HOUR, "en").none,
            Some(GoalsNone::NoGaps),
            "once on day {days}"
        );
    }
    assert_eq!(
        host.goals_context(t + 3 * DAY, "en").none,
        Some(GoalsNone::NoGaps),
        "the day after"
    );
}

#[test]
fn a_step_of_someone_else_reminds_only_when_its_goal_moved_or_was_silent_for_long() {
    let scratch = Scratch::new();
    let t = AIM_AT;
    let (host, mut store) = aim_host(&scratch, t);
    let step = Step {
        text: "the synthetic bank answers".to_owned(),
        who: Who::ThirdParty,
    };
    let new = NewAim {
        next_step: Some(&step),
        ..aim("a synthetic account is open")
    };
    let by = By::Actor(Actor::Agent);
    let id = store
        .create(&new, &cause(by, "the agent found it", 0), None)
        .unwrap()
        .id;
    assert_eq!(
        host.goals_context(t + DAY, "en").none,
        Some(GoalsNone::NoGaps),
        "no cadence"
    );
    let letter = mail(2);
    let news = "the synthetic bank asked for a form";
    store
        .append(id, &entry(news, Some(&letter), 24 * 60 + 60))
        .unwrap();
    let (offer, goal) = offered_aim(&host, t + DAY + 2 * HOUR);
    assert_eq!((goal.id, goal.why), (id, AimWhy::Movement));
    assert_eq!(goal.news.as_deref(), Some(news));
    let used_at = t + DAY + 2 * HOUR + 60;
    host.goals_nudged(&offer, true, used_at).unwrap();
    assert_eq!(
        host.goals_context(t + DAY + 7 * HOUR, "en").none,
        Some(GoalsNone::NoGaps),
        "the news was told"
    );
    assert_eq!(
        host.goals_context(used_at + 14 * DAY - HOUR, "en").none,
        Some(GoalsNone::NoGaps),
        "not silent for 14 days yet"
    );
    let (_, goal) = offered_aim(&host, used_at + 14 * DAY);
    assert_eq!((goal.id, goal.why), (id, AimWhy::Silence));
}

#[test]
fn news_added_between_an_offer_and_its_report_is_offered_next() {
    let scratch = Scratch::new();
    let t = AIM_AT;
    let (host, mut store) = aim_host(&scratch, t);
    let step = Step {
        text: "the synthetic bank answers".to_owned(),
        who: Who::ThirdParty,
    };
    let new = NewAim {
        next_step: Some(&step),
        ..aim("a synthetic account is open")
    };
    let by = By::Actor(Actor::Agent);
    let id = store
        .create(&new, &cause(by, "the agent found it", 0), None)
        .unwrap()
        .id;
    // The reminders see the goal without news first.
    assert_eq!(
        host.goals_context(t + HOUR, "en").none,
        Some(GoalsNone::NoGaps)
    );
    let letter = mail(2);
    let (told, added) = ("the bank asked for a form", "the bank has the form");
    store.append(id, &entry(told, Some(&letter), 120)).unwrap();
    let at = t + 3 * HOUR;
    let (offer, goal) = offered_aim(&host, at);
    assert_eq!((goal.id, goal.news.as_deref()), (id, Some(told)));
    store.append(id, &entry(added, Some(&letter), 181)).unwrap();
    host.goals_nudged(&offer, true, at + 120).unwrap();

    let (offer, goal) = offered_aim(&host, t + DAY);
    assert_eq!(
        (goal.id, goal.why, goal.news.as_deref()),
        (id, AimWhy::Movement, Some(added))
    );
    host.goals_nudged(&offer, true, t + DAY + 60).unwrap();
    assert_eq!(
        host.goals_context(t + DAY + 7 * HOUR, "en").none,
        Some(GoalsNone::NoGaps),
        "both were told"
    );

    // The same with a reminder that tells no news: an answer added after "silence" was offered.
    let at = t + 16 * DAY;
    let (offer, goal) = offered_aim(&host, at);
    assert_eq!((goal.id, goal.why), (id, AimWhy::Silence));
    let answer = "the bank answered";
    let minutes = (at - t) / 60 + 1;
    store
        .append(id, &entry(answer, Some(&letter), minutes))
        .unwrap();
    host.goals_nudged(&offer, true, at + 120).unwrap();
    let (offer, goal) = offered_aim(&host, at + DAY);
    assert_eq!(
        (goal.id, goal.why, goal.news.as_deref()),
        (id, AimWhy::Movement, Some(answer))
    );

    // What the owner says in the offer's own turn does not come back as news.
    let said = "chat:owner_tool:1";
    let minutes = (at + DAY - t) / 60 + 1;
    store
        .append(id, &entry("the user called the bank", Some(said), minutes))
        .unwrap();
    host.goals_nudged(&offer, true, at + DAY + 120).unwrap();
    assert_eq!(
        host.goals_context(at + 2 * DAY, "en").none,
        Some(GoalsNone::NoGaps)
    );
}

#[test]
fn the_first_sight_of_many_goals_is_stored_in_one_commit() {
    let scratch = Scratch::new();
    let t = AIM_AT;
    let (host, mut store) = aim_host(&scratch, t);
    let by = By::Actor(Actor::Owner);
    let mut last = 0;
    for n in 0..30 {
        let gist = format!("synthetic goal {n}");
        last = store
            .create(&aim(&gist), &cause(by, "the user set it", 0), None)
            .unwrap()
            .id;
    }
    let registry = rusqlite::Connection::open(host.settings().state.join("host.sqlite")).unwrap();
    let marks = || -> i64 {
        registry
            .query_row("SELECT count(*) FROM aim_reminder", [], |r| r.get(0))
            .unwrap()
    };
    // The write of the last goal fails: with a commit for each goal the others would be stored.
    registry
        .execute_batch(&format!(
            "CREATE TRIGGER refuse BEFORE INSERT ON aim_reminder WHEN NEW.aim_id = {last}
             BEGIN SELECT RAISE(ABORT, 'refused'); END;"
        ))
        .unwrap();
    assert_eq!(host.due_aims(t + 60), []);
    assert_eq!(marks(), 0);
    registry.execute_batch("DROP TRIGGER refuse").unwrap();
    assert_eq!(host.due_aims(t + 60), []);
    assert_eq!(marks(), 30);
}

#[test]
fn a_goal_of_someone_else_created_with_an_entry_reminds_only_after_a_new_one() {
    let scratch = Scratch::new();
    let t = AIM_AT;
    let (host, mut store) = aim_host(&scratch, t);
    let step = Step {
        text: "the synthetic office replies".to_owned(),
        who: Who::ThirdParty,
    };
    let new = NewAim {
        next_step: Some(&step),
        ..aim("a synthetic permit is issued")
    };
    let letter = mail(4);
    let id = store
        .create(
            &new,
            &cause(By::Source(&letter), "the letter asks for it", 0),
            None,
        )
        .unwrap()
        .id;
    store
        .append(
            id,
            &entry("the synthetic office opened a case", Some(&letter), 0),
        )
        .unwrap();
    assert_eq!(
        host.goals_context(t + HOUR, "en").none,
        Some(GoalsNone::NoGaps),
        "the initial entry is seen"
    );
    let reply = mail(5);
    let news = "the synthetic office asked for a photo";
    store.append(id, &entry(news, Some(&reply), 120)).unwrap();
    let (_, goal) = offered_aim(&host, t + 3 * HOUR);
    assert_eq!(
        (goal.id, goal.why, goal.news.as_deref()),
        (id, AimWhy::Movement, Some(news))
    );
}

#[test]
fn a_skipped_reminder_stays_due_and_only_a_used_one_moves_the_goal_on() {
    let scratch = Scratch::new();
    let t = AIM_AT;
    let (host, mut store) = aim_host(&scratch, t);
    let step = Step {
        text: "sign the synthetic form".to_owned(),
        who: Who::Owner,
    };
    let new = NewAim {
        next_step: Some(&step),
        ..aim("a synthetic form is filed")
    };
    let by = By::Actor(Actor::Owner);
    let id = store
        .create(&new, &cause(by, "the user set it", 0), None)
        .unwrap()
        .id;
    let at = t + DAY;
    let (offer, _) = offered_aim(&host, at);
    let skipped = host.goals_nudged(&offer, false, at + 60).unwrap();
    assert_eq!(
        skipped.items,
        [GoalNudgedItem::Aim(GoalNudgedAim {
            id,
            why: AimWhy::Step,
            outcome: GoalsNudgedOutcome::Skipped
        })]
    );
    assert_eq!(
        host.goals_context(at + 20 * 60, "en").none,
        Some(GoalsNone::SkipPause)
    );
    // After the pause the goal is offered again; left unreported, the offer counts as skipped.
    let (_, goal) = offered_aim(&host, at + 31 * 60);
    assert_eq!((goal.id, goal.why), (id, AimWhy::Step));
    let again = at + 31 * 60 + 10 * 60 + 30 * 60;
    let (offer, goal) = offered_aim(&host, again);
    assert_eq!((goal.id, goal.why), (id, AimWhy::Step));
    host.goals_nudged(&offer, true, again + 60).unwrap();
    assert_eq!(
        host.goals_context(at + 6 * HOUR, "en").none,
        Some(GoalsNone::NoGaps),
        "used: the next reminder is the second day's"
    );
    let (_, goal) = offered_aim(&host, t + 2 * DAY);
    assert_eq!(goal.id, id);
}

#[test]
fn goal_reminders_and_plugin_gaps_share_one_daily_budget() {
    let scratch = Scratch::new();
    let t = now();
    let (host, mut store) = aim_host(&scratch, t);
    host.set_core_setting("goal_nudges_min_gap_hours", "1", "en")
        .unwrap();
    assert_eq!(host.nudging().max_per_day, 2);
    host.enable("fake", "en").unwrap();
    turned_on_before_today(&host, "fake");
    let today = host.day_of(t);
    let new = NewAim {
        due: Some(&today),
        ..aim("a synthetic parcel is collected")
    };
    let by = By::Actor(Actor::Owner);
    let first = store
        .create(&new, &cause(by, "the user set it", 0), None)
        .unwrap()
        .id;
    // The goal alone: the plugin has no gap yet.
    let (offer, goal) = offered_aim(&host, t);
    assert_eq!((goal.id, goal.why), (first, AimWhy::Due));
    host.goals_nudged(&offer, true, t + 60).unwrap();
    // Then the plugin's gap alone: the goal was reminded of today.
    stage_goal_gap(&scratch);
    host.refresh_all_goals();
    let offer = host
        .goals_context(t + HOUR + 120, "en")
        .offer
        .expect("the plugin's gap");
    let gaps: Vec<&str> = offer
        .items
        .iter()
        .map(|i| i.gap().map_or("a goal", |g| g.label.as_str()))
        .collect();
    assert_eq!(gaps, ["steps"]);
    host.goals_nudged(&offer.id, true, t + HOUR + 180).unwrap();
    // A goal of someone else moved, but one used reminder and one used gap are the day's N = 2.
    let step = Step {
        text: "the synthetic office replies".to_owned(),
        who: Who::ThirdParty,
    };
    let moved = NewAim {
        next_step: Some(&step),
        ..aim("a synthetic permit is issued")
    };
    let second = store
        .create(&moved, &cause(by, "the user set it", 0), None)
        .unwrap()
        .id;
    assert_eq!(
        host.goals_context(t + 2 * HOUR + 200, "en").none,
        Some(GoalsNone::MaxPerDay)
    );
    let letter = mail(3);
    store
        .append(
            second,
            &entry("the synthetic office wrote back", Some(&letter), 1),
        )
        .unwrap();
    assert_eq!(
        host.goals_context(t + 2 * HOUR + 240, "en").none,
        Some(GoalsNone::MaxPerDay)
    );
    // One more a day: the goal comes first, the gap after it.
    host.set_core_setting("goal_nudges_max_per_day", "3", "en")
        .unwrap();
    let offer = host
        .goals_context(t + 2 * HOUR + 300, "en")
        .offer
        .expect("the third of the day");
    assert_eq!(
        offer.items[0].aim().map(|g| (g.id, g.why)),
        Some((second, AimWhy::Movement))
    );
    assert_eq!(
        offer.items[1].gap().map(|g| g.label.as_str()),
        Some("steps")
    );
}

#[test]
fn goal_reminders_keep_the_quiet_window_and_the_last_call() {
    let scratch = Scratch::new();
    let t = AIM_AT;
    let (host, mut store) = aim_host(&scratch, t);
    let today = host.day_of(t);
    let new = NewAim {
        due: Some(&today),
        ..aim("a synthetic parcel is collected")
    };
    let by = By::Actor(Actor::Owner);
    let id = store
        .create(&new, &cause(by, "the user set it", 0), None)
        .unwrap()
        .id;
    // `t` is an hour into a waking window of 15 hours: the quiet window ended an hour before it,
    // and the last call is two hours before the next one starts.
    assert_eq!(
        host.goals_context(t - HOUR - 60, "en").none,
        Some(GoalsNone::Quiet)
    );
    assert_eq!(
        host.goals_context(t + 12 * HOUR, "en").none,
        Some(GoalsNone::LastCall)
    );
    let (_, goal) = offered_aim(&host, t);
    assert_eq!((goal.id, goal.why), (id, AimWhy::Due));
}

#[test]
fn only_open_draft_and_looks_done_goals_remind() {
    let scratch = Scratch::new();
    let t = AIM_AT;
    let (host, mut store) = aim_host(&scratch, t);
    host.set_core_setting("goal_nudges_max_per_day", "6", "en")
        .unwrap();
    host.set_core_setting("goal_nudges_min_gap_hours", "1", "en")
        .unwrap();
    let today = host.day_of(t);
    let by = By::Actor(Actor::Owner);
    let mut live = Vec::new();
    for (gist, created, then) in [
        ("a synthetic trip is booked", State::Open, Some(State::Done)),
        (
            "a synthetic gym is joined",
            State::Draft,
            Some(State::Rejected),
        ),
        ("a synthetic visa is issued", State::Draft, None),
        (
            "a synthetic car is sold",
            State::Open,
            Some(State::LooksDone),
        ),
        ("a synthetic flat is let", State::Open, None),
    ] {
        let new = NewAim {
            due: Some(&today),
            state: created,
            ..aim(gist)
        };
        let id = store
            .create(&new, &cause(by, "the user set it", 0), None)
            .unwrap()
            .id;
        if let Some(state) = then {
            store
                .set_state(id, state, &cause(by, "the user said so", 1))
                .unwrap();
        }
        if !matches!(then, Some(State::Done | State::Rejected)) {
            live.push(id);
        }
    }
    let mut reminded = Vec::new();
    let mut at = t;
    for _ in 0..live.len() {
        let (offer, goal) = offered_aim(&host, at);
        reminded.push(goal.id);
        host.goals_nudged(&offer, true, at + 1).unwrap();
        at += HOUR + 60;
    }
    assert_eq!(reminded, live);
    assert_eq!(
        host.goals_context(at, "en").none,
        Some(GoalsNone::NoGaps),
        "done and rejected never remind"
    );
}

#[test]
fn the_switch_turns_goal_reminders_off_and_leaves_plugin_gaps_on() {
    let scratch = Scratch::new();
    let t = now();
    let (host, mut store) = aim_host(&scratch, t);
    host.enable("fake", "en").unwrap();
    turned_on_before_today(&host, "fake");
    stage_goal_gap(&scratch);
    host.refresh_all_goals();
    let today = host.day_of(t);
    let new = NewAim {
        due: Some(&today),
        ..aim("a synthetic parcel is collected")
    };
    let by = By::Actor(Actor::Owner);
    let id = store
        .create(&new, &cause(by, "the user set it", 0), None)
        .unwrap()
        .id;
    host.set_core_setting("aim_reminders", "false", "en")
        .unwrap();
    let offer = host.goals_context(t, "en").offer.expect("the plugin's gap");
    let kinds: Vec<Option<&str>> = offer
        .items
        .iter()
        .map(|i| i.gap().map(|g| g.label.as_str()))
        .collect();
    assert_eq!(kinds, [Some("steps")]);
    host.goals_nudged(&offer.id, false, t + 1).unwrap();
    host.set_core_setting("aim_reminders", "true", "en")
        .unwrap();
    let offer = host
        .goals_context(t + 31 * 60, "en")
        .offer
        .expect("the goal and the gap");
    assert_eq!(offer.items[0].aim().map(|g| g.id), Some(id));
    assert_eq!(
        offer.items[1].gap().map(|g| g.label.as_str()),
        Some("steps")
    );
    assert_eq!(offer.items.len(), 2);
}

#[test]
fn the_cadence_is_core_settings_with_defaults_checked_and_in_force() {
    let scratch = Scratch::new();
    let t = AIM_AT;
    let (host, mut store) = aim_host(&scratch, t);
    let settings = host.core_settings("en");
    let shown = |key: &str| {
        settings
            .iter()
            .find(|s| s.key == key)
            .map(|s| (s.default.as_str(), s.value.as_str()))
    };
    for (key, default) in [
        ("aim_reminders", "true"),
        ("aim_reminders_step_days", "1,2,4"),
        ("aim_reminders_step_every_days", "7"),
        ("aim_reminders_due_days", "0,1"),
        ("aim_reminders_silence_days", "14"),
        ("aim_reminders_still_needed_days", "3,7,14,30"),
    ] {
        assert_eq!(shown(key), Some((default, default)), "{key}");
    }
    for (key, value) in [
        ("aim_reminders", "maybe"),
        ("aim_reminders_step_days", "0"),
        ("aim_reminders_step_days", "1,x"),
        ("aim_reminders_step_every_days", "0"),
        ("aim_reminders_due_days", "31"),
        ("aim_reminders_silence_days", "366"),
        ("aim_reminders_still_needed_days", "0,3"),
    ] {
        assert_eq!(
            host.set_core_setting(key, value, "en").unwrap_err().code,
            RefusalCode::Invalid,
            "{key} = {value}"
        );
    }
    let days = host
        .set_core_setting("aim_reminders_step_days", "5, 3,3", "en")
        .unwrap();
    assert_eq!(days.value, "3,5");
    host.set_core_setting("aim_reminders_step_every_days", "2", "en")
        .unwrap();
    let step = Step {
        text: "send the synthetic form".to_owned(),
        who: Who::Owner,
    };
    let new = NewAim {
        next_step: Some(&step),
        ..aim("a synthetic form is filed")
    };
    let by = By::Actor(Actor::Owner);
    let id = store
        .create(&new, &cause(by, "the user set it", 0), None)
        .unwrap()
        .id;
    for days in [3, 5, 7] {
        assert_eq!(
            host.goals_context(t + (days - 1) * DAY, "en").none,
            Some(GoalsNone::NoGaps),
            "day {}",
            days - 1
        );
        let (offer, goal) = offered_aim(&host, t + days * DAY + HOUR);
        assert_eq!((goal.id, goal.why), (id, AimWhy::Step), "day {days}");
        host.goals_nudged(&offer, true, t + days * DAY + HOUR + 60)
            .unwrap();
    }
    // The agent's tool sets them as it sets the goal nudges'.
    let off = host
        .agent_goal_nudges(
            json!({"set": {"aim_reminders": false}})
                .as_object()
                .unwrap(),
            "en",
        )
        .unwrap();
    assert_eq!(off["changed"], json!(["aim_reminders"]));
    assert_eq!(
        host.goals_context(t + 9 * DAY + HOUR, "en").none,
        Some(GoalsNone::NoGaps)
    );
}

/// [`aim_host`] with an owner inbox served in `scratch`, and the inbox's root.
fn aim_host_with_inbox(scratch: &Scratch, t: i64) -> (Host, Aims, PathBuf) {
    let (host, store) = aim_host(scratch, t);
    let (root, socket) = serve_inbox(&scratch.0);
    let settings = Settings {
        inbox: Some((root.clone(), socket)),
        ..host.settings().clone()
    };
    drop(host);
    (Host::open(settings).expect("the host"), store, root)
}

/// The id of the due-day message of the logical day of `at`.
fn due_event(host: &Host, at: i64) -> String {
    format!("core:goals:{}:due", host.day_of(at))
}

#[test]
fn a_draft_asks_whether_it_is_still_needed_less_often_each_time() {
    let scratch = Scratch::new();
    let t = AIM_AT;
    let (host, mut store) = aim_host(&scratch, t);
    let new = NewAim {
        state: State::Draft,
        ..aim("a synthetic gym is joined")
    };
    let by = By::Actor(Actor::Agent);
    let id = store
        .create(&new, &cause(by, "the agent found it", 0), None)
        .unwrap()
        .id;
    // Days from the creation, then from each used ask: 3, 7, 14, then every 30.
    let mut since = t;
    for days in [3, 7, 14, 30, 30] {
        let at = since + days * DAY;
        assert_eq!(
            host.goals_context(at - HOUR / 2, "en").none,
            Some(GoalsNone::NoGaps),
            "before the ask after {days} days"
        );
        let (offer, goal) = offered_aim(&host, at);
        assert_eq!((goal.id, goal.why), (id, AimWhy::StillNeeded), "{days}");
        host.goals_nudged(&offer, true, at + 60).unwrap();
        since = at + 60;
    }
    assert_eq!(store.get(id).unwrap().state, State::Draft);
}

#[test]
fn a_skipped_still_needed_ask_stays_due_and_silence_never_closes_the_draft() {
    let scratch = Scratch::new();
    let t = AIM_AT;
    let (host, mut store) = aim_host(&scratch, t);
    let new = NewAim {
        state: State::Draft,
        ..aim("a synthetic visa is issued")
    };
    let letter = mail(6);
    let id = store
        .create(
            &new,
            &cause(By::Source(&letter), "the letter asks", 0),
            None,
        )
        .unwrap()
        .id;
    let at = t + 3 * DAY;
    let (offer, _) = offered_aim(&host, at);
    let skipped = host.goals_nudged(&offer, false, at + 60).unwrap();
    assert_eq!(
        skipped.items,
        [GoalNudgedItem::Aim(GoalNudgedAim {
            id,
            why: AimWhy::StillNeeded,
            outcome: GoalsNudgedOutcome::Skipped
        })]
    );
    let (_, goal) = offered_aim(&host, at + 31 * 60);
    assert_eq!((goal.id, goal.why), (id, AimWhy::StillNeeded));
    // A year of silence: never answered, the ask stays due and the draft stays a draft.
    let (_, goal) = offered_aim(&host, t + 365 * DAY);
    assert_eq!((goal.id, goal.why), (id, AimWhy::StillNeeded));
    assert_eq!(store.get(id).unwrap().state, State::Draft);
}

#[test]
fn a_goal_the_run_closed_is_reported_once_and_a_reopened_or_user_closed_one_never() {
    let scratch = Scratch::new();
    let t = AIM_AT;
    let (host, mut store) = aim_host(&scratch, t);
    let owner = By::Actor(Actor::Owner);
    let mut ids = Vec::new();
    for (n, gist) in [
        (7, "a synthetic account is open"),
        (8, "a synthetic card is issued"),
        (9, "a synthetic loan is repaid"),
    ] {
        let id = store
            .create(&aim(gist), &cause(owner, "the user set it", 0), None)
            .unwrap()
            .id;
        // The reminders see the goal open before the run closes it.
        host.due_aims(t);
        let letter = mail(n);
        let line = format!("the synthetic bank confirmed: {gist}");
        let closed = cause(By::Source(&letter), "the goals' run, direct fact", 1);
        store.set_state(id, State::Done, &closed).unwrap();
        store.append(id, &entry(&line, Some(&letter), 1)).unwrap();
        ids.push(id);
    }
    let [run, reopened, by_user] = ids[..] else {
        panic!("{ids:?}")
    };
    store
        .set_state(reopened, State::Open, &cause(owner, "not done", 2))
        .unwrap();
    store
        .set_state(by_user, State::Open, &cause(owner, "not done", 2))
        .unwrap();
    store
        .set_state(by_user, State::Done, &cause(owner, "the user closed it", 3))
        .unwrap();
    let at = t + HOUR;
    let (offer, goal) = offered_aim(&host, at);
    assert_eq!((goal.id, goal.why), (run, AimWhy::Closed));
    assert_eq!(
        (goal.news.as_deref(), goal.link.as_deref()),
        (
            Some("the synthetic bank confirmed: a synthetic account is open"),
            Some(mail(7).as_str())
        )
    );
    assert_eq!((goal.next_step, goal.due), (None, None));
    host.goals_nudged(&offer, false, at + 60).unwrap();
    let (offer, goal) = offered_aim(&host, at + 31 * 60);
    assert_eq!(
        (goal.id, goal.why),
        (run, AimWhy::Closed),
        "a skip keeps it due"
    );
    host.goals_nudged(&offer, true, at + 32 * 60).unwrap();
    assert_eq!(
        host.goals_context(at + 5 * HOUR, "en").none,
        Some(GoalsNone::NoGaps),
        "reported once; a reopened goal and the user's closure are not"
    );
}

#[test]
fn the_due_day_message_goes_once_on_the_due_day_only() {
    let scratch = Scratch::new();
    let t = AIM_AT;
    let (host, mut store, root) = aim_host_with_inbox(&scratch, t);
    let owner = By::Actor(Actor::Owner);
    let mut due_on = |days: i64, gist: &str| {
        let due = host.day_of(t + days * DAY);
        let new = NewAim {
            due: Some(&due),
            ..aim(gist)
        };
        store
            .create(&new, &cause(owner, "the user set it", 0), None)
            .unwrap()
            .id
    };
    let parcel = due_on(1, "a synthetic parcel is collected");
    due_on(2, "a synthetic form is filed");
    let replied = due_on(4, "a synthetic permit is renewed");
    // The day before: no message, only the reply line.
    let check = host.lone_at(t);
    assert_eq!(host.due_message(check - 60), Some(check));
    host.due_message(check);
    assert_eq!(inbox_event(&root, &due_event(&host, t)).0, None);
    // On the due day at the check: one message, then none again that day.
    let check = host.lone_at(t + DAY);
    let next = host.due_message(check).unwrap();
    assert_eq!(next, host.lone_at(t + 2 * DAY));
    let (packet, n) = inbox_event(&root, &due_event(&host, check));
    assert_eq!(n, 1);
    let packet = packet.unwrap();
    assert_eq!(packet["kind"], json!("goal_nudge"));
    let payload: Value = serde_json::from_str(packet["payload"].as_str().unwrap()).unwrap();
    let items = payload["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{payload}");
    assert_eq!(
        (&items[0]["kind"], &items[0]["id"], &items[0]["why"]),
        (&json!("aim"), &json!(parcel), &json!("due"))
    );
    assert_eq!(host.due_message(check + 60), Some(next));
    assert_eq!(
        host.goals_context(check + 30 * 60, "en").none,
        Some(GoalsNone::MinGap),
        "it counts as the day's used nudge"
    );
    // A check the host first makes in the quiet window is missed, and the day after has none.
    host.due_message(t + 2 * DAY + 15 * HOUR);
    assert_eq!(inbox_event(&root, &due_event(&host, t + 2 * DAY)).0, None);
    host.due_message(host.lone_at(t + 3 * DAY));
    assert_eq!(inbox_event(&root, &due_event(&host, t + 3 * DAY)).0, None);
    // A due-day reminder used in a reply leaves no message.
    let (offer, goal) = offered_aim(&host, t + 4 * DAY);
    assert_eq!((goal.id, goal.why), (replied, AimWhy::Due));
    host.goals_nudged(&offer, true, t + 4 * DAY + 60).unwrap();
    host.due_message(host.lone_at(t + 4 * DAY));
    assert_eq!(inbox_event(&root, &due_event(&host, t + 4 * DAY)).0, None);
    assert_eq!(
        inbox_event(&root, &due_event(&host, t + DAY)).1,
        1,
        "one in all"
    );
}

#[test]
fn a_closing_report_and_the_due_day_message_share_n_with_plugin_gaps() {
    let scratch = Scratch::new();
    let t = now();
    let (host, mut store, root) = aim_host_with_inbox(&scratch, t);
    host.set_core_setting("goal_nudges_min_gap_hours", "1", "en")
        .unwrap();
    host.enable("fake", "en").unwrap();
    turned_on_before_today(&host, "fake");
    stage_goal_gap(&scratch);
    host.refresh_all_goals();
    let owner = By::Actor(Actor::Owner);
    let closed = store
        .create(
            &aim("a synthetic account is open"),
            &cause(owner, "the user set it", 0),
            None,
        )
        .unwrap()
        .id;
    // The reminders see the goal open before the run closes it.
    host.due_aims(t);
    let letter = mail(10);
    let run = cause(By::Source(&letter), "the goals' run, direct fact", 1);
    store.set_state(closed, State::Done, &run).unwrap();
    store
        .append(
            closed,
            &entry("the synthetic bank opened it", Some(&letter), 1),
        )
        .unwrap();
    // The closure and the gap in one offer, then the gap alone: N = 2 used.
    let offer = host.goals_context(t, "en").offer.expect("the closure");
    assert_eq!(
        offer.items[0].aim().map(|g| (g.id, g.why)),
        Some((closed, AimWhy::Closed))
    );
    assert_eq!(
        offer.items[1].gap().map(|g| g.label.as_str()),
        Some("steps")
    );
    host.goals_nudged(&offer.id, true, t + 60).unwrap();
    let offer = host
        .goals_context(t + HOUR + 120, "en")
        .offer
        .expect("the gap");
    assert_eq!(offer.items.len(), 1);
    host.goals_nudged(&offer.id, true, t + HOUR + 180).unwrap();
    // A goal due today then waits: no reply line and no message over N.
    let today = host.day_of(t);
    let new = NewAim {
        due: Some(&today),
        ..aim("a synthetic parcel is collected")
    };
    store
        .create(&new, &cause(owner, "the user set it", 0), None)
        .unwrap();
    assert_eq!(
        host.goals_context(t + 2 * HOUR + 240, "en").none,
        Some(GoalsNone::MaxPerDay)
    );
    let check = host.lone_at(t);
    host.due_message(check);
    assert_eq!(inbox_event(&root, &due_event(&host, check)).0, None);
    let audit: Vec<String> = host
        .audit_lines("core")
        .into_iter()
        .map(|(_, line)| line)
        .collect();
    assert!(
        audit.contains(&format!("due-day message of {today}: none (max_per_day)")),
        "{audit:?}"
    );
}

/// 09:00 in the tests' zone (UTC) on the fourth day after [`AIM_AT`], over three days after the
/// goals the tests create.
fn nine() -> i64 {
    let day = AIM_AT + 4 * DAY;
    day - day.rem_euclid(DAY) + 9 * HOUR
}

/// The id of the morning summary of the logical day of `at`.
fn morning_event(host: &Host, at: i64) -> String {
    format!("core:goals:{}:morning", host.day_of(at))
}

/// The ids of three synthetic goals due at `t`, created at [`AIM_AT`]: one due on the day of `t`,
/// a draft to ask about and a step the owner owns.
fn morning_goals(host: &Host, store: &mut Aims, t: i64) -> [i64; 3] {
    let today = host.day_of(t);
    let owner = By::Actor(Actor::Owner);
    let due = NewAim {
        due: Some(&today),
        ..aim("a synthetic parcel is collected")
    };
    let draft = NewAim {
        state: State::Draft,
        ..aim("a synthetic gym is joined")
    };
    let step = Step {
        text: "call the synthetic bank".to_owned(),
        who: Who::Owner,
    };
    let stepped = NewAim {
        next_step: Some(&step),
        ..aim("a synthetic account is open")
    };
    [due, draft, stepped].map(|new| {
        store
            .create(&new, &cause(owner, "the user set it", 0), None)
            .unwrap()
            .id
    })
}

/// The `(id, why)` of each item of the published goal message `id` in the inbox of `root`.
fn message_lines(root: &std::path::Path, id: &str) -> Vec<(i64, String)> {
    let packet = inbox_event(root, id).0.unwrap_or_else(|| panic!("no {id}"));
    assert_eq!(packet["kind"], json!("goal_nudge"));
    let payload: Value = serde_json::from_str(packet["payload"].as_str().unwrap()).unwrap();
    assert_eq!(payload["summary"], json!("morning"));
    payload["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["id"].as_i64().unwrap(),
                i["why"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

/// The audit lines of `host`'s core that start with `prefix`.
fn core_audit(host: &Host, prefix: &str) -> Vec<String> {
    host.audit_lines("core")
        .into_iter()
        .map(|(_, line)| line)
        .filter(|line| line.starts_with(prefix))
        .collect()
}

#[test]
fn the_morning_summary_carries_every_due_goal_line_once_at_nine() {
    let scratch = Scratch::new();
    let t = nine();
    let (host, mut store, root) = aim_host_with_inbox(&scratch, t);
    assert_eq!(host.core_value("morning_summary_time"), "09:00");
    assert_eq!(host.morning_at(t), Some(t));
    let [due, draft, step] = morning_goals(&host, &mut store, t);
    let id = morning_event(&host, t);
    assert_eq!(host.morning_summary(t - 60), Some(t));
    assert_eq!(inbox_event(&root, &id).1, 0);
    let next = host.morning_summary(t).unwrap();
    assert_eq!(next, t + DAY);
    assert_eq!(inbox_event(&root, &id).1, 1);
    assert_eq!(
        message_lines(&root, &id),
        [
            (due, "due".to_owned()),
            (draft, "still_needed".to_owned()),
            (step, "step".to_owned())
        ]
    );
    assert_eq!(
        core_audit(&host, "morning summary"),
        [format!(
            "morning summary of {} published as {id}",
            host.day_of(t)
        )]
    );
    // Once a day, and no reply offers its lines again that day, though the step's next reminder
    // (four days after it was set, 17:46) falls due before the evening.
    assert_eq!(host.morning_summary(t + 60), Some(next));
    assert_eq!(inbox_event(&root, &id).1, 1);
    assert_eq!(
        host.goals_context(t + 9 * HOUR, "en").none,
        Some(GoalsNone::NoGaps)
    );
    let (_, goal) = offered_aim(&host, t + DAY);
    assert_eq!((goal.id, goal.why), (step, AimWhy::Step));
}

#[test]
fn the_morning_summary_leaves_out_a_line_a_reply_gave_and_is_not_sent_with_nothing_due() {
    let scratch = Scratch::new();
    let t = nine();
    let (host, mut store, root) = aim_host_with_inbox(&scratch, t);
    let today = host.day_of(t);
    let owner = By::Actor(Actor::Owner);
    let due = NewAim {
        due: Some(&today),
        ..aim("a synthetic parcel is collected")
    };
    let draft = NewAim {
        state: State::Draft,
        ..aim("a synthetic gym is joined")
    };
    let [due, draft] = [due, draft].map(|new| {
        store
            .create(&new, &cause(owner, "the user set it", 0), None)
            .unwrap()
            .id
    });
    // A reply at 08:30, after the quiet window, carries the goal due today.
    let (offer, goal) = offered_aim(&host, t - 30 * 60);
    assert_eq!((goal.id, goal.why), (due, AimWhy::Due));
    host.goals_nudged(&offer, true, t - 29 * 60).unwrap();
    host.morning_summary(t);
    assert_eq!(
        message_lines(&root, &morning_event(&host, t)),
        [(draft, "still_needed".to_owned())]
    );
    // The next day nothing is due: no event, one audit line.
    let tomorrow = t + DAY;
    assert_eq!(host.morning_summary(tomorrow), Some(tomorrow + DAY));
    assert_eq!(inbox_event(&root, &morning_event(&host, tomorrow)).0, None);
    assert_eq!(inbox_event(&root, &morning_event(&host, t)).1, 1);
    assert!(
        core_audit(&host, "morning summary").contains(&format!(
            "morning summary of {}: none (no_gaps)",
            host.day_of(tomorrow)
        )),
        "{:?}",
        host.audit_lines("core")
    );
}

#[test]
fn the_morning_summary_waits_for_the_report_of_an_offer_or_its_ten_minutes() {
    for reported in [true, false] {
        let scratch = Scratch::new();
        let t = nine();
        let (host, mut store, root) = aim_host_with_inbox(&scratch, t);
        let [due, draft, step] = morning_goals(&host, &mut store, t);
        let id = morning_event(&host, t);
        // A reply of 08:55 holds the goal due today and is not sent yet at nine.
        let given = t - 5 * 60;
        let (offer, goal) = offered_aim(&host, given);
        assert_eq!(goal.id, due);
        assert_eq!(host.morning_summary(t), Some(t + 60));
        assert_eq!(host.morning_summary(given + 570), Some(given + 600));
        assert_eq!(inbox_event(&root, &id).1, 0);

        let at = if reported {
            host.goals_nudged(&offer, true, t + 90).unwrap();
            t + 120
        } else {
            given + 600
        };
        host.morning_summary(at);
        let rest = [
            (draft, "still_needed".to_owned()),
            (step, "step".to_owned()),
        ];
        let lines = message_lines(&root, &id);
        if reported {
            assert_eq!(lines, rest);
        } else {
            assert_eq!(lines[0], (due, "due".to_owned()));
            assert_eq!(lines[1..], rest);
        }
    }
}

#[test]
fn the_morning_summary_keeps_the_pause_and_the_quiet_window_and_is_off_when_empty() {
    let scratch = Scratch::new();
    let t = nine();
    let (host, mut store, root) = aim_host_with_inbox(&scratch, t);
    // The draft stays due every day until a used ask.
    let [_, draft, _] = morning_goals(&host, &mut store, t);
    let pause = |until: &str| {
        let args = json!({"pause_until": until});
        host.agent_goal_nudges(args.as_object().unwrap(), "en")
            .unwrap();
    };
    pause(&host.day_of(t));
    host.morning_summary(t);
    pause("");
    // 07:30 falls in the quiet window (23:00 to 08:00).
    host.set_core_setting("morning_summary_time", "07:30", "en")
        .unwrap();
    let early = host.morning_at(t + DAY).unwrap();
    assert_eq!(early, t + DAY - 90 * 60);
    host.morning_summary(early);
    assert_eq!(
        core_audit(&host, "morning summary"),
        [
            format!("morning summary of {}: none (paused)", host.day_of(t)),
            format!("morning summary of {}: none (missed)", host.day_of(early)),
        ]
    );
    // Empty is off: no time, no event, no audit line, no wake-up.
    let off = host
        .set_core_setting("morning_summary_time", "", "en")
        .unwrap();
    assert_eq!((off.value.as_str(), off.default.as_str()), ("", "09:00"));
    assert_eq!(host.morning_at(t + 2 * DAY), None);
    assert_eq!(host.morning_summary(t + 2 * DAY), None);
    assert_eq!(core_audit(&host, "morning summary").len(), 2);
    assert_eq!(inbox_event(&root, "none").1, 0);
    let (_, goal) = offered_aim(&host, t + 2 * DAY);
    assert_eq!((goal.id, goal.why), (draft, AimWhy::StillNeeded));
    assert_eq!(
        host.set_core_setting("morning_summary_time", "9:00", "en")
            .unwrap_err()
            .code,
        RefusalCode::Invalid
    );
}

/// One JSON-RPC `method` of the session `id`, posted to `face`: the answer and its session id.
fn post(
    face: &mcp::Server,
    id: Option<&str>,
    method: &str,
    params: &Value,
) -> (Value, Option<String>) {
    let mut headers = vec![
        ("host".to_owned(), "127.0.0.1".to_owned()),
        ("authorization".to_owned(), "Bearer token".to_owned()),
        ("content-type".to_owned(), "application/json".to_owned()),
    ];
    headers.extend(id.map(|id| ("mcp-session-id".to_owned(), id.to_owned())));
    let message = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let answer = face.handle(&mcp::Request {
        method: "POST".to_owned(),
        path: "/mcp".to_owned(),
        headers,
        body: message.to_string().into_bytes(),
    });
    assert_eq!(answer.status, 200, "{method}");
    let session = answer
        .headers
        .iter()
        .find(|(name, _)| *name == "Mcp-Session-Id")
        .map(|(_, id)| id.clone());
    let body: Value = serde_json::from_slice(&answer.body).unwrap();
    (body["result"].clone(), session)
}

/// The `goal_nudges` tool of the agent's face is there for the core goals alone.
#[test]
fn with_no_plugin_on_the_agent_has_the_pause_and_it_stops_the_core_goals() {
    let scratch = Scratch::new();
    // The tool's `today` is the day of the clock.
    let t = now();
    let (host, mut store, root) = aim_host_with_inbox(&scratch, t);
    let host = Arc::new(host);
    let face = mcp::Server::new(Arc::clone(&host), "token".to_owned());
    let (_, session) = post(&face, None, "initialize", &json!({}));
    let ask = |method: &str, params: Value| post(&face, session.as_deref(), method, &params).0;
    let listed = || {
        let list = ask("tools/list", json!({}));
        let tools = list["tools"].as_array().unwrap();
        tools
            .iter()
            .any(|tool| tool["name"] == json!("goal_nudges"))
    };
    let today = host.day_of(t);
    let due = NewAim {
        due: Some(&today),
        ..aim("a synthetic parcel is collected")
    };
    let owner = By::Actor(Actor::Owner);
    store
        .create(&due, &cause(owner, "the user set it", 0), None)
        .unwrap();
    assert!(listed());
    let paused = ask(
        "tools/call",
        json!({"name": "goal_nudges", "arguments": {"pause_until": "today"}}),
    );
    assert_eq!(paused["isError"], json!(false), "{paused}");

    assert_eq!(host.goals_context(t, "en").none, Some(GoalsNone::Paused));
    let minute = host.moment(t).minute;
    let time = format!("{:02}:{:02}", minute / 60, minute % 60);
    host.set_core_setting("morning_summary_time", &time, "en")
        .unwrap();
    host.morning_summary(t);
    assert_eq!(inbox_event(&root, &morning_event(&host, t)).1, 0);
    assert_eq!(
        core_audit(&host, "morning summary"),
        [format!("morning summary of {today}: none (paused)")]
    );
    // With the core goals' reminders off too there is nothing to pause.
    host.set_core_setting("aim_reminders", "false", "en")
        .unwrap();
    assert!(!listed());
}

#[test]
fn a_morning_summary_the_host_missed_goes_once_at_its_first_pass_that_day() {
    let scratch = Scratch::new();
    let t = nine();
    let (host, mut store, root) = aim_host_with_inbox(&scratch, t);
    morning_goals(&host, &mut store, t);
    let id = morning_event(&host, t);
    // Down at 09:00, the host starts at 11:00 and sends it then.
    let late = t + 2 * HOUR;
    assert_eq!(host.morning_summary(late), Some(t + DAY));
    assert_eq!(inbox_event(&root, &id).1, 1);
    // A restart later that day sends no second one.
    let settings = host.settings().clone();
    drop(host);
    let host = Host::open(settings).expect("the host again");
    assert_eq!(host.morning_summary(late + HOUR), Some(t + DAY));
    assert_eq!(inbox_event(&root, &id).1, 1);
}

#[test]
fn the_goal_messages_write_no_audit_line_while_nudges_or_reminders_are_off() {
    let scratch = Scratch::new();
    let t = nine();
    let (host, mut store, root) = aim_host_with_inbox(&scratch, t);
    morning_goals(&host, &mut store, t);
    for (days, key) in [(0, "goal_nudges"), (1, "aim_reminders")] {
        let at = t + days * DAY;
        host.set_core_setting(key, "false", "en").unwrap();
        host.morning_summary(at);
        host.due_message(host.lone_at(at));
        host.set_core_setting(key, "true", "en").unwrap();
    }
    assert_eq!(inbox_event(&root, "none").1, 0);
    assert_eq!(core_audit(&host, "morning summary"), Vec::<String>::new());
    assert_eq!(core_audit(&host, "due-day message"), Vec::<String>::new());
}

#[test]
fn a_done_goal_that_is_never_reported_has_its_history_read_at_most_once() {
    let scratch = Scratch::new();
    let t = AIM_AT;
    let (host, mut store) = aim_host(&scratch, t);
    let owner = By::Actor(Actor::Owner);
    let today = host.day_of(t);
    let due = NewAim {
        due: Some(&today),
        ..aim("a synthetic parcel is collected")
    };
    let [parcel, card, loan] = [
        due,
        aim("a synthetic card is issued"),
        aim("a synthetic loan is repaid"),
    ]
    .map(|new| {
        store
            .create(&new, &cause(owner, "the user set it", 0), None)
            .unwrap()
            .id
    });
    // The goals' run closes the loan before the reminders first see it.
    let letter = mail(11);
    let run = cause(By::Source(&letter), "the goals' run, direct fact", 1);
    store.set_state(loan, State::Done, &run).unwrap();
    store
        .append(
            loan,
            &entry("the synthetic loan is repaid", Some(&letter), 1),
        )
        .unwrap();
    let (offer, goal) = offered_aim(&host, t);
    assert_eq!((goal.id, goal.why), (parcel, AimWhy::Due));
    host.goals_nudged(&offer, false, t + 60).unwrap();
    // The user closes the card: the next turn reads its history and finds no closing line.
    store
        .set_state(card, State::Done, &cause(owner, "the user closed it", 2))
        .unwrap();
    let (offer, goal) = offered_aim(&host, t + 32 * 60);
    assert_eq!(goal.id, parcel);
    host.goals_nudged(&offer, false, t + 33 * 60).unwrap();
    // With the revisions unreadable, a turn that read either done goal's history would fail.
    rusqlite::Connection::open(host.settings().state.join("aims.sqlite"))
        .unwrap()
        .execute("ALTER TABLE revision RENAME TO revision_hidden", [])
        .unwrap();
    let (_, goal) = offered_aim(&host, t + 64 * 60);
    assert_eq!((goal.id, goal.why), (parcel, AimWhy::Due));
}

#[test]
fn setting_a_goals_people_changes_neither_today_nor_its_reminders() {
    let scratch = Scratch::new();
    let t = AIM_AT;
    let (host, mut store) = aim_host(&scratch, t);
    let own = Some(("call the synthetic bank", Who::Owner));
    let waited = Some(("the synthetic office replies", Who::ThirdParty));
    let gist = "a synthetic account is open";
    let mine = goal(&mut store, gist, State::Open, None, own, 0);
    let gist = "a synthetic permit is issued";
    let theirs = goal(&mut store, gist, State::Open, None, waited, 0);
    assert_eq!(
        host.goals_context(t + HOUR, "en").none,
        Some(GoalsNone::NoGaps)
    );
    let today = host.aims_today(t + 2 * HOUR).unwrap();
    assert_eq!(today.len(), 1);
    let goals = [mine, theirs].map(|id| store.get(id).unwrap());

    let people = ["person-a".to_owned()];
    for id in [mine, theirs] {
        host.aim_people(id, &people).unwrap();
    }
    assert_eq!(host.aims_today(t + 2 * HOUR).unwrap(), today);
    assert_eq!(
        host.goals_context(t + 2 * HOUR, "en").none,
        Some(GoalsNone::NoGaps),
        "no news for a step of someone else, no new step of the user"
    );
    for before in goals {
        let after = store.get(before.id).unwrap();
        assert_eq!(after.people.as_deref(), Some(&people[..]));
        assert_eq!((after.revision, after.journal), (1, before.journal));
        assert_eq!(store.history(before.id).unwrap().len(), 1);
    }
    let (_, reminded) = offered_aim(&host, t + DAY);
    assert_eq!((reminded.id, reminded.why), (mine, AimWhy::Step));
}

/// The text of a tool call's `arguments`.
fn plan(host: &Host, arguments: &Value, t: i64) -> Result<Value, String> {
    host.agent_plan(arguments.as_object().unwrap(), t)
        .map_err(|refused| refused.message)
}

/// The payload of the morning summary of the logical day of `at` in the inbox of `root`.
fn morning_payload(host: &Host, root: &std::path::Path, at: i64) -> Option<Value> {
    let packet = inbox_event(root, &morning_event(host, at)).0?;
    serde_json::from_str(packet["payload"].as_str().unwrap()).ok()
}

#[test]
fn a_day_plan_reaches_that_days_morning_summary_once_and_without_a_due_goal() {
    let scratch = Scratch::new();
    let t = nine();
    let (host, _store, root) = aim_host_with_inbox(&scratch, t);
    // The evening before, in answer to the evening summary's question.
    let evening = t - 12 * HOUR;
    let day = host.day_of(t);
    let kept = plan(
        &host,
        &json!({"day": day, "text": "the dentist at ten\ncall the synthetic bank"}),
        evening,
    )
    .unwrap();
    assert_eq!(
        kept,
        json!({"day": day, "text": "the dentist at ten\ncall the synthetic bank",
            "morning_summary_at": "09:00"})
    );
    host.morning_summary(t);
    let payload = morning_payload(&host, &root, t).unwrap();
    assert_eq!(
        payload["plan"],
        json!("the dentist at ten\ncall the synthetic bank")
    );
    assert_eq!(payload["items"], json!([]));
    host.morning_summary(t + 60);
    assert_eq!(inbox_event(&root, &morning_event(&host, t)).1, 1);
    // It is no nudge: no offer of the day was used, and the plan stays readable.
    let registry = rusqlite::Connection::open(scratch.0.join("state/host.sqlite")).unwrap();
    let offers: i64 = registry
        .query_row("SELECT COUNT(*) FROM goal_offer", [], |r| r.get(0))
        .unwrap();
    assert_eq!(offers, 0);
    let read = plan(&host, &json!({"day": day}), t + 60).unwrap();
    assert_eq!(read["text"], kept["text"]);
    assert_eq!(read["morning_summary_at"], Value::Null, "it was sent");
    // The next day has no plan and nothing due: nothing is sent.
    host.morning_summary(t + DAY);
    assert_eq!(morning_payload(&host, &root, t + DAY), None);
}

#[test]
fn a_day_plan_goes_beside_the_due_goals_and_with_the_nudges_off() {
    let scratch = Scratch::new();
    let t = nine();
    let (host, mut store, root) = aim_host_with_inbox(&scratch, t);
    let goals = morning_goals(&host, &mut store, t);
    plan(&host, &json!({"day": host.day_of(t), "text": "rest"}), t).unwrap();
    host.morning_summary(t);
    let payload = morning_payload(&host, &root, t).unwrap();
    assert_eq!(payload["plan"], json!("rest"));
    assert_eq!(payload["items"].as_array().unwrap().len(), goals.len());

    host.set_core_setting("goal_nudges", "false", "en").unwrap();
    let next = t + DAY;
    plan(
        &host,
        &json!({"day": host.day_of(next), "text": "a walk"}),
        t,
    )
    .unwrap();
    host.morning_summary(next);
    let payload = morning_payload(&host, &root, next).unwrap();
    assert_eq!(
        (&payload["plan"], &payload["items"]),
        (&json!("a walk"), &json!([]))
    );
}

#[test]
fn a_day_plan_goes_at_a_time_in_the_quiet_window_but_not_long_after_it() {
    let scratch = Scratch::new();
    let t = nine();
    let (host, _store, root) = aim_host_with_inbox(&scratch, t);
    // The owner chose 07:30, half an hour before the quiet window ends.
    host.set_core_setting("morning_summary_time", "07:30", "en")
        .unwrap();
    let early = host.morning_at(t).unwrap();
    plan(
        &host,
        &json!({"day": host.day_of(t), "text": "a run"}),
        early - DAY / 2,
    )
    .unwrap();
    host.morning_summary(early);
    assert_eq!(
        morning_payload(&host, &root, early).unwrap()["plan"],
        json!("a run")
    );
    // The host was down all day and starts near midnight: too late for a morning message.
    let late = t + DAY + 14 * HOUR + HOUR / 2;
    plan(
        &host,
        &json!({"day": host.day_of(late), "text": "a swim"}),
        t,
    )
    .unwrap();
    host.morning_summary(late);
    assert_eq!(morning_payload(&host, &root, late), None);
}

#[test]
fn a_day_plan_is_replaced_removed_and_refused_outside_its_bounds() {
    let scratch = Scratch::new();
    let t = nine();
    let (host, _store, _root) = aim_host_with_inbox(&scratch, t);
    let day = host.day_of(t + DAY);
    let set = |text: &str| plan(&host, &json!({"day": day, "text": text}), t).unwrap();
    set("one");
    assert_eq!(set("two")["text"], json!("two"));
    assert_eq!(set("")["text"], Value::Null);
    assert_eq!(host.plan_of(&day), Ok(None));
    let today = host.day_of(t);
    plan(&host, &json!({"day": today, "text": "past soon"}), t).unwrap();
    for bad in [
        json!({"day": host.day_of(t - DAY), "text": "x"}),
        json!({"day": host.day_of(t + 32 * DAY), "text": "x"}),
        json!({"day": "tomorrow", "text": "x"}),
        json!({"text": "x"}),
        json!({"day": day, "text": 5}),
        json!({"day": day, "text": "x".repeat(2_001)}),
    ] {
        assert!(plan(&host, &bad, t).is_err(), "{bad}");
    }
    // A day that is over is dropped at the next write.
    plan(&host, &json!({"day": day, "text": "new"}), t + DAY).unwrap();
    assert_eq!(host.plan_of(&today), Ok(None));
    // With the morning summary off nothing will carry it, and the answer says so.
    host.set_core_setting("morning_summary_time", "", "en")
        .unwrap();
    let off = plan(&host, &json!({"day": day}), t).unwrap();
    assert_eq!(off["morning_summary_at"], Value::Null);
}

#[test]
fn the_agents_face_lists_the_day_plan() {
    let scratch = Scratch::new();
    let (host, _store) = aim_host(&scratch, now());
    let listed = mcp::Server::new(Arc::new(host), "token".to_owned()).list();
    let tool = listed["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == json!("day_plan"))
        .unwrap();
    assert_eq!(tool["inputSchema"]["required"], json!(["day"]));
}

#[test]
fn the_assistants_evening_summary_carries_the_days_goals_and_the_short_one_does_not() {
    let scratch = Scratch::new();
    let t = nine();
    let (host, mut store, _root) = aim_host_with_inbox(&scratch, t);
    morning_goals(&host, &mut store, t);
    let payload = |host: &Host| -> Value {
        serde_json::from_str(&host.evening_payload("2030-01-15", Vec::new(), t)).unwrap()
    };
    assert_eq!(payload(&host)["goals"], Value::Null);
    host.set_core_setting("summary_style", "assistant", "en")
        .unwrap();
    let own = payload(&host);
    let lines = own["goals"].as_array().unwrap();
    assert_eq!(lines.len(), 3, "{own}");
    assert!(
        lines[0]
            .as_str()
            .unwrap()
            .contains("a synthetic parcel is collected"),
        "the due one first: {own}"
    );
}
