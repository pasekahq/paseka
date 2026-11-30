//! Stash level 1 in `paseka-tg` (ADR-0128), an owner-designed addition, not a port: `/secret`
//! makes a one-time form link and answers with a reply keyboard whose button opens the form
//! page; the page's `web_app_data` payload is opened here and stored; `/secrets` lists the names
//! and comments and `/secret_delete NAME` deletes one. Nothing of this reaches the engine, and a
//! log line names at most a secret's name, never a payload or a value.

use std::path::PathBuf;
use std::time::{Instant, SystemTime};

use paseka_contracts::config::Language;
use paseka_stash::form::FormError;
use paseka_stash::{Forms, Invalid, Store, placeholder};
use serde_json::{Value, json};

use crate::ingress::StashRequest;

/// The form page when `stash.form_url` is unset: `docs/stash/` of the repository on GitHub
/// Pages.
pub const DEFAULT_FORM_URL: &str = "https://pasekahq.github.io/paseka/stash/";

/// The stash keys of `paseka.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StashSettings {
    /// The store's directory (`stash.dir`, else the default under the state home); `None` when
    /// neither the key nor `XDG_STATE_HOME` or `HOME` names one.
    pub dir: Option<PathBuf>,
    /// The form page (`stash.form_url`, else [`DEFAULT_FORM_URL`]).
    pub form_url: String,
}

/// What the owner gets back: a plain text and, for a button or its removal, a `reply_markup`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// The text, sent without a parse mode.
    pub text: String,
    /// The reply keyboard to show or remove.
    pub markup: Option<Value>,
}

/// The pending links and the store; it lives on the channel's loop thread.
#[derive(Debug)]
pub struct Stash {
    forms: Forms,
    store: Option<Store>,
    form_url: String,
    language: Language,
}

impl Stash {
    /// The stash of `settings`, answering in `language`.
    pub fn new(settings: StashSettings, language: Language) -> Self {
        Self {
            forms: Forms::new(),
            store: settings.dir.map(Store::new),
            form_url: settings.form_url,
            language,
        }
    }

    /// Answers `request`, received at `now`.
    pub fn answer(&mut self, request: &StashRequest, now: Instant) -> Reply {
        let Some(store) = &self.store else {
            eprintln!("paseka-tg: stash: no directory (set stash.dir, XDG_STATE_HOME or HOME)");
            return self.text(Text::NoStore);
        };
        match request {
            StashRequest::New => self.link(now),
            StashRequest::List => match store.list() {
                Ok(entries) if entries.is_empty() => self.text(Text::Empty),
                Ok(entries) => {
                    let mut text = self.words(Text::ListHead).to_owned();
                    for entry in entries {
                        text.push_str("\n• ");
                        text.push_str(&entry.name);
                        if !entry.comment.is_empty() {
                            text.push_str(" — ");
                            text.push_str(&entry.comment);
                        }
                    }
                    plain(text)
                }
                Err(e) => self.store_failed(&e),
            },
            StashRequest::Delete(None) => self.text(Text::DeleteUsage),
            StashRequest::Delete(Some(name)) => match store.delete(name) {
                Ok(true) => {
                    eprintln!("paseka-tg: stash: secret {name} deleted");
                    plain(self.named(Text::Deleted, name))
                }
                Ok(false) => plain(self.named(Text::NoSuch, name)),
                Err(e) => self.store_failed(&e),
            },
            StashRequest::Form(payload) => self.form(payload, now),
        }
    }

    fn link(&mut self, now: Instant) -> Reply {
        let link = match self.forms.create(now) {
            Ok(link) => link,
            Err(e) => {
                eprintln!("paseka-tg: stash: no link made: {e}");
                return self.text(Text::Failed);
            }
        };
        let url = link.url(&self.form_url, self.language_code());
        eprintln!(
            "paseka-tg: stash: form link made, {} pending",
            self.forms.pending(now)
        );
        Reply {
            text: self.words(Text::Link).to_owned(),
            markup: Some(json!({
                "keyboard": [[{"text": self.words(Text::Button), "web_app": {"url": url}}]],
                "one_time_keyboard": true,
                "resize_keyboard": true,
            })),
        }
    }

    fn form(&mut self, payload: &str, now: Instant) -> Reply {
        let removed = Some(json!({"remove_keyboard": true}));
        let secret = match self.forms.open(payload, now) {
            Ok(secret) => secret,
            Err(e) => {
                eprintln!("paseka-tg: stash: form refused: {e}");
                return Reply {
                    text: self.refused(e),
                    markup: removed,
                };
            }
        };
        let Some(store) = &self.store else {
            return self.text(Text::NoStore);
        };
        let updated = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let text = match store.put(&secret, updated) {
            Ok(replaced) => {
                let done = if replaced { "replaced" } else { "saved" };
                eprintln!("paseka-tg: stash: secret {} {done}", secret.name);
                let head = if replaced {
                    Text::Replaced
                } else {
                    Text::Saved
                };
                format!(
                    "{}{}",
                    self.named(head, &secret.name),
                    self.words(Text::Use)
                        .replace("{placeholder}", &placeholder(&secret.name))
                )
            }
            Err(e) => {
                eprintln!("paseka-tg: stash: secret {} not stored: {e}", secret.name);
                self.words(Text::Failed).to_owned()
            }
        };
        Reply {
            text,
            markup: removed,
        }
    }

