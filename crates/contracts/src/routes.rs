//! The qb route aliases paseka's own code names: its fallbacks when the config names no route, and
//! the C13 and C14 `RouteAlias` labels other than `custom`. `deploy/qb/gateway.toml.in` defines
//! each of them, which `cargo xtask routes` checks.

/// The conversation's route, `engine.default_route` of the install template.
pub const MAIN: &str = "main";
/// The summary turn of compaction and the draft of a bug report.
pub const COMPACT: &str = "compact";
/// The cheap tier: the night gardener and a card's title.
pub const SMALL: &str = "small";

/// Every alias of this module.
pub const ALL: [&str; 3] = [MAIN, COMPACT, SMALL];
