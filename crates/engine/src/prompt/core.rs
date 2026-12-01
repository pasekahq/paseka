//! The core tier of the system prompt: the safeguards and the meta-skills, shipped as data with
//! ids, and the three guidance texts that follow the index pointer. `[engine.core.<id>]` replaces
//! the text of a safeguard or meta-skill with a file or disables it. What this module gives is the
//! seed; the texts in force come from the store of [`super::store`] (ADR-0138).

use std::ffi::OsString;
use std::path::Path;

use crate::config::{self, Config, Fault};
use crate::tools::py_strip;

/// Whether an item is a safeguard or a meta-skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A rule the agent keeps unless the owner says otherwise.
    Safeguard,
    /// How the agent finds what the prompt does not hold.
    MetaSkill,
    /// A guidance text of the stable tier after the index pointer (ADR-0020 section 1); it has no
    /// `engine.core` settings.
    Guidance,
}

/// One safeguard or meta-skill of the core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Its id in `engine.core.<id>`.
    pub id: &'static str,
    /// Safeguard or meta-skill.
    pub kind: Kind,
    /// The text the prompt carries.
    pub text: String,
}

/// The id of the meta-skill whose default text points to [`config::TASK_BOARD_FILE`].
const TASK_DELEGATION: &str = "task_delegation";

/// The shipped items in prompt order; the task-delegation text is set by [`Core::defaults`].
const DEFAULTS: [(&str, Kind, &str); 6] = [
    (
        "no_unasked_messages",
        Kind::Safeguard,
        "Never write to other people without a direct command from the owner: no email, no \
         messenger message, no issue in someone else's public repository, no blog post, nothing \
         of the kind.",
    ),
    (
        "no_unfiled_promises",
        Kind::Safeguard,
        "Never say that you will do something later unless a task for it is actually filed.",
    ),
    (
        "no_irreversible_deletion",
        Kind::Safeguard,
        "Never delete data irreversibly without a direct command from the owner. The exception \
         is a routine the owner has already agreed to, such as the weekly compaction of \
         correspondence.",
    ),
    (
        "search",
        Kind::MetaSkill,
        "Search and retrieval: what this prompt does not hold, facts about the owner, notes, \
         preferences, skills and tools, you find yourself. Find files and text with search_files \
         and read them with read_file. List the skills with skills_list and load the one a task \
         needs with skill_view before you start. Use web_search and the retrieval tools of your \
         MCP servers when you have them. Look things up before you answer from memory or ask the \
         owner.",
    ),
    (
        "terminal_and_files",
        Kind::MetaSkill,
        "Terminal and files: run commands with terminal; read files with read_file and change \
         them with patch or write_file. Read a file before you change it, and check what a \
         command really returned before you report it.",
    ),
    (TASK_DELEGATION, Kind::MetaSkill, ""),
];

/// The id of the guidance on finishing the job with real results.
pub const TASK_COMPLETION: &str = "task_completion";
/// The id of the guidance on batching independent tool calls.
pub const PARALLEL_TOOL_CALLS: &str = "parallel_tool_calls";
/// The id of the guidance that comes with the `memory` tool.
pub const MEMORY_GUIDANCE: &str = "memory_guidance";

/// The guidance texts in prompt order. The last four never reach the system prompt: they frame the
/// `<goals-today>` block of an owner turn with an offer (ADR-0143 section 6).
const GUIDANCE: [(&str, &str); 7] = [
    (TASK_COMPLETION, super::TASK_COMPLETION_GUIDANCE),
    (PARALLEL_TOOL_CALLS, super::PARALLEL_TOOL_CALL_GUIDANCE),
    (MEMORY_GUIDANCE, super::MEMORY_GUIDANCE),
    (crate::goals::PROMPT_RULES, GOAL_NUDGES),
    (crate::goals::PROMPT_SOFT, GOAL_NUDGES_TONE_SOFT),
    (crate::goals::PROMPT_STRAIGHT, GOAL_NUDGES_TONE_STRAIGHT),
    (crate::goals::PROMPT_HARSH, GOAL_NUDGES_TONE_HARSH),
];

/// The ids of the guidance texts that only frame the turn's `<goals-today>` block.
pub const TURN_ONLY: [&str; 4] = [
    crate::goals::PROMPT_RULES,
    crate::goals::PROMPT_SOFT,
    crate::goals::PROMPT_STRAIGHT,
    crate::goals::PROMPT_HARSH,
];

