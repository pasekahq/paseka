//! `paseka-ummanu check` (ADR-0204) as its built binary against a fake ummanu server: what a
//! passed check prints, each reason of a failed one with what to do, and the token in no output.

#![allow(missing_docs, clippy::unwrap_used)]

mod fake_gateway;
mod fake_mcp;
mod fake_ummanu;

use std::fs;
use std::path::Path;
use std::process::Command;

use fake_gateway::Scratch;
use fake_mcp::{FakeMcp, Reply, Spec};
use fake_ummanu::{
    Board, Exited, FakeUmmanu, TOKEN, assert_passed, assert_refused, assert_says, config, product,
    run_to_end, save_token, sprint,
};

const BIN: &str = env!("CARGO_BIN_EXE_paseka-ummanu");

/// The exit status, stdout and stderr of the binary with `args` and no environment.
fn run(args: &[&str]) -> Exited {
    run_to_end(Command::new(BIN).args(args).env_clear())
}

/// The one line on stderr of a check with the config at `path`, which has to exit `code` and
/// leave stdout empty.
fn refused(path: &Path, code: i32) -> String {
    assert_refused(run(&["check", "--config", path.to_str().unwrap()]), code)
}

/// The line of a check of the server at `url` with the right token, which has to fail.
fn failure_at(url: &str) -> String {
    let dir = Scratch::new();
    save_token(&dir, TOKEN);
    refused(&config(&dir, url), 1)
}

#[test]
fn a_passed_check_prints_the_address_and_counts_every_product_and_open_sprint() {
    let ummanu = FakeUmmanu::start(Board {
        products: vec![product("shop", 3), product("blog", 0)],
        sprints: vec![
            sprint(4, "open"),
            sprint(3, "open"),
            sprint(2, "stopped"),
            sprint(1, "open"),
        ],
        ..Board::default()
    });
    let dir = Scratch::new();
    save_token(&dir, &format!("{TOKEN}\n"));
    let path = config(&dir, &ummanu.server.url());

    let stdout = assert_passed(run(&["check", "--config", path.to_str().unwrap()]));

    let url = ummanu.server.url();
    assert_eq!(
        stdout,
        format!("ummanu answers at {url}: products 2, open sprints 3\n")
    );
}

#[test]
fn without_an_address_the_integration_is_not_set_up() {
    let dir = Scratch::new();
    let path = dir.path("paseka.toml");
    fs::write(&path, "[stash]\n").unwrap();

    assert_says(
        &refused(&path, 1),
        &["not set up", "[ummanu]", "/secret UMMANU_TOKEN"],
    );
}

#[test]
fn a_token_the_stash_lacks_or_cannot_give_is_named_with_the_command_that_sends_it() {
    let ummanu = FakeUmmanu::start(Board::default());
    let dir = Scratch::new();
    let path = config(&dir, &ummanu.server.url());
    assert_says(
        &refused(&path, 1),
        &["the stash has no UMMANU_TOKEN", "/secret UMMANU_TOKEN"],
    );

    save_token(&dir, TOKEN);
    fs::write(dir.path("stash").join("secrets.json"), "{").unwrap();
    assert_says(
        &refused(&path, 1),
        &["cannot read UMMANU_TOKEN", "/secret UMMANU_TOKEN"],
    );

    let other = Scratch::new();
    save_token(&other, "two\nlines");
    assert_says(
        &refused(&config(&other, &ummanu.server.url()), 1),
        &["UMMANU_TOKEN in the stash holds a line break", "/secret"],
    );
    assert_eq!(ummanu.server.connections(), 0);
}

#[test]
fn a_dead_service_and_a_tunnel_to_a_dead_service_answer_nothing() {
    let ummanu = FakeUmmanu::start(Board::default());
    let url = ummanu.server.url();
    let wanted = ["nothing answers at", &url, "ummanu-po-mcp.service", "SSH"];

    // A tunnel takes the connection and closes it when nothing listens at its far end.
    ummanu.server.set_down(usize::MAX);
    assert_says(&failure_at(&url), &wanted);

    drop(ummanu);
    assert_says(&failure_at(&url), &wanted);
}

#[test]
fn an_answer_that_does_not_come_ends_the_check_at_its_deadline() {
    let silent = FakeMcp::start(Spec::new(Vec::new()).reply("list_products", Reply::Hang));

    assert_says(
        &failure_at(&silent.url()),
        &["no answer from", &silent.url(), "within 10 s", "SSH"],
    );
}

#[test]
fn a_refused_token_is_told_from_every_other_answer() {
    let ummanu = FakeUmmanu::start(Board::default());
    let dir = Scratch::new();
    save_token(&dir, "synthetic-revoked-token");

    let line = refused(&config(&dir, &ummanu.server.url()), 1);

    assert_says(
        &line,
        &[
            "refused the token in UMMANU_TOKEN",
            "401",
            "po-client add",
            "/secret UMMANU_TOKEN",
        ],
    );
}

#[test]
fn a_web_page_and_another_mcp_server_are_not_ummanus_server() {
    let page = FakeMcp::start(Spec {
        web_page: true,
        ..Spec::new(Vec::new())
    });
    let other = FakeMcp::start(Spec::new(Vec::new()));

    for url in [page.url(), other.url()] {
        assert_says(
            &failure_at(&url),
            &["is not ummanu's server", &url, "set ummanu.url"],
        );
    }
}

#[test]
fn a_tool_error_is_shown_with_its_code_and_message_on_one_line() {
    let ummanu = FakeUmmanu::start(Board {
        failure: Some((
            "backend_unavailable".to_owned(),
            "the board\ncannot be read".to_owned(),
        )),
        ..Board::default()
    });

    assert_says(
        &failure_at(&ummanu.server.url()),
        &[
            "backend_unavailable: the board cannot be read",
            "the log of",
        ],
    );
}

#[test]
fn a_token_the_server_repeats_is_in_no_output() {
    let revoked = "po-7f3a";
    let ummanu = FakeUmmanu::start(Board {
        failure: Some((
            format!("code-{TOKEN}"),
            format!("no board for {TOKEN} or Bearer {TOKEN}"),
        )),
        ..Board::default()
    });
    let dir = Scratch::new();
    save_token(&dir, revoked);

    let unauthorized = refused(&config(&dir, &ummanu.server.url()), 1);
    let failed = failure_at(&ummanu.server.url());

    assert!(!unauthorized.contains(revoked), "{unauthorized}");
    assert!(!failed.contains(TOKEN), "{failed}");
    assert_says(&failed, &["no board for [REDACTED]"]);
}

#[test]
fn a_usage_error_and_a_refused_config_exit_2() {
    let wrong: [&[&str]; 4] = [
        &["now"],
        &["check", "--config"],
        &["check", "now"],
        &["run", "--cron", "* * * * *"],
    ];
    for args in wrong {
        let (status, _, stderr) = run(args);
        assert_eq!(status, 2, "{args:?}");
        assert_says(&stderr, &["usage: paseka-ummanu"]);
    }
    let dir = Scratch::new();
    assert_says(
        &refused(&config(&dir, "https://ummanu.example.test/mcp"), 2),
        &["ummanu.url", "must be an http:// URL whose host is"],
    );
}
