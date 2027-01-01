//! Ingress behaviour through its public API: fixtures of every update kind, owner allowlist,
//! coalescing timelines, attachments, STT, reactions and commands against a fake engine.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use paseka_channels::ingress::{
    Author, Command, Engine, EngineError, EngineStatus, FeedbackRequest, FileSource, Ingress,
    IngressConfig, Interrupted, MessageKind, MessageTexts, NewSession, Output, Ports,
    ReactionConfig, RemoteFile, RouteSwitch, Timing, Transcriber, Turn, Update, UpdateKind,
    run_command,
};
use paseka_civil::Zone;
use paseka_contracts::config::Language;
use serde_json::{Value, json};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000";
const OGG: &[u8] = b"OggS\x00\x02rest";

fn fixture(name: &str) -> Update {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/ingress/{name}.json"));
    let bytes = std::fs::read(&path).expect("fixture");
    Update::from_slice(&bytes).expect("update")
}

fn empty<T: std::fmt::Debug>(items: &[T]) {
    assert_eq!(items.len(), 0, "{items:?}");
}

/// The pointer after the prompt's text to the image saved at `path`.
fn image_hint(path: &Path) -> String {
    format!("[Image attached at: {}]", path.display())
}

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

struct FakeFiles(HashMap<String, (String, Vec<u8>)>);

impl FakeFiles {
    fn standard() -> Self {
        let mut m = HashMap::new();
        for (id, path, data) in [
            ("photo-big", "photos/file_1.png", PNG),
            (
                "photo-2",
                "photos/file_2.jpg",
                b"\xff\xd8\xff\xe0jpeg" as &[u8],
            ),
            ("voice-1", "voice/file_3.oga", OGG),
            ("audio-1", "music/file_4.mp3", b"ID3\x04tag"),
            ("video-1", "videos/file_5.mp4", b"\x00\x00\x00\x18ftypmp42"),
            ("doc-pdf", "documents/file_6.pdf", b"%PDF-1.4"),
            ("doc-txt", "documents/file_7.txt", b"hello world"),
            ("not-image", "photos/file_8.jpg", b"<html>oops</html>"),
            (
                "vn-1",
                "video_notes/file_9.mp4",
                b"\x00\x00\x00\x18ftypmp42",
            ),
        ] {
            m.insert(id.to_owned(), (path.to_owned(), data.to_vec()));
        }
        for (id, path, len) in [
            ("doc-long", "documents/file_10.txt", 100 * 1024),
            ("doc-over", "documents/file_11.txt", 100 * 1024 + 1),
        ] {
            m.insert(id.to_owned(), (path.to_owned(), vec![b'a'; len]));
        }
        Self(m)
    }
}

impl FileSource for FakeFiles {
    fn locate(&self, file_id: &str) -> io::Result<RemoteFile> {
        let (path, _) = self
            .0
            .get(file_id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "fake"))?;
        Ok(RemoteFile {
            file_path: path.clone(),
        })
    }

    fn download(&self, file: &RemoteFile, max_bytes: u64, out: &mut dyn Write) -> io::Result<u64> {
        let (_, data) = self
            .0
            .values()
            .find(|(p, _)| *p == file.file_path)
            .expect("located file");
        if data.len() as u64 > max_bytes {
            return Err(io::Error::new(io::ErrorKind::FileTooLarge, "fake"));
        }
        out.write_all(data)?;
        Ok(data.len() as u64)
    }
}

enum Stt {
    Says(&'static str),
    /// One transcript per call, in order.
    Sequence(&'static [&'static str]),
    Fails,
    Absent,
}

struct FakeStt(Option<&'static str>);

impl Transcriber for FakeStt {
    fn transcribe(
        &self,
        path: &Path,
    ) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
        assert!(path.exists());
        self.0
            .map(|t| Some(t.to_owned()))
            .ok_or_else(|| "stt down".into())
    }
}

struct SequenceStt(&'static [&'static str], std::cell::Cell<usize>);

impl Transcriber for SequenceStt {
    fn transcribe(
        &self,
        path: &Path,
    ) -> Result<Option<String>, Box<dyn std::error::Error + Send + Sync>> {
        assert!(path.exists());
        let n = self.1.get();
        self.1.set(n + 1);
        Ok(Some(self.0[n].to_owned()))
    }
}

struct FakeTexts;

impl MessageTexts for FakeTexts {
    fn text_of(&self, _chat_id: i64, message_id: i64) -> Option<(String, Author)> {
        match message_id {
            10 => Some(("Привет,\n как дела?".to_owned(), Author::Owner)),
            9011 => Some(("Готово, записал.".to_owned(), Author::Bot)),
            _ => None,
        }
    }

    fn sent_ms(&self, _chat_id: i64, message_id: i64) -> Option<i64> {
        (message_id == 9011).then_some(1_789_999_999_500)
    }
}

struct Inbox(PathBuf);

impl Inbox {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "paseka-ingress-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        Self(dir.join("inbox"))
    }
}

impl Drop for Inbox {
    fn drop(&mut self) {
        if let Some(parent) = self.0.parent() {
            let _ = std::fs::remove_dir_all(parent);
        }
    }
}

struct Setup {
    stt: Stt,
    zone: Zone,
    max_file_bytes: u64,
    language: Language,
    /// The clock [`SlowFiles`] move on, instead of files that take no time.
    slow: Option<Arc<AtomicU32>>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            stt: Stt::Says("привет из голоса"),
            zone: Zone::utc(),
            max_file_bytes: 2 * 1024 * 1024,
            language: Language::Ru,
            slow: None,
        }
    }
}

struct H {
    ingress: Ingress,
    t0: Instant,
    inbox: Inbox,
}

impl H {
    fn new() -> Self {
        Self::with(Setup::default())
    }

    fn with(setup: Setup) -> Self {
        let inbox = Inbox::new();
        let config = IngressConfig {
            owner_ids: vec![42],
            bot_username: Some("test_bot".to_owned()),
            inbox_dir: inbox.0.clone(),
            zone: setup.zone,
            max_file_bytes: setup.max_file_bytes,
            max_media_bytes: 128 * 1024 * 1024,
            timing: Timing::default(),
            reactions: ReactionConfig::in_language(setup.language),
            language: setup.language,
        };
        let ports = Ports {
            files: match setup.slow {
                Some(clock) => Box::new(SlowFiles(FakeFiles::standard(), clock)),
                None => Box::new(FakeFiles::standard()) as Box<dyn FileSource>,
            },
            stt: match setup.stt {
                Stt::Says(t) => Some(Box::new(FakeStt(Some(t))) as Box<dyn Transcriber>),
                Stt::Sequence(t) => {
                    Some(Box::new(SequenceStt(t, std::cell::Cell::new(0))) as Box<dyn Transcriber>)
                }
                Stt::Fails => Some(Box::new(FakeStt(None)) as Box<dyn Transcriber>),
                Stt::Absent => None,
            },
            texts: Some(Box::new(FakeTexts)),
        };
        Self {
            ingress: Ingress::new(config, ports),
            t0: Instant::now(),
            inbox,
        }
    }

    fn at(&self, offset: Duration) -> Instant {
        self.t0 + offset
    }

    fn send(&mut self, update: &Update, offset: Duration) -> Vec<Output> {
        let now = self.at(offset);
        self.ingress.accept(update, now)
    }

    fn poll(&mut self, offset: Duration) -> Vec<Output> {
        let now = self.at(offset);
        self.ingress.poll(now)
    }

    /// Runs every timer until idle and returns all turns.
    fn drain(&mut self) -> Vec<Turn> {
        let mut turns = Vec::new();
        while let Some(at) = self.ingress.next_deadline() {
            for out in self.ingress.poll(at) {
                match out {
                    Output::Turn(t) => turns.push(t),
                    other => panic!("unexpected {other:?}"),
                }
            }
        }
        turns
    }

    fn only_turn(&mut self, update: &Update) -> Turn {
        empty(&self.send(update, ms(0)));
        let mut turns = self.drain();
        assert_eq!(turns.len(), 1, "{turns:?}");
        turns.remove(0)
    }
}

fn text_update(update_id: i64, message_id: i64, text: &str) -> Update {
    let mut message = json!({
        "message_id": message_id, "date": 1_790_000_000,
        "chat": {"id": 1001, "type": "private"}, "from": {"id": 42, "first_name": "Owner"},
        "text": text,
    });
    if text.starts_with('/') {
        let len = text
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .encode_utf16()
            .count();
        message["entities"] = json!([{"type": "bot_command", "offset": 0, "length": len}]);
    }
    Update::from_value(json!({"update_id": update_id, "message": message})).expect("update")
}

fn with_message(base: &str, update_id: i64, patch: Value) -> Update {
    let mut raw = fixture_json(base);
    raw["update_id"] = json!(update_id);
    if let (Some(msg), Value::Object(patch)) = (raw["message"].as_object_mut(), patch) {
        msg.extend(patch);
    }
    Update::from_value(raw).expect("update")
}

fn fixture_json(name: &str) -> Value {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/ingress/{name}.json"));
    serde_json::from_slice(&std::fs::read(path).expect("fixture")).expect("json")
}

/// A zone with only a POSIX rule: UTC+2, UTC+3 from the last Sunday of March to the last of October.
fn eastern_european_zone() -> Zone {
    Zone::from_tzif(&eastern_european_tzif()).expect("tzif")
}