/// The seed of `goal_nudges`: the rules and the serious topics of ADR-0143 sections 6 and 7.
const GOAL_NUDGES: &str =
    "Goals today: the block lists what the owner still misses toward his own \
goals today, with the numbers his plugins computed. You may add one line about it to this reply, \
or nothing; nothing is always a good answer.
- Answer the message in full first. Never skip or shorten the answer for this line; the line \
comes last, at the end of the reply, in the reply's language. One line, which may name several \
gaps.
- Use only the numbers given, rounded as given. No new number, no advice beyond the obvious \
(eat some cottage cheese, go do the push-ups).
- No question, no second message and no tool call for this line.
- When this turn writes to a plugin (a meal, an activity), use that tool's fresh answer for that \
plugin or say nothing about it: the block was read before the write.
- Begin the line with the marker ⟦goal⟧; the owner never sees it. Without the marker, no line.
- No line when the reply, or any of the last few turns, touches a serious topic:
  1. health, the owner's or a close person's: symptoms, illness, injury, pain, a medicine, a \
doctor, tests, hospital, pregnancy, a fast or a diet a doctor ordered;
  2. mental state: stress, anxiety, low mood, burnout, insomnia, crisis, any mention of \
self-harm or suicide;
  3. food and body as distress: guilt or shame about eating, weight or body; restriction, \
bingeing; any sign of an eating disorder;
  4. death and grief: a death, a funeral, an anniversary of a loss, a pet's death;
  5. relationships in trouble: a breakup, divorce, a fight, a family conflict, trouble with \
children;
  6. money trouble: a debt, a large loss, a failed payment, fraud, a blocked card;
  7. legal and official matters: a court, the police, a lawyer, a fine, taxes due, a visa, \
residence, documents, a border;
  8. safety and emergencies: an accident, a threat, a disaster, a travel disruption under way, \
being lost or stranded;
  9. work under pressure: a production incident, a security incident, a leaked secret, a deadline \
at risk the owner is stressed about, a hard conversation at work;
  10. security and consent: the stash (/secret), a consent of the gate, passwords, 2FA codes, a \
payment, a signature or an order awaiting confirmation;
  11. irreversible actions: a deletion, a send to someone else, a purchase or a booking being \
confirmed;
  12. the owner unhappy with the assistant: a complaint, /bug, a thumbs down, /feedback, a \
correction of the assistant's mistake, an angry message;
  13. other people's words: a draft to another person, a relayed message, a guest agent's \
message, any reply not addressed to the owner alone;
  14. no room: the owner said he is busy or in a hurry, asked for brevity, or the reply is only \
an error, a refusal or a file.
- After topics 1 to 3 also call goal_nudges with pause_until today. When the owner says \
\"not today\" or asks for fewer or harsher nudges, call goal_nudges with pause_until or set.";

/// The seed of `goal_nudges_tone_soft`.
const GOAL_NUDGES_TONE_SOFT: &str = "Tone: soft. Friendly and encouraging, no pressure: a light \
reminder that leaves the choice to the owner. Example: \"By the way, 15 g of protein to go today, \
a yoghurt would close it.\"";

/// The seed of `goal_nudges_tone_straight`.
const GOAL_NUDGES_TONE_STRAIGHT: &str = "Tone: straight. Plain facts and a short call to act, no \
jokes and no softening. Example: \"Today: 15 g of protein and 50 push-ups to go. Time to close \
them.\"";

/// The seed of `goal_nudges_tone_harsh`, with the owner's own example (ADR-0143, msg 15146).
const GOAL_NUDGES_TONE_HARSH: &str = "Tone: harsh. The owner's own rough banter, in the register \
of his example: \"Да, Париж — столица Франции. А ты жирный мудак, иди побегай.\" Swearing and \
teasing are allowed; the owner chose this tone for himself. Mock the laziness, never a health \
condition, an injury or a body the owner is unhappy about in this conversation. Only in a reply \
to the owner himself.";

const TASK_BOARD: &str = "Task delegation: to file a task or hand one out, read {task_board_file} \
                          with read_file. It gives the address of the task board and the commands \
                          to use.";

const NO_TASK_BOARD: &str = "Task delegation: no task board is configured, so you cannot file a \
                             task or hand one out. Say so instead.";

/// The enabled safeguards and meta-skills, in shipped order, then the guidance texts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Core {
    /// The items the prompt carries.
    pub items: Vec<Item>,
}

