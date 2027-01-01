//! The dashboard's own code from `crates/dashboard/src/web/` under Node on the stand-in DOM of `tests/dom.mjs`. Without `node` each
//! test fails when `CI` is set and is skipped otherwise.

#![allow(missing_docs, clippy::unwrap_used)]

use std::path::PathBuf;
use std::process::Command;

/// Runs `tests/<script>` on the client's files and fails with its output unless it exits 0.
fn node(script: &str) {
    let runs = Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    if !runs {
        assert!(
            std::env::var_os("CI").is_none(),
            "node is not on PATH, and CI is set: {script} must run"
        );
        eprintln!("skipped: node is not on PATH");
        return;
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out = Command::new("node")
        .arg(manifest.join("tests").join(script))
        .arg(manifest.join("../dashboard/src/web"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// "Waiting for you": an answer turns the question green and takes it off the list; a question already answered
/// elsewhere leaves the same way in Russian, never as an error; any other failure keeps it and says so without the
/// plugin's English words.
#[test]
fn an_answered_question_turns_green_and_leaves_and_already_answered_is_no_error() {
    node("waiting_node.mjs");
}

/// Settings → Connectors shows each live check's state from the host and its failure as the page's error, and a
/// plugin of class `connector` lives on its connector page instead of Plugins and Settings → Plugins; the Plugins page
/// links to the page of each plugin that is on, developer ones included.
#[test]
fn the_connectors_page_shows_the_hosts_checks_and_a_connector_plugin_leaves_plugins() {
    node("connectors_node.mjs");
}

/// "Sources" on the settings page of a plugin that reads data types, never on its tab: each connector package that
/// gives one of them with its live state or "Off", "Connect" to its page, "Disconnect" confirmed and sent once, a
/// connectors failure inside the block only, one line to Settings → Connectors without any, and no block without
/// `reads`.
#[test]
fn a_reader_plugin_shows_its_sources_with_their_live_state() {
    node("sources_node.mjs");
}

/// An OAuth connector's services are checkboxes that follow `granted`; a press opens its guide once with one authorize
/// call and changes no box; the guide gives the redirect URI with a copy button, "Continue to Google" for a consent page
/// or the todo or an error in its place, and the captioned unverified-app illustration; the callback's outcome in the
/// hash's query is one line above the list.
#[test]
fn an_oauth_connector_shows_its_services_guide_consent_and_outcome() {
    node("oauth_node.mjs");
}

/// Weight on "Sport and movement" from the activity package's real web view (ADR-0165): the last weigh-in in kg with
/// its time and sources, the series' bars from the answer's floor with an unknown day never 0, the ledger's sources,
/// the form's date at the shown day sending its args with the fields and without an empty one, and "Sources" naming
/// weigh-ins.
#[test]
fn weight_shows_its_last_value_chart_weigh_ins_and_hand_form() {
    node("weight_node.mjs");
}

/// Sleep on "Sport and movement" from the activity package's real web view (ADR-0167): last night's hours with its
/// interval and sources, the period's nights and naps, the form sending bed, waking and the shown day; with no sleep, no
/// value, the empty ledger line and no failure.
#[test]
fn sleep_shows_last_night_the_period_and_the_hand_form_and_nothing_without_one() {
    node("sleep_node.mjs");
}

/// The week table marks a cell by the goal state the plugin gives: met green, over and a finished day's under red, a
/// cell without a goal plain, and today's under (or a running week's) not red.
#[test]
fn the_week_table_marks_met_and_missed_goals() {
    node("goals_node.mjs");
}

/// The week table's footer: with today left out by the plugin, "Total without today" and "Average
/// without today"; the averages' goal states marked as finished days (under red even in a running
/// week), their titles naming the days and the goal; a past week's plain "Total" and "Average"; a
/// day of the table picking the page's day.
#[test]
fn the_week_table_shows_the_average_without_today_against_the_goals() {
    node("averages_node.mjs");
}

/// An item of a list or ledger and a waiting entry: an `https://` url is a link opening in a new tab and any other url
/// none; `copy` is a button that writes the text to the clipboard and says so, or without a clipboard shows it selected
/// in a read-only field.
#[test]
fn an_items_https_url_is_a_link_and_its_copy_text_a_copy_button() {
    node("links_node.mjs");
}

/// Settings → Plugins: a `text` setting is a one-line input of at most 200 characters and a `text_long` one a textarea
/// of at most 4000 whose saved value keeps its line breaks; a refusal of the host is the error line.
#[test]
fn text_settings_are_a_line_and_a_multiline_field_saved_as_typed() {
    node("text_settings_node.mjs");
}

/// Settings → General: a refused goal-nudge value shows the page's own text in its language, never the host's English
/// with the raw key, and the field goes back to the stored value.
#[test]
fn a_refused_core_setting_is_localized_and_the_field_keeps_the_stored_value() {
    node("core_refusal_node.mjs");
}

/// One order on a tab: the day's summary on one line (red only out of its target), the day's records, the Monday to
/// Sunday week, no catalogue or 30-day chart on the nutrition tab; a table's main columns until "In detail", dates
/// with their month, a table of months headed "Month".
#[test]
fn a_tab_is_the_days_summary_records_and_week_with_brief_tables() {
    node("tab_order_node.mjs");
}

/// Nutrition from the package's real web view: the day, the week and an opened meal with its items show all nine values,
/// the day each with its goal; an unknown value is a dash, a known zero 0, and a sum that lacks a part says so.
#[test]
fn nutrition_shows_all_nine_values_of_the_day_the_week_and_a_meal() {
    node("nutrition_node.mjs");
}

/// The page of a card of the agents' board: a head's action of another day than the one the card was made on names its
/// day, so it never reads as earlier than the card's "created".
#[test]
fn a_cards_actions_name_their_day_when_it_is_not_the_day_the_card_was_made() {
    node("card_times_node.mjs");
}

/// Sub-tabs and cards: a view with `tabs` draws its components without a `tab` above the bar and a sub-tab's own only
/// when it is opened, remembering the pick; a `cards` grid keeps the plugin's order and shows each card's status,
/// progress, badges and due date with their tones, opens its steps, checklist and facts on a tap, links only `https://`
/// and folds the archived cards.
#[test]
fn sub_tabs_draw_their_own_blocks_and_cards_show_what_is_missing_at_a_glance() {
    node("cards_node.mjs");
}

/// The shared calendar (ADR-0187): the week is the last 7 days by default and from Monday or from Sunday by the setting,
/// and the page asks the host for exactly those days; the month grid starts on the setting's weekday; a cell is green,
/// amber or grey only by the plugin's state and today stays plain; the totals are the plugin's; the places of the goals
/// and the important days hold before anything answers them; Today draws its tiles with their goals and bars, a running
/// day never missed, and always the rolling seven days, and a refusal of a plugin, of the days, of the questions or of
/// the goals leaves its other blocks; a past day lists its layers with links into the plugins on that day, and only the
/// people of its summary that have an id lead to their card; Agents is the board; the sections are Today, Goals, People,
/// Me, Agents, Plugins and Settings, and a stored theme of an older client changes nothing.
#[test]
fn the_calendar_week_follows_the_setting_and_reads_only_the_plugins_days() {
    node("calendar_node.mjs");
}

/// Goals: each live goal in the column of its step's owner and one that looks done apart, with its due and draft marks;
/// its people as links, or in words that they are not known now; an opened goal's closing condition and journal with the
/// server's times, linked only at `https`; each change as one request with its exact body, its controls locked until the
/// goal is read again; a refusal and a lost connection leave the server's state; a cut list, a failed read and an empty
/// list each in their own words; closed goals read only behind the switch; markup in a gist is text.
#[test]
fn the_goals_page_shows_each_goal_and_only_what_the_server_says_of_a_change() {
    node("goals_page_node.mjs");
}

/// People: the search asks once the typing pauses and no older answer replaces a newer one; the tiles keep the server's
/// order and load page by page; the star is locked while saved, and refused or lost shows the server's mark. A person's
/// card, also at the id of someone merged away: summary, confirmed values, live goals, and folded with their counts all
/// facts, other versions, contradictions and, only there, what is not confirmed for long; each failure, whole or of one
/// part, a cut list and an empty card each in their own words; markup is text and only an `https` source a link. The
/// owner's one tile and the section Me open one page: the card with its values by topic and without goals, or that there
/// is no owner; only there is Me the marked section, on the list and the other cards it is People.
#[test]
fn people_are_found_and_marked_and_a_card_shows_what_the_garden_holds() {
    node("people_node.mjs");
}

/// Agents: every card the board answers is in one of three columns with the server's counts, what waits for the owner
/// first and marked, what was done today leading the done ones; the schedule is folded at first; an unread board or
/// schedule says so and leaves the other. Plugins: a tile per plugin with its main number of today and the link to its
/// page; one without days, one that is off, a refused one, a developer one and failed days each show as such, and the
/// switch turns a plugin on.
#[test]
fn agents_has_three_columns_and_plugins_a_tile_with_todays_number_each() {
    node("agents_plugins_node.mjs");
}

/// Settings: a change on each page sends exactly its requests: General, the plugins' list, a plugin's page and a
/// connector package's, Connectors, Models, a core prompt and the search; the language and the week stay in the browser.
/// A model switch answered late does not draw over another page, a failed "Sign out" keeps the page and says so, and an
/// unsaved edit of a prompt outlives the answer to a proposal.
/// Each page marks its sub-tab, and the prompts stand behind the warning.
/// A failed save puts every control of General back to the stored value, the ends of the quiet window can swap places,
/// and the shipped plugins' source types and units have a text in both languages.
/// The language is offered by its own name; a change of it changes the page's title and skip link, and the search finds
/// it by either name.
#[test]
fn a_change_on_each_page_of_settings_sends_its_request() {
    node("settings_node.mjs");
}

/// Today's meetings: the page is drawn while they are out and opening it again shares the request; a calendar not
/// connected, a day without meetings and a failure with "Try again" have their own words, a refusal being a failure; all-day
/// meetings, a time of another day with its date, a repeated meeting, a missing title and a cut list are said; a title is
/// whole and text. The refused proposals of the agents are said.
#[test]
fn today_shows_the_days_meetings_and_tells_a_failure_from_a_free_day() {
    node("meetings_node.mjs");
}

/// A page left open past the end of the logical day: when it comes back to the front, Today shows the new day with its
/// tiles, goals' marks and meetings, and a plugin's page and its form go on with the new day, the next plugin's page
/// too; a day the owner picked stays, and on the same day nothing is drawn again.
#[test]
fn a_page_left_open_past_midnight_goes_on_with_the_new_day() {
    node("midnight_node.mjs");
}

/// What a redraw leaves alone: a plugin list that answers late does not draw the present page again; a saved form keeps
/// the other forms and its "Recorded.", sends one call for two submits and has the data drawn again; an opened column
/// of the board stays open; an older answer of a catalogue does not replace a newer search.
#[test]
fn a_redraw_keeps_typed_text_an_opened_list_and_the_latest_search() {
    node("redraws_node.mjs");
}