/// The `TZif` bytes of [`eastern_european_zone`].
fn eastern_european_tzif() -> Vec<u8> {
    let mut block = Vec::new();
    let counts = [0u32, 0, 0, 0, 1, 4];
    let header = |out: &mut Vec<u8>, version: u8| {
        out.extend_from_slice(b"TZif");
        out.push(version);
        out.extend_from_slice(&[0; 15]);
        for c in counts {
            out.extend_from_slice(&c.to_be_bytes());
        }
    };
    let data = |out: &mut Vec<u8>| {
        out.extend_from_slice(&7200i32.to_be_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(b"EET\0");
    };
    header(&mut block, b'2');
    data(&mut block);
    header(&mut block, b'2');
    data(&mut block);
    block.extend_from_slice(b"\nEET-2EEST,M3.5.0/3,M10.5.0/4\n");
    block
}

// --- Update kinds -> text the engine sees -------------------------------------------------

#[test]
fn golden_texts_of_text_like_updates() {
    let cases = [
        ("text", "Привет, как дела?"),
        (
            "custom_emoji",
            "ok <tg-emoji emoji-id=\"5368324170671202286\">😀</tg-emoji> done",
        ),
        ("rich_message", "План\n- купить хлеб\n[x] позвонить\na | b"),
        (
            "forward_user",
            "[Переслано от Test Person (@test_person), 21.09.2026 14:13]\nчужой текст",
        ),
        (
            "forward_channel",
            "[Переслано от Test Channel (@test_channel), автор Editor, 21.09.2026 14:13]\nпост",
        ),
        (
            "forward_hidden",
            "[Переслано от Hidden Sender, 21.09.2026 14:13]\nскрытый",
        ),
        (
            "forward_legacy",
            "[Переслано от Legacy, 21.09.2026 14:13]\nстарый",
        ),
        ("reply_quote", "[Replying to: \"вторая строка\"]\n\nда, это"),
        (
            "reply_text",
            "[Replying to: \"исходное сообщение\"]\n\nответ",
        ),
        ("edited_text", "исправленный текст"),
        (
            "sticker",
            "[The user sent a sticker 👍 from \"TestPack\"~ It shows: \"a sticker with emoji 👍\" (=^.w.^=)]",
        ),
        (
            "sticker_animated",
            "[The user sent an animated sticker 🔥~ I can't see animated ones yet, but the emoji suggests: 🔥]",
        ),
        (
            "location",
            "[The user shared a location pin.]\nlatitude: 35.0\nlongitude: 33.25\n\
             Map: https://www.google.com/maps/search/?api=1&query=35.0,33.25\n\
             Ask what they'd like to find nearby (restaurants, cafes, etc.) and any preferences.",
        ),
        (
            "venue",
            "[The user shared a location pin.]\nVenue: Test Cafe\nAddress: 1 Test Street\nlatitude: 35.5\n\
             longitude: 33.5\nMap: https://www.google.com/maps/search/?api=1&query=35.5,33.5\n\
             Ask what they'd like to find nearby (restaurants, cafes, etc.) and any preferences.",
        ),
        (
            "unknown_field",
            "[Telegram: пришло сообщение неподдерживаемого формата (поля: future_content); текст извлечь \
             не удалось — попроси владельца переслать его обычным текстом]",
        ),
    ];
    for (name, expected) in cases {
        let turn = H::new().only_turn(&fixture(name));
        assert_eq!(turn.text, expected, "{name}");
        assert_eq!(
            (turn.chat_id, turn.internal, turn.context.as_deref()),
            (1001, false, None),
            "{name}"
        );
    }
}

/// Inline code reaches the engine whole: as a Telegram `code` entity, as literal backticks and
/// as a code node of a rich message, the text after the code is kept.
#[test]
fn text_around_inline_code_is_kept() {
    let plain =
        "Use the terminal tool to run sleep 120; echo late, then reply with its output only.";
    let ticks =
        "Use the terminal tool to run `sleep 120; echo late`, then reply with its output only.";
    let message = |fields: Value| {
        let mut message = json!({
            "message_id": 1, "date": 1_790_000_000,
            "chat": {"id": 1001, "type": "private"}, "from": {"id": 42, "first_name": "Owner"},
        });
        message
            .as_object_mut()
            .expect("message")
            .extend(fields.as_object().expect("fields").clone());
        Update::from_value(json!({"update_id": 1, "message": message})).expect("update")
    };
    let entity = message(json!({
        "text": plain,
        "entities": [{"type": "code", "offset": 29, "length": 20}],
    }));
    let rich = message(
        json!({"rich_message": {"blocks": [{"type": "paragraph", "text": [
            "Use the terminal tool to run ",
            {"type": "code", "text": "sleep 120; echo late"},
            ", then reply with its output only.",
        ]}]}}),
    );
    assert_eq!(H::new().only_turn(&entity).text, plain);
    assert_eq!(H::new().only_turn(&text_update(1, 1, ticks)).text, ticks);
    assert_eq!(H::new().only_turn(&rich).text, plain);
}

#[test]
fn reply_and_ids_are_kept_for_answers() {
    let turn = H::new().only_turn(&fixture("reply_quote"));
    assert_eq!(turn.message_id, Some(17));
    assert_eq!(turn.update_id, 8);
    assert_eq!(turn.date, 1_790_000_000);
    let reply = turn.reply.expect("reply");
    assert_eq!(
        (reply.message_id, reply.text.as_deref()),
        (9, Some("вторая строка"))
    );
}

#[test]
fn forward_dates_follow_the_configured_zone() {
    let mut h = H::with(Setup {
        zone: eastern_european_zone(),
        ..Setup::default()
    });
    let turn = h.only_turn(&fixture("forward_user"));
    assert_eq!(
        turn.text,
        "[Переслано от Test Person (@test_person), 21.09.2026 17:13]\nчужой текст"
    );
    let winter = with_message(
        "forward_user",
        2,
        json!({"forward_origin": {"type": "user", "date": 1_800_000_000, "sender_user": {"id": 77, "first_name": "Test"}}}),
    );
    let turn = H::with(Setup {
        zone: eastern_european_zone(),
        ..Setup::default()
    })
    .only_turn(&winter);
    assert_eq!(
        turn.text,
        "[Переслано от Test, 15.01.2027 10:00]\nчужой текст"
    );
}

#[test]
fn messages_no_handler_reads_are_counted_not_delivered() {
    let mut h = H::new();
    empty(&h.send(&fixture("contact"), ms(0)));
    assert_eq!(h.ingress.next_deadline(), None);
    assert_eq!(h.ingress.stats().unhandled, 1);
    // A button press is a `Callback`; the ingress makes nothing of it (the guest gate's buttons
    // went to the gate before, ADR-0083) and counts it skipped.
    let mut h = H::new();
    let button = fixture("callback_query");
    assert!(matches!(button.kind(), Some(UpdateKind::Callback(_))));
    empty(&h.send(&button, ms(0)));
    assert_eq!(h.ingress.stats().skipped_updates, 1);
    let mut h = H::new();
    empty(&h.send(&fixture("callback_query"), ms(0)));
    empty(&h.send(&fixture("callback_query"), ms(10)));
    assert_eq!(h.ingress.stats().skipped_updates, 2);
    assert_eq!(h.ingress.stats().strangers, 0);
}

#[test]
fn an_edited_text_becomes_a_new_turn() {
    let mut h = H::new();
    let first = h.only_turn(&text_update(22, 32, "исходный текст"));
    assert_eq!(
        (first.text.as_str(), first.message_id),
        ("исходный текст", Some(32))
    );
    let edited = h.only_turn(&fixture("edited_text"));
    assert_eq!(
        (edited.text.as_str(), edited.message_id, edited.update_id),
        ("исправленный текст", Some(32), 23)
    );
}

#[test]
fn an_edited_photo_is_dropped_without_a_download() {
    let mut raw = fixture_json("photo");
    let mut message = raw["message"].take();
    message["edit_date"] = json!(1_790_000_100);
    raw = json!({"update_id": raw["update_id"].clone(), "edited_message": message});
    let mut h = H::new();
    empty(&h.send(&Update::from_value(raw).expect("update"), ms(0)));
    assert_eq!(h.ingress.next_deadline(), None);
    assert_eq!(h.ingress.stats().unhandled, 1);
    assert!(!h.inbox.0.exists());
}

#[test]
fn an_edit_counts_from_its_own_time() {
    let mut h = H::new();
    assert_eq!(
        h.only_turn(&text_update(22, 32, "text")).date,
        1_790_000_000
    );
    assert_eq!(h.only_turn(&fixture("edited_text")).date, 1_790_000_100);
}

#[test]
fn a_live_location_that_moves_starts_one_turn() {
    let mut h = H::new();
    let mut raw = fixture_json("location");
    raw["message"]["location"]["live_period"] = json!(900);
    assert_eq!(
        h.only_turn(&Update::from_value(raw.clone()).expect("update"))
            .kind,
        MessageKind::Location
    );
    let mut message = raw["message"].take();
    for n in 1..4 {
        message["edit_date"] = json!(1_790_000_000 + n * 60);
        message["location"]["latitude"] = json!(35.0 + f64::from(n) / 100.0);
        let update = json!({"update_id": 18 + n, "edited_message": message.clone()});
        empty(&h.send(&Update::from_value(update).expect("update"), ms(0)));
    }
    empty(&h.drain());
    assert_eq!(h.ingress.stats().unhandled, 3);
}

// --- Allowlist ------------------------------------------------------------------------------

#[test]
fn only_the_owner_reaches_the_engine() {
    let mut h = H::new();
    empty(&h.send(&fixture("stranger"), ms(0)));
    empty(&h.send(&fixture("group"), ms(0)));
    let mut reaction = fixture_json("reaction");
    reaction["message_reaction"]["user"]["id"] = json!(4242);
    empty(&h.send(&Update::from_value(reaction).expect("update"), ms(0)));
    assert_eq!(h.ingress.next_deadline(), None);
    let stats = h.ingress.stats();
    assert_eq!((stats.strangers, stats.other_chats), (2, 1));
    empty(&h.drain());
    assert_eq!(h.only_turn(&fixture("text")).text, "Привет, как дела?");
}

// --- Coalescing -----------------------------------------------------------------------------

#[test]
fn short_text_waits_for_the_quiet_window() {
    let mut h = H::new();
    empty(&h.send(&text_update(1, 1, "один"), ms(0)));
    assert_eq!(h.ingress.next_deadline(), Some(h.at(ms(180))));
    empty(&h.poll(ms(180)));
    assert_eq!(h.ingress.next_deadline(), Some(h.at(ms(2180))));
    empty(&h.poll(ms(2179)));
    let out = h.poll(ms(2180));
    assert!(matches!(&out[..], [Output::Turn(t)] if t.text == "один"));
    assert_eq!(h.ingress.next_deadline(), None);
}

#[test]
fn messages_within_two_seconds_become_one_turn() {
    let mut h = H::new();
    h.send(&text_update(1, 1, "первое"), ms(0));
    h.poll(ms(180));
    h.send(&text_update(2, 2, "второе"), ms(1500));
    h.poll(ms(1680));
    assert_eq!(h.ingress.next_deadline(), Some(h.at(ms(3680))));
    let turns = h.drain();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].text, "первое\n\nвторое");
    assert_eq!(turns[0].message_id, Some(2));
}