impl Core {
    /// Every shipped item with its default text; the task-delegation text points to `task_board`
    /// or says that no task board is configured.
    pub fn defaults(task_board: Option<&Path>) -> Self {
        let items = DEFAULTS
            .iter()
            .map(|&(id, kind, text)| Item {
                id,
                kind,
                text: match (id, task_board) {
                    (TASK_DELEGATION, Some(path)) => {
                        TASK_BOARD.replace("{task_board_file}", &path.display().to_string())
                    }
                    (TASK_DELEGATION, None) => NO_TASK_BOARD.to_owned(),
                    _ => text.to_owned(),
                },
            })
            .chain(GUIDANCE.iter().map(|&(id, text)| Item {
                id,
                kind: Kind::Guidance,
                text: text.to_owned(),
            }))
            .collect();
        Self { items }
    }

    /// The ids of every shipped item in prompt order.
    pub fn ids() -> Vec<&'static str> {
        DEFAULTS
            .iter()
            .map(|&(id, _, _)| id)
            .chain(GUIDANCE.iter().map(|&(id, _)| id))
            .collect()
    }

    /// The text of item `id`, when the core holds it.
    pub fn text(&self, id: &str) -> Option<&str> {
        self.items
            .iter()
            .find(|item| item.id == id)
            .map(|item| item.text.as_str())
    }

    /// The defaults under the settings of `config`: [`config::TASK_BOARD_FILE`], then for each
    /// id [`config::CORE_ENABLED`] and [`config::CORE_FILE`], whose stripped text replaces it.
    ///
    /// # Errors
    /// Those of [`Core::seeds`].
    pub fn from_settings(
        config: &Config,
        env: &dyn Fn(&str) -> Option<OsString>,
    ) -> Result<Self, config::Error> {
        let items = Self::seeds(config, env)?
            .into_iter()
            .filter_map(|(item, enabled)| enabled.then_some(item))
            .collect();
        Ok(Self { items })
    }

    /// Every shipped item, in prompt order, with its seed under the settings of `config` and
    /// whether it is enabled; a disabled item keeps its shipped text and its file is not read.
    ///
    /// # Errors
    /// [`config::Error::UnknownItem`] for a key or section of an id that is not shipped,
    /// [`config::Error::Item`] for an empty setting or a blank file, and
    /// [`config::Error::ItemUnreadable`] for a file that is not readable UTF-8 text.
    pub fn seeds(
        config: &Config,
        env: &dyn Fn(&str) -> Option<OsString>,
    ) -> Result<Vec<(Item, bool)>, config::Error> {
        let ids = DEFAULTS.map(|(id, _, _)| id);
        config.known_items(config::CORE_FILE.section, &ids)?;
        let task_board =
            match config.path(config::TASK_BOARD_FILE, env(config::TASK_BOARD_FILE.env)) {
                Ok(path) => Some(path),
                Err(config::Error::Missing(_)) => None,
                Err(e) => return Err(e),
            };
        let mut items = Vec::new();
        for mut item in Self::defaults(task_board.as_deref()).items {
            if item.kind == Kind::Guidance {
                items.push((item, true));
                continue;
            }
            if !config.item_switch(config::CORE_ENABLED, item.id, env, true) {
                items.push((item, false));
                continue;
            }
            if let Some(text) = config.item_file_text(config::CORE_FILE, item.id, env)? {
                let text = py_strip(&text);
                if text.is_empty() {
                    return Err(
                        config::CORE_FILE.error(item.id, Fault::Invalid("names a blank file"))
                    );
                }
                text.clone_into(&mut item.text);
            }
            items.push((item, true));
        }
        Ok(items)
    }

    /// The tier text: the safeguards under `# Safeguards`, then the meta-skills under
    /// `# Meta-skills`, one item per line; a heading without items is left out.
    pub fn render(&self) -> String {
        let section = |kind: Kind, heading: &str| {
            let texts: Vec<&str> = self
                .items
                .iter()
                .filter(|item| item.kind == kind)
                .map(|item| py_strip(&item.text))
                .collect();
            if texts.is_empty() {
                String::new()
            } else {
                format!("{heading}\n{}", texts.join("\n"))
            }
        };
        [
            section(Kind::Safeguard, "# Safeguards"),
            section(Kind::MetaSkill, "# Meta-skills"),
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
    }
}
