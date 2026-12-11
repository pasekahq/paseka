//! The rough tokens of the first request of an owner turn, built for fixed synthetic inputs by
//! the engine's own assembly and counted by [`request_tokens_rough`], without a model.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use paseka_civil::Zone;
use paseka_contracts::generated::c4g::{Message, Role, TurnRequest};
use paseka_contracts::generated::c7::Fact;
use paseka_contracts::routes;
use serde_json::Value;

use crate::agent::{Agent, Template, text_message};
use crate::compress::{
    messages_tokens_rough, request_tokens_rough, system_tokens_rough, tools_tokens_rough,
};
use crate::config::{self, Config};
use crate::policy::{Chain, Origin};
use crate::prompt::core::Core;
use crate::prompt::garden::render_recall;
use crate::prompt::store::{self, Seed};
use crate::prompt::{self, Brain, DEFAULT_MEMORY_CHAR_LIMIT, DEFAULT_USER_CHAR_LIMIT, Host};
use crate::skills::Skills;
use crate::tools::redact::Redactor;
use crate::tools::{
    ArchiveSearch, CorePromptPropose, DuplicateTool, Forget, GardenPropose, GardenReview,
    GardenSearch, Memory, Registry, SessionSearch, SetModel, Stash, StashList,
};
use crate::{garden, gateway, journal, sort};

/// `kind` of the report.
pub const KIND: &str = "turn-context-tokens";
/// `version` of the report.
pub const VERSION: u32 = 1;
/// `estimator` of the report.
pub const ESTIMATOR: &str = "request_tokens_rough";
/// The settings file of an inputs directory, a C9 document.
pub const SETTINGS: &str = "paseka.toml";
/// The Unix time every counted session starts at.
pub const NOW: i64 = 1_767_268_800;

/// The file of an inputs directory that describes the host the prompt names.
pub const HOST: &str = "host.txt";

/// Directory of the stores the tools are built over, under the host's home; no tool definition
/// reads it.
const STATE: &str = ".local/state/paseka";
const ROUTE: &str = routes::MAIN;
const SESSION: &str = "turn-tokens";
const MAX_TOKENS: u64 = 16_384;

/// Why a report could not be made.
#[derive(Debug)]
pub enum Error {
    /// The inputs directory or an input file could not be read.
    Read(PathBuf, io::Error),
    /// The inputs directory holds no `*.json` file.
    NoInputs(PathBuf),
    /// An input file is not an input.
    Malformed(PathBuf, String),
    /// The settings file could not be used.
    Config(Box<config::Error>),
    /// The system prompt could not be built.
    Prompt(prompt::Error),
    /// Two tools of one name.
    Tool(DuplicateTool),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(path, e) => write!(f, "{}: {e}", path.display()),
            Self::NoInputs(dir) => write!(f, "{}: no *.json input", dir.display()),
            Self::Malformed(path, why) => write!(f, "{}: {why}", path.display()),
            Self::Config(e) => write!(f, "{SETTINGS}: {e}"),
            Self::Prompt(e) => write!(f, "system prompt: {e}"),
            Self::Tool(e) => write!(f, "tools: {e}"),
        }
    }
}

impl std::error::Error for Error {}

/// One synthetic input: the owner's message after a history, with the garden facts its turn
/// recalls.
#[derive(Debug, Clone, PartialEq)]
pub struct Input {
    /// The file name without `.json`.
    pub id: String,
    /// The session's messages before the turn.
    pub history: Vec<Message>,
    /// The owner's message.
    pub message: String,
    /// The facts the garden recalls for the message, best first.
    pub memory: Vec<Fact>,
}

impl Input {
    /// The input of the file at `path`: a JSON object of exactly `message`, a non-blank string,
    /// `history`, C4G messages, and `memory`, C7 facts of which at least one fits the recall
    /// when any is given.
    ///
    /// # Errors
    /// [`Error::Read`] or [`Error::Malformed`].
    pub fn read(path: &Path) -> Result<Self, Error> {
        let malformed = |why: String| Error::Malformed(path.to_owned(), why);
        let id = path
            .file_stem()
            .and_then(OsStr::to_str)
            .ok_or_else(|| malformed("the file name is not UTF-8".to_owned()))?;
        let text = std::fs::read_to_string(path).map_err(|e| Error::Read(path.to_owned(), e))?;
        let value: Value = serde_json::from_str(&text).map_err(|e| malformed(e.to_string()))?;
        let Value::Object(mut fields) = value else {
            return Err(malformed("not a JSON object".to_owned()));
        };
        let mut take = |key: &str| {
            fields
                .remove(key)
                .ok_or_else(|| malformed(format!("no `{key}`")))
        };
        let message = match take("message")? {
            Value::String(message) if !message.trim().is_empty() => message,
            _ => return Err(malformed("`message` is not a non-blank string".to_owned())),
        };
        let history: Vec<Message> = serde_json::from_value(take("history")?)
            .map_err(|e| malformed(format!("`history`: {e}")))?;
        let memory: Vec<Fact> = serde_json::from_value(take("memory")?)
            .map_err(|e| malformed(format!("`memory`: {e}")))?;
        if let Some(key) = fields.keys().next() {
            return Err(malformed(format!("unknown key `{key}`")));
        }
        if !memory.is_empty() && render_recall(&memory).is_none() {
            return Err(malformed("no fact of `memory` fits the recall".to_owned()));
        }
        Ok(Self {
            id: id.to_owned(),
            history,
            message,
            memory,
        })
    }
}