/// The files of [`FakeFiles`], each download of which takes five seconds of a clock that counts
/// milliseconds.
struct SlowFiles(FakeFiles, Arc<AtomicU32>);

impl FileSource for SlowFiles {
    fn locate(&self, file_id: &str) -> io::Result<RemoteFile> {
        self.0.locate(file_id)
    }

    fn download(&self, file: &RemoteFile, max_bytes: u64, out: &mut dyn Write) -> io::Result<u64> {
        self.1.fetch_add(5_000, Ordering::Relaxed);
        self.0.download(file, max_bytes, out)
    }
}

#[test]
fn a_slow_download_parts_no_file_from_its_comment_or_the_files_before_it() {
    let document = |id: i64| {
        with_message(
            "document_pdf",
            id,
            json!({"message_id": id, "caption": null}),
        )
    };
    let photo = |id: i64| {
        let patch = json!({"message_id": id, "media_group_id": "album-1", "caption": null});
        with_message("photo", id, patch)
    };
    let comment = |id: i64| text_update(id, id, "это к файлам");
    // A file and its comment; more files than the seven seconds a turn collects for take to
    // download; an album. What comes while a file downloads is taken right after it.
    for updates in [
        vec![document(1), comment(2)],
        vec![document(1), document(2), document(3), comment(4)],
        vec![photo(1), photo(2), photo(3), comment(4)],
        vec![comment(1), document(2), document(3)],
    ] {
        let passed = Arc::new(AtomicU32::new(0));
        let mut h = H::with(Setup {
            slow: Some(Arc::clone(&passed)),
            ..Setup::default()
        });
        let t0 = h.t0;
        let clock = || t0 + ms(u64::from(passed.load(Ordering::Relaxed)));
        for update in &updates {
            empty(&h.ingress.accept_by(update, &clock));
            empty(&h.ingress.poll(clock()));
        }
        let turns = h.drain();
        assert_eq!(turns.len(), 1, "{turns:?}");
        assert_eq!(turns[0].attachments.len(), updates.len() - 1);
        assert!(turns[0].text.contains("это к файлам"), "{turns:?}");
    }
}

#[test]
fn a_coalesced_turn_is_capped_at_seven_seconds() {
    let mut h = H::new();
    let mut turns = Vec::new();
    for i in 0..6 {
        let offset = ms(1500 * i);
        h.send(
            &text_update(
                i64::try_from(i).expect("i"),
                i64::try_from(i).expect("i"),
                &format!("m{i}"),
            ),
            offset,
        );
        for out in h.poll(offset + ms(180)) {
            if let Output::Turn(t) = out {
                turns.push(t.text);
            }
        }
    }
    turns.extend(h.drain().into_iter().map(|t| t.text));
    assert_eq!(turns, ["m0\n\nm1\n\nm2\n\nm3\n\nm4", "m5"]);
}

#[test]
fn split_long_message_is_joined_by_the_text_batcher() {
    let mut h = H::new();
    let long = "я".repeat(4000);
    h.send(&text_update(1, 1, &long), ms(0));
    assert_eq!(h.ingress.next_deadline(), Some(h.at(ms(1000))));
    h.send(&text_update(2, 2, "хвост"), ms(600));
    let turns = h.drain();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].text, format!("{long}\nхвост"));
}

#[test]
fn forward_and_own_question_are_told_apart() {
    let mut h = H::new();
    h.send(&fixture("forward_user"), ms(0));
    h.send(&text_update(2, 50, "что скажешь?"), ms(500));
    let turns = h.drain();
    assert_eq!(turns.len(), 1);
    assert_eq!(
        turns[0].text,
        "[Переслано от Test Person (@test_person), 21.09.2026 14:13]\nчужой текст\n\n\
         [Сообщение владельца]\nчто скажешь?"
    );
}

/// The owner's message `n` with `text`, a reply to message `to` whose text is `quoted`.
fn reply_update(n: i64, text: &str, to: i64, quoted: &str) -> Update {
    let mut message = fixture_json("text")["message"].take();
    message["message_id"] = json!(n);
    message["text"] = json!(text);
    message["reply_to_message"] = json!({
        "message_id": to, "date": 1_789_000_000, "chat": {"id": 1001, "type": "private"},
        "from": {"id": 7, "is_bot": true, "first_name": "Bot"}, "text": quoted,
    });
    Update::from_value(json!({"update_id": n, "message": message})).expect("update")
}

/// The turns of `updates`, each sent at its time in milliseconds, in the order they go out.
fn turns_of(h: &mut H, updates: &[(u64, &Update)]) -> Vec<Turn> {
    let mut out = Vec::new();
    for (at, update) in updates {
        out.extend(h.poll(ms(*at)));
        out.extend(h.send(update, ms(*at)));
    }
    let mut turns: Vec<Turn> = out
        .into_iter()
        .map(|out| match out {
            Output::Turn(turn) => turn,
            other => panic!("{other:?}"),
        })
        .collect();
    turns.extend(h.drain());
    turns
}

#[test]
fn replies_to_two_messages_are_two_turns_each_with_its_quote() {
    let first = reply_update(1, "yes", 50, "Water the plants?");
    let second = reply_update(2, "no", 51, "Mow the lawn?");
    // Within the text batch, and after it within the quiet window of the turn.
    for gap in [100, 1000] {
        let turns = turns_of(&mut H::new(), &[(0, &first), (gap, &second)]);
        let texts: Vec<String> = turns.into_iter().map(|t| t.text).collect();
        assert_eq!(
            texts,
            [
                "[Replying to: \"Water the plants?\"]\n\nyes",
                "[Replying to: \"Mow the lawn?\"]\n\nno"
            ],
            "{gap} ms"
        );
    }
}

#[test]
fn replies_apart_keep_the_order_they_were_sent_in_whatever_each_carries() {
    let quoted = |to: i64, text: &str| {
        json!({"message_id": to, "date": 1_789_000_000, "text": text,
               "chat": {"id": 1001, "type": "private"}})
    };
    let to_plants = |base: &str, album: Value| {
        with_message(
            base,
            1,
            json!({"message_id": 1, "caption": "first", "media_group_id": album,
                   "reply_to_message": quoted(50, "Water the plants?")}),
        )
    };
    let second = reply_update(2, "second", 51, "Mow the lawn?");
    let document = with_message(
        "document_text",
        2,
        json!({"message_id": 2, "caption": "second",
               "reply_to_message": quoted(51, "Mow the lawn?")}),
    );
    let text = reply_update(1, "first", 50, "Water the plants?");
    for (first, second) in [
        (&to_plants("photo", Value::Null), &second),
        (&to_plants("photo", json!("album")), &second),
        (&text, &document),
    ] {
        let turns = turns_of(&mut H::new(), &[(0, first), (100, second)]);
        let seen: Vec<(Option<i64>, bool, bool)> = turns
            .iter()
            .map(|t| {
                let has = |part: &str| t.text.contains(part);
                (
                    t.message_id,
                    has("plants?") && has("first"),
                    has("lawn?") && has("second"),
                )
            })
            .collect();
        assert_eq!(seen, [(Some(1), true, false), (Some(2), false, true)]);
    }
}

#[test]
fn what_is_sent_around_another_reply_stays_on_its_side_of_it() {
    let yes = reply_update(1, "yes", 50, "Water the plants?");
    let photo = with_message("photo", 2, json!({"message_id": 2, "caption": "this one"}));
    let no = reply_update(3, "no", 51, "Mow the lawn?");
    let never = reply_update(4, "never", 51, "Mow the lawn?");
    let mut h = H::new();
    let turns = turns_of(
        &mut h,
        &[(0, &yes), (1000, &photo), (1500, &no), (1550, &never)],
    );
    let [first, second] = &turns[..] else {
        panic!("{turns:?}")
    };
    assert!(
        first
            .text
            .starts_with("[Replying to: \"Water the plants?\"]\n\nyes\n\nthis one"),
        "{}",
        first.text
    );
    assert_eq!(second.text, "[Replying to: \"Mow the lawn?\"]\n\nno\nnever");

    // Words after a photo that is still open do not get ahead of it into the turn before.
    let mut raw = fixture_json("photo");
    raw["message"]["message_id"] = json!(2);
    raw["message"]["caption"] = json!("the lawn");
    raw["message"]["reply_to_message"] = json!({"message_id": 51, "date": 1_789_000_000,
        "chat": {"id": 1001, "type": "private"}, "text": "Mow the lawn?"});
    let photo = Update::from_value(raw).expect("update");
    let words = text_update(3, 3, "like this");
    let mut h = H::new();
    let turns = turns_of(&mut h, &[(0, &yes), (1000, &photo), (1100, &words)]);
    let [first, second] = &turns[..] else {
        panic!("{turns:?}")
    };
    assert_eq!(first.text, "[Replying to: \"Water the plants?\"]\n\nyes");
    assert!(
        second.text.starts_with("[Replying to: \"Mow the lawn?\"]")
            && second.text.contains("the lawn")
            && second.text.contains("like this"),
        "{}",
        second.text
    );
}