    fn store_failed(&self, e: &paseka_stash::StoreError) -> Reply {
        eprintln!("paseka-tg: stash: {e}");
        self.text(Text::Failed)
    }

    fn refused(&self, e: FormError) -> String {
        let reason = match e {
            FormError::UnknownLink | FormError::Expired => Text::Stale,
            FormError::Invalid(Invalid::Name) => Text::BadName,
            FormError::Invalid(Invalid::Comment) => Text::BadComment,
            FormError::Invalid(Invalid::Value) => Text::BadValue,
            FormError::TooLarge => Text::TooLarge,
            FormError::Random | FormError::Malformed | FormError::Undecryptable => Text::Damaged,
        };
        format!("{}{}", self.words(reason), self.words(Text::Again))
    }

    fn language_code(&self) -> &'static str {
        match self.language {
            Language::Ru => "ru",
            Language::En => "en",
        }
    }

    fn text(&self, text: Text) -> Reply {
        plain(self.words(text).to_owned())
    }

    fn named(&self, text: Text, name: &str) -> String {
        self.words(text).replace("{name}", name)
    }

    fn words(&self, text: Text) -> &'static str {
        let (ru, en) = text.words();
        match self.language {
            Language::Ru => ru,
            Language::En => en,
        }
    }
}

fn plain(text: String) -> Reply {
    Reply { text, markup: None }
}

/// The fixed texts of the stash, each in Russian and English.
#[derive(Debug, Clone, Copy)]
enum Text {
    Link,
    Button,
    Saved,
    Replaced,
    Use,
    Stale,
    Damaged,
    TooLarge,
    BadName,
    BadComment,
    BadValue,
    Again,
    Empty,
    ListHead,
    DeleteUsage,
    Deleted,
    NoSuch,
    Failed,
    NoStore,
}

impl Text {
    fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::Link => (
                "Нажмите кнопку «🔐 Добавить секрет» внизу и заполните форму: имя, комментарий и \
                 значение. Значение шифруется на вашем устройстве и попадает только на сервер — ни \
                 в чат, ни к ассистенту. Ссылка одноразовая и действует 15 минут.",
                "Tap «🔐 Add a secret» below and fill in the form: a name, a comment and the value. \
                 The value is encrypted on your device and reaches only the server, never the chat \
                 or the assistant. The link works once, for 15 minutes.",
            ),
            Self::Button => ("🔐 Добавить секрет", "🔐 Add a secret"),
            Self::Saved => ("Секрет «{name}» сохранён.", "Secret «{name}» saved."),
            Self::Replaced => ("Секрет «{name}» обновлён.", "Secret «{name}» replaced."),
            Self::Use => (
                " Ассистент видит только его имя и комментарий, но не значение. Попросите \
                 ассистента воспользоваться им: он напишет {placeholder}, и значение подставится \
                 при выполнении, минуя разговор.",
                " The assistant sees only its name and comment, never the value. Ask the \
                 assistant to use it: it writes {placeholder}, and the value is filled in when the \
                 command runs, bypassing the conversation.",
            ),
            Self::Stale => (
                "Ссылка устарела или уже использована.",
                "The link expired or was already used.",
            ),
            Self::Damaged => (
                "Данные формы не удалось расшифровать.",
                "The form's data could not be decrypted.",
            ),
            Self::TooLarge => (
                "Данные формы слишком велики.",
                "The form's data is too large.",
            ),
            Self::BadName => (
                "Имя должно быть от 1 до 64 символов: буквы, цифры, _ . -",
                "The name must be 1 to 64 letters, digits, _ . -",
            ),
            Self::BadComment => (
                "Комментарий длиннее 200 символов.",
                "The comment is longer than 200 characters.",
            ),
            Self::BadValue => (
                "Значение пустое или длиннее 2048 байт.",
                "The value is empty or longer than 2048 bytes.",
            ),
            Self::Again => (
                " Ничего не сохранено. Отправьте /secret ещё раз, чтобы получить новую ссылку.",
                " Nothing was stored. Send /secret again for a new link.",
            ),
            Self::Empty => (
                "Секретов пока нет. Добавить: /secret",
                "No secrets yet. Add one: /secret",
            ),
            Self::ListHead => (
                "Секреты (значения не показываются):",
                "Secrets (values are never shown):",
            ),
            Self::DeleteUsage => (
                "Укажите имя: /secret_delete ИМЯ",
                "Name the secret: /secret_delete NAME",
            ),
            Self::Deleted => ("Секрет «{name}» удалён.", "Secret «{name}» deleted."),
            Self::NoSuch => (
                "Секрета «{name}» нет. Список: /secrets",
                "There is no secret «{name}». List: /secrets",
            ),
            Self::Failed => (
                "Хранилище секретов не сработало; подробности в журнале paseka-tg. Ничего не \
                 сохранено.",
                "The secret store failed; see the paseka-tg journal. Nothing was stored.",
            ),
            Self::NoStore => (
                "Хранилище секретов не настроено: задайте stash.dir в paseka.toml.",
                "The secret store is not set up: set stash.dir in paseka.toml.",
            ),
        }
    }
}