/// The inputs of the directory `dir`: each `*.json` file in it, in file name order.
///
/// # Errors
/// [`Error::Read`] for the directory, [`Error::NoInputs`], or the first error of an input.
pub fn inputs(dir: &Path) -> Result<Vec<Input>, Error> {
    let read = |e: io::Error| Error::Read(dir.to_owned(), e);
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(read)? {
        let path = entry.map_err(read)?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            paths.push(path);
        }
    }
    if paths.is_empty() {
        return Err(Error::NoInputs(dir.to_owned()));
    }
    sort::sort(&mut paths);
    paths.iter().map(|path| Input::read(path)).collect()
}

/// The rough tokens of one counted request and its parts, which add up to `tokens`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Count {
    /// [`request_tokens_rough`] of the whole request.
    pub tokens: u64,
    /// The system prompt.
    pub system: usize,
    /// The tool schemas.
    pub tools: usize,
    /// The recalled facts the turn context appends to the owner's message.
    pub memory: usize,
    /// The messages before the owner's.
    pub history: usize,
    /// The owner's message as the journal keeps it.
    pub message: usize,
}

impl Count {
    /// The entry of input `id` in the report.
    fn json(&self, id: &str) -> String {
        format!(
            "{{\"id\": {}, \"tokens\": {}, \"parts\": {{\"system\": {}, \"tools\": {}, \
             \"memory\": {}, \"history\": {}, \"message\": {}}}}}",
            Value::from(id),
            self.tokens,
            self.system,
            self.tools,
            self.memory,
            self.history,
            self.message
        )
    }
}

/// What every counted turn of an inputs directory shares.
pub struct Setup {
    /// The system prompt of a new session.
    pub system: String,
    /// The tools of an owner turn.
    pub tools: Registry,
    /// The working directory of the tool calls.
    cwd: PathBuf,
    /// The directory of the stores and sockets the turn would reach.
    state: PathBuf,
}

impl Setup {
    /// The setup of the inputs directory `dir`: the prompt [`prompt::build`] makes of its
    /// `SOUL.md`, `MEMORY.md` and `USER.md` and the core under its [`SETTINGS`], on the host its
    /// [`HOST`] describes in UTC at [`NOW`], and the tools of an owner turn of an engine with a
    /// garden and without an archive, MCP servers, web tools or reactions.
    ///
    /// # Errors
    /// [`Error::Read`] or [`Error::Malformed`] for [`HOST`], [`Error::Config`], [`Error::Prompt`]
    /// or [`Error::Tool`].
    pub fn read(dir: &Path) -> Result<Self, Error> {
        let settings = |e: config::Error| Error::Config(Box::new(e));
        let config = Config::read(Some(&dir.join(SETTINGS)), &no_env).map_err(settings)?;
        let core = Core::from_settings(&config, &no_env).map_err(settings)?;
        let seeds = Seed::of(Core::seeds(&config, &no_env).map_err(settings)?);
        let brain = Brain {
            soul: dir.join("SOUL.md"),
            name: None,
            memory: dir.join("MEMORY.md"),
            user: dir.join("USER.md"),
            memory_char_limit: DEFAULT_MEMORY_CHAR_LIMIT,
            user_char_limit: DEFAULT_USER_CHAR_LIMIT,
            skills: Skills {
                dir: dir.join("skills"),
                disabled: Vec::new(),
            },
            skills_index: false,
            web: false,
            core,
        };
        let host = host(&dir.join(HOST))?;
        let system = prompt::build(&brain, &host, &Zone::utc(), NOW).map_err(Error::Prompt)?;
        let state = Path::new(&host.home).join(STATE);
        let tools = tools(&brain, seeds, &state).map_err(Error::Tool)?;
        Ok(Self {
            system,
            tools,
            cwd: host.cwd,
            state,
        })
    }

    /// The first request of the owner turn of `input` as [`Agent::request`] builds it, with the
    /// garden's recall of `input.memory` as the turn context.
    pub fn request(&self, input: &Input) -> TurnRequest {
        let template = Template {
            route: ROUTE.to_owned(),
            system: Some(self.system.clone()),
            max_tokens: MAX_TOKENS,
            effort: None,
            session_key: Some(SESSION.to_owned()),
            cache: None,
        };
        let mut history = input.history.clone();
        history.push(text_message(Role::User, &input.message));
        let context = render_recall(&input.memory);
        let client = gateway::Client::new(
            self.state.join("qb.sock"),
            Duration::from_secs(5),
            Duration::from_secs(600),
        );
        let mut chain = Chain::default();
        Agent {
            client: &client,
            tools: &self.tools,
            chain: &mut chain,
            cwd: &self.cwd,
            template: &template,
            batch_timeout: None,
            owner_budget: None,
            empty_guard: true,
            origin: Origin::TopLevelOwner,
            compaction: None,
            context: context.as_deref(),
            images: &[],
            interim: None,
            trace: None,
            steers: None,
        }
        .request(&history)
    }