#[test]
fn a_reply_and_the_words_after_or_before_it_stay_one_turn_with_the_quote() {
    let reply = reply_update(1, "yes", 50, "Water the plants?");
    let same = reply_update(2, "both", 50, "Water the plants?");
    let plain = text_update(3, 3, "please");
    for (first, second, text) in [
        (&reply, &same, "yes\nboth"),
        (&reply, &plain, "yes\nplease"),
        (&plain, &reply, "please\nyes"),
    ] {
        let mut h = H::new();
        empty(&h.send(first, ms(0)));
        empty(&h.send(second, ms(100)));
        let texts: Vec<String> = h.drain().into_iter().map(|t| t.text).collect();
        assert_eq!(
            texts,
            [format!("[Replying to: \"Water the plants?\"]\n\n{text}")]
        );
    }
}

#[test]
fn a_command_sends_the_pending_turn_first_and_is_not_coalesced() {
    let mut h = H::new();
    h.send(&text_update(1, 1, "сделай отчёт"), ms(0));
    h.poll(ms(180));
    let out = h.send(&text_update(2, 2, "/stop"), ms(500));
    assert!(
        matches!(&out[..], [Output::Turn(t), Output::Command { command: Command::Stop, message_id: 2, .. }] if t.text == "сделай отчёт")
    );
    assert_eq!(h.ingress.next_deadline(), None);
}

#[test]
fn a_command_at_the_same_instant_comes_after_the_message_sent_before_it() {
    let album = |update_id: i64, id: i64| {
        let patch = json!({"message_id": id, "media_group_id": "album-1", "caption": null});
        with_message("photo", update_id, patch)
    };
    let photo = |update_id| with_message("photo", update_id, json!({"caption": null}));
    let long = "я".repeat(4000);
    let cases = [
        (vec![text_update(1, 1, "A")], vec![0]),
        (vec![text_update(1, 1, &long)], vec![0]),
        (vec![photo(1)], vec![1]),
        (vec![album(1, 39), album(2, 40)], vec![2]),
        // Audio shares no turn with a photo; the photo came first and leaves first.
        (vec![photo(1), fixture("audio")], vec![1, 1]),
    ];
    for (before, attachments) in cases {
        for command in ["/new", "/stop", "/secrets", "/dashboard", "/some_skill"] {
            let mut h = H::new();
            let mut out = Vec::new();
            for update in &before {
                out.extend(h.send(update, ms(0)));
            }
            out.extend(h.send(&text_update(90, 90, command), ms(0)));
            let last = out.pop().expect("the command");
            match last {
                Output::Turn(t) => assert_eq!(t.text, command),
                Output::Command { message_id, .. }
                | Output::Stash { message_id, .. }
                | Output::Dashboard { message_id, .. } => assert_eq!(message_id, 90),
                other => panic!("{other:?}"),
            }
            let turns: Vec<usize> = out
                .iter()
                .map(|o| match o {
                    Output::Turn(t) => t.attachments.len(),
                    other => panic!("{other:?}"),
                })
                .collect();
            assert_eq!(turns, attachments, "{command}: {out:?}");
            assert_eq!(h.ingress.next_deadline(), None);
        }
    }
}

#[test]
fn a_command_sends_open_batches_in_one_turn_in_their_order() {
    let mut h = H::new();
    h.send(
        &with_message("photo", 1, json!({"caption": "первое"})),
        ms(0),
    );
    h.send(&text_update(2, 2, "второе"), ms(0));
    let out = h.send(&text_update(3, 3, "/new"), ms(0));
    let [Output::Turn(turn), Output::Command { .. }] = &out[..] else {
        panic!("{out:?}");
    };
    let (first, second) = (turn.text.find("первое"), turn.text.find("второе"));
    assert!(first.is_some() && first < second, "{}", turn.text);
    assert_eq!(turn.attachments.len(), 1);
}

#[test]
fn the_dashboard_command_sends_the_pending_turn_first_and_never_becomes_a_turn() {
    let mut h = H::new();
    h.send(&text_update(1, 1, "draft the report"), ms(0));
    h.poll(ms(180));
    let out = h.send(&text_update(2, 2, "/dashboard@test_bot"), ms(500));
    assert!(
        matches!(
            &out[..],
            [
                Output::Turn(t),
                Output::Dashboard {
                    chat_id: 1001,
                    message_id: 2
                }
            ] if t.text == "draft the report"
        ),
        "{out:?}"
    );
    assert_eq!(h.ingress.next_deadline(), None);
    empty(&h.drain());
}

#[test]
fn an_album_becomes_one_turn() {
    let mut h = H::new();
    let first = with_message(
        "photo",
        1,
        json!({"media_group_id": "album-1", "caption": "наш отпуск"}),
    );
    let second = with_message(
        "photo",
        2,
        json!({"message_id": 40, "media_group_id": "album-1", "caption": null,
               "photo": [{"file_id": "photo-2", "file_unique_id": "u", "width": 1, "height": 1, "file_size": 10}]}),
    );
    h.send(&first, ms(0));
    h.send(&second, ms(100));
    assert_eq!(h.ingress.next_deadline(), Some(h.at(ms(900))));
    let turns = h.drain();
    assert_eq!(turns.len(), 1);
    let turn = &turns[0];
    let hints = format!(
        "{}\n{}",
        image_hint(&turn.attachments[0].path),
        image_hint(&turn.attachments[1].path)
    );
    assert_eq!(
        (turn.kind, turn.text.clone()),
        (MessageKind::Photo, format!("наш отпуск\n\n{hints}"))
    );
    let paths: Vec<String> = turn
        .attachments
        .iter()
        .map(|a| a.path.display().to_string())
        .collect();
    assert_eq!(turn.image_paths(), paths);
    let mimes: Vec<&str> = turn.attachments.iter().map(|a| a.mime.as_str()).collect();
    assert_eq!(mimes, ["image/png", "image/jpg"]);
}

#[test]
fn an_audio_file_never_shares_a_turn_with_other_media() {
    let mut h = H::new();
    h.send(&fixture("audio"), ms(0));
    h.send(&fixture("photo"), ms(100));
    let kinds: Vec<(MessageKind, usize)> = h
        .drain()
        .iter()
        .map(|t| (t.kind, t.attachments.len()))
        .collect();
    assert_eq!(kinds, [(MessageKind::Audio, 1), (MessageKind::Photo, 1)]);

    let mut h = H::new();
    h.send(&fixture("audio"), ms(0));
    h.send(&text_update(30, 30, "послушай"), ms(100));
    let turns = h.drain();
    assert_eq!(turns.len(), 1, "{turns:?}");
    assert_eq!(turns[0].kind, MessageKind::Audio);

    let mut h = H::new();
    h.send(&fixture("video"), ms(0));
    h.send(&fixture("photo"), ms(100));
    let turns = h.drain();
    assert_eq!(turns.len(), 1, "{turns:?}");
    assert_eq!(turns[0].attachments.len(), 2);
}

// --- Attachments ----------------------------------------------------------------------------

#[test]
fn photo_is_saved_privately_in_the_inbox() {
    let mut h = H::new();
    let turn = h.only_turn(&fixture("photo"));
    let [photo] = &turn.attachments[..] else {
        panic!("one attachment")
    };
    assert_eq!(
        (turn.kind, turn.text.clone()),
        (
            MessageKind::Photo,
            format!("смотри\n\n{}", image_hint(&photo.path))
        )
    );
    assert_eq!(photo.path.parent(), Some(h.inbox.0.as_path()));
    assert!(
        photo
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("img_"))
    );
    let meta = std::fs::metadata(&photo.path).expect("saved");
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::read(&photo.path).expect("read"), PNG);
    let leftovers = std::fs::read_dir(&h.inbox.0).expect("inbox").count();
    assert_eq!(leftovers, 1, "no part files left behind");
}

#[test]
fn audio_video_and_documents_get_the_reference_notes() {
    let audio = H::new().only_turn(&fixture("audio"));
    let path = &audio.attachments[0].path;
    let name = path.file_name().and_then(|n| n.to_str()).expect("name");
    assert!(name.starts_with("audio_"));
    assert_eq!(path.extension().and_then(|e| e.to_str()), Some("mp3"));
    assert_eq!(audio.kind, MessageKind::Audio);
    assert_eq!(
        audio.text,
        format!(
            "[The user sent an audio file attachment: '{name}'. It is saved at: {}. Its content is not inlined \
             here. If the user's request involves what the audio contains, transcribe or process it yourself — \
             for example by passing the path to a transcription or media tool — instead of asking the user to \
             describe it. Only ask what to do with it if their intent is genuinely unclear.]\n\n",
            path.display()
        )
    );

    let video = H::new().only_turn(&fixture("video"));
    let path = &video.attachments[0].path;
    let name = path.file_name().and_then(|n| n.to_str()).expect("name");
    assert!(video.text.starts_with(&format!(
        "[The user sent a video attachment: '{name}'. It is saved at: {}.",
        path.display()
    )));
    assert!(
        video
            .text
            .ends_with("their intent is genuinely unclear.]\n\nвидео")
    );

    let pdf = H::new().only_turn(&fixture("document_pdf"));
    let a = &pdf.attachments[0];
    assert_eq!(
        (a.mime.as_str(), pdf.kind),
        ("application/pdf", MessageKind::Document)
    );
    assert!(
        a.path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("doc_") && n.ends_with("_report.pdf"))
    );
    assert_eq!(
        pdf.text,
        format!(
            "[The user sent a document: 'report.pdf'. It is saved at: {}. Its text is not inlined here (it's a \
             binary format such as PDF or DOCX). To read it, extract the document's text yourself — for example \
             with the terminal tool or the ocr-and-documents skill — before answering, instead of asking the \
             user to paste the contents.]\n\nпрочитай",
            a.path.display()
        )
    );

    let txt = H::new().only_turn(&fixture("document_text"));
    assert_eq!(
        txt.text,
        format!(
            "[The user sent a text document: 'notes.txt'. Its content has been included below. The file is also \
             saved at: {}]\n\n[Content of notes.txt]:\nhello world",
            txt.attachments[0].path.display()
        )
    );
}

/// The text document `file_id` named `name`, message `n` of an album.
fn album_text(n: i64, file_id: &str, name: &str) -> Update {
    with_message(
        "document_text",
        n,
        json!({"message_id": n, "media_group_id": "files", "document": {
            "file_id": file_id, "file_name": name, "mime_type": "text/plain", "file_size": 100}}),
    )
}

#[test]
fn an_album_of_long_text_files_stays_under_the_engines_limit_and_names_the_rest_by_path() {
    let mut h = H::new();
    for n in 1..=6 {
        let update = album_text(n, "doc-long", &format!("part{n}.txt"));
        empty(&h.send(&update, ms(0)));
    }
    let turns = h.drain();
    assert_eq!(turns.len(), 1);
    let text = &turns[0].text;
    assert_eq!(turns[0].attachments.len(), 6);
    assert_eq!(text.matches("[Content of part").count(), 3);
    assert_eq!(text.matches("Its content is not included here").count(), 3);
    assert_eq!(text.matches("has been included below").count(), 3);
    assert!(serde_json::to_string(text).expect("json").len() < 400 * 1024);
    for a in &turns[0].attachments {
        assert!(text.contains(&a.path.display().to_string()));
    }
    // The next turn has the whole room again.
    let next = h.only_turn(&album_text(7, "doc-long", "part7.txt"));
    assert_eq!(next.text.matches("[Content of part7.txt]").count(), 1);
}

#[test]
fn a_text_file_over_a_hundred_kib_is_not_said_to_be_included() {
    let turn = H::new().only_turn(&album_text(1, "doc-over", "long.txt"));
    assert_eq!(
        turn.text,
        format!(
            "[The user sent a text document: 'long.txt'. Its content is not included here. It is \
             saved at: {}. Read it there before answering, instead of asking the user to paste the \
             contents.]\n\n",
            turn.attachments[0].path.display()
        )
    );
}

#[test]
fn oversized_files_become_notes_not_downloads() {
    let mut h = H::with(Setup {
        max_file_bytes: 2 * 1024 * 1024,
        ..Setup::default()
    });
    let voice = with_message(
        "voice",
        1,
        json!({"voice": {"file_id": "voice-1", "file_size": 3 * 1024 * 1024 + 100_000}}),
    );
    let turn = h.only_turn(&voice);
    assert_eq!(
        turn.text,
        "[Telegram voice message skipped: file size 3.1 MB exceeds the 2 MB limit. Ask the user to send a smaller file.]"
    );
    empty(&turn.attachments);
    let doc = with_message(
        "document_pdf",
        2,
        json!({"document": {"file_id": "doc-pdf", "file_name": "big.pdf", "file_size": 5 * 1024 * 1024}}),
    );
    let turn = H::with(Setup {
        max_file_bytes: 2 * 1024 * 1024,
        ..Setup::default()
    })
    .only_turn(&doc);
    assert_eq!(
        turn.text,
        "The document is too large or its size could not be verified. Maximum: 2 MB."
    );
    assert!(std::fs::read_dir(&h.inbox.0).map_or(true, |d| d.count() == 0));
}

#[test]
fn a_failed_download_is_surfaced_to_owner_and_agent() {
    let mut h = H::new();
    let broken = with_message(
        "photo",
        1,
        json!({"photo": [{"file_id": "missing", "file_unique_id": "x", "width": 1, "height": 1}]}),
    );
    let out = h.send(&broken, ms(0));
    assert_eq!(
        out,
        [Output::Notice {
            chat_id: 1001,
            reply_to: 19,
            text: "⚠️ Couldn't download your photo (TimedOut). Please try sending it again."
                .to_owned()
        }]
    );
    let turns = h.drain();
    assert_eq!(
        turns[0].text,
        "смотри\n\n[The user attempted to send a photo but it could not be downloaded (TimedOut); they have been asked to retry.]"
    );
    let not_image = with_message(
        "photo",
        2,
        json!({"photo": [{"file_id": "not-image", "file_unique_id": "y", "width": 1, "height": 1}]}),
    );
    let mut h = H::new();
    assert!(
        matches!(&h.send(&not_image, ms(0))[..], [Output::Notice { text, .. }] if text.contains("(ValueError)"))
    );
    assert_eq!(std::fs::read_dir(&h.inbox.0).expect("inbox").count(), 0);
}

#[test]
fn a_document_whose_saved_name_the_filesystem_refuses_leaves_no_file_behind() {
    let name = format!("{}.pdf", "x".repeat(260));
    let doc = with_message(
        "document_pdf",
        1,
        json!({"document": {"file_id": "doc-pdf", "file_name": name, "file_size": 8, "mime_type": "application/pdf"}}),
    );
    let mut h = H::new();
    let out = h.send(&doc, ms(0));
    assert!(
        matches!(&out[..], [Output::Notice { text, .. }] if text.starts_with("⚠️ Couldn't download your attachment")),
        "{out:?}"
    );
    let turns = h.drain();
    assert!(
        turns[0]
            .text
            .contains("[The user attempted to send a attachment"),
        "{}",
        turns[0].text
    );
    empty(&turns[0].attachments);
    assert_eq!(std::fs::read_dir(&h.inbox.0).expect("inbox").count(), 0);
}

#[test]
fn replied_to_media_is_saved_and_noted() {
    let mut raw = fixture_json("text");
    raw["message"] = json!({
        "message_id": 60, "date": 1_790_000_000, "chat": {"id": 1001, "type": "private"},
        "from": {"id": 42, "first_name": "Owner"}, "text": "что на фото?",
        "reply_to_message": fixture_json("photo")["message"].clone(),
    });
    let turn = H::new().only_turn(&Update::from_value(raw).expect("update"));
    let path = &turn.attachments[0].path;
    assert_eq!(turn.kind, MessageKind::Photo);
    assert_eq!(
        turn.text,
        format!(
            "[Replying to: \"смотри\"]\n\nчто на фото?\n\n[Replied-to image 'file_1.png' saved at: {}]\n\n{}",
            path.display(),
            image_hint(path)
        )
    );
}

// --- Voice ----------------------------------------------------------------------------------

#[test]
fn voice_is_transcribed_or_kept_as_file_with_note() {
    let turn = H::new().only_turn(&fixture("voice"));
    assert_eq!(
        (turn.kind, turn.text.as_str()),
        (MessageKind::Voice, "\"привет из голоса\"")
    );
    assert_eq!(
        turn.attachments[0]
            .path
            .extension()
            .and_then(|e| e.to_str()),
        Some("ogg")
    );

    let turn = H::with(Setup {
        stt: Stt::Fails,
        ..Setup::default()
    })
    .only_turn(&fixture("voice"));
    assert_eq!(
        turn.text,
        format!(
            "[voice message could not be transcribed automatically; the audio is available at: {}]",
            turn.attachments[0].path.display()
        )
    );

    let turn = H::with(Setup {
        stt: Stt::Absent,
        ..Setup::default()
    })
    .only_turn(&fixture("voice"));
    assert_eq!(
        turn.text,
        format!(
            "[The user sent a voice message: {} (duration: 0:07)]",
            turn.attachments[0].path.display()
        )
    );

    let turn = H::with(Setup {
        stt: Stt::Says("  "),
        ..Setup::default()
    })
    .only_turn(&fixture("voice"));
    assert!(
        turn.text
            .starts_with("[The user sent a voice message but it came through empty or inaudible")
    );
}

#[test]
fn forwarded_voice_keeps_its_label_above_the_transcript_and_text_joins() {
    let mut h = H::new();
    let forwarded = with_message(
        "voice",
        1,
        fixture_json("forward_user")["message"]
            .as_object()
            .map(|m| json!({"forward_origin": m["forward_origin"].clone()}))
            .expect("origin"),
    );
    h.send(&forwarded, ms(0));
    h.send(&text_update(2, 70, "перескажи"), ms(400));
    let turns = h.drain();
    assert_eq!(turns.len(), 1);
    assert_eq!(turns[0].kind, MessageKind::Voice);
    assert_eq!(
        turns[0].text,
        "[Переслано от Test Person (@test_person), 21.09.2026 14:13 · голосовое, 0:07]\n\
         \"привет из голоса\"\n\n[Сообщение владельца]\nперескажи"
    );
}

/// `base` (a voice, video note or audio fixture) forwarded from Test Person at Unix time `date`,
/// with the media's `duration` replaced (`None` removes it).
fn forwarded_media(
    base: &str,
    field: &str,
    update_id: i64,
    date: i64,
    duration: Option<u64>,
) -> Update {
    let mut raw = fixture_json(base);
    raw["update_id"] = json!(update_id);
    let msg = &mut raw["message"];
    msg["message_id"] = json!(update_id + 100);
    msg["forward_origin"] = fixture_json("forward_user")["message"]["forward_origin"].clone();
    msg["forward_origin"]["date"] = json!(date);
    match duration {
        Some(d) => msg[field]["duration"] = json!(d),
        None => {
            if let Some(media) = msg[field].as_object_mut() {
                media.remove("duration");
            }
        }
    }
    Update::from_value(raw).expect("update")
}

/// Expected text `key` of `fixtures/ingress/forward_media_texts.json`.
fn forward_media_text(key: &str) -> String {
    fixture_json("forward_media_texts")[key]
        .as_str()
        .expect("text")
        .to_owned()
}

#[test]
fn forward_labels_carry_the_media_type_and_duration() {
    // 2026-12-02 18:24 UTC.
    let date = 1_796_235_840;
    let turn = H::with(Setup {
        stt: Stt::Says("first transcript"),
        ..Setup::default()
    })
    .only_turn(&forwarded_media("voice", "voice", 1, date, Some(188)));
    assert_eq!(turn.text, forward_media_text("voice"));

    let turn = H::new().only_turn(&forwarded_media(
        "video_note",
        "video_note",
        1,
        date,
        Some(4),
    ));
    assert_eq!(turn.kind, MessageKind::Video);
    assert_eq!(turn.attachments.len(), 1);
    assert_eq!(turn.attachments[0].duration_secs, Some(4));
    assert!(
        turn.text.starts_with("[The user sent a video attachment: "),
        "{}",
        turn.text
    );
    assert!(
        turn.text.ends_with(&forward_media_text("video_note_label")),
        "{}",
        turn.text
    );

    let turn = H::new().only_turn(&forwarded_media("audio", "audio", 1, date, None));
    assert!(
        turn.text.ends_with(&forward_media_text("audio_label")),
        "{}",
        turn.text
    );
}