    /// The [`Count`] of the request of `input`.
    pub fn count(&self, input: &Input) -> Count {
        let request = self.request(input);
        let at = request.messages.len().saturating_sub(1);
        let (history, sent) = request.messages.split_at(at);
        let message = messages_tokens_rough(&[text_message(Role::User, &input.message)]);
        Count {
            tokens: request_tokens_rough(&request),
            system: system_tokens_rough(&request),
            tools: tools_tokens_rough(&request),
            memory: messages_tokens_rough(sent).saturating_sub(message),
            history: messages_tokens_rough(history),
            message,
        }
    }
}

/// The report of the inputs directory `dir`: one entry per input of [`inputs`], counted under
/// the [`Setup`] of `dir`, as one JSON line.
///
/// # Errors
/// The first error of [`inputs`] or [`Setup::read`].
pub fn report(dir: &Path) -> Result<String, Error> {
    let inputs = inputs(dir)?;
    let setup = Setup::read(dir)?;
    let entries: Vec<String> = inputs
        .iter()
        .map(|input| setup.count(input).json(&input.id))
        .collect();
    Ok(format!(
        "{{\"kind\": \"{KIND}\", \"version\": {VERSION}, \"estimator\": \"{ESTIMATOR}\", \
         \"inputs\": [{}]}}\n",
        entries.join(", ")
    ))
}

/// The tools of an owner turn in the order `paseka-engine` registers them, over the garden and
/// the stores under `state`.
fn tools(brain: &Brain, seeds: Vec<Seed>, state: &Path) -> Result<Registry, DuplicateTool> {
    let db = state.join("journal.sqlite3");
    let garden = garden::Client::new(state.join("garden.sock"));
    let turn = journal::Turn {
        session: 1,
        number: 1,
    };
    let owner = Origin::TopLevelOwner;
    let gateway = gateway::Client::new(
        state.join("qb.sock"),
        Duration::from_secs(5),
        Duration::from_secs(600),
    );
    let mut tools = Registry::builtin(
        &state.join("terminal-output"),
        Redactor { enabled: true },
        None,
        &brain.skills,
        None,
    );
    tools.register(Box::new(Memory::new(brain)))?;
    tools.register(Box::new(StashList::new(Stash::new(None))))?;
    tools.register(Box::new(SessionSearch::new(db.clone(), turn.session)))?;
    tools.register(Box::new(Forget::new(
        db.clone(),
        Some(garden.clone()),
        None,
        turn,
        owner,
    )))?;
    tools.register(Box::new(ArchiveSearch::new(
        db.clone(),
        turn.session,
        Some(garden.clone()),
        None,
    )))?;
    tools.register(Box::new(SetModel::new(
        db.clone(),
        SESSION.to_owned(),
        (ROUTE.to_owned(), ROUTE.to_owned()),
        gateway,
        owner,
    )))?;
    tools.register(Box::new(CorePromptPropose::new(store::beside(&db), seeds)))?;
    tools.register(Box::new(GardenSearch::new(garden.clone())))?;
    tools.register(Box::new(GardenReview::new(garden.clone())))?;
    tools.register(Box::new(GardenPropose::new(garden, owner)))?;
    Ok(tools)
}

/// The host the file at `path` describes: exactly the lines `system: <kernel>`,
/// `home: <directory>` and `cwd: <directory>`, in any order; blank lines are skipped.
///
/// # Errors
/// [`Error::Read`] or [`Error::Malformed`].
fn host(path: &Path) -> Result<Host, Error> {
    let malformed = |why: String| Error::Malformed(path.to_owned(), why);
    let text = std::fs::read_to_string(path).map_err(|e| Error::Read(path.to_owned(), e))?;
    let (mut system, mut home, mut cwd) = (None, None, None);
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let Some((key, value)) = line.split_once(':') else {
            return Err(malformed(format!("`{line}` is not `key: value`")));
        };
        let slot = match key {
            "system" => &mut system,
            "home" => &mut home,
            "cwd" => &mut cwd,
            _ => return Err(malformed(format!("unknown key `{key}`"))),
        };
        let value = value.trim();
        if value.is_empty() || slot.is_some() {
            return Err(malformed(format!("`{key}` is blank or given twice")));
        }
        *slot = Some(value.to_owned());
    }
    let missing = |key: &str| malformed(format!("no `{key}`"));
    Ok(Host {
        system: system.ok_or_else(|| missing("system"))?,
        home: home.ok_or_else(|| missing("home"))?,
        cwd: PathBuf::from(cwd.ok_or_else(|| missing("cwd"))?),
    })
}

/// No setting variable: the counted turns read only the settings file.
fn no_env(_: &str) -> Option<OsString> {
    None
}