#[test]
fn each_forwarded_voice_gets_its_transcript_under_its_own_label() {
    let mut h = H::with(Setup {
        stt: Stt::Sequence(&["first transcript", "second transcript"]),
        ..Setup::default()
    });
    // 2026-12-02 18:24 and 18:33 UTC.
    h.send(
        &forwarded_media("voice", "voice", 1, 1_796_235_840, Some(188)),
        ms(0),
    );
    h.send(
        &forwarded_media("voice", "voice", 2, 1_796_236_380, Some(82)),
        ms(300),
    );
    let turns = h.drain();
    assert_eq!(turns.len(), 1, "{turns:?}");
    assert_eq!(turns[0].text, forward_media_text("two_voices"));
    assert_eq!(
        turns[0].transcripts,
        ["first transcript", "second transcript"]
    );
}

#[test]
fn a_mixed_batch_puts_each_transcript_under_its_own_chunk() {
    let mut h = H::with(Setup {
        stt: Stt::Sequence(&["their voice", "my voice"]),
        ..Setup::default()
    });
    h.send(&text_update(1, 50, "what is this?"), ms(0));
    // The text batch goes into the pending turn before the voice notes arrive.
    empty(&h.poll(ms(180)));
    h.send(
        &forwarded_media("voice", "voice", 2, 1_796_235_840, Some(188)),
        ms(300),
    );
    h.send(
        &with_message("voice", 3, json!({"message_id": 60})),
        ms(600),
    );
    let turns = h.drain();
    assert_eq!(turns.len(), 1, "{turns:?}");
    assert_eq!(turns[0].text, forward_media_text("mixed"));
    assert_eq!(turns[0].transcripts, ["their voice", "my voice"]);
}

// --- The owner's own words ------------------------------------------------------------------

/// `base` with `patch`, forwarded from Test Person.
fn forwarded(base: &str, update_id: i64, mut patch: Value) -> Update {
    patch["forward_origin"] = fixture_json("forward_user")["message"]["forward_origin"].clone();
    with_message(base, update_id, patch)
}

/// The own words of the one turn of `updates`, each sent at its time in milliseconds.
fn own_words_of(h: &mut H, updates: &[(u64, &Update)]) -> Option<String> {
    let mut turns = turns_of(h, updates);
    assert_eq!(turns.len(), 1, "{turns:?}");
    turns.remove(0).own_words
}

#[test]
fn typed_words_are_own_words_as_the_owner_typed_them() {
    let emoji = json!({
        "text": "@test_bot, ok \u{1f600}",
        "entities": [{"type": "custom_emoji", "offset": 14, "length": 2, "custom_emoji_id": "53"}],
    });
    let turn = H::new().only_turn(&with_message("text", 1, emoji));
    assert_eq!(
        turn.text,
        "ok <tg-emoji emoji-id=\"53\">\u{1f600}</tg-emoji>"
    );
    assert_eq!(turn.own_words.as_deref(), Some("@test_bot, ok \u{1f600}"));

    let out = H::new().send(&text_update(1, 1, "/digest today"), ms(0));
    let [Output::Turn(turn)] = &out[..] else {
        panic!("{out:?}")
    };
    assert_eq!(turn.own_words.as_deref(), Some("/digest today"));

    let rich = json!({"text": null, "rich_message": {"blocks": [
        {"type": "heading", "text": "Plan"},
        {"type": "photo"},
        {"type": "list", "items": [
            {"has_checkbox": true, "blocks": [{"type": "paragraph", "text": "buy bread"}]}]},
    ]}});
    let turn = H::new().only_turn(&with_message("text", 1, rich));
    assert_eq!(turn.text, "Plan\n[photo]\n[ ] buy bread");
    assert_eq!(turn.own_words.as_deref(), Some("Plan\nbuy bread"));
}

#[test]
fn the_quote_of_a_reply_is_not_in_the_own_words() {
    let reply = reply_update(1, "yes", 50, "Water the plants?");
    let words = own_words_of(&mut H::new(), &[(0, &reply)]);
    assert_eq!(words.as_deref(), Some("yes"));

    let part = json!({
        "text": "that one", "quote": {"text": "the lawn", "position": 4},
        "reply_to_message": {"message_id": 51, "date": 1_789_000_000, "text": "Mow the lawn?",
                             "chat": {"id": 1001, "type": "private"}},
    });
    let turn = H::new().only_turn(&with_message("text", 1, part));
    assert_eq!(turn.text, "[Replying to: \"the lawn\"]\n\nthat one");
    assert_eq!(turn.own_words.as_deref(), Some("that one"));
}

#[test]
fn nothing_the_owner_only_passed_on_is_in_the_own_words() {
    let origin = fixture_json("forward_user")["message"]["forward_origin"].clone();
    let command = json!([{"type": "bot_command", "offset": 0, "length": 7}]);
    let bot = json!({"id": 9, "is_bot": true, "first_name": "B"});
    for (name, base, patch) in [
        (
            "text",
            "text",
            json!({"text": "theirs", "forward_origin": origin}),
        ),
        (
            "caption",
            "photo",
            json!({"caption": "theirs", "forward_origin": origin}),
        ),
        (
            "voice",
            "voice",
            json!({"caption": "theirs", "forward_origin": origin}),
        ),
        (
            "command",
            "text",
            json!({"text": "/theirs", "entities": command, "forward_origin": origin}),
        ),
        (
            "legacy forward",
            "text",
            json!({"text": "theirs", "forward_date": 1_789_000_000}),
        ),
        (
            "origin of an unknown kind",
            "text",
            json!({"text": "theirs", "forward_origin": {"type": "new"}}),
        ),
        (
            "inline bot",
            "text",
            json!({"text": "theirs", "via_bot": bot}),
        ),
    ] {
        let update = with_message(base, 1, patch);
        assert_eq!(own_words_of(&mut H::new(), &[(0, &update)]), None, "{name}");
    }
}

#[test]
fn a_turn_with_forwarded_and_own_messages_has_the_own_words_of_the_own_ones() {
    let theirs = forwarded("text", 1, json!({"message_id": 1, "text": "theirs"}));
    let mine = text_update(2, 2, "what do you think?");
    let more = text_update(3, 3, "be brief");
    // Within the text batch, and after it within the quiet window of the turn.
    for gap in [100, 500] {
        for order in [
            [&theirs, &mine, &more],
            [&mine, &theirs, &more],
            [&mine, &more, &theirs],
        ] {
            let updates = [(0, order[0]), (gap, order[1]), (2 * gap, order[2])];
            assert_eq!(
                own_words_of(&mut H::new(), &updates).as_deref(),
                Some("what do you think?\nbe brief"),
                "{gap} ms, {order:?}"
            );
        }
    }

    let theirs = forwarded("photo", 1, json!({"message_id": 1, "caption": "theirs"}));
    let mine = with_message("photo", 2, json!({"message_id": 2, "caption": "mine"}));
    for (first, second) in [(&theirs, &mine), (&mine, &theirs)] {
        let words = own_words_of(&mut H::new(), &[(0, first), (100, second)]);
        assert_eq!(words.as_deref(), Some("mine"));
    }
}

#[test]
fn an_own_voice_note_gives_its_transcript_and_a_forwarded_or_quoted_one_does_not() {
    let says = |transcripts: &'static [&'static str]| {
        H::with(Setup {
            stt: Stt::Sequence(transcripts),
            ..Setup::default()
        })
    };
    let own = with_message(
        "voice",
        2,
        json!({"message_id": 2, "caption": "from the car"}),
    );
    assert_eq!(
        own_words_of(&mut says(&["buy milk"]), &[(0, &own)]).as_deref(),
        Some("buy milk\nfrom the car")
    );

    let first = text_update(1, 1, "what is this?");
    let theirs = forwarded("voice", 3, json!({"message_id": 3}));
    let mixed = [(0, &first), (300, &theirs), (600, &own)];
    assert_eq!(
        own_words_of(&mut says(&["their voice", "my voice"]), &mixed).as_deref(),
        Some("what is this?\nmy voice\nfrom the car")
    );

    let quoting = with_message(
        "text",
        2,
        json!({"message_id": 2, "text": "and that?",
               "reply_to_message": fixture_json("voice")["message"].clone()}),
    );
    let turns = turns_of(
        &mut says(&["quoted voice"]),
        &[(0, &first), (100, &quoting)],
    );
    let [turn] = &turns[..] else {
        panic!("{turns:?}")
    };
    assert_eq!(turn.transcripts, ["quoted voice"]);
    assert_eq!(turn.own_words.as_deref(), Some("what is this?\nand that?"));

    let mut unheard = H::with(Setup {
        stt: Stt::Fails,
        ..Setup::default()
    });
    let voice = fixture("voice");
    assert_eq!(own_words_of(&mut unheard, &[(0, &voice)]), None);
}

#[test]
fn captions_are_own_words_and_the_files_under_them_are_not() {
    let photo = |n: i64| {
        let patch = json!({"message_id": n, "media_group_id": "album", "caption": "look"});
        with_message("photo", n, patch)
    };
    let (first, second) = (photo(1), photo(2));
    let words = own_words_of(&mut H::new(), &[(0, &first), (100, &second)]);
    assert_eq!(words.as_deref(), Some("look\nlook"));

    let captioned = with_message("document_text", 1, json!({"caption": "sum it up"}));
    let turn = H::new().only_turn(&captioned);
    assert!(turn.text.contains("hello world"), "{}", turn.text);
    assert_eq!(turn.own_words.as_deref(), Some("sum it up"));

    for bare in ["document_text", "sticker", "location"] {
        let words = own_words_of(&mut H::new(), &[(0, &fixture(bare))]);
        assert_eq!(words, None, "{bare}");
    }
}

#[test]
fn own_words_over_twenty_thousand_characters_are_left_out_whole() {
    for (count, kept) in [(20_000, true), (20_001, false)] {
        let long = "\u{e9}".repeat(count);
        let turn = H::new().only_turn(&text_update(1, 1, &long));
        assert_eq!(turn.text, long);
        assert_eq!(turn.own_words, kept.then_some(long), "{count}");
    }
}

#[test]
fn an_internal_turn_has_no_own_words() {
    let mut h = H::new();
    empty(&h.send(&fixture("reaction"), ms(0)));
    let turns = h.drain();
    let [turn] = &turns[..] else {
        panic!("{turns:?}")
    };
    assert!(turn.internal);
    assert_eq!(turn.own_words, None);
}

// --- Reactions ------------------------------------------------------------------------------

#[test]
fn an_owner_reaction_wakes_the_agent_after_fifteen_seconds() {
    let mut h = H::new();
    empty(&h.send(&fixture("reaction"), ms(0)));
    assert_eq!(
        h.ingress.next_deadline(),
        Some(h.at(Duration::from_secs(15)))
    );
    let out = h.poll(Duration::from_secs(15));
    let [Output::Turn(turn)] = &out[..] else {
        panic!("{out:?}")
    };
    assert!(turn.internal);
    // The block is in the journaled prompt, not ephemeral context: later turns still see it.
    assert_eq!(
        turn.text,
        format!(
            "{}\n\n{}",
            ReactionConfig::in_language(Language::Ru).wake_text,
            "Реакции владельца в Telegram с прошлого хода (текстом не писали, только поставили реакцию):\n\
             - 2026-09-21T14:13 👍 премиум-эмодзи (id 5368324170671202286, картинку не вижу) на его же сообщение \
             #10 «Привет, как дела?»"
        )
    );
    assert_eq!(turn.context, None);
    assert_eq!(h.ingress.next_deadline(), None);
}

#[test]
fn an_owner_reaction_on_the_bots_message_is_a_feedback_mark_and_still_wakes() {
    let mut h = H::new();
    let mut thumbs_down = fixture_json("reaction");
    thumbs_down["message_reaction"]["message_id"] = json!(9011);
    thumbs_down["message_reaction"]["new_reaction"] = json!([{"type": "emoji", "emoji": "👎"}]);
    let out = h.send(&Update::from_value(thumbs_down).expect("update"), ms(0));
    assert_eq!(
        out,
        [Output::Feedback {
            chat_id: 1001,
            message_id: 9011,
            request: FeedbackRequest::Reaction {
                emoji: "👎".to_owned(),
                at_ms: 1_790_000_000_000,
                answer_ms: Some(1_789_999_999_500),
            },
        }]
    );
    let woke = h.poll(Duration::from_secs(15));
    assert!(
        matches!(&woke[..], [Output::Turn(t)] if t.internal),
        "{woke:?}"
    );
}

#[test]
fn a_bug_in_reply_to_the_bots_message_names_when_that_was_sent() {
    let bug = |change: &dyn Fn(&mut Value)| {
        let mut update = fixture_json("reply_text");
        update["message"]["text"] = json!("/bug it forgot my list");
        update["message"]["entities"] = json!([{"type": "bot_command", "offset": 0, "length": 4}]);
        update["message"]["reply_to_message"]["date"] = json!(1_789_999_000);
        change(&mut update["message"]);
        let mut h = H::new();
        let out = h.send(&Update::from_value(update).expect("update"), ms(0));
        let [
            Output::Feedback {
                request: FeedbackRequest::Bug { words, answer_ms },
                ..
            },
        ] = &out[..]
        else {
            panic!("{out:?}")
        };
        assert_eq!(words.as_deref(), Some("it forgot my list"));
        *answer_ms
    };
    assert_eq!(bug(&|_| ()), Some(1_789_999_000_000));
    // The owner's own message, one Telegram no longer shows, and no reply at all.
    let own = bug(&|m| m["reply_to_message"]["from"]["is_bot"] = json!(false));
    assert_eq!(own, None);
    assert_eq!(bug(&|m| m["reply_to_message"]["date"] = json!(0)), None);
    assert_eq!(bug(&|m| m["reply_to_message"] = Value::Null), None);
}

#[test]
fn the_reaction_wake_up_turn_has_no_message_to_reply_to() {
    let mut h = H::new();
    empty(&h.send(&fixture("reaction"), ms(0)));
    let out = h.poll(Duration::from_secs(15));
    let [Output::Turn(turn)] = &out[..] else {
        panic!("{out:?}")
    };
    assert_eq!((turn.chat_id, turn.message_id), (1001, None));
}

#[test]
fn an_owner_reaction_outside_the_private_chat_is_dropped() {
    let mut h = H::new();
    let mut group = fixture_json("reaction");
    group["message_reaction"]["chat"] = json!({"id": -1002, "type": "supergroup"});
    empty(&h.send(&Update::from_value(group).expect("update"), ms(0)));
    assert_eq!(h.ingress.next_deadline(), None, "no wake-up into a group");
    assert_eq!(h.ingress.stats().other_chats, 1);
    empty(&h.poll(Duration::from_secs(15)));
}

#[test]
fn a_reaction_seen_by_an_owner_turn_does_not_wake_again() {
    let mut h = H::new();
    let mut removal = fixture_json("reaction");
    removal["message_reaction"]["new_reaction"] = json!([]);
    removal["message_reaction"]["message_id"] = json!(5);
    h.send(&Update::from_value(removal).expect("update"), ms(0));
    assert_eq!(
        h.ingress.next_deadline(),
        None,
        "removing a reaction does not wake"
    );
    h.send(&fixture("reaction"), ms(100));
    h.send(&text_update(3, 80, "и ещё"), ms(200));
    let first = h.poll(ms(2380));
    let [Output::Turn(turn)] = &first[..] else {
        panic!("{first:?}")
    };
    let context = turn.context.as_deref().expect("context");
    assert!(
        context
            .contains("- 2026-09-21T14:13 (снял реакцию) на сообщение #5 (текст не найден, id 5)")
    );
    empty(&h.drain());
}

// --- Commands -------------------------------------------------------------------------------

#[derive(Default)]
struct FakeEngine {
    calls: Rc<RefCell<Vec<String>>>,
    running: bool,
}

impl Engine for FakeEngine {
    fn submit_turn(&mut self, turn: &Turn) -> Result<String, EngineError> {
        self.calls
            .borrow_mut()
            .push(format!("submit_turn {}", turn.text));
        Ok("t-1".to_owned())
    }

    fn interrupt(&mut self) -> Result<Interrupted, EngineError> {
        self.calls.borrow_mut().push("interrupt".to_owned());
        Ok(if std::mem::take(&mut self.running) {
            Interrupted::Running
        } else {
            Interrupted::Nothing
        })
    }

    fn status(&mut self) -> Result<EngineStatus, EngineError> {
        self.calls.borrow_mut().push("status".to_owned());
        Ok(EngineStatus {
            session_id: "s-1".to_owned(),
            title: None,
            created: Some(1_790_000_000),
            last_activity: 1_790_003_600,
            model: Some("main".to_owned()),
            context_used: 12_345,
            context_total: 200_000,
            tokens_billed: Some(1_234_567),
            running: self.running,
            queued: 2,
        })
    }

    fn set_route(&mut self, alias: &str, global: bool) -> Result<RouteSwitch, EngineError> {
        let flag = if global { " --global" } else { "" };
        self.calls
            .borrow_mut()
            .push(format!("set_route {alias}{flag}"));
        if alias == "fast" {
            Ok(RouteSwitch {
                alias: alias.to_owned(),
                global,
                context_total: Some(128_000),
            })
        } else {
            Err(EngineError {
                message: format!("unknown alias {alias}"),
            })
        }
    }

    fn new_session(&mut self) -> Result<NewSession, EngineError> {
        self.calls.borrow_mut().push("new_session".to_owned());
        Ok(NewSession {
            reset_existing: true,
            model: Some("main".to_owned()),
            context_total: Some(200_000),
        })
    }
}

fn command_of(text: &str) -> Command {
    let mut h = H::new();
    match h.send(&text_update(1, 1, text), ms(0)).as_slice() {
        [
            Output::Command {
                command,
                chat_id: 1001,
                ..
            },
        ] => command.clone(),
        other => panic!("{text}: {other:?}"),
    }
}

#[test]
fn commands_parse_with_or_without_the_bot_suffix() {
    assert_eq!(command_of("/new"), Command::New);
    assert_eq!(command_of("/reset@test_bot"), Command::New);
    assert_eq!(command_of("/STOP@test_bot"), Command::Stop);
    assert_eq!(command_of("/status"), Command::Status);
    assert_eq!(
        command_of("/model"),
        Command::Model {
            alias: None,
            global: false
        }
    );
    assert_eq!(
        command_of("/model@test_bot fast"),
        Command::Model {
            alias: Some("fast".to_owned()),
            global: false
        }
    );
}

#[test]
fn model_flags_are_split_from_the_alias_as_the_reference_does() {
    let model = |alias: Option<&str>, global| Command::Model {
        alias: alias.map(str::to_owned),
        global,
    };
    for (text, expected) in [
        ("/model opus --global", model(Some("opus"), true)),
        ("/model --global opus", model(Some("opus"), true)),
        // The messenger turns `--` into an em or en dash.
        ("/model opus \u{2014}global", model(Some("opus"), true)),
        ("/model opus \u{2013}global", model(Some("opus"), true)),
        ("/model opus --session", model(Some("opus"), false)),
        ("/model opus --provider any", model(Some("opus"), false)),
        ("/model --global", model(None, true)),
        (
            "/model opus --globally",
            model(Some("opus --globally"), false),
        ),
    ] {
        assert_eq!(command_of(text), expected, "{text}");
    }
}

#[test]
fn other_slash_commands_go_to_the_engine_as_a_turn() {
    let mut h = H::new();
    let out = h.send(&text_update(1, 1, "/digest today"), ms(0));
    assert!(
        matches!(&out[..], [Output::Turn(t)] if t.text == "/digest today" && t.kind == MessageKind::Command)
    );
}

#[test]
fn a_slash_command_for_the_engine_carries_the_file_it_replies_to() {
    let command = |text: &str| {
        let mut raw = fixture_json("text");
        let len = text.len();
        raw["message"]["text"] = json!(text);
        raw["message"]["entities"] = json!([{"type": "bot_command", "offset": 0, "length": len}]);
        raw["message"]["reply_to_message"] = fixture_json("document_text")["message"].clone();
        Update::from_value(raw).expect("update")
    };
    let mut h = H::new();
    let out = h.send(&command("/translate"), ms(0));
    let [Output::Turn(turn)] = &out[..] else {
        panic!("{out:?}")
    };
    let path = turn.attachments[0].path.display().to_string();
    assert!(
        turn.text.ends_with(&format!(
            "/translate\n\n[Replied-to document 'notes.txt' saved at: {path}]"
        )),
        "{}",
        turn.text
    );
    assert!(
        turn.text.contains("Its content is not included here"),
        "{}",
        turn.text
    );

    // A command `paseka-tg` answers itself downloads nothing.
    let mut h = H::new();
    let out = h.send(&command("/status"), ms(0));
    assert!(matches!(&out[..], [Output::Command { .. }]), "{out:?}");
    assert!(!h.inbox.0.exists());
}

#[test]
fn a_file_is_said_to_be_included_exactly_when_its_content_is() {
    let json = with_message(
        "document_text",
        1,
        json!({"document": {"file_id": "doc-txt", "file_name": "a.json",
                            "mime_type": "application/json", "file_size": 11}}),
    );
    let text = H::new().only_turn(&json).text;
    assert!(
        text.contains("has been included below") && text.contains("hello world"),
        "{text}"
    );

    let mut raw = fixture_json("text");
    raw["message"]["reply_to_message"] = fixture_json("document_text")["message"].clone();
    raw["message"]["reply_to_message"]["document"]["file_name"] = json!("page.html");
    raw["message"]["reply_to_message"]["document"]["mime_type"] = json!("application/octet-stream");
    let text = H::new()
        .only_turn(&Update::from_value(raw).expect("update"))
        .text;
    assert!(text.contains("Its content is not included here"), "{text}");
}

/// Sends `text` from the owner and serves every output against a fresh `FakeEngine`: the
/// command replies and the engine calls, in order.
fn served(text: &str) -> (Vec<String>, Vec<String>) {
    let zone = Zone::utc();
    let mut h = H::new();
    let mut engine = FakeEngine::default();
    let mut replies = Vec::new();
    for out in h.send(&text_update(1, 1, text), ms(0)) {
        match out {
            Output::Command { command, .. } => {
                replies
                    .push(run_command(&mut engine, &command, &zone, Language::Ru).expect("reply"));
            }
            Output::Turn(turn) => {
                engine.submit_turn(&turn).expect("submit");
            }
            other => panic!("{text}: {other:?}"),
        }
    }
    for turn in h.drain() {
        engine.submit_turn(&turn).expect("submit");
    }
    let calls = engine.calls.borrow().clone();
    (replies, calls)
}

#[test]
fn usage_gets_the_status_reply_and_no_turn() {
    let (status, calls) = served("/status");
    assert_eq!(calls, ["status"]);
    for text in ["/usage", "/usage@test_bot", "/USAGE"] {
        assert_eq!(
            served(text),
            (status.clone(), vec!["status".to_owned()]),
            "{text}"
        );
    }
}

#[test]
fn a_longer_name_than_usage_is_a_turn() {
    for text in ["/usages", "/usage_x"] {
        assert_eq!(
            served(text),
            (vec![], vec![format!("submit_turn {text}")]),
            "{text}"
        );
    }
}

#[test]
fn a_slash_command_for_the_engine_loses_only_the_bot_suffix_of_its_name() {
    for (text, expected) in [
        ("/digest@test_bot today", "/digest today"),
        ("/digest@test_bot", "/digest"),
        ("/digest @test_bot today", "/digest today"),
    ] {
        let mut h = H::new();
        let out = h.send(&text_update(1, 1, text), ms(0));
        let [Output::Turn(turn)] = &out[..] else {
            panic!("{text}: {out:?}")
        };
        assert_eq!(turn.text, expected, "{text}");
    }
}

#[test]
fn an_english_install_reads_english_labels_notes_and_replies() {
    let english = || {
        H::with(Setup {
            stt: Stt::Says("a voice"),
            language: Language::En,
            ..Setup::default()
        })
    };
    let mut h = english();
    h.send(&fixture("forward_user"), ms(0));
    h.send(&text_update(2, 50, "what do you say?"), ms(500));
    let text = h.drain().remove(0).text;
    assert!(
        text.starts_with("[Forwarded from Test Person (@test_person), 21.09.2026 14:13]\n"),
        "{text}"
    );
    assert!(
        text.ends_with("\n\n[The owner's message]\nwhat do you say?"),
        "{text}"
    );

    // A transcript goes under the label, as in Russian.
    let mut h = english();
    h.send(
        &forwarded_media("voice", "voice", 1, 1_796_235_840, Some(7)),
        ms(0),
    );
    let text = h.drain().remove(0).text;
    assert!(text.starts_with("[Forwarded from "), "{text}");
    assert!(
        text.ends_with(" · voice note, 0:07]\n\"a voice\""),
        "{text}"
    );

    let text = english().only_turn(&fixture("unknown_field")).text;
    assert!(
        text.starts_with(
            "[Telegram: a message of an unsupported format arrived (fields: future_content);"
        ),
        "{text}"
    );

    let mut h = english();
    h.send(&fixture("reaction"), ms(0));
    let out = h.poll(Duration::from_secs(15));
    let [Output::Turn(turn)] = &out[..] else {
        panic!("{out:?}")
    };
    let wake = ReactionConfig::default().wake_text;
    assert!(wake.starts_with("[System event, not the owner's message"));
    assert!(turn.text.starts_with(&wake), "{}", turn.text);
    assert!(
        turn.text.contains(
            "- 2026-09-21T14:13 👍 premium emoji (id 5368324170671202286, I cannot see the \
             picture) to their own message #10 «"
        ),
        "{}",
        turn.text
    );

    let mut engine = FakeEngine::default();
    let zone = Zone::utc();
    let mut reply = |c: Command| run_command(&mut engine, &c, &zone, Language::En).expect("reply");
    assert!(reply(Command::Status).starts_with("📊 **Channel status**\n\n**Session ID:** `"));
    assert_eq!(reply(Command::Stop), "No active task to stop.");
}

#[test]
fn command_replies_follow_the_reference() {
    let zone = Zone::utc();
    let mut engine = FakeEngine {
        running: true,
        ..FakeEngine::default()
    };
    let reply =
        |e: &mut FakeEngine, c: Command| run_command(e, &c, &zone, Language::Ru).expect("reply");
    assert_eq!(
        reply(&mut engine, Command::New),
        "✨ Сеанс сброшен! Начинаем с чистого листа.\n\n◆ Model: `main`\n◆ Context: 200K tokens"
    );
    assert_eq!(
        reply(&mut engine, Command::Status),
        "📊 **Состояние канала**\n\n**ID сеанса:** `s-1`\n**Создано:** 2026-09-21 14:13\n\
         **Последняя активность:** 2026-09-21 15:13\n**Model:** `main`\n**Context:** 12,345 / 200,000 (6%)\n\
         **Lifetime tokens billed:** 1,234,567 _(not your current context size)_\n\
         **Агент активен:** Да ⚡\n**Очередь продолжений:** 2\n\n**Подключённые платформы:** telegram"
    );
    assert_eq!(
        reply(&mut engine, Command::Stop),
        "⚡ Остановлено. Вы можете продолжить этот сеанс."
    );
    assert_eq!(
        reply(&mut engine, Command::Stop),
        "Нет активной задачи для остановки."
    );
    assert_eq!(
        reply(
            &mut engine,
            Command::Model {
                alias: Some("fast".to_owned()),
                global: false
            }
        ),
        "Модель изменена на `fast`\nКонтекст: 128,000 токенов\n\
         _(только для этого сеанса — добавьте `--global`, чтобы сохранить)_"
    );
    assert_eq!(
        reply(
            &mut engine,
            Command::Model {
                alias: Some("fast".to_owned()),
                global: true
            }
        ),
        "Модель изменена на `fast`\nКонтекст: 128,000 токенов\n\
         Сохранено как модель по умолчанию (`--global`): действует и после `/new`"
    );
    assert_eq!(
        reply(
            &mut engine,
            Command::Model {
                alias: Some("bad".to_owned()),
                global: false
            }
        ),
        "Ошибка: unknown alias bad"
    );
    assert_eq!(
        reply(
            &mut engine,
            Command::Model {
                alias: None,
                global: false
            }
        ),
        "Текущая: `main`\n\n`/model <name>` — сменить модель"
    );
    assert_eq!(
        *engine.calls.borrow(),
        [
            "new_session",
            "status",
            "interrupt",
            "interrupt",
            "set_route fast",
            "set_route fast --global",
            "set_route bad",
            "status"
        ]
    );
}

#[test]
fn turns_reach_the_engine_through_the_seam() {
    let mut h = H::new();
    let mut engine = FakeEngine::default();
    let calls = Rc::clone(&engine.calls);
    h.send(&text_update(1, 1, "запиши задачу"), ms(0));
    for turn in h.drain() {
        engine.submit_turn(&turn).expect("submit");
    }
    assert_eq!(*calls.borrow(), ["submit_turn запиши задачу"]);
}
