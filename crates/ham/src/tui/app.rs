//! TUI state and key handling, free of I/O: keys and API answers go in, [`Effect`]s come out, and
//! [`super::perform`] runs them.
//!
//! The composer sends `POST /v1/direct/runs`:
//! its fields are Prompt, Target, Repository, Base ref, Model and Submit. The Model field lists the supported models from
//! `engine/catalog/models.json` (`ham_core::models`, no network), opens on the user's default (`HAMH_MODEL`, then the config
//! file's `default_model`, else the default of the engine), and ↑↓ choose another for that run. A choice is saved only when the user presses
//! `d` on the field (`Effect::SaveDefaultModel`); the composer sends the model on the screen as an explicit choice.
//!
//! The dashboard is the chat view of the run (`super::chat`): the conversation with the status, agents, question and delivery cards at
//! its end. The app keeps the run's view and its agent rows (`ham_core::agents::rows`, grouped) from the last poll and makes the
//! conversation again after each one. Its keys: ↑↓ PgUp PgDn Home End scroll the conversation, Tab and Shift-Tab select a block,
//! Space folds it, `a` the Artifacts screen, `c` twice cancel, `C` clone, Esc or `r` the Runs screen, `n` a new
//! run, `q` quit. The Artifacts screen lists `GET .../artifacts`; Enter downloads the selected one.
//!
//! The link keys:
//! once a run is delivered its card shows the download link as one short line, and `o` opens the
//! pull request (else a download link made at that moment) in the browser through [`Effect::OpenUrl`] and [`Effect::OpenDownload`], and
//! `d` downloads the zip again through the same code path as `ham pull` ([`Effect::Download`]). The presigned URL itself is never drawn,
//! logged or put in a notice.
//!
//! The update notice: the app looks at the update source for a newer release ([`Effect::LookForUpdate`], one
//! git call on a blocking thread, by a schedule that lives in memory) and shows `v5.25 available` beside the version tag on every screen
//! when `ham update` has something to install. A click on it opens the page of the update source through the opener of every link
//! ([`Effect::OpenUpdatePage`]) and the app stays open; the notice has no key, and the update itself is `ham update` typed in a shell.
//!
//! The user correction path: while the focused run has an open blocking question (a `needs-input` event,
//! `RunView.input.open`), the dashboard shows the card "Cline needs you" and rings the bell once (`Effect::Bell`); `p` opens the typing
//! screen ([`Screen::Reply`]) for a message in the same Cline session, `s` for a fresh session on the same files, `m` first lists the
//! models of the question ([`Screen::Models`]), and `f` twice finishes the run with what exists. Ctrl-S sends (`Effect::Answer`,
//! `POST /v1/runs/{id}/input`), Esc goes back with the question still open and the text kept. The server queues the answer; the
//! card says "waiting for Cline to take it" until the run's events show it. The non-blocking outage notice has no keys.

use super::burst::{self, Burst};
use super::chat::{ChatView, ScrollAction, Step};
use super::chat_search::ChatSearchUi;
use super::commands::{self, Armed, Bearer, Gesture, Panel};
use super::ext::{Done, Job};
use super::head::Head;
use super::help_panel::{self, EndSeen};
use super::input::{ChatBox, Kind};
use super::keys::{self, Action, Mode};
use super::mouse::{Action as MouseAction, BoxId, HitMap, ListId, Pointer, WheelSettings};
use super::rung::Rung;
use super::runs_view;
use super::settings;
use super::{copy, export};
use crate::clone::Cloned;
use crate::commands::{RESEND_EVERY, Repeat, refused_for_good, repeat_of};
use crate::output::CmdOutput;
use crate::pull::{Pulled, local_name};
use crate::watch::finished;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent};
use ham_core::agents::{AgentGroup, AgentRow, group_counts, rows};
use ham_core::alert::{Alert, Alerts};
use ham_core::chat::{BlockKind, ChatInputs, ChatModel, Role};
use ham_core::command::{
    Command, DirectArgs, EngineAction, EngineCommand, Invocation, TargetArg, parse,
};
use ham_core::history::{HistoryRing, Recall, ReverseSearch};
use ham_core::input::{InputRequest, check_text_for};
use ham_core::meters::{Link, elapsed_s};
use ham_core::models::{ModelError, ModelPrefs, ModelSource, Models, builtin};
use ham_core::paste::{PasteStore, Pasted};
use ham_core::poll::PollPlan;
use ham_core::registry;
use ham_core::router::{
    ConfirmKey, ConfirmStep, RouteContext, RouteOutcome, Wait, complete, is_command_attempt,
    prepare_argv, route, route_with_file,
};
use ham_core::run_index::status_word;
use ham_core::runfilter::{
    IndexEntry, IndexedRead, Refresh, RunRow, RunsFilter, RunsRead, select_after,
};
use ham_core::runtag::wire::{TagEditRequest, TagEditResponse};
use ham_core::sanitize::{sanitize, sanitize_line};
use ham_core::search::Key as SearchKey;
use ham_core::settings::Key as SettingKey;
use ham_core::state::{RunState, RunView};
use harness_protocol::api::v1::{
    ArtifactView, EventsPage, InputAccepted, InputAnswer, RunControlResponse, RunDetail,
    RunSummary, StartRunResponse,
};
use harness_protocol::common::parse_utc_unix;
use harness_protocol::direct::InstructAction;
use harness_protocol::direct_input::{AnswerState, CLOSED_SESSION_ENDED, CLOSED_SESSION_LOST};
use harness_protocol::envelope::EventType;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

// The chat-client features that keep state of their own (each file starts with what it does): the stored conversation, messages to
// a working agent, open anything, the engine's capabilities. They are children of this module so that they can
// use its private state; this file only calls them.
#[path = "earlier.rs"]
mod earlier;
#[path = "engine_ui.rs"]
mod engine_ui;
#[path = "history.rs"]
mod history;
#[path = "model_title.rs"]
mod model_title;
#[path = "openbox.rs"]
mod openbox;
#[path = "run_name.rs"]
mod run_name;
#[path = "send.rs"]
mod send;
pub(crate) use send::ON_ITS_WAY as ANSWER_ON_ITS_WAY;
#[path = "tags.rs"]
mod tags;
#[path = "update_notice.rs"]
mod update_notice;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Runs,
    Composer,
    Dashboard,
    Artifacts,
    /// `m` on a question: the models Cline may continue on.
    Models,
    /// `p`, `s` and the model choice: the typing screen of an answer.
    Reply,
    /// `s` on the Runs list and `/settings`: the settings of `config.toml`, one row for each key of the registry (`settings.rs`).
    Settings,
}

/// Work for [`super::perform`]; each yields at most one [`Msg`]. A few exist at a time (one per
/// key press or answer).
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    LoadRuns,
    /// Issue 1271: `GET /v1/direct/models` of one backend of several, the one the New run form's Backend box picks, within its deadline. The
    /// answer is [`Msg::StageModels`]. A client with one backend never asks it: its list is read once when the app starts.
    ReadStageModels {
        backend: String,
    },
    /// Issue 518: `GET /v1/direct/models` for a start line typed with `--model latest` while `HAMH_MODEL` or `default_model` is set (the app
    /// read no stage defaults at start then), of `backend` when the form picks one of several, else of the client's own target; within the
    /// deadline of a read the person asked for. The answer is [`Msg::LatestModels`] with the same `id`.
    ReadLatestModels {
        id: u64,
        backend: Option<String>,
    },
    /// Issue 1283: `GET /v1/limits` of the backend the app is aimed at. The event loop reads it beside each read of the Runs list it makes
    /// (`LoadRuns`, `RefreshRuns`), at most once per [`LIMITS_EVERY_S`] seconds (`limits_due` in `mod.rs`), so no key and no tick sends
    /// more than it sent; this effect asks for one read at once. The answer is [`Msg::Limits`].
    ReadLimits,
    /// One read of the Runs list for the screen: the newest page for the timer, every page for `r`. The answer is
    /// [`Msg::RunsRead`], which is applied against the list held when it arrives.
    RefreshRuns(Refresh),
    /// One read of the run's row for its name: `GET /v1/runs?q=<run id>&since=...`, answered by [`Msg::RunName`]. A read
    /// that fails answers with no name.
    ReadRunName {
        run_id: String,
    },
    /// The composer's ask of the helper model before a start: `POST /v1/prompt-help` with the typed prompt on the
    /// backend the start is aimed at. The answer is [`Msg::PromptHelp`] with the same `id`. Nothing is started by it.
    PromptHelp {
        id: u64,
        prompt: String,
        backend: Option<String>,
    },
    /// The composer's Submit: `args` names the chosen model, so no default is applied; `perform` reads the
    /// user's rules, builds the request and sends `POST /v1/direct/runs` with a key made from the request and `nonce`.
    SubmitDirect {
        args: DirectArgs,
        nonce: String,
    },
    /// The answer `y` to the question of AWS data review: the start the question held, with the agreement for this run, on the
    /// backend it was aimed at, and what the question showed. The account is switched only while it is in that state; else the answer is the
    /// question again.
    SubmitAgreed {
        args: DirectArgs,
        nonce: String,
        backend: Option<String>,
        shown: ham_core::sharing::Shown,
    },
    /// [`Effect::SubmitDirect`] on one of several backends: the run starts on `backend` and the key carries its alias.
    SubmitDirectOn {
        args: DirectArgs,
        nonce: String,
        backend: String,
    },
    /// `d` on the Model field: store the id as `default_model` in `config.toml` (the only thing in the TUI that writes it).
    SaveDefaultModel {
        model_id: String,
    },
    /// One read of every shard after its cursor.
    Poll {
        run_id: String,
        cursors: Vec<(u8, Option<String>)>,
    },
    /// The run's newest zip, as `ham pull` takes it.
    Download {
        run_id: String,
    },
    /// Tokens and USD for the final card.
    LoadDetail {
        run_id: String,
    },
    /// Issue 864: the words of the `Tests` line of a blocked run, which has no zip to read them from. The answer is [`Msg::Tests`].
    ReadTests {
        run_id: String,
    },
    /// `o` on a link that is known (the pull request): `program url` with no shell, then [`Msg::Opened`]. `what` names the link for the
    /// notice (`PR link`).
    OpenUrl {
        program: String,
        url: String,
        what: &'static str,
    },
    /// `o` on the bearer link a command returned (`/link`): `program url` with no shell, then [`Msg::Opened`]. The link is a [`Bearer`], so a
    /// dump of the effect hides it.
    OpenBearer {
        program: String,
        bearer: Bearer,
        what: &'static str,
    },
    /// `o` on the download link: a fresh presigned link is made when the key is pressed (a link made earlier may have lapsed), then
    /// `program url` with no shell. The link never leaves the effect; [`Msg::Opened`] carries only its expiry.
    OpenDownload {
        program: String,
        run_id: String,
        artifact_id: String,
    },
    /// `ham clone <run>`: the run's zip is fetched by the pull rules when it is not on this
    /// machine (a zip that verifies is kept), then cloned into `<cwd>/<repo name>`. `cwd` is the directory `ham` was started in; `None`
    /// clones next to the zip, in the download directory.
    Clone {
        run_id: String,
        cwd: Option<std::path::PathBuf>,
    },
    /// `/mouse on|off`: the terminal's mouse reports go on or off for this session. The config file is not touched.
    SetMouse {
        on: bool,
    },
    LoadArtifacts {
        run_id: String,
    },
    /// One artifact from the Artifacts screen.
    DownloadArtifact {
        run_id: String,
        artifact_id: String,
    },
    /// `c` twice on the dashboard: `POST /v1/runs/{id}/cancel`.
    Cancel {
        run_id: String,
    },
    /// Ctrl-S on the typing screen, or the second `f`: `POST /v1/runs/{id}/input`.
    Answer {
        run_id: String,
        answer: InputAnswer,
    },
    /// A command typed in the message box, after its second Enter when it needed one: `perform` runs it with `cli::run_captured` and
    /// answers with [`Msg::CommandDone`]. `argv` is what the parser read and `invocation` its parse.
    RunCommand {
        invocation: Invocation,
        argv: Vec<String>,
    },
    /// A command that needs the terminal (`push`, `rules edit`), after its second Enter: the event loop runs it as a child `ham` with `argv`, with
    /// the terminal handed over (`handoff`), and answers with [`Msg::CommandDone`]; `perform` never sees it.
    RunTerminal {
        argv: Vec<String>,
    },
    /// A request of a chat-client feature: a page of the stored conversation, the messages, a send, a withdrawal, the search across runs
    /// (`ext.rs`). The answer is [`Msg::Ext`].
    Ext(Job),
    /// The Settings screen's work: read `config.toml`, or change one key in it (`settings::perform`). The answer is [`Msg::Settings`].
    Settings(settings::Job),
    /// `d` in the tag explorer and the second Enter of `/tag`: the edit route is asked for each batch in turn (at most 40 edits in
    /// one), and a batch that fails as a whole stops the rest. The answer is [`Msg::TagsEdited`], one result for each batch asked.
    EditTags {
        origin: TagsOrigin,
        batches: Vec<TagEditRequest>,
    },
    /// Issue 569: the tag explorer opened or `r` reloaded it: every page of the caller's tag synonyms (`GET /v1/tags/synonyms`), from every
    /// backend the client holds (review finding 1; one backend: that one). `load` numbers the read, so an older one that lands late is dropped. The answer is [`Msg::TagSynonyms`] or [`Msg::TagSynonymsPartial`].
    LoadTagSynonyms {
        load: u64,
    },
    /// A question the screen had not shown yet: one terminal bell.
    Bell,
    /// A run began to wait for the user while the window is not focused and the option is on: one terminal notification (OSC 9). The
    /// alert builds its own bytes from fixed words and the run id.
    Notify(ham_core::alert::Alert),
    /// `/copy`, `y` or the release of a mouse selection: the cleaned, masked text goes to the clipboard by the first route that works
    /// (`perform` runs it off the draw path and answers with [`Msg::Copied`]).
    Copy(super::copy::Prepared),
    /// Ctrl-G in the message box: the draft, with the text of every pasted block put back, goes to the user's editor. The event loop runs it
    /// (it hands over the terminal, so it needs the terminal) and answers with [`Msg::Edited`]; `perform` never sees it.
    EditDraft {
        text: String,
    },
    /// `/export`: the conversation as Markdown, built by the screen from its model, written by `perform` in the download directory (or
    /// where `arg` says) and answered with [`Msg::Exported`]. `stamp` makes the generated file name; `blocks` is the count for the notice.
    Export {
        run_id: String,
        arg: Option<String>,
        stamp: String,
        content: String,
        blocks: usize,
    },
    /// The look for a newer release: one git call that lists the names of the update source, run as
    /// `program` on a blocking thread and answered by [`Msg::UpdateLook`]. `generation` is the schedule's, so the answer of a look of
    /// earlier settings is dropped.
    LookForUpdate {
        generation: u64,
        program: std::path::PathBuf,
    },
    /// A click on the update notice: `program url` with no shell, as for every link, then [`Msg::UpdatePage`]. `url` is the web
    /// page of the update source. The app stays open.
    OpenUpdatePage {
        program: String,
        url: String,
    },
    Quit,
}

/// Where the read of the older runs of a whole read stands. It only picks words (the table's border, the notices of `R` and `d`, the
/// tag explorer's title, the sentence that says why the older runs are not loaded); what `R` and `d` may do is decided by whether the
/// list held is whole ([`App::runs_whole`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Older {
    /// No read of older runs is out and none failed, or a read that is the whole list was laid since.
    No,
    /// The newest page of a whole read was laid and its older runs are being read.
    Loading,
    /// The read of the older runs failed over a list that is not whole, with the read's own words. The reason lives in this state and
    /// nowhere else: no answer of another read takes it away, and it is on the screen for as long as it is held.
    Failed(String),
}

#[derive(Clone, Debug)]
pub enum Msg {
    Runs(Result<Vec<RunSummary>, String>),
    /// The answer to [`Effect::RefreshRuns`].
    RunsRead(Result<RunsRead, String>),
    /// A read of the list with the run index joined: the same as [`Msg::RunsRead`], and the title and model of the rows.
    RunsIndexed(Result<IndexedRead, String>),
    /// The newest page of a whole read whose first page has a next token ([`super::load_runs`]): laid at once, the older runs follow.
    RunsNewest(IndexedRead),
    /// The end of the whole read that sent [`Msg::RunsNewest`]: every page, or the failure of a later page.
    RunsOlder(Result<IndexedRead, String>),
    /// What each backend answered last, after a read of the list; `None` for a client with one backend.
    Backends(Option<ham_core::backends::BackendView>),
    /// Issue 1283: the answer to [`Effect::ReadLimits`]: the caller's runs a throttled retry holds back and whether the stage updates, or why it
    /// could not be read.
    Limits(Result<harness_protocol::limits::LimitsResponse, String>),
    /// The answer to [`Effect::ReadStageModels`]: that backend's list of models, or why it could not be read.
    StageModels {
        backend: String,
        result: Result<ham_core::models::ModelList, String>,
    },
    /// The answer to [`Effect::ReadLatestModels`]: the stage's list for the typed `--model latest` of read `id`, or why it could not be read.
    LatestModels {
        id: u64,
        result: Result<ham_core::models::ModelList, String>,
    },
    Started(Result<StartRunResponse, String>),
    /// The answer to [`Effect::PromptHelp`]. It acts only on the ask that is up and shows no suggestion yet.
    PromptHelp {
        id: u64,
        answer: HelpAnswer,
    },
    /// A start on a model that needs AWS data review while the run has not agreed to it: the question the composer asks. Nothing was
    /// sent and the account was not changed.
    SharingAsk(Box<SharingAsk>),
    /// A start that went out with a line for the run screen: the switch of the account's Bedrock data retention mode, or why ham left it alone.
    StartedWith {
        response: StartRunResponse,
        note: String,
    },
    /// The answer to [`Effect::ReadRunName`]: the name in the run's row and its source (`ai`, `seed`), `None` when the read failed or the
    /// row holds no name. It names its run, because the person may have opened another since.
    RunName {
        run_id: String,
        name: Option<(String, Option<String>)>,
    },
    /// The answer to [`Effect::SaveDefaultModel`]: the stored model id, or why it was not stored.
    DefaultSaved(Result<String, String>),
    Pages(Result<Vec<(u8, EventsPage)>, String>),
    /// The answer to [`Effect::Download`]: the zip on this machine, or why not. It names its run, because the download runs on its own task
    /// and the person may have opened another run since; only the focused run's card takes it (as for [`Msg::Cloned`]).
    Downloaded {
        run_id: String,
        result: Result<Pulled, String>,
    },
    /// The answer to [`Effect::OpenUrl`] and [`Effect::OpenDownload`]: what was opened, or why not (a message without the link).
    Opened(Result<Opened, String>),
    /// The answer to [`Effect::Clone`]: the published clone, or why not. It names its run, because it arrives from a blocking thread
    /// and the person may have opened another run since; only the focused run's card takes it.
    Cloned {
        run_id: String,
        result: Result<Cloned, String>,
    },
    /// The answer to [`Effect::LoadDetail`]: the detail is boxed, because the members of protocol 1.84.0 made it the largest variant by far
    /// (clippy's `large_enum_variant`).
    Detail(Result<Box<RunDetail>, String>),
    /// The answer to [`Effect::ReadTests`]; empty for a run without a report, `None` after a failed read.
    Tests {
        run_id: String,
        words: Option<String>,
    },
    Artifacts(Result<Vec<ArtifactView>, String>),
    ArtifactPulled(Result<Pulled, String>),
    Cancelled(Result<RunControlResponse, String>),
    /// The answer to [`Effect::Answer`]: queued by the server, or its plain refusal message, for the run and the question it was sent to.
    Answered {
        run_id: String,
        request_id: String,
        result: Result<InputAccepted, String>,
    },
    /// The answer to [`Effect::RunCommand`]: the command's words and what it wrote, with its exit code and any bearer link.
    CommandDone {
        argv: Vec<String>,
        out: CmdOutput,
    },
    /// The answer to [`Effect::Ext`].
    Ext(Done),
    /// The answer to [`Effect::Settings`].
    Settings(settings::Done),
    /// The answer to [`Effect::EditTags`]: for each batch asked, the route's answer or the words of the failure
    /// ([`crate::api::TAGS_UNSUPPORTED`] when the stage has no such route).
    TagsEdited {
        origin: TagsOrigin,
        results: Vec<Result<TagEditResponse, String>>,
    },
    /// The answer to [`Effect::LoadTagSynonyms`]: every tag with its synonyms, or why they could not be read.
    TagSynonyms {
        load: u64,
        result: Result<Vec<(String, Vec<String>)>, crate::api::SynonymsFailure>,
    },
    /// Issue 569, review finding 1: the answer to [`Effect::LoadTagSynonyms`] when some backends served synonyms and some did not: the
    /// merged synonyms of those that did, and why the others gave none (`SynonymsFailure::Partial`, shown on the note while the find line holds
    /// text).
    TagSynonymsPartial {
        load: u64,
        entries: Vec<(String, Vec<String>)>,
        partial: crate::api::SynonymsFailure,
    },
    /// The answer to [`Effect::Copy`]: the notice that names the path used, or why nothing was copied.
    Copied(Result<String, String>),
    /// The answer to [`Effect::Export`]: the notice with the file name, or why nothing was written.
    Exported(Result<String, String>),
    /// The answer to [`Effect::EditDraft`]: what the editor came to and how long it ran, or why it could not run.
    Edited(Result<ham_core::editor::Report, String>),
    /// The answer to [`Effect::LookForUpdate`]: what the look of `generation` found, and the update source it read (`None` when no look
    /// was made).
    UpdateLook {
        generation: u64,
        outcome: crate::update::LookOutcome,
        source: Option<String>,
    },
    /// The answer to [`Effect::OpenUpdatePage`]: the page that was handed to the opener, and why it could not be opened if so.
    UpdatePage {
        url: String,
        result: Result<(), String>,
    },
}

/// What asked for a tag edit, so the answer goes where the question came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TagsOrigin {
    /// `/tag` in the message box of this run.
    Word { run_id: String },
    /// `d` in the tag explorer: this tag, from every held run that holds it.
    Remove { tag: String },
}

/// A link the browser was asked to open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opened {
    /// `PR link` or `download link`.
    pub what: &'static str,
    /// When the link made for the key stops working (RFC 3339), for a download link; `None` for the pull request.
    pub expires_at: Option<String>,
}

/// Writes Unix seconds as the reader's clock (`06:12 MDT`); the process gives it the local zone (`crate::link::local_clock`).
pub type ClockText = fn(i64) -> String;

/// One line of the dashboard's agent list: a group heading or an agent row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListLine {
    Group(AgentGroup, usize),
    Agent(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ArtifactList {
    NotLoaded,
    Loading,
    Loaded(Vec<ArtifactView>),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetKind {
    Repo,
    NewRepo,
    S3Only,
}

impl TargetKind {
    fn next(self) -> Self {
        match self {
            TargetKind::Repo => TargetKind::NewRepo,
            TargetKind::NewRepo => TargetKind::S3Only,
            TargetKind::S3Only => TargetKind::Repo,
        }
    }
    fn prev(self) -> Self {
        self.next().next()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Prompt,
    Target,
    Repo,
    Base,
    /// The start options of the command line that the other fields lack (see [`OPTIONS_TAKE`]).
    Options,
    /// The backend of the run, drawn only while the client holds two backends or more.
    Backend,
    /// The one model of the run.
    Model,
    /// The inference Region of the model, drawn only while there is one to choose ([`App::region_choice`], issue 1502).
    Region,
    Submit,
}

/// The composer's fields, in Tab order. The Backend and the Region are fields only while the screen draws them.
const FIELDS: [Field; 9] = [
    Field::Prompt,
    Field::Target,
    Field::Repo,
    Field::Base,
    Field::Options,
    Field::Backend,
    Field::Model,
    Field::Region,
    Field::Submit,
];

/// Who holds a run: the plane's run map, asked for each row the Runs list draws. It has no state of its own.
#[derive(Clone)]
pub struct OwnerLookup(pub std::sync::Arc<OwnerFn>);

/// The function behind [`OwnerLookup`].
pub type OwnerFn = dyn Fn(&str) -> Option<String> + Send + Sync;

impl std::fmt::Debug for OwnerLookup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OwnerLookup")
    }
}

/// One line of the composer's model list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DirectRow {
    pub alias: String,
    pub id: String,
    pub name: String,
    pub window: u32,
    pub selectable: bool,
    pub chosen: bool,
    /// `default`, `your default`, `default (HAMH_MODEL)`, `pending: ...` or empty.
    pub tag: String,
}

/// What [`App::direct_view`] gives the drawing code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DirectView {
    /// `Claude Opus 5.5 (built-in default)`: the model the run will use and where the choice came from.
    pub title: String,
    pub rows: Vec<DirectRow>,
    pub note: Option<String>,
    pub saved: Option<String>,
}

#[derive(Clone, Copy)]
enum PickMove {
    Up,
    Down,
    First,
    Last,
}

/// The line shown when a quit is asked for while text is unsent.
pub(crate) const UNSENT_NOTICE: &str =
    "unsent text is lost when ham ends: press Ctrl-C or q again to quit";

/// The notice of a paste on the dashboard while its box is not taking text.
const PASTE_IGNORED_BROWSING: &str = "paste ignored: press i or Enter to type, then paste";

/// The notice of a paste on a screen with no text box.
const PASTE_IGNORED: &str = "paste ignored: this screen has no text box";

/// What is said of a paste that came before the question was on the screen.
const PASTE_EARLY: &str = "paste ignored: it came before this question was on the screen";

/// The two sentences of a key that needs the whole list while the list held is a part: `R` on the Runs screen and `d` in the
/// tag explorer. It chooses between them for the key and holds the rule of the one on the note line, which is known by its text.
struct PartNote {
    /// While older runs are being loaded.
    still_loading: &'static str,
    /// Over every other part of the list: it names `r`, the key that loads every run.
    names_r: &'static str,
}

impl PartNote {
    /// The sentence for the state of the older runs: the one place that chooses between the two.
    fn now(&self, loading: bool) -> &'static str {
        if loading {
            self.still_loading
        } else {
            self.names_r
        }
    }

    /// A sentence about a list that is not whole never stays once that is no longer so, and its advice follows the older runs.
    /// `named_r`: the key was pressed while no older runs were being loaded, so its sentence named `r`. The sentence goes
    /// when the list is whole. While older runs are being loaded it is the still-loading sentence: one that named `r` becomes it,
    /// because `r` has been pressed. When their read has failed, a sentence that named `r` names it again, and one that the key set
    /// while they were loading goes: the note line then shows the failed read's words. A note of another kind is left as it is.
    fn follow(&self, note: &mut Option<String>, named_r: bool, whole: bool, loading: bool) {
        let ours = note
            .as_deref()
            .is_some_and(|n| n == self.still_loading || n == self.names_r);
        if !ours {
            return;
        }
        // Gone with the whole list, and gone with a failed read when the key set it while the older runs were loading.
        let gone = whole || (!loading && !named_r);
        *note = if gone {
            None
        } else {
            Some(self.now(loading).to_string())
        };
    }
}

/// `R` on the Runs screen while the list held is a part.
const R_PART: PartNote = PartNote {
    still_loading: "older runs are still loading: press R again in a moment",
    names_r: "not every run is loaded: press r, then R",
};

/// Pasted text made safe to insert: every line break becomes `\n`, escape sequences and control characters (the paste's own
/// `ESC [ 201 ~` end mark included) are removed, tabs become four spaces.
fn clean_paste(raw: &str) -> String {
    sanitize(&raw.replace("\r\n", "\n").replace('\r', "\n")).replace('\t', "    ")
}

/// The timer's period: the unit of the TUI's poll clock.
const TICK: Duration = Duration::from_secs(1);

/// The ticks of the timer between two frames of the smoke under the mascot's feet, in the title band and in the empty Runs table alike: the
/// smoke moves one step on every tick, so one step a second.
const MASCOT_TICKS_PER_FRAME: u32 = 1;

/// The Runs list is read again by the timer every this many ticks,
/// and never while the last timer read is unanswered.
const RUNS_REFRESH_TICKS: u8 = 5;
/// Issue 1283: the seconds between two reads of the limits beside the reads of the Runs list: a throttled run is named within this many
/// seconds of the stage's answer (and of the 5 s read of the list).
pub const LIMITS_EVERY_S: u64 = 30;

/// Issue 518: what the New run form says while it reads the stage's default for a typed `--model latest`, after `--model latest: `.
pub const LATEST_READING: &str = "reading the stage's default model; Submit waits for it";

/// Issue 518: the read of the stage's defaults that a typed `--model latest` is waiting for ([`Effect::ReadLatestModels`]).
#[derive(Clone, Debug, PartialEq, Eq)]
struct LatestWait {
    /// The id of the read; an answer with another id is an earlier line's and is dropped.
    id: u64,
    /// `latest` as it was typed, for the words of a refusal.
    typed: String,
    /// The backend of several whose list the form is reading already ([`Effect::ReadStageModels`]): the line waits for that answer
    /// ([`Msg::StageModels`]) and sends no read of its own. `None`: the line's own [`Effect::ReadLatestModels`] answers it.
    backend: Option<String>,
}

/// The list ids and box numbers of the hit map (the screens number their own).
pub(crate) const RUNS_LIST: ListId = ListId(0);
pub(crate) const MODEL_LIST: ListId = ListId(1);
/// The tag explorer's table.
pub(crate) const TAGS_LIST: ListId = ListId(2);
pub(crate) const BOX_PROMPT: u16 = 0;
pub(crate) const BOX_TARGET: u16 = 1;
pub(crate) const BOX_REPO: u16 = 2;
pub(crate) const BOX_BASE: u16 = 3;
pub(crate) const BOX_OPTIONS: u16 = 4;
pub(crate) const BOX_MODEL: u16 = 5;
/// The composer's Submit line: a press starts the run, as Ctrl-S does.
pub(crate) const BOX_SUBMIT: u16 = 6;
pub(crate) const BOX_BACKEND: u16 = 7;
pub(crate) const BOX_REGION: u16 = 8;
/// The run screen's message box.
pub(crate) const BOX_MESSAGE: u16 = 0;

/// The note when a command is typed on the Runs screen's filter line.
pub(crate) const RUNS_COMMAND_NOTE: &str =
    "Commands run in the message box of a run: open a run and type it there.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Composer {
    pub prompt: ChatBox,
    pub kind: TargetKind,
    pub repo: ChatBox,
    pub base: ChatBox,
    /// The words of the start options, as on the command line (see [`OPTIONS_TAKE`]).
    pub options: ChatBox,
    pub focus: Field,
    pub error: Option<String>,
    /// A line that is not an error, such as a paste the focused field cannot take.
    pub notice: Option<String>,
    pub submitting: bool,
    /// The composer's model state.
    pub direct: DirectPick,
    /// Issue 524: the id of the model picked by hand on this form, the pick on every engine that lists it, and the engine that shows it now (none,
    /// the empty word, while an engine that does not list it is in the box).
    pub hand: Option<(String, &'static str)>,
    /// The Region picked here for the model (issue 1502); `None` leaves `run.model_region` of the file, then the model's first Region.
    pub region: Option<String>,
    /// The engine the run will start on: drawn in the Engine box beside the Target and changed with the up and down keys on the
    /// Target field.
    pub engine: EnginePick,
    /// The question about AWS data review while it waits for `y`, `n` or Esc.
    pub sharing: Option<SharingAsk>,
    /// The ask of the helper while it waits for the answer or for Enter, `s` or Esc. Keys go to it alone.
    pub help: Option<HelpAsk>,
    /// Which view of the screen shows: the prompt with one summary line, or the whole form.
    pub view: ComposerView,
}

/// The two views of the New run screen. `Prompt` shows the prompt box, one line that names the engine, the model and the target,
/// and Submit; `Form` shows every field. Tab goes from the prompt view to the form; nothing goes back but a new opening of the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposerView {
    Prompt,
    Form,
}

/// The engine of the composer's run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EnginePick {
    /// An id of `ham_core::engines` that a person can choose.
    pub id: &'static str,
    /// The person picked it in this composer, or chose it with `/engine`, or named it on a command line: it goes into the start as
    /// `--engine`. A pick that is only the default is not sent, so the file's `default_engine` decides at the start.
    pub chosen: bool,
}

impl EnginePick {
    fn default_pick() -> Self {
        Self {
            id: ham_core::engines::default_engine().id,
            chosen: false,
        }
    }
}

/// How the model on the composer's screen came to be chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickSource {
    /// The user's default: where it came from (`HAMH_MODEL`, the config file, the built-in default).
    Default(ModelSource),
    /// Picked by hand in this composer: a key on the Model field (the arrows, Home, End, Enter) or a click on a row, the row already
    /// picked too, or a model named on a typed start line.
    Here,
}

/// The composer's Model field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectPick {
    /// Index into the model list of the chosen row (always a selectable one).
    pub index: usize,
    pub source: PickSource,
    /// Said when the user's default names no selectable model and the composer fell back to the list's default.
    pub note: Option<String>,
    /// The composer is on that fallback and the user has not confirmed it: Submit refuses until a key on the Model field
    /// (↑↓, Home, End or Enter) confirms or changes the model, so a missed note cannot send a model nobody chose.
    pub fallback: bool,
    /// The answer to the last save (shown under the list).
    pub saved: Option<String>,
}

/// What a direct composer needs beyond the key presses: the user's stored model choices and the rules the run will send.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirectSettings {
    /// `HAMH_MODEL` and the config file's `default_model`, read when the TUI started (a save updates `config`).
    pub prefs: ModelPrefs,
    /// A rules directory or file instead of `~/.config/ham/rules/`.
    pub rules: Option<String>,
    /// Send no rules.
    pub no_rules: bool,
}

/// The direct line's state of an [`App`].
#[derive(Clone, Debug)]
struct Direct {
    models: &'static Models,
    /// The list the app was made with (the default engine's): [`Direct::models`] is the list of the Engine box's engine, which differs from it only
    /// for an engine that serves only some models, whose rows are its own.
    base_models: &'static Models,
    settings: DirectSettings,
    /// The stage's own default model of each engine, read when the TUI started; the layer after
    /// `default_model` for a run on that engine.
    stage_models: ham_core::models::StageModels,
    /// The stage's default models read when the TUI started (`set_stage_models`): what a follow-up carries. With several backends the New run form
    /// lays the list of the backend its Backend box picks over `stage_models` (issue 1271); that pick never reaches a follow-up of another run.
    started_stage_models: ham_core::models::StageModels,
    /// Issue 1490: `run.provider_sharing` of the file (the agreement to AWS data review) and its approved models (`run.allowed_models`): the first
    /// decides the default model of the form with the stage's mark, unless the Options box says otherwise; both decide its line about the setting.
    agrees: bool,
    allowed_models: Vec<String>,
    /// `run.model_region` of the file.
    model_region: Option<String>,
    /// Runs this session started: the Idempotency-Key nonce moves on after each, so the same prompt sent twice is two runs.
    started: u32,
}

impl Direct {
    fn new(models: &'static Models, settings: DirectSettings) -> Self {
        Self {
            models,
            base_models: models,
            settings,
            stage_models: Default::default(),
            started_stage_models: Default::default(),
            agrees: false,
            allowed_models: Vec::new(),
            model_region: None,
            started: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DownloadState {
    None,
    Pending,
    Done(Pulled),
    /// `d` while a zip is on the card: the zip is being fetched again, and the card keeps showing the earlier one.
    Refresh(Pulled),
    Failed(String),
}

/// What the session did with the mouse: the terminal reports it now, or not; and `HAMH_NO_MOUSE` keeps it off whatever `/mouse` says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MouseState {
    pub on: bool,
    pub forced_off: bool,
}

/// The delivery card's clone: `C` turns the downloaded zip into a local git repository.
#[derive(Clone, Debug, PartialEq)]
pub enum CloneState {
    None,
    Pending,
    Done(Cloned),
    Failed(String),
}

/// How long an answer waits for the run's events to show that Cline took it, before the keys come back.
const ACK_WAIT: Duration = Duration::from_secs(15);
/// Issue 1375: the most wall-clock seconds between a read of the run and a repeat that goes by it. The app's own clock counts ticks, which a
/// laptop that slept does not get.
const FRESH_S: i64 = 3;
/// Issue 1375: the pause between two reads that a due repeat asks for, while they fail.
const LOOK_EVERY: Duration = Duration::from_secs(5);

/// The typing screen's state: what is being written, for which question and which action. It outlives Esc, so a text is not lost
/// by looking at the card again; when its question closes and the user has left the screen, the text goes to the message box (issue 1519).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub action: InstructAction,
    pub request_id: String,
    pub text: String,
    /// `try_model`: the route id.
    pub model: Option<String>,
    /// The question's title and last words, kept so the screen still shows them after the question closes.
    pub title: String,
    pub last_words: Option<String>,
    pub error: Option<String>,
    /// Ctrl-S went out and no answer has come back yet.
    pub sending: bool,
    /// The question this text was written for has closed (why, in words): the text stays and nothing more is sent.
    pub closed: Option<String>,
}

/// The answers of a run that is not on screen now, kept until the person opens that run again.
#[derive(Clone, Debug, Default)]
struct Held {
    rows: Vec<send::AnswerRow>,
    /// What the service said of one while another run was on screen: the notice of its own run.
    notice: Option<String>,
}

/// Which of `o` and `d` act on the focused run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinkKeys {
    /// The run has a pull request, and `o` opens it.
    pub pr: bool,
    /// A zip is delivered: `d` downloads it, and `o` opens its link when there is no pull request.
    pub zip: bool,
}

impl LinkKeys {
    /// `o` has something to open.
    pub fn open(self) -> bool {
        self.pr || self.zip
    }
}

/// What a command sink did with the line the user sent from the message box.
#[derive(Clone, Debug, PartialEq)]
pub enum Submit {
    /// The sink took the line: the box clears and the effects run.
    Handled(Vec<Effect>),
    /// The sink refuses the line: the box keeps its text and the reason is shown.
    Refused(String),
    /// The sink leaves the line to the default route: an open question is answered with it; otherwise the text stays and the screen says
    /// that Cline is not waiting.
    Pass,
}

/// The first look at a line sent from the message box: the trimmed, non-empty text. The default sink passes every line on.
pub type CommandSink = fn(&mut App, &str) -> Submit;

fn pass_sink(_: &mut App, _: &str) -> Submit {
    Submit::Pass
}

/// The config revision of an app that was not given one: always the same, so a preview never sees the settings move.
fn no_revision() -> u64 {
    0
}

/// A plain phrase waiting for the user's answer: what the chip asks, and the argv that Enter prepares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Chip {
    /// The phrase in its normal form (lower case, single blanks).
    pub(crate) phrase: String,
    /// The command the phrase proposes, with the focused run when it takes one.
    pub(crate) argv: Vec<String>,
}

#[derive(Debug)]
pub struct App {
    screen: Screen,
    nonce: String,
    default_repo: Option<String>,
    pub(crate) runs: Vec<RunSummary>,
    /// The rows of [`App::runs`] as the Runs screen words them (`ham_core::runfilter`), rebuilt whenever the list changes.
    pub(crate) runs_rows: Vec<RunRow>,
    /// What the run index holds about the runs read, by run id: the first line of the prompt and the model.
    run_index: std::collections::HashMap<String, IndexEntry>,
    /// The words and the scope that narrow the Runs list.
    pub(crate) runs_filter: RunsFilter,
    /// The filter line at the bottom of the Runs screen is open: every character is the filter's.
    pub(crate) runs_editing: bool,
    /// Ticks since the Runs list was last read by the timer.
    runs_ticks: u8,
    /// A timer read of the Runs list is in flight: the next one waits for its answer.
    runs_inflight: bool,
    /// Where the read of the older runs stands ([`Older`]).
    runs_older: Older,
    /// The Runs table's window onto the shown list (`runs_view.rs`): the first row it drew and the rows it had, as positions in the list the
    /// filter shows. A draw sets them (it takes `&self`, hence the cells); the page keys read them.
    runs_first: std::cell::Cell<usize>,
    runs_window: std::cell::Cell<usize>,
    /// The regions of the last draw: every box, run row, fold, key chip and scrolling pane, each with the key that does the same.
    pub(crate) hits: RefCell<HitMap>,
    /// The stored conversation of the focused run and how it is read (`history.rs`).
    pub(crate) hist: history::History,
    /// The prompts of earlier runs in the box's history: the full prompts being fetched and the wait for one (`earlier.rs`).
    pub(crate) earlier: earlier::EarlierRuns,
    /// The model to show for a run whose session has not named one (A1 proof: the title never depends on one event).
    pub(crate) titled: model_title::ModelTitle,
    /// The engine each run was started on from this app, for a run whose session has not named its engine yet.
    pub(crate) started_on: engine_ui::StartedOn,
    /// The names of runs on the run screen: the seed of a prompt this app sent, what a read of the run's row said, the reads' schedule
    /// (`run_name.rs`).
    pub(crate) names: run_name::RunNames,
    /// The messages of the focused run and what Enter does (`send.rs`).
    pub(crate) send: send::SendState,
    /// The pull request link the last `o` asked the opener to open: if no browser opens it, the link is copied.
    open_fallback: Option<String>,
    /// Words that lead the answer to the copy that is on its way, once (the reason the link is being copied).
    copy_prefix: Option<String>,
    /// The open-anything box (`openbox.rs`).
    pub(crate) find: openbox::OpenBox,
    /// The tag explorer and the `/tag` preview.
    pub(crate) tags: tags::TagExplorer,
    /// The update notice: the look for a newer release and what it found.
    pub(crate) update: update_notice::UpdateState,
    /// The capability record of the focused run's engine (`engine_ui.rs`).
    pub(crate) caps: ham_core::engines::Capabilities,
    /// `default_engine` of the config file as the process read it at the start; `None` when the file sets none.
    pub(crate) file_engine: Option<String>,
    /// Issue 1350: `run.watch_no_progress_after_minutes` of the config file in seconds, which a typed session watch reads as the shell does.
    pub(crate) watch_no_progress_after_s: Option<u32>,
    /// The engine `/engine <name>` chose for the runs this session starts; `None` until the person chooses.
    pub(crate) session_engine: Option<&'static str>,
    /// The stage's own default engine (`defaultEngine` of `GET /v1/direct/models`, issue 1065), read when the app started; the layer after the
    /// file's `default_engine`. `None` when the stage names none or the user named an engine.
    pub(crate) stage_engine: Option<String>,
    /// The stage's default engine read when the app started ([`Self::set_stage_engine`]); with several backends the form lays the picked
    /// backend's over [`Self::stage_engine`] and comes back to this one for the start backend (issue 1271).
    started_stage_engine: Option<String>,
    /// The Settings screen (`settings.rs`).
    pub(crate) settings: settings::SettingsState,
    /// The reconnect state of the run on screen: a failed poll shows the overlay only after the grace, a good read clears it.
    link: Link,
    /// The Unix time of the run's first event and of its completion, read from the events (the header counts between them).
    run_started: Option<i64>,
    run_ended: Option<i64>,
    /// The ids of the `turn.ended` events read, and how many of them the detail was asked for (the totals are as of that turn); `None` before the
    /// first page of a run, which is read together with its detail: only turns that end after it ask for the totals again.
    turn_ids: HashSet<String>,
    turns_asked: Option<usize>,
    /// The alerts for the Runs list: which runs waited at the last read. The first read only seeds it.
    alerts: Alerts,
    alerts_seeded: bool,
    /// The terminal notification option, the bell (`ui.bell`: on unless the file says false), whether the window is focused (a terminal
    /// that never says stays focused) and whether it is tmux.
    notify_on: bool,
    bell_on: bool,
    /// The ham mascot (`head.rs`): whether the title band may be drawn, whether the empty Runs table shows its picture, and the look. The
    /// constructor's value is neutral (no band); `cli::tui_app` gives the user's.
    pub(crate) head: Head,
    /// The look the environment asks for (`mascot::look_from_env`), kept so that a write of `ui.mascot` from the Settings screen can give
    /// `auto` its look back.
    env_look: super::mascot::Look,
    /// The smoke under the mascot's feet moves, in the title band and in the empty Runs table (`ui.mascot_motion`, on unless the file says `false`).
    mascot_motion: bool,
    /// How the New run screen opens: the prompt view unless the file says `form`.
    new_run_layout: ham_core::config::NewRunLayout,
    /// The most bytes one copy to the clipboard carries (`ui.copy_limit_kib`, 64 KiB unless the file says otherwise).
    copy_limit: usize,
    /// The ticks of the timer counted while the mascot is on the screen and moves: the frame of the smoke follows from it
    /// ([`App::mascot_frame`]). With the band on (`Head.band`) it counts on every screen; without the band it counts while the picture is in
    /// the empty Runs table and is 0 otherwise, so that the picture starts at the still picture whenever it appears.
    mascot_ticks: u32,
    focused: bool,
    tmux: bool,
    /// The picture on the terminal may no longer be what was drawn (the window has focus again, Ctrl-L, a continue): the event loop clears
    /// the screen before its next draw, so that draw writes every cell and not only the cells that changed. Taken by [`App::take_repaint`].
    repaint: bool,
    /// The question that was being answered closed while the box held text: how it ended, for the box's title.
    pub(crate) closed_banner: Option<String>,
    /// A plain phrase that was typed and waits for Enter (prepare the command) or Esc (dismiss, keep the draft).
    pub(crate) chip: Option<Chip>,
    /// The phrases the user dismissed since the box was last emptied: they are not offered again, and Enter sends them as chat.
    chip_dismissed: Vec<String>,
    /// The marked row of the command popup.
    pub(crate) popup_sel: usize,
    /// The draft text the popup was closed at with Esc; a changed text opens it again.
    popup_closed: Option<String>,
    /// The prompt history of the box: the lines that were sent, then the run's earlier messages. In memory only.
    history: HistoryRing,
    /// Ctrl-R is open: the search over the history, and the box keeps the draft until a match is taken.
    pub(crate) hsearch: Option<ReverseSearch>,
    /// The box text was just set by the history (a recall), not typed.
    recalled: bool,
    /// The pastes behind the `[Pasted n lines]` tokens of each run's draft. In memory only.
    pastes: HashMap<String, PasteStore>,
    /// The mouse state machine: presses, the double click, the wheel.
    pointer: Pointer,
    /// Whether the terminal reports the mouse now, and whether `HAMH_NO_MOUSE` keeps it off (`/mouse`).
    mouse: MouseState,
    /// The one-line hint on selecting text with the terminal itself, shown on the first screen of a session that asks for the mouse until
    /// the first key or click.
    pub(crate) mouse_hint: Option<String>,
    /// The directory `C` clones into (`ham clone <run>` clones into the working directory); `None`: next to the zip.
    clone_dir: Option<std::path::PathBuf>,
    pub(crate) runs_error: Option<String>,
    /// The backends and how each answered last; `None` for a client with one backend, which draws no column, banner or field.
    pub(crate) backend_view: Option<ham_core::backends::BackendView>,
    /// Who holds a run, for the BACKEND column.
    backend_owner: Option<OwnerLookup>,
    /// The backend the composer starts on (`--backend`, `default_backend`, or the person's pick).
    backend_pick: Option<String>,
    /// Each backend with whether it is declared safe for customer content, for a client with one backend too.
    declared: Vec<(String, bool)>,
    /// Issue 1271: the model list of each backend the New run form's Backend box picked, read once and kept for the life of the app (`r` on the
    /// Backend box reads it again). Empty for a client with one backend, whose list is read once when the app starts.
    backend_lists: HashMap<String, super::backend_models::BackendList>,
    /// The backend the composer started on when the backends were attached (`--backend` or `default_backend`): the one whose list the
    /// start-up read laid ([`Self::set_stage_models`]), so the form keeps those defaults while that backend's own read is out or failed.
    start_backend: Option<String>,
    /// Issue 518: the read of the stage's defaults that a typed `--model latest` waits for, while it is out; Submit sends nothing meanwhile.
    latest_wait: Option<LatestWait>,
    /// Issue 518: the id of the last such read.
    latest_next: u64,
    /// Issue 518: why the typed `--model latest` of this opening names no model this build can start (the shell refuses such a start): Submit
    /// refuses with it until a model is picked by hand.
    latest_refused: Option<String>,
    /// Issue 518: the app has a stage to read: every start of the app lays its read of the stage's defaults with [`App::set_stage_models`],
    /// which turns this on. With it on and no stage default held (the start read none because `HAMH_MODEL` or `default_model` chooses the
    /// model), a typed `--model latest` reads the stage's defaults once for its line ([`Effect::ReadLatestModels`]); off, the form resolves
    /// with what it holds.
    reads_stage_for_latest: bool,
    pub(crate) limits: harness_protocol::limits::LimitsResponse,
    /// Issue 1283: what the current session of the run on screen shows of throttling (`ham_core::limits::throttle_of` over its events), worked
    /// out when its events change ([`Self::refresh`]) and kept, so a draw of an unchanged screen reads no event.
    pub(crate) session_throttled: Option<ham_core::limits::Throttle>,
    /// A line for the Runs screen's status row, such as the paste it ignored; the next key clears it.
    pub(crate) runs_notice: Option<String>,
    /// `R` was last refused while no older runs were being loaded, so its sentence named `r` (`PartNote::follow` reads it while one of
    /// `R`'s two sentences is the notice).
    runs_named_r: bool,
    /// The whole text of a Runs notice that its row cannot hold: the panel above the note row shows it while `runs_notice` is still
    /// its `row`, so a later notice or the next key takes it away.
    pub(crate) runs_detail: Option<RunsDetail>,
    /// The question `R` asked on the Runs screen: the plan it named and when it was shown. Enter or `R` again, 300 ms or more later,
    /// starts it; Esc or any other key withdraws it.
    pub(crate) resume_ask: Option<ResumeAsk>,
    /// The paused and stalled runs the plan left out when the question was confirmed, kept for the report.
    resume_skipped: Vec<ham_core::resume::Skipped>,
    /// The service has answered a read of the Runs list at least once: before that an empty list means "not read yet", not "no runs"
    /// (the ham mascot of `mascot.rs` waits for it, so it never shows while the list is still loading).
    pub(crate) runs_answered: bool,
    /// The run on screen and the status its events gave when the Runs list was asked for again because the held list was older than
    /// those events: one read for each stop of a run, so a list that does not catch up is not asked
    /// for on every poll.
    pub(crate) runs_caught_up: Option<(String, harness_protocol::goal::GoalStatus)>,
    /// The dashboard's mode: typing in the message box, or browsing with the hotkeys.
    mode: Mode,
    /// A run opens in typing mode (the chat view's default) rather than browse mode.
    opens_typing: bool,
    /// The message box of each run opened in this process, keyed by run id.
    drafts: HashMap<String, ChatBox>,
    /// The line of AWS data review of each run this process started, keyed by run id: the switch of the account's Bedrock data
    /// retention mode, or why ham left it alone. The run screen keeps it as a card, because the notice row holds one row and cuts it.
    pub(crate) sharing_notes: HashMap<String, String>,
    /// Prompt help: whether Ctrl-S on the New run form asks the helper first. Off until the app is told the
    /// setting ([`App::set_prompt_help`]).
    prompt_help: bool,
    /// The id of the last ask.
    help_next: u64,
    /// The backends that answered `off` or 404 (`None` is the one backend of a client that holds one): not asked again until the app exits.
    help_off: HashSet<Option<String>>,
    /// The line that names `ham update` was shown.
    help_update_said: bool,
    /// The line for the run screen of the start that is out, said when the start is answered.
    help_line: Option<String>,
    /// The room of the panel of prompt help as the New run form was last drawn: the columns and the rows of text it has, or would have
    /// (`help_panel.rs`). A draw sets it (it takes `&self`, hence the cell); an answer and the keys that scroll the suggestion read it.
    pub(crate) help_room: std::cell::Cell<(usize, usize)>,
    /// The columns and rows the question about AWS data review had on the last frame, and the first row of it that shows (issue 1490): on a
    /// short terminal the question has more rows than its box, and the arrow and page keys move the window.
    pub(crate) sharing_room: std::cell::Cell<(usize, usize)>,
    pub(crate) sharing_first: usize,
    /// Why a retry, a follow-up or a resume did not start, keyed by the run it was started from. The run screen keeps it as a card of that
    /// run, wrapped to the width, because the notice row holds one row; a later start from the run that succeeds takes it away.
    pub(crate) start_refusals: HashMap<String, Refusal>,
    /// Issue 1538: the text a follow-up took from the message box of the run it follows, until the start is answered: a refusal gives it back.
    pub(crate) follow_ups_out: HashMap<String, String>,
    /// Issue 876: the runs whose resume this app started, each with the run that continues it when the answer named it (empty when it
    /// came from the report of `ham resume`). Until a read of the list shows the later run, the held list still has such a run as paused
    /// or stalled with no later run, so without this `R` would offer it again (the live proof saw the offer for over a minute); once the
    /// list shows it, the plan of the list leaves the run out by itself. Kept in memory only, until the app closes, like
    /// [`App::start_refusals`].
    pub(crate) resumed_here: HashMap<String, String>,
    /// The first look at a sent line.
    sink: CommandSink,
    /// The preview waiting for its second Enter.
    pub(crate) armed: Option<Armed>,
    /// The result panel above the message box.
    pub(crate) panel: Option<Panel>,
    /// The runs whose message box holds text that was pasted: every command in it shows a preview.
    tainted: HashSet<String>,
    /// A question was just asked ([`App::asked`]): no key read before its frame answers it.
    flush: bool,
    /// The panel of the last question that stood in one: it is shown again when another panel took its place.
    pub(crate) question_panel: Option<Panel>,
    /// The start of the app's clock for key times, and the milliseconds of the key being handled on it. A key that carries no instant
    /// is read at the real time: it is calm (the tests' `handle_key`), but it cannot confirm a preview before 300 ms have really passed.
    epoch: Instant,
    key_ms: u64,
    /// The number that changes when the config file does (see [`commands::config_revision`]).
    config_rev: fn() -> u64,
    /// Tells a paste that arrives as keys from typing.
    burst: Burst,
    /// The key being handled may send or confirm: it is not part of a burst.
    calm: bool,
    /// Issue 1490: the name of the model of the start that is on its way, when the form's default chose it; `None` for a model the user set or picked.
    default_start: Option<String>,
    /// A key the terminal sent that is calm by the keys before it and waits out the burst window: the key and
    /// the instant it was read.
    held: Option<(KeyEvent, Instant)>,
    /// The key being handled was held and another key or a paste event followed it inside the window: it began a burst. True only
    /// while that key is handled (`key_in` clears it).
    began_burst: bool,
    /// A quit was asked for while text was unsent and the warning was shown: the very next key may quit for real.
    quit_armed: bool,
    /// The value `quit_armed` had when the current key arrived.
    was_armed: bool,
    pub(crate) selected: usize,
    pub(crate) composer: Composer,
    pub(crate) run: Option<RunState>,
    pub(crate) dashboard_error: Option<String>,
    pub(crate) download: DownloadState,
    /// The words of the `Tests` line of the delivered zip's clean-checkout test report, read once when the download ends; `None` while the
    /// zip is not there or holds no report. Issue 864: those of a blocked run come from the stage, asked once; empty from the ask on, and for a
    /// run without a report.
    pub(crate) tests: Option<String>,
    /// The failed reads of [`Effect::ReadTests`] since the run was opened.
    tests_failed: u32,
    /// The word of the `Flow` row of the delivered zip, read once with the tests line; `None` while the zip is
    /// not there or records no flow.
    pub(crate) flow: Option<String>,
    /// Issue 1354: the line of the `Check` row of the delivered zip (`summary.check`), read once with the flow; `None` while the zip is not
    /// there or the run was started without `--check-wait`.
    pub(crate) check: Option<String>,
    pub(crate) clone: CloneState,
    pub(crate) detail: Option<RunDetail>,
    polling: bool,
    /// Which shards the focused run's next poll reads and how long it waits (client polish B2). The clock counts timer ticks.
    plan: PollPlan,
    clock: Duration,
    next_poll_at: Duration,
    direct: Direct,
    /// The focused run's view and agent rows as of the last poll.
    pub(crate) cached: Option<RunView>,
    pub(crate) agent_rows: Vec<AgentRow>,
    pub(crate) list: Vec<ListLine>,
    /// The agent table of the run screen with the rows it keeps between draws. A draw asks it for its rows, hence the cell.
    pub(crate) agent_table: RefCell<super::agent_table::AgentTable>,
    /// The run screen's conversation and its scroll state. A draw sets the cards on it, hence the cell.
    pub(crate) chat: RefCell<ChatView>,
    /// Search inside the conversation: the bar, the matches and the folded block it holds open.
    pub(crate) search: ChatSearchUi,
    /// The answer to the last cancel, or the finish confirmation prompt.
    pub(crate) notice: Option<String>,
    pub(crate) artifacts: ArtifactList,
    pub(crate) artifact_cursor: usize,
    /// The Artifacts screen's download: the file name and its state.
    pub(crate) artifact_download: Option<(String, DownloadState)>,
    /// The typing screen's text for the open question (see [`Reply`]).
    pub(crate) reply: Option<Reply>,
    /// The highlighted line of the model list.
    pub(crate) model_cursor: usize,
    confirm_finish: bool,
    /// The question the last poll showed, to see it close or be replaced.
    open_id: Option<String>,
    /// Issue 1375: the answered question on screen that is not closed, and what was last said of where its answer is.
    answer_said: Option<(String, String)>,
    /// Issue 1375: the repeat that is on its way.
    resending: Option<InputAnswer>,
    /// The answers of the runs the person looked at before, by run id.
    kept_answers: HashMap<String, Held>,
    /// When a due repeat may ask for a read of the run again ([`LOOK_EVERY`]).
    next_look_at: Duration,
    /// The questions whose bell has rung, on a run's screen or on the Runs list.
    rung: Rung,
    /// The wall clock in Unix seconds, set by the event loop; `None` (tests, before the first tick) shows no minutes left.
    pub(crate) now: Option<i64>,
    /// The wall clock (Unix seconds) of the last read of the run's events that succeeded; `None` before the first. The run screen
    /// measures a session's silence up to it: while the client itself reads nothing (the laptop slept, the network or the sign-in is
    /// gone) the newest event it holds grows old, and that says nothing about the session.
    pub(crate) read_at: Option<i64>,
    /// The app's clock at that read.
    read_clock: Option<Duration>,
    /// When the link made by `o` stops working (RFC 3339); it replaces the expiry of the link the download used, which is older.
    pub(crate) link_expires: Option<String>,
    /// `HAMH_OPEN_COMMAND`: the program `o` runs with the link as its one argument; empty or unset means the platform's opener.
    open_command: Option<String>,
    /// Writes the link's expiry in the reader's zone; UTC until the process sets the local one.
    time_text: ClockText,
    /// The last expiry written: Unix seconds and its text, so a draw does not ask the clock again.
    clock_memo: std::cell::RefCell<Option<(i64, String)>>,
    /// The same memo for the time of the last saved copy, so the two times never push each other out of one slot.
    saved_clock_memo: std::cell::RefCell<Option<(i64, String)>>,
}

impl App {
    /// The TUI of a direct run: one model from `engine/catalog/models.json`, `POST /v1/direct/runs`. `nonce` makes this
    /// session's Idempotency-Keys; `default_repo` prefills the composer.
    pub fn new_direct(
        nonce: String,
        default_repo: Option<String>,
        settings: DirectSettings,
    ) -> Self {
        Self::new_direct_with(builtin(), nonce, default_repo, settings)
    }

    /// [`App::new_direct`] over another model list (tests).
    pub fn new_direct_with(
        models: &'static Models,
        nonce: String,
        default_repo: Option<String>,
        settings: DirectSettings,
    ) -> Self {
        let direct = Direct::new(models, settings);
        Self {
            screen: Screen::Runs,
            composer: Composer::new(default_repo.as_deref(), &direct),
            nonce,
            default_repo,
            runs: Vec::new(),
            runs_rows: Vec::new(),
            run_index: std::collections::HashMap::new(),
            runs_filter: RunsFilter::new(),
            runs_editing: false,
            runs_ticks: 0,
            runs_inflight: false,
            runs_older: Older::No,
            runs_first: std::cell::Cell::new(0),
            runs_window: std::cell::Cell::new(0),
            hits: RefCell::new(HitMap::new()),
            hist: history::History::default(),
            earlier: earlier::EarlierRuns::default(),
            titled: model_title::ModelTitle::default(),
            started_on: engine_ui::StartedOn::default(),
            names: run_name::RunNames::default(),
            send: send::SendState::default(),
            open_fallback: None,
            copy_prefix: None,
            find: openbox::OpenBox::default(),
            tags: tags::TagExplorer::default(),
            update: update_notice::UpdateState::default(),
            caps: ham_core::engines::Capabilities::unknown(),
            file_engine: None,
            watch_no_progress_after_s: None,
            stage_engine: None,
            started_stage_engine: None,
            session_engine: None,
            settings: settings::SettingsState::default(),
            link: Link::new(),
            run_started: None,
            run_ended: None,
            turn_ids: HashSet::new(),
            turns_asked: None,
            alerts: Alerts::new(),
            alerts_seeded: false,
            notify_on: false,
            bell_on: true,
            head: Head::default(),
            env_look: super::mascot::Look::Blocks,
            mascot_motion: true,
            new_run_layout: ham_core::config::NewRunLayout::default(),
            copy_limit: copy::COPY_LIMIT,
            mascot_ticks: 0,
            focused: true,
            tmux: false,
            repaint: false,
            closed_banner: None,
            chip: None,
            chip_dismissed: Vec::new(),
            popup_sel: 0,
            popup_closed: None,
            history: HistoryRing::new(),
            hsearch: None,
            recalled: false,
            pastes: HashMap::new(),
            pointer: Pointer::new(WheelSettings::default()),
            mouse: MouseState::default(),
            mouse_hint: None,
            clone_dir: None,
            runs_error: None,
            backend_view: None,
            backend_owner: None,
            backend_pick: None,
            declared: Vec::new(),
            backend_lists: HashMap::new(),
            start_backend: None,
            latest_wait: None,
            latest_next: 0,
            latest_refused: None,
            reads_stage_for_latest: false,
            limits: Default::default(),
            session_throttled: None,
            runs_notice: None,
            runs_named_r: false,
            runs_detail: None,
            resume_ask: None,
            resume_skipped: Vec::new(),
            runs_answered: false,
            runs_caught_up: None,
            mode: Mode::Browse,
            opens_typing: false,
            drafts: HashMap::new(),
            sharing_notes: HashMap::new(),
            prompt_help: false,
            help_next: 0,
            help_off: HashSet::new(),
            help_update_said: false,
            help_line: None,
            help_room: std::cell::Cell::new((0, 0)),
            sharing_room: std::cell::Cell::new((0, 0)),
            sharing_first: 0,
            start_refusals: HashMap::new(),
            follow_ups_out: HashMap::new(),
            resumed_here: HashMap::new(),
            sink: pass_sink,
            armed: None,
            panel: None,
            tainted: HashSet::new(),
            flush: false,
            question_panel: None,
            epoch: Instant::now(),
            key_ms: 0,
            config_rev: no_revision,
            burst: Burst::new(),
            calm: true,
            default_start: None,
            held: None,
            began_burst: false,
            quit_armed: false,
            was_armed: false,
            selected: 0,
            run: None,
            dashboard_error: None,
            download: DownloadState::None,
            tests: None,
            tests_failed: 0,
            flow: None,
            check: None,
            clone: CloneState::None,
            detail: None,
            polling: false,
            plan: PollPlan::new(TICK),
            clock: Duration::ZERO,
            next_poll_at: Duration::ZERO,
            direct,
            cached: None,
            agent_rows: Vec::new(),
            list: Vec::new(),
            agent_table: RefCell::new(super::agent_table::AgentTable::new()),
            chat: RefCell::new(ChatView::new()),
            search: ChatSearchUi::new(),
            notice: None,
            artifacts: ArtifactList::NotLoaded,
            artifact_cursor: 0,
            artifact_download: None,
            reply: None,
            model_cursor: 0,
            confirm_finish: false,
            open_id: None,
            answer_said: None,
            resending: None,
            kept_answers: HashMap::new(),
            next_look_at: Duration::ZERO,
            rung: Rung::default(),
            now: None,
            read_at: None,
            read_clock: None,
            link_expires: None,
            open_command: None,
            time_text: ham_core::render::utc_clock,
            clock_memo: std::cell::RefCell::new(None),
            saved_clock_memo: std::cell::RefCell::new(None),
        }
    }

    /// Sets the program `o` opens links with (`HAMH_OPEN_COMMAND`); `None` or an empty string means the platform's opener.
    pub fn set_open_command(&mut self, program: Option<String>) {
        self.open_command = program;
    }

    /// Sets how the link's expiry is written (`06:12 MDT`). The default is UTC; the process passes `crate::link::local_clock`.
    pub fn set_clock(&mut self, clock: ClockText) {
        self.time_text = clock;
        *self.clock_memo.borrow_mut() = None;
        *self.saved_clock_memo.borrow_mut() = None;
    }

    /// The time of the last saved copy as the reader's clock, asking the clock once per distinct time.
    pub(crate) fn saved_clock_text(&self, epoch: i64) -> String {
        if let Some((at, text)) = &*self.saved_clock_memo.borrow()
            && *at == epoch
        {
            return text.clone();
        }
        let text = (self.time_text)(epoch);
        *self.saved_clock_memo.borrow_mut() = Some((epoch, text.clone()));
        text
    }

    /// `epoch` as the reader's clock, asking it once per distinct time.
    pub(crate) fn clock_text(&self, epoch: i64) -> String {
        if let Some((at, text)) = &*self.clock_memo.borrow()
            && *at == epoch
        {
            return text.clone();
        }
        let text = (self.time_text)(epoch);
        *self.clock_memo.borrow_mut() = Some((epoch, text.clone()));
        text
    }

    /// Tells the app the wall-clock time (Unix seconds): the card counts the minutes left from it. The app does no I/O, so the event
    /// loop calls this before each draw.
    pub fn set_now(&mut self, unix_secs: i64) {
        self.now = Some(unix_secs);
    }

    /// The model id on the composer's screen.
    pub fn chosen_model(&self) -> Option<&str> {
        self.direct
            .models
            .models()
            .get(self.composer.direct.index)
            .map(|m| m.id.as_str())
    }

    /// What the composer draws: the model rows, the chosen one, and the texts around them.
    pub(crate) fn direct_view(&self) -> Option<DirectView> {
        let d = &self.direct;
        let p = &self.composer.direct;
        let effective = choose_default(
            d,
            None,
            &d.stage_models,
            self.form_engine(),
            self.form_agrees(),
        )
        .ok()
        .map(|(r, _)| r);
        let list_engine = self
            .picked_backend_list()
            .zip(harness_protocol::common::Engine::new(self.composer.engine.id).ok());
        let rows = d
            .models
            .models()
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let mut tag = if !m.selectable() {
                    "pending: no passing smoke record, not selectable".to_string()
                } else {
                    match &effective {
                        Some(r) if r.model.id == m.id => match r.source {
                            ModelSource::Config => "your default".to_string(),
                            ModelSource::Env => "default (HAMH_MODEL)".to_string(),
                            ModelSource::Stage => "stage default".to_string(),
                            ModelSource::Review => r.source.label().to_string(),
                            _ => "default".to_string(),
                        },
                        _ => String::new(),
                    }
                };
                if m.requires_provider_sharing {
                    if !tag.is_empty() {
                        tag.push_str("; ");
                    }
                    tag.push_str("needs AWS data review");
                }
                // Issue 1271: a model the picked backend's list lacks or refuses in that account is marked.
                if let Some(mark) = list_engine
                    .and_then(|(list, engine)| super::backend_models::mark(list, engine, &m.id))
                {
                    if !tag.is_empty() {
                        tag.push_str("; ");
                    }
                    tag.push_str(&mark);
                }
                DirectRow {
                    alias: m.alias.clone().unwrap_or_default(),
                    id: m.id.clone(),
                    name: m.name.clone(),
                    window: m.context_tokens,
                    selectable: m.selectable(),
                    chosen: i == p.index,
                    tag,
                }
            })
            .collect::<Vec<_>>();
        let chosen = rows.iter().find(|r| r.chosen)?;
        Some(DirectView {
            title: format!(
                "{} ({})",
                chosen.name,
                match p.source {
                    PickSource::Default(s) => s.label(),
                    PickSource::Here => "chosen here",
                }
            ),
            rows,
            // A chosen model that needs AWS data review says what Submit does.
            note: p.note.clone().or_else(|| self.form_review_hint()).or_else(|| {
                d.models
                    .models()
                    .get(p.index)
                    .filter(|m| m.requires_provider_sharing && !self.form_agrees())
                    .map(|m| {
                        format!(
                            "{} needs AWS data review: with run.provider_sharing off, Submit asks before ham switches the AWS account of the stage to aws_review.",
                            m.name
                        )
                    })
            }),
            saved: p.saved.clone(),
        })
    }

    /// The engine of the form's Engine box, as the wire names it.
    fn form_engine(&self) -> harness_protocol::common::Engine {
        harness_protocol::common::Engine::new(self.composer.engine.id)
            .unwrap_or(harness_protocol::common::Engine::DEFAULT)
    }

    /// What the Options box says of AWS data review for this run (`--provider-sharing on|off`); `None` when it says nothing yet.
    fn form_flag_agrees(&self) -> Option<bool> {
        let words = option_words(&self.composer.options.text()).ok()?;
        let at = words.iter().position(|w| w == "--provider-sharing")?;
        match words.get(at + 1)?.as_str() {
            "on" => Some(true),
            "off" => Some(false),
            _ => None,
        }
    }

    /// Issue 1490: whether the run of the form agrees to AWS data review: the Options box, else `run.provider_sharing` of the file.
    fn form_agrees(&self) -> bool {
        self.form_flag_agrees().unwrap_or(self.direct.agrees)
    }

    /// Issue 1490: the line about the setting beside a default model of the form ([`ham_core::models::review_hint`]): only while the default path chose
    /// the model and this run left the agreement to the file, which does not give it.
    fn form_review_hint(&self) -> Option<String> {
        let d = &self.direct;
        let p = &self.composer.direct;
        if self.form_agrees()
            || self.form_flag_agrees().is_some()
            || p.fallback
            || !matches!(p.source, PickSource::Default(_))
            || !ham_core::models::wants_stage_default(None, &d.settings.prefs)
        {
            return None;
        }
        ham_core::models::review_hint(
            self.form_engine(),
            d.models.models().get(p.index)?,
            &d.stage_models,
            &d.allowed_models,
        )
    }

    /// The agreement to AWS data review of the file and its approved models (issue 1490). A form that shows a default model moves to the one they give.
    pub fn set_review_choice(&mut self, agrees: bool, allowed_models: Vec<String>) {
        self.direct.agrees = agrees;
        self.direct.allowed_models = allowed_models;
        self.repick_default_model();
    }

    /// `run.model_region` of the file (issue 1502).
    pub fn set_model_region(&mut self, region: Option<String>) {
        self.direct.model_region = region;
    }

    /// The Region the form names for its model: picked here, else the file's; `None` is the model's first.
    fn form_region(&self) -> Option<&str> {
        let c = &self.composer;
        c.region
            .as_ref()
            .or(self.direct.model_region.as_ref())
            .map(String::as_str)
    }

    /// The Regions of the form's model and the position of the one the run uses, when there is one to choose: the model has more than one, or it lacks
    /// the Region that is named (no position then).
    pub(crate) fn region_choice(&self) -> Option<(Vec<&'static str>, Option<usize>)> {
        let row = self
            .direct
            .models
            .models()
            .get(self.composer.direct.index)?;
        let regions = ham_core::models::row_on(self.form_engine(), row).regions();
        let at = match self.form_region() {
            Some(named) => regions.iter().position(|r| *r == named),
            None => Some(0),
        };
        let choice = regions.len() > 1 || (at.is_none() && !regions.is_empty());
        choice.then_some((regions, at))
    }

    /// A key on the Region box.
    fn region_key(&mut self, code: KeyCode) {
        let forward = match code {
            KeyCode::Right | KeyCode::Down | KeyCode::Char(' ') => true,
            KeyCode::Left | KeyCode::Up => false,
            _ => return,
        };
        if let Some((regions, at)) = self.region_choice() {
            let n = regions.len();
            let step = if forward { 1 } else { n - 1 };
            let next = at.map_or(0, |i| (i + step) % n);
            self.composer.region = Some(regions[next].to_string());
            // The Region is picked for this model, so a default that changes later brings no other one under it.
            self.pick_by_hand(self.composer.direct.index);
        }
        self.leave_hidden_region();
    }

    /// The focus goes from the Region box to the Model box once there is no Region to choose.
    fn leave_hidden_region(&mut self) {
        if self.composer.focus == Field::Region && self.region_choice().is_none() {
            self.composer.focus = Field::Model;
        }
    }

    /// The dashboard's mode.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Whether a run opens in typing mode (the chat view's default) or in browse mode (the default until that view lands, so the
    /// dashboard's hotkeys work as they always did).
    pub fn set_run_opens_typing(&mut self, typing: bool) {
        self.opens_typing = typing;
    }

    /// Sets the first look at a line sent from the message box (see [`Submit`]).
    pub fn set_command_sink(&mut self, sink: CommandSink) {
        self.sink = sink;
    }

    /// Puts a line where the current screen shows one (the notice row of the dashboard, the status row of Runs, the message line of New
    /// run).
    pub fn say(&mut self, text: &str) {
        match self.screen {
            Screen::Runs => self.runs_notice = Some(text.to_string()),
            Screen::Composer => self.composer.notice = Some(text.to_string()),
            Screen::Reply => {
                if let Some(r) = self.reply.as_mut() {
                    r.error = Some(text.to_string());
                }
            }
            Screen::Dashboard | Screen::Artifacts | Screen::Models => {
                self.notice = Some(text.to_string());
            }
            Screen::Settings => self.settings.say(text),
        }
    }

    /// What [`App::say`] said last on this screen, as long as nothing took its place.
    fn said(&self) -> Option<&str> {
        match self.screen {
            Screen::Runs => self.runs_notice.as_deref(),
            Screen::Composer => self.composer.notice.as_deref(),
            Screen::Reply => self.reply.as_ref()?.error.as_deref(),
            Screen::Dashboard | Screen::Artifacts | Screen::Models => self.notice.as_deref(),
            Screen::Settings => self.settings.said(),
        }
    }

    /// The focused run's message box.
    pub(crate) fn chat_box(&self) -> Option<&ChatBox> {
        self.drafts.get(self.focused_run()?)
    }

    fn chat_mut(&mut self) -> Option<&mut ChatBox> {
        let id = self.run.as_ref()?.run_id().to_string();
        Some(
            self.drafts
                .entry(id)
                .or_insert_with(|| ChatBox::new(Kind::Multi)),
        )
    }

    /// The text in the focused run's message box (empty when the run has none yet); `None` with no run in focus.
    pub fn chat_text(&self) -> Option<String> {
        let id = self.focused_run()?;
        Some(self.drafts.get(id).map(ChatBox::text).unwrap_or_default())
    }

    pub fn screen(&self) -> Screen {
        self.screen
    }

    pub fn focused_run(&self) -> Option<&str> {
        self.run.as_ref().map(RunState::run_id)
    }

    pub fn view(&self) -> Option<RunView> {
        self.cached
            .clone()
            .or_else(|| self.run.as_ref().map(RunState::view))
    }

    /// Issue 1151: the reason the summary of the run `run_id` stores (`statusReason`). No event carries it: it comes with the run's detail.
    fn detail_reason(&self, run_id: &str) -> Option<String> {
        self.detail
            .as_ref()
            .filter(|d| d.summary.run_id == run_id)
            .and_then(|d| d.summary.status_reason.clone())
    }

    /// Issue 1470: the count of files `ham` uploaded for the run `run_id`, as its summary stores it (`uploads`), for the goal-loop card.
    fn detail_uploads(&self, run_id: &str) -> Option<u32> {
        self.detail
            .as_ref()
            .filter(|d| d.summary.run_id == run_id)
            .and_then(|d| d.summary.uploads)
    }

    fn scroll_chat(&mut self, action: ScrollAction) -> Vec<Effect> {
        self.chat.get_mut().scroll(action);
        self.hist_scrolled()
    }

    /// The conversation again from the events read so far and the prompt: the progress feed of the chat model. Its own `status` and
    /// `delivery` blocks are left out, because the run screen draws those as cards that carry the keys and the link line.
    fn rebuild_chat(&mut self) {
        let Some(state) = &self.run else {
            return;
        };
        let prompt = self.detail.as_ref().and_then(|d| d.objective.as_deref());
        let inputs = ChatInputs {
            prompt,
            ..ChatInputs::default()
        };
        let mut model = ChatModel::from_progress_feed(state, &inputs);
        model
            .blocks
            .retain(|b| b.id != "status" && b.id != "delivery");
        // The stored conversation, when the store has the run, in place of the progress feed.
        let model = self.hist_model(model);
        // What the person wrote in this run (its prompt and the messages sent to Cline) is in the history, oldest first.
        self.history.set_run_messages(
            model
                .blocks
                .iter()
                .filter(|b| b.kind == BlockKind::Message && b.effective_role() == Role::You)
                .map(|b| b.body.clone())
                .collect(),
        );
        let chat = self.chat.get_mut();
        chat.set_model(model);
        // The matches are searched again in the new conversation; the view stays where it is.
        let search = &mut self.search;
        chat.with_state(|state, model| search.model_changed(state, model));
    }

    /// Recomputes the cached view, the rows and the list after new events.
    fn refresh(&mut self) {
        let Some(state) = &self.run else {
            return;
        };
        let v = state.view();
        // Issue 1283: the throttled retries of the current session, once per change of the events rather than on every draw.
        let events: Vec<_> = state.accepted().cloned().collect();
        self.session_throttled = ham_core::limits::throttle_of(&events);
        let reason = self.detail_reason(&v.run_id);
        let uploads = self.detail_uploads(&v.run_id);
        let mut v = v
            .with_status_reason(reason.as_deref())
            .with_uploads(uploads);
        // Issue 1527: the zip on the card is the one with the report once it is here.
        if let DownloadState::Done(p) | DownloadState::Refresh(p) = &self.download {
            v = crate::pull::view_of_pulled(&v, p);
        }
        self.agent_rows = rows(&v);
        self.list = Vec::with_capacity(self.agent_rows.len() + 2);
        let mut i = 0;
        for (g, n) in group_counts(&self.agent_rows) {
            self.list.push(ListLine::Group(g, n));
            for k in i..i + n {
                self.list.push(ListLine::Agent(k));
            }
            i += n;
        }
        self.cached = Some(v);
        self.caps_refresh();
        self.send_context_changed();
        self.rebuild_chat();
    }

    /// The first effects of a session on the Runs screen.
    pub fn start(&mut self) -> Vec<Effect> {
        vec![Effect::LoadRuns]
    }

    fn poll_effect(&mut self) -> Vec<Effect> {
        match &self.run {
            Some(state) if !self.polling => {
                self.polling = true;
                let cursors = self.plan.cursors(state, self.clock);
                vec![Effect::Poll {
                    run_id: state.run_id().to_string(),
                    cursors,
                }]
            }
            _ => vec![],
        }
    }

    /// Opens the dashboard on `run_id`, rehydrated from the API.
    pub fn open_run(&mut self, run_id: &str) -> Vec<Effect> {
        self.screen = Screen::Dashboard;
        self.mode = if self.opens_typing {
            Mode::Typing
        } else {
            Mode::Browse
        };
        let changed = self.focused_run() != Some(run_id);
        if std::mem::take(&mut self.tests_failed) > 2 {
            self.tests = None;
        }
        let mut answer_rows = vec![];
        if changed {
            self.keep_answer();
            self.run = Some(RunState::new(run_id));
            // No read of this run has succeeded yet.
            self.read_at = None;
            self.read_clock = None;
            self.download = DownloadState::None;
            self.tests = None;
            self.flow = None;
            self.check = None;
            self.clone = CloneState::None;
            self.link_expires = None;
            self.detail = None;
            self.dashboard_error = None;
            self.polling = false;
            self.plan = PollPlan::new(TICK);
            self.next_poll_at = self.clock;
            self.cached = None;
            self.agent_rows.clear();
            self.list.clear();
            self.agent_table = RefCell::new(super::agent_table::AgentTable::new());
            self.chat = RefCell::new(ChatView::new());
            self.search = ChatSearchUi::new();
            self.notice = None;
            self.artifacts = ArtifactList::NotLoaded;
            self.artifact_download = None;
            self.reply = None;
            self.model_cursor = 0;
            self.confirm_finish = false;
            let held = self.kept_answers.remove(run_id).unwrap_or_default();
            self.notice = held.notice;
            answer_rows = held.rows;
            self.open_id = None;
            self.answer_said = None;
            // A preview and a result belong to the run that was on screen; so do the chip and the popup.
            self.armed = None;
            self.panel = None;
            self.chip = None;
            self.chip_dismissed.clear();
            self.popup_closed = None;
            self.popup_sel = 0;
            self.closed_banner = None;
            self.link = Link::new();
            self.run_started = None;
            self.run_ended = None;
            self.turn_ids.clear();
            self.turns_asked = None;
            self.refresh();
            // The wait for a full prompt belonged to the run that was on screen; the run now on screen leaves the earlier runs of the
            // history, and the one that was on screen joins them.
            self.earlier_open();
        }
        let mut effects = self.poll_effect();
        if changed {
            // The prompt of the run and its totals come from the detail.
            effects.push(Effect::LoadDetail {
                run_id: run_id.to_string(),
            });
            // Its name: the held list or the seed may have it already; unless a model's name is known one read asks for the row.
            effects.extend(self.name_open(run_id));
            // The newest chunks of the stored conversation and the run's messages.
            effects.extend(self.hist_open(run_id));
            effects.extend(self.send_open(run_id));
            self.send.answers = answer_rows;
        }
        effects
    }

    /// The 1 s timer: the focused run is polled when its plan says a poll is due. While events flow that is every tick; a
    /// quiet run backs off to every fifth tick, and reads only the shards that matter (`ham_core::poll`).
    pub fn tick(&mut self) -> Vec<Effect> {
        // On every screen: the look for a newer release when the schedule says one is due. It costs a comparison of two numbers.
        let mut effects = self.look_if_due();
        effects.extend(self.tick_screen());
        effects
    }

    fn tick_screen(&mut self) -> Vec<Effect> {
        self.clock += TICK;
        self.mascot_tick();
        if self.screen == Screen::Runs {
            self.runs_ticks = self.runs_ticks.saturating_add(1);
            let mut effects = Vec::new();
            if self.runs_ticks >= RUNS_REFRESH_TICKS && !self.runs_inflight {
                self.runs_ticks = 0;
                self.runs_inflight = true;
                effects.push(Effect::RefreshRuns(Refresh::Timer));
            }
            effects.extend(self.openbox_tick());
            effects.extend(self.resend_answer());
            return effects;
        }
        self.runs_ticks = 0;
        let mut effects = if matches!(self.screen, Screen::Dashboard | Screen::Artifacts)
            && self.clock >= self.next_poll_at
        {
            self.poll_effect()
        } else {
            vec![]
        };
        self.earlier_tick();
        effects.extend(self.hist_tick());
        effects.extend(self.model_probe());
        effects.extend(self.run_name_tick());
        effects.extend(self.send_tick());
        effects.extend(self.openbox_tick());
        effects.extend(self.resend_answer());
        effects
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        self.key_at(key, None)
    }

    /// A mouse event read at `at`: the pointer turns it into actions against the regions of the last draw, and each action does what
    /// its key does. Text selection and copy are the next step; their actions change nothing here.
    pub fn handle_mouse_at(&mut self, event: MouseEvent, at: Instant) -> Vec<Effect> {
        self.mouse_hint = None;
        // A press of a button takes the sentence of the last click on the update notice away; a move of the mouse does not.
        if matches!(event.kind, crossterm::event::MouseEventKind::Down(_)) {
            self.update_said_ends();
        }
        let actions = {
            let map = self.hits.borrow();
            self.pointer.handle(&map, event, at)
        };
        let mut effects = Vec::new();
        for action in actions {
            effects.extend(self.mouse_action(action));
        }
        effects
    }

    /// When the event loop must wake to repeat the autoscroll of a drag that is held outside the conversation: `Some` while one is,
    /// `None` otherwise (then the loop has no timer for it).
    pub fn autoscroll_due(&self, now: Instant) -> Option<Instant> {
        self.pointer.autoscroll_due(&self.hits.borrow(), now)
    }

    /// The repeat of the autoscroll of a held drag, at `now`: the pointer scrolls the conversation by a step and moves the end of the selection
    /// to the edge cell of the pane, once per `mouse::AUTOSCROLL_EVERY`, through the same actions a mouse report gives. Nothing happens
    /// before the interval has passed, after the button came up, after a key, a resize, or while the pointer is inside the pane.
    pub fn autoscroll_at(&mut self, now: Instant) -> Vec<Effect> {
        let actions = {
            let map = self.hits.borrow();
            self.pointer.tick(&map, now)
        };
        let mut effects = Vec::new();
        for action in actions {
            effects.extend(self.mouse_action(action));
        }
        effects
    }

    fn mouse_action(&mut self, action: MouseAction) -> Vec<Effect> {
        match action {
            MouseAction::Focus(BoxId(n)) => self.focus_box(n),
            MouseAction::Select { list, index, .. } => {
                self.select_row(list, index);
                vec![]
            }
            MouseAction::Open { list, index, .. } => {
                self.select_row(list, index);
                if list == RUNS_LIST {
                    self.open_selected_run()
                } else if list == TAGS_LIST {
                    self.tags_apply();
                    vec![]
                } else {
                    vec![]
                }
            }
            MouseAction::ToggleFold { block } => {
                self.chat.get_mut().toggle_fold(&block);
                vec![]
            }
            // A chip is the key it names: the key table and every guard that goes with it apply.
            MouseAction::Press(code) => self.key_at(KeyEvent::new(code, KeyModifiers::NONE), None),
            MouseAction::Wheel { lines, .. } => self.wheel_lines(lines),
            // Drag to select in the conversation: the text under the pointer is reversed while it is held, and the release copies it.
            MouseAction::SelectionStart { x, y, .. } => {
                self.chat.get_mut().select_start(x, y);
                vec![]
            }
            MouseAction::SelectionExtend { x, y, .. } => {
                self.chat.get_mut().select_extend(x, y);
                vec![]
            }
            MouseAction::SelectionEnd { x, y, .. } => {
                let chat = self.chat.get_mut();
                chat.select_extend(x, y);
                match chat.selection_text() {
                    Some(text) => self.copy_text(&text),
                    None => {
                        self.say("The selected text is no longer on the screen.");
                        vec![]
                    }
                }
            }
            MouseAction::Autoscroll { lines, .. } => self.wheel_lines(lines),
            MouseAction::ClearSelection => {
                self.chat.get_mut().clear_selection();
                vec![]
            }
            // The update notice was clicked.
            MouseAction::Update => self.update_click(),
            _ => vec![],
        }
    }

    /// A press on a text box: the composer's box gets the focus; on the run screen the message box starts typing, as `i` does.
    fn focus_box(&mut self, n: u16) -> Vec<Effect> {
        match self.screen {
            Screen::Composer => {
                // While the helper is asked or its suggestion shows, keys alone answer: a press starts nothing, moves no focus and
                // changes no pick.
                if self.composer.help.is_some() {
                    return vec![];
                }
                let field = match n {
                    BOX_PROMPT => Field::Prompt,
                    BOX_TARGET => Field::Target,
                    BOX_REPO => Field::Repo,
                    BOX_BASE => Field::Base,
                    BOX_OPTIONS => Field::Options,
                    BOX_MODEL => Field::Model,
                    BOX_BACKEND => Field::Backend,
                    BOX_REGION => Field::Region,
                    // The Submit line is a button: it starts the run (a missing prompt is said on the form) and moves no focus. A second
                    // press before the form is drawn again (a double click) starts nothing more.
                    BOX_SUBMIT if self.composer.submitting => return vec![],
                    BOX_SUBMIT => return self.submit(),
                    _ => return vec![],
                };
                // Issue 520: in the prompt view the focus is the Prompt or Submit; a press that moves it to another field (the summary line
                // names the Target) shows the form.
                if field != Field::Prompt {
                    self.composer.view = ComposerView::Form;
                }
                self.composer.focus = field;
                self.leave_hidden_region();
            }
            // The search bar owns every key while it is open.
            Screen::Dashboard if self.mode == Mode::Browse && !self.search.is_active() => {
                self.mode = Mode::Typing;
            }
            _ => {}
        }
        vec![]
    }

    /// A press on a row of a list. The Runs list selects the run shown at `index`; the composer's list picks that model, and picks
    /// nothing while the composer holds an ask of the helper: the held start keeps the model it was checked with.
    fn select_row(&mut self, list: ListId, index: usize) {
        if list == TAGS_LIST && self.tags.open {
            self.tags_select(index);
        } else if list == RUNS_LIST && self.screen == Screen::Runs {
            if let Some(&i) = self.runs_visible().get(index) {
                self.selected = i;
            }
        } else if list == MODEL_LIST
            && self.screen == Screen::Composer
            && self.composer.help.is_none()
        {
            let selectable = self
                .direct
                .models
                .models()
                .get(index)
                .is_some_and(|m| m.selectable());
            if selectable {
                // Issue 518: a click on a row is a pick by hand, the row already picked too: the pick is the user's (a later repick of the
                // defaults leaves it), and a typed latest no longer holds Submit.
                self.drop_typed_latest();
                self.pick_by_hand(index);
                self.composer.direct.saved = None;
                self.composer.direct.fallback = false;
                self.composer.region = None;
                self.composer.focus = Field::Model;
            }
        }
    }

    /// The wheel: `lines` toward newer text (positive) or older. A list moves its selection one row a notch; the conversation scrolls.
    fn wheel_lines(&mut self, lines: i32) -> Vec<Effect> {
        if self.tags.open {
            self.tags_wheel(lines);
            return vec![];
        }
        match self.screen {
            // A notch carries its lines (the step of the wheel, faster for a quick run of notches): a list of hundreds of runs would take
            // a day to cross at one run a notch.
            Screen::Runs => self.runs_move(isize::try_from(lines).unwrap_or(0)),
            Screen::Artifacts => {
                self.artifacts_key(KeyEvent::new(
                    if lines > 0 {
                        KeyCode::Down
                    } else {
                        KeyCode::Up
                    },
                    KeyModifiers::NONE,
                ));
            }
            Screen::Dashboard => self.chat.get_mut().scroll_lines(lines),
            Screen::Settings => self
                .settings
                .step(isize::try_from(lines.signum()).unwrap_or(0)),
            Screen::Composer | Screen::Models | Screen::Reply => {}
        }
        vec![]
    }

    /// The pointer lost its place: the window lost focus.
    pub fn focus_lost(&mut self) {
        self.pointer.reset();
        self.set_focus(false);
    }

    /// The mouse of this session: whether the terminal reports it, and `hint`, the one line on selecting text with the terminal itself, shown on the
    /// first screen until the first key or click (a session with the mouse off has none).
    pub fn set_mouse(&mut self, state: MouseState, hint: Option<String>) {
        self.mouse = state;
        self.mouse_hint = hint.filter(|_| state.on);
    }

    /// The directory `C` clones into, as `ham clone <run>` does: the working directory `ham` was started in.
    /// Tells the app who holds a run (the plane's run map) and which backend the composer starts on.
    pub fn set_backends(&mut self, owner: OwnerLookup, pick: Option<String>) {
        self.backend_owner = Some(owner);
        self.start_backend = pick.clone();
        self.backend_pick = pick;
    }

    /// Tells the app which backends the client holds and whether each is declared safe for customer content.
    pub fn set_declared(&mut self, declared: Vec<(String, bool)>) {
        self.declared = declared;
    }

    /// The backend of a run, for the BACKEND column.
    pub(crate) fn backend_of(&self, run_id: &str) -> Option<String> {
        self.backend_owner.as_ref().and_then(|o| (o.0)(run_id))
    }

    /// The backends the composer offers, with whether each is declared safe for customer content: empty for a client with one backend.
    pub(crate) fn backend_choices(&self) -> Vec<(String, bool)> {
        self.backend_view
            .as_ref()
            .filter(|v| v.shows_backend_column())
            .map(|v| {
                v.backends
                    .iter()
                    .map(|b| (b.alias.clone(), b.customer_content))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The backend the composer starts on, if it is one of the choices.
    pub(crate) fn backend_picked(&self) -> Option<String> {
        let pick = self.backend_pick.as_ref()?;
        self.backend_choices()
            .iter()
            .any(|(a, _)| a == pick)
            .then(|| pick.clone())
    }

    /// One plain line for each backend that did not answer last.
    pub(crate) fn backend_banners(&self) -> Vec<String> {
        self.backend_view
            .as_ref()
            .map(ham_core::backends::BackendView::banners)
            .unwrap_or_default()
    }

    /// Moves the composer's backend pick one place; it goes round.
    fn pick_backend(&mut self, forward: bool) {
        let choices = self.backend_choices();
        if choices.is_empty() {
            return;
        }
        let at = self
            .backend_picked()
            .and_then(|p| choices.iter().position(|(a, _)| *a == p));
        let n = choices.len();
        let next = match (at, forward) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        };
        self.backend_pick = Some(choices[next].0.clone());
        self.composer.error = None;
        self.drop_typed_latest();
    }

    /// Issue 518: a model was picked by hand (a key, Enter or a click on the Model list, the row on screen too), or the Engine or Backend box
    /// was moved by hand, after a typed `--model latest`: the form follows the person from then on. The line's refusal and its wait for the
    /// stage's defaults, worked out for the form the line was typed into, go (an answer still out is dropped), so Submit starts at once. The
    /// lines they put on the form go with them (a click is no key, and only a key clears the notice): the wait's notice, the refusal's
    /// notice and Submit's error that asks for a pick, each only while the form still shows it.
    fn drop_typed_latest(&mut self) {
        let c = &mut self.composer;
        if let Some(wait) = self.latest_wait.take() {
            let reading = format!("--model {}: {LATEST_READING}", wait.typed);
            c.notice = c.notice.take().filter(|n| *n != reading);
        }
        if let Some(why) = self.latest_refused.take() {
            let ask = format!("{why}; pick a model on the Model field");
            c.notice = c.notice.take().filter(|n| *n != why);
            c.error = c.error.take().filter(|e| *e != ask);
        }
    }

    /// Issue 1271: the form's models follow the backend its Backend box picks. A list already held is applied at once; a backend with none, or
    /// whose read failed, is read (once: a read that is out is not asked again). `again` (`r` on the Backend box) reads the held one again.
    /// A client with one backend asks nothing.
    fn backend_models_for_pick(&mut self, again: bool) -> Vec<Effect> {
        use super::backend_models::BackendList;
        let Some(alias) = self.backend_picked() else {
            return vec![];
        };
        let read = match self.backend_lists.get(&alias) {
            None | Some(BackendList::Failed(_)) => true,
            Some(BackendList::Reading) => false,
            Some(BackendList::Read(_)) => again,
        };
        if read {
            self.backend_lists
                .insert(alias.clone(), BackendList::Reading);
        }
        self.apply_backend_list();
        if read {
            vec![Effect::ReadStageModels { backend: alias }]
        } else {
            vec![]
        }
    }

    /// Lays the held list of the picked backend on the form, as the one read at start is laid: its default model and engine where nothing the
    /// user set chooses them (`cli::stage_choices_for_tui`'s rules), a model picked by hand staying. While the picked backend's list is not
    /// held, the start backend keeps the defaults the start-up read laid (its read out or failed), another backend keeps the defaults the
    /// form shows while its read is out, and another backend whose read failed gets the compiled-in list and its defaults.
    fn apply_backend_list(&mut self) {
        use super::backend_models::BackendList;
        let picked = self.backend_picked();
        let state = picked.as_ref().and_then(|a| self.backend_lists.get(a));
        let held = match state {
            Some(BackendList::Read(list)) => Some(list.clone()),
            _ => None,
        };
        if held.is_none() {
            if picked.is_some() && picked == self.start_backend {
                self.lay_stage_engine(self.started_stage_engine.clone());
                self.lay_stage_models(self.direct.started_stage_models.clone());
                return;
            }
            if matches!(state, Some(BackendList::Reading)) {
                return;
            }
        }
        let model = ham_core::models::wants_stage_default(None, &self.direct.settings.prefs);
        let engine = ham_core::engines::wants_stage_engine(None, self.file_engine.as_deref());
        let (models, stage_engine) = match &held {
            Some(list) => (
                if model {
                    ham_core::models::StageModels::of_list(list)
                } else {
                    Default::default()
                },
                list.default_engine
                    .filter(|_| engine)
                    .map(|e| e.as_str().to_string()),
            ),
            None => Default::default(),
        };
        self.lay_stage_engine(stage_engine);
        self.lay_stage_models(models);
    }

    /// The list of the picked backend, when the client holds several and the list was read.
    fn picked_backend_list(&self) -> Option<&ham_core::models::ModelList> {
        let alias = self.backend_picked()?;
        match self.backend_lists.get(&alias) {
            Some(super::backend_models::BackendList::Read(list)) => Some(list),
            _ => None,
        }
    }

    /// The message line of the form after the read of the picked backend's list failed.
    pub(crate) fn backend_list_line(&self) -> Option<String> {
        use super::backend_models::{BackendList, failed_line};
        let alias = self.backend_picked()?;
        match self.backend_lists.get(&alias)? {
            BackendList::Failed(why) => Some(failed_line(&alias, why)),
            BackendList::Reading | BackendList::Read(_) => None,
        }
    }

    /// The words the Backend box adds while the picked backend's list is read: in the box's own row, so the form's layout does not move.
    pub(crate) fn backend_list_reading(&self) -> Option<String> {
        let alias = self.backend_picked()?;
        matches!(
            self.backend_lists.get(&alias),
            Some(super::backend_models::BackendList::Reading)
        )
        .then(|| super::backend_models::reading_line(&alias))
    }

    /// The answer to [`Effect::ReadStageModels`].
    fn stage_models_read(
        &mut self,
        backend: String,
        result: Result<ham_core::models::ModelList, String>,
    ) {
        use super::backend_models::BackendList;
        // Issue 518: a typed `--model latest` that waits for this backend's list (`LatestWait::backend`) takes this answer, after the list is laid.
        let wait = self
            .latest_wait
            .take_if(|w| w.backend.as_deref() == Some(backend.as_str()));
        let answer = wait.as_ref().map(|_| result.clone());
        let list = match result {
            Ok(list) => BackendList::Read(list),
            Err(why) => BackendList::Failed(sanitize_line(&why)),
        };
        self.backend_lists.insert(backend.clone(), list);
        if self.backend_picked().as_deref() == Some(backend.as_str()) {
            self.apply_backend_list();
        }
        if let (Some(wait), Some(answer)) = (wait, answer) {
            self.latest_answer(&wait, answer.as_ref());
        }
    }

    pub fn set_clone_dir(&mut self, dir: Option<std::path::PathBuf>) {
        self.clone_dir = dir;
    }

    /// The terminal notification option (`HAMH_NOTIFY`): a run that starts to wait while the window is not focused is announced with OSC 9.
    pub fn set_notify(&mut self, on: bool) {
        self.notify_on = on;
        self.alerts.set_notify(on);
    }

    /// The bell option (`ui.bell`): whether a question on the run screen, or a run that starts to wait in the Runs list, rings the terminal
    /// bell. The notification does not depend on it.
    pub fn set_bell(&mut self, on: bool) {
        self.bell_on = on;
        self.alerts.set_bell(on);
    }

    /// Prompt help: whether Ctrl-S on the New run form asks the helper model for a clearer wording first. It
    /// takes effect at the next Ctrl-S; an ask that is up stays.
    pub fn set_prompt_help(&mut self, on: bool) {
        self.prompt_help = on;
    }

    /// Search by meaning in the tag explorer: whether the explorer reads the caller's tag synonyms when it
    /// opens and on `r`. Off, it reads none and its find line matches the tag text only; the synonyms it held are dropped at once.
    pub fn set_meaning_search(&mut self, on: bool) {
        self.tags_set_meaning_search(on);
    }

    /// The ham mascot (`ui.mascot`, `HAMH_NO_MASCOT`): whether the title band may be drawn (on a terminal more than 30 rows tall and at least 72
    /// columns wide), whether the empty Runs table shows its picture, and the look. It takes effect at the next draw.
    pub fn set_head(&mut self, head: Head) {
        self.head = head;
    }

    /// The mascot as `ui.mascot` and `HAMH_NO_MASCOT` ask for it, with `env_look` the look the environment asks for.
    pub fn set_mascot(
        &mut self,
        mode: ham_core::config::MascotMode,
        env_look: super::mascot::Look,
    ) {
        self.env_look = env_look;
        self.head = Head::for_mode(mode, env_look);
    }

    /// The most bytes one copy to the clipboard carries (`ui.copy_limit_kib`).
    pub fn copy_limit(&self) -> usize {
        self.copy_limit
    }

    /// Issue 1350: the threshold of `run.watch_no_progress_after_minutes`, in seconds, that a typed `ham watch --session` line takes when it
    /// gives no `--no-progress-after` (the shell reads the same key before it parses).
    pub fn set_watch_no_progress_after_s(&mut self, s: Option<u32>) {
        self.watch_no_progress_after_s = s;
    }

    /// The copy limit in bytes (`ui.copy_limit_kib`); it applies to the next copy.
    pub fn set_copy_limit(&mut self, bytes: usize) {
        self.copy_limit = bytes;
    }

    /// Whether the smoke under the mascot's feet moves (`ui.mascot_motion`).
    pub fn mascot_motion(&self) -> bool {
        self.mascot_motion
    }

    /// The smoke switch (`ui.mascot_motion`). It takes effect at the next draw, and the smoke starts again from the still picture.
    pub fn set_mascot_motion(&mut self, on: bool) {
        self.mascot_motion = on;
        self.mascot_ticks = 0;
    }

    /// How the New run screen opens. It applies at the next opening of the screen.
    pub fn set_new_run_layout(&mut self, layout: ham_core::config::NewRunLayout) {
        self.new_run_layout = layout;
    }

    /// The opening layout of the New run screen in force.
    pub fn new_run_layout(&self) -> ham_core::config::NewRunLayout {
        self.new_run_layout
    }

    /// The New run screen's state: its fields, its focus and its view.
    pub fn composer(&self) -> &Composer {
        &self.composer
    }

    /// The backend the New run screen's start goes to, when the client holds two or more and one is picked.
    pub fn composer_backend(&self) -> Option<String> {
        self.backend_picked()
    }

    /// Opens the New run screen filled from a start line, as a start line typed in the chat box does (`RouteOutcome::StartForm`).
    pub fn open_start_form(&mut self, args: &DirectArgs) -> Vec<Effect> {
        self.open_composer_with(args)
    }

    /// The frame of the mascot that the screens draw, in the title band and in the empty Runs table: 0, the still picture, unless the smoke
    /// moves; then the number of ticks counted since the mascot appeared, one frame for each [`MASCOT_TICKS_PER_FRAME`] ticks, going round the
    /// frames ([`super::mascot::FRAMES`]).
    pub fn mascot_frame(&self) -> usize {
        if !self.mascot_motion {
            return 0;
        }
        usize::try_from(self.mascot_ticks / MASCOT_TICKS_PER_FRAME).unwrap_or(0)
            % super::mascot::FRAMES
    }

    /// One tick of the timer for the smoke. With the title band on (`Head.band`: `ui.mascot` is not `off`) every tick counts, on every screen,
    /// so the smoke of the band and the smoke of the picture move in step; the terminal's size is not known here, and a terminal too small for
    /// the band or the picture draws no smoke, which costs nothing. Without the band a tick counts while the mascot's picture is in the empty
    /// table of the Runs screen and moves, else the count goes back to 0. The picture is there when the service has answered with no runs and
    /// no error, the older runs are neither being loaded nor failed to load, the Runs screen is up, and `ui.mascot` has not hidden it. This adds no timer and no redraw: the loop redraws on every tick
    /// already.
    fn mascot_tick(&mut self) {
        let picture = self.screen == Screen::Runs
            && self.head.empty_table
            && self.runs_answered
            && self.runs.is_empty()
            && self.runs_error.is_none()
            && !self.runs_older_loading()
            && !self.runs_older_failed();
        let showing = self.mascot_motion && (self.head.band || picture);
        self.mascot_ticks = if showing {
            self.mascot_ticks.wrapping_add(1)
        } else {
            0
        };
    }

    /// What the app was told about the mascot.
    pub fn head(&self) -> Head {
        self.head
    }

    /// The terminal reported focus (`FocusGained`, `FocusLost`).
    pub fn set_focus(&mut self, focused: bool) {
        self.focused = focused;
        self.alerts.set_focus(focused);
    }

    /// The terminal reported that the window has focus again (`FocusGained`), or the process was continued after a stop. A window that was
    /// covered or switched away from can have lost cells that `ham` still believes are on the screen, and ratatui writes only the cells
    /// that changed, so the screen is repainted whole at the next draw. Losing focus repaints nothing.
    pub fn focus_gained(&mut self) {
        self.set_focus(true);
        self.request_repaint();
    }

    /// Asks the event loop for a full repaint at the next draw: the screen is cleared and every cell is written again.
    pub fn request_repaint(&mut self) {
        self.repaint = true;
    }

    /// Whether a full repaint was asked for since the last call; asking again is needed for the next one.
    pub fn take_repaint(&mut self) -> bool {
        std::mem::take(&mut self.repaint)
    }

    /// The terminal is tmux: the notification is wrapped to pass through.
    pub fn set_tmux(&mut self, on: bool) {
        self.tmux = on;
        self.alerts.set_tmux(on);
    }

    /// The app's clock in milliseconds: it moves one second at each tick.
    pub(crate) fn now_ms(&self) -> u64 {
        u64::try_from(self.clock.as_millis()).unwrap_or(u64::MAX)
    }

    /// Seconds of the run so far, or all of it once it ended: from the first event to `run.completed` (or now).
    pub(crate) fn elapsed(&self) -> Option<u64> {
        let started = self.run_started.or_else(|| {
            self.detail
                .as_ref()
                .and_then(|d| parse_utc_unix(&d.summary.created_at))
        });
        elapsed_s(started, self.run_ended, self.now?)
    }

    /// Seconds since the last good read of the run on screen.
    pub(crate) fn updated_ago(&self) -> Option<u64> {
        self.link.age_s(self.now_ms())
    }

    /// The overlay's words while polling fails past the grace.
    pub(crate) fn link_overlay(&self) -> Option<String> {
        self.link.overlay(self.now_ms())
    }

    /// The `turn.ended` events read: the totals of the header are as of this turn.
    pub(crate) fn turns(&self) -> usize {
        self.turn_ids.len()
    }

    /// The alerts for runs that began to wait: one bell for the batch, and the notification for each when the option is on and the window
    /// is not focused. The first call only remembers which runs wait. A run counts as waiting for one question, so it rings again when it asks
    /// a new one (a new request id), and a question that rang on the run's own screen rings nothing here: the bell of a batch goes
    /// to the first run that has not rung yet.
    fn alert_effects(&mut self) -> Vec<Effect> {
        // `Alerts` is given `run|request` for each run that waits, so a run that asks again with a new request id is a new wait.
        let waiting: Vec<String> = self
            .runs
            .iter()
            .filter(|r| !r.status.is_terminal())
            .filter_map(|r| {
                r.needs_input
                    .as_ref()
                    .map(|n| format!("{}|{}", r.run_id, n.request_id))
            })
            .collect();
        let refs: Vec<&str> = waiting.iter().map(String::as_str).collect();
        if !self.alerts_seeded {
            self.alerts_seeded = true;
            self.alerts.seed(&refs);
            return vec![];
        }
        let mut effects = Vec::new();
        let alerts = self.alerts.observe(&refs);
        let mut bell_due = alerts.iter().any(|a| a.bell);
        for alert in alerts {
            let (run, request) = alert
                .run_id
                .split_once('|')
                .unwrap_or((alert.run_id.as_str(), ""));
            if !self.rung.list_rings(run, request) {
                continue;
            }
            let run_id = run.to_string();
            if std::mem::take(&mut bell_due) {
                effects.push(Effect::Bell);
            }
            if alert.notify {
                effects.push(Effect::Notify(Alert {
                    run_id,
                    bell: false,
                    ..alert
                }));
            }
        }
        effects
    }

    pub fn handle_mouse(&mut self, event: MouseEvent) -> Vec<Effect> {
        self.handle_mouse_at(event, Instant::now())
    }

    /// The regions of the last draw.
    pub fn hit_map(&self) -> std::cell::Ref<'_, HitMap> {
        self.hits.borrow()
    }

    /// How many cards the draws of the run screen have made into blocks so far ([`ChatView::card_blocks_made`]). A draw of a screen
    /// that did not change makes none; a draw after a card changed makes that card again.
    pub fn card_blocks_made(&self) -> u64 {
        self.chat.borrow().card_blocks_made()
    }

    /// How many rows of the agent table the draws of the run screen have made so far (`AgentTable::rows_made`). A draw makes the rows of
    /// the agents that changed since the draw before it.
    pub fn agent_rows_made(&self) -> u64 {
        self.agent_table.borrow().rows_made()
    }

    /// The terminal changed size: a click before the next draw hits nothing.
    pub fn resized(&mut self) {
        self.hits.get_mut().resized();
    }

    /// The wheel step and acceleration (the `wheel` setting).
    pub fn set_wheel(&mut self, wheel: WheelSettings) {
        self.pointer = Pointer::new(wheel);
    }

    /// [`App::handle_key`] for a key that arrived at `at`: keys that follow each other within the burst gap, or soon after a paste, are
    /// not calm and cannot send, confirm or run a command (see `burst.rs`). The key is handled in this call and judged by the keys
    /// before it only. The keys the terminal sends come through [`App::terminal_key_at`], which holds a key that may be the first
    /// key of a burst.
    pub fn handle_key_at(&mut self, key: KeyEvent, at: Instant) -> Vec<Effect> {
        self.key_at(key, Some(at))
    }

    /// A key the terminal sent, read at `at`: the event loop's entry. The first key of a paste cannot be told from a typed key
    /// at the instant it is read, so a key that is calm by the keys before it is not handled at once: it is held until
    /// [`burst::held_until`]. A key read inside that window settles it as the first key of a burst: it is handled as a key that is not
    /// calm, and then the new key is handled. Else it is handled as a calm key when the window has passed
    /// ([`App::held_key_time_at`]). A key that only moves or types is never held ([`App::only_moves_or_types`]), and a key that is not
    /// calm by the keys before it is handled at once: it is a burst key already.
    pub fn terminal_key_at(&mut self, key: KeyEvent, at: Instant) -> Vec<Effect> {
        // The release of a key is no key press: it follows no held key into a burst.
        if key.kind == KeyEventKind::Release {
            return self.key_at(key, Some(at));
        }
        let flushing = self.flush;
        let mut effects = self.held_key_followed_at(at);
        // The held key armed a preview: this key was read before that preview was drawn, so it is dropped as the queued keys
        // are, unless it can only take the preview away. The question of `f` and the warning about unsent text are no previews:
        // the loop holds the rule for them.
        if self.flush
            && !flushing
            && !self.confirm_finish
            && !self.quit_armed
            && !super::inbox::only_withdraws(&key)
        {
            self.key_before_drawn(&key, at);
            return effects;
        }
        if self.burst.would_be_calm(at) && !self.only_moves_or_types(&key) {
            self.held = Some((key, at));
        } else {
            effects.extend(self.key_at(key, Some(at)));
        }
        effects
    }

    /// The instant at which the held key is handled when nothing follows it: the event loop wakes then.
    pub fn held_key_due(&self) -> Option<Instant> {
        self.held.map(|(_, read)| burst::held_until(read))
    }

    /// The clock reached `now`: a held key whose window has passed is handled as a calm key. Before that instant nothing happens.
    pub fn held_key_time_at(&mut self, now: Instant) -> Vec<Effect> {
        match self.held {
            Some((key, read)) if now >= burst::held_until(read) => {
                self.held = None;
                self.key_in(key, Some(read), false)
            }
            _ => vec![],
        }
    }

    /// A key or a paste event was read at `at`: it settles the held key. Read inside the window it makes the held key the first key
    /// of a burst, which is handled as a key that is not calm; read later, the held key is handled as a calm key first.
    pub fn held_key_followed_at(&mut self, at: Instant) -> Vec<Effect> {
        match self.held.take() {
            Some((key, read)) => self.key_in(key, Some(read), burst::follows_inside(read, at)),
            None => vec![],
        }
    }

    /// The key reader ended while a key was held: the terminal is gone, and what it sent last may be a paste cut short. Nobody
    /// sees what an agreement or a send would do then, so the held key is handled as the first key of a burst: it agrees to
    /// nothing and sends nothing. A key that neither agrees nor sends acts as it does inside a burst.
    pub fn held_key_last(&mut self) -> Vec<Effect> {
        match self.held.take() {
            Some((key, read)) => self.key_in(key, Some(read), true),
            None => vec![],
        }
    }

    /// Whether `key` can only move or type where the keyboard is now: such a key is never held, because no place lets it agree, send
    /// or confirm. Every other key is held, so a new key that agrees or sends is held without being listed here. The plain keys that
    /// move are never read with the calm flag; a plain character, Backspace and Delete are text only while a text box has the keyboard
    /// and no question is up ([`App::typing_text`]).
    pub(super) fn only_moves_or_types(&self, key: &KeyEvent) -> bool {
        let unmodified = key.modifiers.is_empty();
        match key.code {
            KeyCode::Up
            | KeyCode::Down
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown => unmodified,
            KeyCode::Char(_) => {
                key.modifiers.difference(KeyModifiers::SHIFT).is_empty() && self.typing_text()
            }
            KeyCode::Backspace | KeyCode::Delete => unmodified && self.typing_text(),
            _ => false,
        }
    }

    /// A text box has the keyboard and no question is up: a plain character is text there and never a command. A state in which a
    /// letter agrees, sends or confirms must answer false here (the question about AWS data review and an ask of the helper
    /// do), or its letter is not held; a text box that is missing here only shows its letters [`burst::KEY_GAP`] later.
    fn typing_text(&self) -> bool {
        // The tag explorer takes every key of the Runs screen while it is open: its letters are commands, but for its find line.
        if self.tags.open && self.screen == Screen::Runs {
            return self.tags_typing_text();
        }
        // The open-anything box takes every key while it is open: a letter is one of its words.
        if self.find_typing_text() {
            return true;
        }
        match self.screen {
            Screen::Runs => self.runs_editing,
            Screen::Composer => {
                // While the form holds an ask of the helper the keys go to the ask alone and no letter is text: `s` sends
                // the suggestion there, so it is held like every key that could decide.
                self.composer.sharing.is_none()
                    && self.composer.help.is_none()
                    && matches!(
                        self.composer.focus,
                        Field::Prompt | Field::Repo | Field::Base | Field::Options
                    )
            }
            Screen::Dashboard => self.mode == Mode::Typing,
            Screen::Reply => true,
            Screen::Settings => self.settings.typing_text(),
            Screen::Artifacts | Screen::Models => false,
        }
    }

    fn key_at(&mut self, key: KeyEvent, at: Option<Instant>) -> Vec<Effect> {
        self.key_in(key, at, false)
    }

    /// [`App::key_at`] for a key that may have begun a burst (`began`: it was held and another key followed it inside the window).
    /// Such a key is not calm, whatever the keys before it say.
    fn key_in(&mut self, key: KeyEvent, at: Option<Instant>, began: bool) -> Vec<Effect> {
        // Two clicks with a key between them are not a double click.
        self.pointer.note_key();
        if key.kind == KeyEventKind::Release {
            return vec![];
        }
        // Ctrl-L repaints the screen on every screen and in every mode, whatever else the key does there (in the message box of a prepared
        // follow-up it also adds the engine's last message): the person presses it when the terminal shows damage.
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('l') {
            self.request_repaint();
        }
        // The first key takes the hint on selecting text away, and the sentence of the last click on the update notice.
        self.mouse_hint = None;
        self.update_said_ends();
        // A quit warning holds for the next key only, and only while it stands where it was said: another notice can have taken its place.
        self.was_armed = std::mem::take(&mut self.quit_armed) && self.said() == Some(UNSENT_NOTICE);
        self.began_burst = began;
        self.calm = at.is_none_or(|t| self.burst.key(t)) && !began;
        self.key_ms = self.ms_at(at.unwrap_or_else(Instant::now));
        // A preview lives on the run screen only.
        if self.screen != Screen::Dashboard {
            self.armed = None;
        }
        let effects = self.key_to_screen(key);
        // That the key began a burst is a fact of this key alone: a press on [ Submit ] or a paste event that comes later must not
        // find it.
        self.began_burst = false;
        effects
    }

    /// The key goes to Ctrl-C, to the features that take a key before the screens do, or to the screen that has the keyboard.
    fn key_to_screen(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            // While the New run form holds an ask of the helper, Ctrl-C does what Esc does there: the ask is dropped and the
            // form stays as it was, with the typed text. It empties no box behind the ask and asks for no quit. Like Esc there it
            // drops the ask only when it is calm: inside a burst it does nothing and the ask stays, so the keys behind it
            // in a pasted text never reach the form.
            if self.screen == Screen::Composer && self.composer.help.is_some() {
                self.composer.notice = None;
                if self.calm {
                    self.composer.help = None;
                }
                return vec![];
            }
            return self.ctrl_c();
        }
        if let Some(effects) = self.ext_key(&key) {
            return effects;
        }
        match self.screen {
            Screen::Runs => self.runs_key(key),
            Screen::Composer => self.composer_key(key),
            Screen::Dashboard => match self.mode {
                Mode::Browse => self.browse_key(key),
                Mode::Typing => self.typing_key(key),
            },
            Screen::Artifacts => self.artifacts_key(key),
            Screen::Models => self.models_key(key),
            Screen::Reply => self.reply_key(key),
            Screen::Settings => self.settings_key(key),
        }
    }

    /// A paste event the terminal sent at `at` (bracketed paste): the event loop's entry. A held key is settled first, in the order
    /// the terminal sent them ([`App::held_key_followed_at`]); a paste read before a preview that the held key armed was drawn is
    /// kept or refused with a word ([`App::paste_before_drawn`]). With no key held this is [`App::handle_paste_at`].
    pub fn terminal_paste_at(&mut self, text: String, at: Instant) -> Vec<Effect> {
        let flushing = self.flush;
        let mut effects = self.held_key_followed_at(at);
        if self.flush && !flushing {
            self.paste_before_drawn(&text, at);
            return effects;
        }
        effects.extend(self.handle_paste_at(text, at));
        effects
    }

    /// [`App::handle_paste`] for a paste that arrived at `at`: the keys right after it cannot send or confirm.
    pub fn handle_paste_at(&mut self, text: String, at: Instant) -> Vec<Effect> {
        self.burst.paste(at);
        self.handle_paste(text)
    }

    /// Text pasted into the terminal, delivered whole by bracketed paste (`Event::Paste`). It is text, never keys: on a screen with no
    /// text box it does nothing but say so (a paste of `cc` used to cancel the run, `q` to quit, `ff` to finish it), and a pending
    /// `c` or `f` is dropped so a paste cannot stand between two typed keys. In a text box it inserts the cleaned text: line breaks
    /// kept as `\n`, escape sequences and control characters removed, tabs written as four spaces.
    pub fn handle_paste(&mut self, text: String) -> Vec<Effect> {
        let text = clean_paste(&text);
        self.quit_armed = false;
        // A paste takes the sentence of the last click on the update notice away, as a key does.
        self.update_said_ends();
        // A preview that waits for an argument takes the paste into its slot (a URL is pasted more often than typed).
        if self.screen == Screen::Dashboard
            && self.mode == Mode::Typing
            && let Some(armed) = self.armed.as_mut()
            && armed.slot_paste(&text)
        {
            return vec![];
        }
        // The text changes under a preview: it is cancelled.
        self.armed = None;
        if self.tags.open {
            self.tags_paste(&text);
            return vec![];
        }
        match self.screen {
            Screen::Composer => self.composer_paste(&text),
            Screen::Reply => self.reply_paste(&text),
            Screen::Runs if self.runs_editing => {
                // The filter line is one line: breaks become blanks.
                let one_line = text.replace(['\n', '\r'], " ");
                let joined = format!("{}{one_line}", self.runs_filter.text());
                self.runs_set_text(&joined);
            }
            Screen::Runs => {
                self.runs_notice = Some(PASTE_IGNORED.to_string());
            }
            Screen::Dashboard => {
                self.confirm_finish = false;
                if self.mode == Mode::Typing {
                    // A long paste goes in as a `[Pasted n lines]` token and its text is kept aside.
                    let shown = match self.pastes_mut().map(|p| p.offer(&text)) {
                        Some(Pasted::Placeholder(token)) => token,
                        Some(Pasted::Inline(t)) => t,
                        None => text.clone(),
                    };
                    if let Some(b) = self.chat_mut() {
                        b.insert_str(&shown);
                        // Text that was pasted never runs as a command without its preview. A paste is an edit: it ends the walk
                        // through the history and the wait for a full prompt, as typing does.
                        if !text.is_empty() {
                            self.taint();
                            self.history.cancel();
                        }
                    }
                } else {
                    self.notice = Some(PASTE_IGNORED_BROWSING.to_string());
                }
            }
            Screen::Artifacts | Screen::Models => {
                self.confirm_finish = false;
            }
            Screen::Settings => {
                if !self.settings.paste(&text) {
                    self.settings.say(PASTE_IGNORED);
                }
            }
        }
        vec![]
    }

    fn composer_paste(&mut self, text: &str) {
        // The start is held as it was typed while the helper is asked: a paste changes nothing.
        if self.composer.help.is_some() {
            return;
        }
        let before = self.form_agrees();
        let c = &mut self.composer;
        c.notice = None;
        match c.focus {
            Field::Prompt => c.prompt.insert_str(text),
            // The one-line boxes take no line breaks and the repository and base ref no white space, so those are dropped.
            Field::Repo => c.repo.insert_str(text),
            Field::Base => c.base.insert_str(text),
            Field::Options => c.options.insert_str(text),
            Field::Target | Field::Backend | Field::Model | Field::Region | Field::Submit => {
                c.notice = Some(
                    "paste ignored: this field takes keys; paste into the Prompt, Repository or Base ref box"
                        .to_string(),
                );
            }
        }
        self.follow_agreement(before);
    }

    fn reply_paste(&mut self, text: &str) {
        if let Some(r) = self.reply.as_mut()
            && !r.sending
            && r.closed.is_none()
        {
            r.text.push_str(text);
            r.error = None;
        }
    }

    /// Ctrl-C: with text in the focused box it clears the box and stays; otherwise it is a request to quit.
    fn ctrl_c(&mut self) -> Vec<Effect> {
        let before = self.form_agrees();
        let cleared = self.clear_focused_box();
        self.follow_agreement(before);
        if cleared {
            return vec![];
        }
        self.quit_request()
    }

    /// Empties the text box that has the keyboard, when it holds text; true when it did.
    fn clear_focused_box(&mut self) -> bool {
        match self.screen {
            Screen::Composer => {
                let c = &mut self.composer;
                let b = match c.focus {
                    Field::Prompt => &mut c.prompt,
                    Field::Repo => &mut c.repo,
                    Field::Base => &mut c.base,
                    Field::Options => &mut c.options,
                    Field::Target
                    | Field::Backend
                    | Field::Model
                    | Field::Region
                    | Field::Submit => return false,
                };
                if b.is_empty() {
                    return false;
                }
                b.clear();
                true
            }
            Screen::Reply => match self.reply.as_mut() {
                Some(r) if !r.text.is_empty() && !r.sending && r.closed.is_none() => {
                    r.text.clear();
                    r.error = None;
                    true
                }
                _ => false,
            },
            Screen::Settings => self.settings.clear_box(),
            Screen::Dashboard if self.mode == Mode::Typing => {
                let cleared = match self.chat_mut() {
                    Some(b) if !b.is_empty() => {
                        b.clear();
                        true
                    }
                    _ => false,
                };
                if cleared {
                    self.closed_banner = None;
                }
                if cleared {
                    self.armed = None;
                    self.untaint();
                }
                cleared
            }
            _ => false,
        }
    }

    /// Text typed and not sent anywhere: the composer's boxes (the repository only when it differs from the prefilled one) and an open
    /// answer.
    fn has_unsent_text(&self) -> bool {
        let c = &self.composer;
        let prefilled = self.default_repo.as_deref().unwrap_or_default();
        let repo = c.repo.text();
        !c.prompt.is_empty()
            || !c.base.is_empty()
            || !c.options.is_empty()
            || (!repo.is_empty() && repo != prefilled)
            || self.drafts.values().any(|b| !b.text().trim().is_empty())
            || !self.follow_ups_out.is_empty()
            // Issue 1519: this app alone holds an answer that the service has not confirmed, also while the first request with it is out.
            || self.send.answers.iter().any(send::AnswerRow::has_no_reply)
            || self.kept_answers.values().any(|h| h.rows.iter().any(send::AnswerRow::has_no_reply))
            || self
                .reply
                .as_ref()
                .is_some_and(|r| {
                    // The text of a closed question can still be sent from the message box (issue 1519).
                    let kept = r.closed.is_none() || !self.answer_is_out(&r.request_id, r.text.trim());
                    !r.text.trim().is_empty() && !r.sending && kept
                })
    }

    /// Quit, unless text is unsent: then the first request only says so, and the next key may quit.
    fn quit_request(&mut self) -> Vec<Effect> {
        if self.has_unsent_text() && !self.was_armed {
            self.quit_armed = true;
            self.say(UNSENT_NOTICE);
            self.asked();
            return vec![];
        }
        vec![Effect::Quit]
    }

    /// One notch of the mouse wheel. A terminal that sends mouse reports no longer turns the wheel into arrow keys, so the app does: on
    /// the Runs and Artifacts lists it moves the selection one row, on the dashboard it scrolls three lines, and on any other screen it
    /// does nothing (an arrow key there would edit or choose).
    pub fn handle_wheel(&mut self, down: bool) -> Vec<Effect> {
        if self.tags.open {
            self.tags_wheel(if down { 1 } else { -1 });
            return vec![];
        }
        match self.screen {
            Screen::Runs => {
                self.runs_key(KeyEvent::new(
                    if down { KeyCode::Down } else { KeyCode::Up },
                    KeyModifiers::NONE,
                ));
            }
            Screen::Artifacts => {
                self.artifacts_key(KeyEvent::new(
                    if down { KeyCode::Down } else { KeyCode::Up },
                    KeyModifiers::NONE,
                ));
            }
            Screen::Dashboard => {
                for _ in 0..3 {
                    self.chat.get_mut().scroll(if down {
                        ScrollAction::LineDown
                    } else {
                        ScrollAction::LineUp
                    });
                }
            }
            Screen::Settings => self.settings.step(if down { 1 } else { -1 }),
            Screen::Composer | Screen::Models | Screen::Reply => {}
        }
        vec![]
    }

    /// Opens the composer. What was typed stays (Esc leaves the draft in place for the next `n`; a started run empties it), and the
    /// model goes back to the user's default: a pick never persists by itself.
    fn open_composer(&mut self) -> Vec<Effect> {
        self.screen = Screen::Composer;
        // Issue 518: a read for the typed latest of an earlier opening no longer holds this one's Submit, nor does its refusal.
        self.latest_wait = None;
        self.latest_refused = None;
        // The composer lists the compiled-in models: nothing to load. The engine comes first: the stage's default model is the default engine's.
        self.composer.engine = self.initial_engine_pick();
        self.sync_composer_models();
        self.composer.direct = self.default_pick();
        let c = &mut self.composer;
        c.hand = None;
        c.region = None;
        c.focus = Field::Prompt;
        c.error = None;
        c.notice = None;
        // Issue 520: the screen opens on the layout `ui.new_run_layout` names, whatever view it was left in.
        c.view = match self.new_run_layout {
            ham_core::config::NewRunLayout::Prompt => ComposerView::Prompt,
            ham_core::config::NewRunLayout::Form => ComposerView::Form,
        };
        // With several backends the form's models are the picked backend's (issue 1271): read once, then held.
        self.backend_models_for_pick(false)
    }

    /// The stage's own default model of the default engine (issue 1065), which the caller read from `GET /v1/direct/models` when nothing the user
    /// set chooses the model. A composer whose model is still the default one moves to it.
    pub fn set_stage_model(&mut self, id: Option<String>) {
        self.set_stage_models(ham_core::models::StageModels::of_default_engine(
            id.as_deref(),
        ));
    }

    /// The stage's own default model of each engine, which the caller read from `GET /v1/direct/models` when nothing
    /// the user set chooses the model. A composer whose model is still the default one moves to the one of its Engine box.
    pub fn set_stage_models(&mut self, models: ham_core::models::StageModels) {
        self.direct.started_stage_models = models.clone();
        self.lay_stage_models(models);
        // Issue 518: the start laid what it read of a stage (or found nothing to read), so there is a stage to ask for a typed latest.
        self.reads_stage_for_latest = true;
    }

    /// The stage's default models of the New run form alone (issue 1271: the picked backend's), leaving what a follow-up carries.
    fn lay_stage_models(&mut self, models: ham_core::models::StageModels) {
        self.direct.stage_models = models;
        self.repick_default_model();
    }

    /// The stage's default models a follow-up carries: the ones read when the TUI started.
    pub(crate) fn follow_up_stage_models(&self) -> ham_core::models::StageModels {
        self.direct.started_stage_models.clone()
    }

    /// The stage's default model for the composer: the one of the engine its Engine box is on. An engine the stage
    /// chose no model for keeps its own default.
    fn composer_stage_model(&self) -> Option<&str> {
        let engine = harness_protocol::common::Engine::new(self.composer.engine.id).ok()?;
        self.direct.stage_models.for_engine(engine)
    }

    /// After the stage's model arrives or the Engine box moves: a Model field that still shows the user's default moves to the default for that
    /// engine. Issue 524: a model picked by hand stays on an engine that lists it, by any route; another engine takes its default with a note
    /// that names the replaced pick, which comes back with an engine that lists it.
    fn repick_default_model(&mut self) {
        self.repick_model();
        self.leave_hidden_region();
    }

    fn repick_model(&mut self) {
        self.sync_composer_models();
        let Some((id, on)) = self.composer.hand.clone() else {
            self.composer.direct = self.default_pick();
            return;
        };
        if let Some(index) = self.hand_row(&id, on) {
            let p = &mut self.composer.direct;
            if p.source != PickSource::Here || p.index != index {
                *p = DirectPick {
                    index,
                    source: PickSource::Here,
                    note: None,
                    fallback: false,
                    saved: None,
                };
            }
            self.composer.hand = Some((id, self.composer.engine.id));
            return;
        }
        let mut pick = self.default_pick();
        if let (Some(e), Some(m)) = (
            ham_core::engines::find(self.composer.engine.id),
            self.direct.models.models().get(pick.index),
        ) {
            pick.note = Some(format!(
                "{} does not list {}, the model you picked; this run uses {}.",
                e.name,
                ham_core::render::model_name(&id),
                m.name
            ));
        }
        // The replacement is news once: it goes before an error of an earlier Submit and the line about a backend, until the next key.
        if self.composer.hand.as_ref().is_some_and(|h| !h.1.is_empty()) {
            self.composer.error = None;
            self.composer.notice = pick.note.clone();
        }
        self.composer.hand = Some((id, ""));
        self.composer.direct = pick;
    }

    /// The row of the form's list for the model `id` picked by hand, when the engine of the Engine box lists that model. The engines without a list
    /// of their own share the form's list, so the engine's rows are asked too, but for the engine `on` that shows the pick already.
    fn hand_row(&self, id: &str, on: &str) -> Option<usize> {
        use harness_protocol::model_choice::same_model;
        let engine = self.form_engine();
        let lists = |m: &&ham_core::models::Model| m.selectable() && same_model(&m.id, id);
        if engine.as_str() != on
            && engine != harness_protocol::common::Engine::DEFAULT
            && let Some(own) = ham_core::models::builtin_catalog().for_engine(engine)
        {
            own.models().iter().find(lists)?;
        }
        self.direct.models.models().iter().position(|m| lists(&m))
    }

    /// Puts the form on the row `index` as a pick by hand (a key, a click, a model named on a typed line).
    fn pick_by_hand(&mut self, index: usize) {
        let id = self.direct.models.models().get(index).map(|m| m.id.clone());
        let c = &mut self.composer;
        c.hand = id.map(|id| (id, c.engine.id));
        c.direct.index = index;
        c.direct.source = PickSource::Here;
        c.direct.note = None;
        self.leave_hidden_region();
    }

    /// The form's pick when nobody picked a model on it: the user's default, else the default of the engine for a run that agrees to AWS data review
    /// or one that does not (issue 1490).
    fn default_pick(&self) -> DirectPick {
        initial_pick(&self.direct, self.form_engine(), self.form_agrees())
    }

    /// Issue 1490: after the Options box changed: a default model on the form follows the agreement the box gives or takes back. `before` is the
    /// agreement from before the change.
    fn follow_agreement(&mut self, before: bool) {
        if self.form_agrees() != before {
            self.repick_default_model();
        }
    }

    /// Issue 524: the Model list of the New run screen is the list of its Engine box's engine when that engine has a list of its own, else the
    /// list the app was made with.
    fn sync_composer_models(&mut self) {
        self.direct.models =
            ham_core::models::own_list(self.composer.engine.id).unwrap_or(self.direct.base_models);
    }

    /// Tells the screen the `default_engine` of the config file, read at the start. A word that is no engine is ignored here; the start refuses it
    /// with the layer named.
    pub fn set_default_engine(&mut self, word: Option<&str>) {
        self.file_engine = word.map(str::to_string);
    }

    /// The stage's own default engine (issue 1065), which the caller read from `GET /v1/direct/models` when the user named no engine. A New run
    /// form whose Engine box was not picked by hand moves to it, and its model to that engine's default.
    pub fn set_stage_engine(&mut self, id: Option<String>) {
        self.started_stage_engine = id.clone();
        self.lay_stage_engine(id);
    }

    /// The stage's default engine of the New run form alone (issue 1271: the picked backend's), leaving the one read at start.
    fn lay_stage_engine(&mut self, id: Option<String>) {
        self.stage_engine = id;
        if !self.composer.engine.chosen {
            self.composer.engine = self.initial_engine_pick();
            self.repick_default_model();
        }
    }

    /// The id of the engine the New run form's Engine box shows: the engine its start runs on.
    pub fn composer_engine(&self) -> &'static str {
        self.composer.engine.id
    }

    /// The engine a new run would start on: the session's choice, else `default_engine` of the file, else the stage's own default engine (issue
    /// 1065), else the default engine.
    pub(crate) fn new_run_engine(&self) -> &'static ham_core::engines::Engine {
        self.session_engine
            .and_then(ham_core::engines::find)
            .or_else(|| {
                ham_core::engines::resolve_with_stage(
                    None,
                    self.file_engine.as_deref(),
                    self.stage_engine.as_deref(),
                )
                .ok()
                .map(|(e, _)| e)
            })
            .unwrap_or_else(ham_core::engines::default_engine)
    }

    /// Issue 1065: a stage default engine this ham does not offer stops a start of the New run form, as it stops one from the command line,
    /// with the command line's sentence (it names `ham update`): the Engine box shows the built-in engine then, and the run would start on an
    /// engine the stage did not choose. `None` when the person chose the engine in the box, when `default_engine` names one, or when the stage's
    /// engine is one this ham offers or the stage named none.
    fn stage_engine_refusal(&self) -> Option<String> {
        if self.composer.engine.chosen
            || !ham_core::engines::wants_stage_engine(None, self.file_engine.as_deref())
        {
            return None;
        }
        ham_core::engines::resolve_with_stage(None, None, self.stage_engine.as_deref())
            .err()
            .map(|e| e.to_string())
    }

    fn initial_engine_pick(&self) -> EnginePick {
        EnginePick {
            id: self.new_run_engine().id,
            chosen: self.session_engine.is_some(),
        }
    }

    /// Moves the composer's engine to the next (or previous) engine a person can choose, wrapping at the ends.
    fn pick_engine(&mut self, forward: bool) {
        let all = ham_core::engines::available();
        let n = all.len();
        if n < 2 {
            return;
        }
        let i = all
            .iter()
            .position(|e| e.id == self.composer.engine.id)
            .unwrap_or(0);
        let j = if forward {
            (i + 1) % n
        } else {
            (i + n - 1) % n
        };
        self.composer.engine = EnginePick {
            id: all[j].id,
            chosen: true,
        };
        self.composer.region = None;
        self.drop_typed_latest();
        self.repick_default_model();
    }

    /// `/engine [<name>]`: with no name, the engines a person can choose and the one new runs start on; with a name, the engine the runs this
    /// session starts use (the config file is not touched; `default_engine` there sets it for good).
    fn engine_word(&mut self, args: &[String]) -> Vec<Effect> {
        self.clear_chat();
        let wanted = match args {
            [] => None,
            [word] => match ham_core::engines::choose(word) {
                Ok(e) => Some(e),
                Err(e) => {
                    self.panel = Some(Panel::not_run(
                        "ham /engine",
                        &format!("{e}\nusage: /engine [<name>]"),
                    ));
                    return vec![];
                }
            },
            _ => {
                self.panel = Some(Panel::not_run(
                    "ham /engine",
                    &format!(
                        "usage: /engine [<name>]\n/engine chooses the engine for the runs you start in this session: {}.",
                        ham_core::engines::choices_text()
                    ),
                ));
                return vec![];
            }
        };
        if let Some(e) = wanted {
            self.session_engine = Some(e.id);
        }
        let now = self.new_run_engine();
        // Where the engine of new runs comes from: the session's choice, else the stage's own default engine when the file names none and the
        // stage's engine is not the built-in one, else the default as before (`default_engine` of the file, or the built-in engine).
        let from_stage = self.session_engine.is_none()
            && matches!(
                ham_core::engines::resolve_with_stage(
                    None,
                    self.file_engine.as_deref(),
                    self.stage_engine.as_deref(),
                ),
                Ok((_, ham_core::engines::Layer::Stage))
            );
        let mut text = format!(
            "New runs start on {} ({}).\n/engine <name> chooses another for this session: {}.\ndefault_engine in the config file sets it for good.",
            now.name,
            if self.session_engine.is_some() {
                "your choice for this session"
            } else if from_stage {
                "the stage's default engine"
            } else {
                "the default"
            },
            ham_core::engines::choices_text()
        );
        if wanted.is_some() && self.screen == Screen::Composer {
            self.composer.engine = self.initial_engine_pick();
            self.repick_default_model();
            text.push_str("\nThe New run screen shows it now.");
        }
        // Sentences longer than a narrow panel wrap and stay whole.
        self.panel = Some(Panel::note("Engine", &text));
        vec![]
    }

    /// The indices into [`App::runs`] of the runs the filter shows, in the list's order.
    pub(crate) fn runs_visible(&self) -> Vec<usize> {
        self.runs_filter.visible(&self.runs_rows)
    }

    /// Older runs are being loaded: the list held is not whole and a whole read has laid its newest page.
    pub(crate) fn runs_older_loading(&self) -> bool {
        !self.runs_whole() && self.runs_older == Older::Loading
    }

    /// The read of the older runs failed and the list held is still a part.
    pub(crate) fn runs_older_failed(&self) -> bool {
        self.runs_older_reason().is_some()
    }

    /// The words of the read of the older runs that failed, while the list held is still a part.
    fn runs_older_reason(&self) -> Option<&str> {
        match &self.runs_older {
            Older::Failed(reason) if !self.runs_whole() => Some(reason),
            _ => None,
        }
    }

    /// The sentence that says why the older runs are not loaded: on the Runs screen's note line and in the tag explorer for
    /// as long as they are not, so from the read that failed until a read of the older runs begins or the list is whole.
    pub(crate) fn runs_older_words(&self) -> Option<String> {
        self.runs_older_reason()
            .map(|reason| format!("could not load the older runs: {}", sanitize_line(reason)))
    }

    /// A read that is itself the whole list (every page, or a newest page without a next token) ends the state of the older runs.
    fn runs_older_ends_with(&mut self, read: &RunsRead) {
        if matches!(
            read,
            RunsRead::All(_)
                | RunsRead::First {
                    has_more: false,
                    ..
                }
        ) {
            self.runs_older = Older::No;
        }
    }

    /// A sentence about a list that is not whole follows the list. Called by every
    /// message that can change the claim of the whole list or the state of the older runs. The tag explorer's two sentences go by the
    /// same rule. A note of another kind stays until the next key.
    fn runs_notes_follow_list(&mut self) {
        let (whole, loading) = (self.runs_whole(), self.runs_older_loading());
        R_PART.follow(&mut self.runs_notice, self.runs_named_r, whole, loading);
        self.tags_note_follows_list();
    }

    /// Lays a new list over the held one: probe runs are left out, the rows are made again, and the selection stays on its run when it is
    /// still shown, else on the nearest place of the narrowed list.
    fn set_runs(&mut self, runs: Vec<RunSummary>) {
        self.runs_answered = true;
        let before = self.runs_visible();
        let prev_pos = before.iter().position(|&i| i == self.selected).unwrap_or(0);
        let prev_id = self.runs.get(self.selected).map(|r| r.run_id.clone());
        self.runs = runs.into_iter().filter(|r| !r.is_probe()).collect();
        self.rebuild_rows();
        self.reselect(prev_id.as_deref(), prev_pos);
        // The titles of the runs are the prompts of earlier runs in the box's history.
        self.earlier_feed();
    }

    /// Issue 1099: the tags the run carries from its parent, as the run index holds them; none without an entry.
    pub(crate) fn tags_from_parent_of(&self, run_id: &str) -> &[String] {
        self.run_index
            .get(run_id)
            .map_or(&[], |e| e.tags_from_parent.as_slice())
    }

    /// The rows of the Runs screen made again from the runs held and what the run index holds about them (the title, the model, the name and
    /// its source, the effective tags). The tag explorer follows the new rows when it is open.
    pub(crate) fn rebuild_rows(&mut self) {
        self.runs_rows = self
            .runs
            .iter()
            .map(|s| {
                let held = self.run_index.get(&s.run_id);
                RunRow::from_summary(s)
                    .with_index(
                        held.and_then(|e| e.title.as_deref()),
                        held.and_then(|e| e.model.as_deref()),
                        held.and_then(|e| e.name.as_deref()),
                        held.and_then(|e| e.name_source.as_deref()),
                        held.and_then(|e| e.tags.as_deref()),
                    )
                    .with_provider_detail(held.and_then(|e| e.provider_detail.as_deref()))
            })
            .collect();
        self.tags_rows_changed();
    }

    /// Puts the selection on `prev_id` if it is shown, else at `prev_pos` (kept inside the shown list); on the first run when none is shown.
    fn reselect(&mut self, prev_id: Option<&str>, prev_pos: usize) {
        let visible = self.runs_visible();
        self.selected = match select_after(&self.runs_rows, &visible, prev_id, prev_pos) {
            Some(pos) => visible[pos],
            None => 0,
        };
    }

    /// Changes the filter's words or scope: the selection stays on its run when that run is still shown, else it keeps its place in the
    /// new list.
    fn change_runs_filter(&mut self, change: impl FnOnce(&mut RunsFilter)) {
        let before = self.runs_visible();
        let prev_pos = before.iter().position(|&i| i == self.selected).unwrap_or(0);
        let prev_id = self.runs.get(self.selected).map(|r| r.run_id.clone());
        change(&mut self.runs_filter);
        self.reselect(prev_id.as_deref(), prev_pos);
    }

    /// Moves the selection by `by` shown runs (negative goes up); the first and last stop it.
    fn runs_move(&mut self, by: isize) {
        let visible = self.runs_visible();
        if visible.is_empty() {
            return;
        }
        let at = visible
            .iter()
            .position(|&i| i == self.selected)
            .unwrap_or(0);
        let to = at.saturating_add_signed(by).min(visible.len() - 1);
        self.selected = visible[to];
    }

    /// The first row the Runs table draws for a window of `rows` rows over `visible`, the list the filter shows: the offset of the last draw,
    /// moved the least that brings the selected run into the window and kept inside the list (`runs_view::follow`). The draw calls it, and
    /// so leaves the offset and the height of its window for the page keys.
    pub(crate) fn runs_window_first(&self, visible: &[usize], rows: usize) -> usize {
        let at = visible
            .iter()
            .position(|&i| i == self.selected)
            .unwrap_or(0);
        let first = runs_view::follow(self.runs_first.get(), at, visible.len(), rows);
        self.runs_first.set(first);
        self.runs_window.set(rows);
        first
    }

    /// PageDown and PageUp: the selection and the first row of the window move together by a window less one row, and stop at the ends.
    fn runs_page(&mut self, down: bool) {
        let visible = self.runs_visible();
        if visible.is_empty() {
            return;
        }
        let at = visible
            .iter()
            .position(|&i| i == self.selected)
            .unwrap_or(0);
        let (first, to) = runs_view::page(
            self.runs_first.get(),
            at,
            visible.len(),
            self.runs_window.get(),
            down,
        );
        self.runs_first.set(first);
        self.selected = visible[to];
    }

    /// Home and `g` select the first shown run, End and `G` the last; the next draw brings it into view.
    fn runs_edge(&mut self, last: bool) {
        let visible = self.runs_visible();
        let edge = if last {
            visible.last()
        } else {
            visible.first()
        };
        if let Some(&i) = edge {
            self.selected = i;
        }
    }

    fn runs_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        // Another notice can have taken the row of the question of `R` since (issue 1509).
        let shown = self.resume_ask_shows();
        self.runs_notice = None;
        self.runs_detail = None;
        if self.runs_editing {
            return self.runs_find_key(key);
        }
        if let Some(ask) = self.resume_ask.take() {
            return self.resume_answer(ask, shown, &key);
        }
        let held = KeyModifiers::CONTROL | KeyModifiers::ALT;
        match key.code {
            KeyCode::Char('q') => self.quit_request(),
            // A letter with Ctrl or Alt held is not the letter. Shift is how a terminal reports a capital.
            KeyCode::Char('R') if !key.modifiers.intersects(held) => self.resume_all_ask(),
            KeyCode::Char('n') => self.open_composer(),
            KeyCode::Char('r') => vec![Effect::LoadRuns],
            KeyCode::Char('s') => self.open_settings(),
            KeyCode::Char('t') => self.tags_open(),
            KeyCode::Char('/') => {
                self.runs_editing = true;
                vec![]
            }
            KeyCode::Char('p') => {
                let focused = self
                    .runs_visible()
                    .contains(&self.selected)
                    .then(|| self.runs_rows.get(self.selected))
                    .flatten()
                    .cloned();
                self.change_runs_filter(|f| f.toggle_scope(focused.as_ref()));
                vec![]
            }
            KeyCode::Esc if self.runs_filter.is_narrowed() => {
                self.runs_clear_filter();
                vec![]
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.runs_move(-1);
                vec![]
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.runs_move(1);
                vec![]
            }
            KeyCode::PageUp | KeyCode::PageDown => {
                self.runs_page(key.code == KeyCode::PageDown);
                vec![]
            }
            // A letter with Ctrl or Alt held is not the letter: Ctrl-G stays what it was on this screen, nothing.
            KeyCode::Home | KeyCode::Char('g') if !key.modifiers.intersects(held) => {
                self.runs_edge(false);
                vec![]
            }
            KeyCode::End | KeyCode::Char('G') if !key.modifiers.intersects(held) => {
                self.runs_edge(true);
                vec![]
            }
            KeyCode::Enter => self.open_selected_run(),
            _ => vec![],
        }
    }

    /// `R` on the Runs screen: the plan for the runs read, and the one line that asks. Nothing starts until Enter or `R` again.
    fn resume_all_ask(&mut self) -> Vec<Effect> {
        // `R` starts runs, so it plans from the whole list only: while the list held is a part it asks nothing and says why.
        if !self.runs_whole() {
            let loading = self.runs_older_loading();
            self.runs_named_r = !loading;
            self.runs_notice = Some(R_PART.now(loading).to_string());
            return vec![];
        }
        let plan = self.resume_plan();
        match ham_core::resume::confirm_line(&plan) {
            None => {
                self.runs_notice = Some("no paused or stalled run to resume".to_string());
            }
            Some(line) => {
                self.runs_notice = Some(line);
                if !plan.resume.is_empty() {
                    self.resume_ask = Some(ResumeAsk {
                        plan,
                        shown_ms: self.key_ms,
                    });
                    self.asked();
                }
            }
        }
        vec![]
    }

    /// A key while the question of `R` waits. Enter or `R`, 300 ms or more after the question was shown, starts the follow-up runs (an earlier
    /// one is ignored and the question stays); Esc withdraws it; any other key withdraws it and is the screen's own.
    /// `shown`: the question is still on its row; else a key that would confirm it asks it again.
    fn resume_answer(&mut self, mut ask: ResumeAsk, shown: bool, key: &KeyEvent) -> Vec<Effect> {
        let chord = keys::chord(key);
        let confirms =
            chord.mods.is_empty() && matches!(chord.code, KeyCode::Enter | KeyCode::Char('R'));
        if confirms {
            if !shown {
                self.runs_notice = ham_core::resume::confirm_line(&ask.plan);
                ask.shown_ms = self.key_ms;
                self.resume_ask = Some(ask);
                self.asked();
                return vec![];
            }
            if !self.calm
                || self.key_ms.saturating_sub(ask.shown_ms) < ham_core::router::CONFIRM_DELAY_MS
            {
                self.runs_notice = ham_core::resume::confirm_line(&ask.plan);
                self.resume_ask = Some(ask);
                return vec![];
            }
            self.resume_skipped = ask.plan.skipped.clone();
            self.runs_notice = Some(format!(
                "starting {} follow-up run{}",
                ask.plan.resume.len(),
                if ask.plan.resume.len() == 1 { "" } else { "s" }
            ));
            return vec![Effect::Ext(Job::ResumeRuns {
                run_ids: ask.plan.resume,
            })];
        }
        if key.code == KeyCode::Esc {
            return vec![];
        }
        self.runs_key(*key)
    }

    /// The answer to [`Job::ResumeRuns`]: one short line on the Runs screen that says what each run did, and a fresh read of the list, which shows
    /// the new runs with the mark of a run that continues another. The lines of AWS data review (`notes`, the new run and its line) and
    /// the reason each run did not start go whole in the panel above it: the lines first, because the account may have changed, then
    /// each reason once with the runs it stopped. A run that did not start keeps its reason as a card; one that started loses that card.
    pub(crate) fn resume_done(
        &mut self,
        outcomes: &[ham_core::resume::Outcome],
        notes: &[(String, String)],
    ) -> Vec<Effect> {
        let skipped = std::mem::take(&mut self.resume_skipped);
        let started = outcomes.iter().filter(|o| o.result.is_ok()).count();
        let mut parts: Vec<String> = Vec::new();
        let mut reasons: Vec<(String, Vec<String>)> = Vec::new();
        for o in outcomes {
            let id = short_id(&o.run_id);
            match &o.result {
                Ok(new) => {
                    self.start_refusals.remove(&o.run_id);
                    self.resumed_here.insert(o.run_id.clone(), new.clone());
                    parts.push(format!("{id} -> {}", short_id(new)));
                }
                Err(why) => {
                    let why = sanitize_line(why);
                    self.start_refusals.insert(
                        o.run_id.clone(),
                        Refusal {
                            what: Refused::Resume,
                            paragraphs: vec![why.clone()],
                        },
                    );
                    parts.push(format!("{id} not started"));
                    match reasons.iter_mut().find(|(w, _)| *w == why) {
                        Some((_, ids)) => ids.push(id),
                        None => reasons.push((why, vec![id])),
                    }
                }
            }
        }
        if !skipped.is_empty() {
            parts.push(format!("{} skipped", skipped.len()));
        }
        let row = format!(
            "resumed {started} of {}: {}",
            outcomes.len(),
            parts.join(" · ")
        );
        let mut paragraphs: Vec<String> = Vec::new();
        for (_, note) in notes {
            if !paragraphs.contains(note) {
                paragraphs.push(note.clone());
            }
        }
        let lines = paragraphs.len();
        paragraphs.extend(
            reasons
                .into_iter()
                .map(|(why, ids)| format!("{} not started: {why}", ids.join(", "))),
        );
        let title = match (lines, paragraphs.len() - lines) {
            (0, 0) => None,
            (_, 0) => Some(SHARING_TITLE),
            (0, _) => Some("not started"),
            _ => Some("resume details"),
        };
        match title {
            Some(title) => self.runs_say_detailed(row, title, paragraphs),
            None => {
                self.runs_detail = None;
                self.runs_notice = Some(row);
            }
        }
        vec![Effect::LoadRuns]
    }

    /// The panel of the Runs notice, while the notice it belongs to is the one shown.
    pub(crate) fn runs_detail_shown(&self) -> Option<&RunsDetail> {
        self.runs_detail
            .as_ref()
            .filter(|d| self.runs_notice.as_deref() == Some(d.row.as_str()))
    }

    /// The Runs notice `row` with its whole text in the panel above it.
    pub(crate) fn runs_say_detailed(&mut self, row: String, title: &str, paragraphs: Vec<String>) {
        self.runs_detail = Some(RunsDetail {
            row: row.clone(),
            title: title.to_string(),
            paragraphs,
        });
        self.runs_notice = Some(row);
    }

    /// The Runs notice shown now keeps `paragraph` whole in the panel above it; on any other screen nothing changes.
    pub(crate) fn runs_detail_add(&mut self, title: &str, paragraph: String) {
        if self.screen != Screen::Runs {
            return;
        }
        if let Some(row) = self.runs_notice.clone() {
            self.runs_say_detailed(row, title, vec![paragraph]);
        }
    }

    /// A retry or a follow-up from `source` that did not start: the run keeps `card` (the line of AWS data review when the account
    /// was switched first, then the reason) as a card. On the Runs screen the note row says what did not start and the panel above it shows
    /// `card`; elsewhere, when `say` holds, the notice row has the sentence with `why` when it fits [`NOTICE_COLUMNS`], else a short one that
    /// points to the card. The sentence ends with "your text is kept" only when the box of `source` holds a text: after `/retry` the
    /// line that was typed was the command, and the box is empty.
    pub(crate) fn start_refused(
        &mut self,
        source: &str,
        what: Refused,
        card: Vec<String>,
        why: &str,
        say: bool,
    ) {
        self.start_refusals.insert(
            source.to_string(),
            Refusal {
                what,
                paragraphs: card.clone(),
            },
        );
        if self.screen == Screen::Runs {
            self.runs_say_detailed(what.runs_row(source), what.title(), card);
        } else if say {
            let here = self.focused_run() == Some(source);
            let kept = self
                .drafts
                .get(source)
                .is_some_and(|b| !b.text().trim().is_empty());
            self.say(&what.notice(source, why, here, kept));
        }
    }

    /// Opens the selected run, if the filter shows it.
    fn open_selected_run(&mut self) -> Vec<Effect> {
        if !self.runs_visible().contains(&self.selected) {
            return vec![];
        }
        match self.runs.get(self.selected).map(|r| r.run_id.clone()) {
            Some(id) => self.open_run(&id),
            None => vec![],
        }
    }

    /// Esc: the words and the scope go, the list is whole again, and the filter line is closed.
    fn runs_clear_filter(&mut self) {
        self.change_runs_filter(|f| *f = RunsFilter::new());
        self.runs_editing = false;
    }

    /// A key while the filter line is open: every character is its text.
    fn runs_find_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => self.runs_clear_filter(),
            KeyCode::Enter => {
                self.runs_editing = false;
                if ham_core::router::is_command_attempt(self.runs_filter.text()) {
                    // A command filters nothing; it runs from a run's message box.
                    self.change_runs_filter(|f| *f = RunsFilter::new());
                    self.runs_notice = Some(RUNS_COMMAND_NOTE.to_string());
                }
            }
            KeyCode::Up => self.runs_move(-1),
            KeyCode::Down => self.runs_move(1),
            KeyCode::Backspace => {
                let mut text = self.runs_filter.text().to_string();
                text.pop();
                self.runs_set_text(&text);
            }
            KeyCode::Char('u') if ctrl => self.runs_set_text(""),
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                let mut text = self.runs_filter.text().to_string();
                text.push(c);
                self.runs_set_text(&text);
            }
            _ => {}
        }
        vec![]
    }

    fn runs_set_text(&mut self, text: &str) {
        let text = sanitize_line(text);
        self.change_runs_filter(|f| f.set_text(&text));
    }

    fn run_effect(&self, make: impl FnOnce(String) -> Effect) -> Vec<Effect> {
        self.focused_run()
            .map(|r| vec![make(r.to_string())])
            .unwrap_or_default()
    }

    /// Browse mode: the dashboard's hotkeys, read from the key table. The burst guard does not hold them back: a second
    /// `f` counts once its question is on the screen, and a paste cannot act as hotkeys because a bracketed paste is text and the run screen's default mode
    /// (the chat view's) is typing, in which no letter is a command.
    fn browse_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if let Some(effects) = self.search_key(&key) {
            return effects;
        }
        // The preview of `c` waits for its second key before anything else reads the key.
        if let Some(effects) = self.hotkey_preview_key(&key) {
            return effects;
        }
        if let Some(effects) = self.panel_key(&key) {
            return effects;
        }
        // Another notice can have taken the row of the question since: it is then asked again (issue 1509).
        let shown = self.finish_ask_shows();
        let finishing = std::mem::take(&mut self.confirm_finish) && shown;
        let action = keys::lookup(Mode::Browse, &key);
        // A key other than the one that was asked for withdraws the question, and the notice that asked it goes too.
        if finishing && action != Some(Action::Finish) {
            self.clear_notice_starting(ASK_FINISH);
        }
        match action {
            Some(action) => self.browse_action(action, finishing),
            None => vec![],
        }
    }

    /// A key while the preview of a hotkey is up: the same key again confirms it
    /// once the preview is 300 ms old (an earlier one is ignored and the preview stays); Esc withdraws the preview and stays on the run
    /// screen; any other key withdraws it and then acts as itself. The key is read as the key table read the first press:
    /// a terminal sends an upper-case letter as the letter with Shift held, so Shift is the letter's case and never a reason to
    /// take `R` for another key; in browse mode Alt and a letter is the letter (the key table's rule); a letter with Control held is not
    /// the letter. `None` when no hotkey preview is up, or for the key that only withdrew it.
    fn hotkey_preview_key(&mut self, key: &KeyEvent) -> Option<Vec<Effect>> {
        let gesture = self.armed.as_ref()?.gesture_key()?;
        let chord = keys::chord(key);
        let same = matches!(chord.code, KeyCode::Char(c) if c == gesture)
            && (chord.mods.is_empty() || chord.mods == KeyModifiers::ALT);
        if same {
            let now = self.key_ms;
            return Some(match self.armed.as_mut()?.press(ConfirmKey::Enter, now) {
                ConfirmStep::Run => self.run_hotkey(),
                ConfirmStep::Waiting(_) => vec![],
                ConfirmStep::Cancelled | ConfirmStep::Spent => {
                    self.armed = None;
                    vec![]
                }
            });
        }
        self.armed = None;
        (key.code == KeyCode::Esc).then(Vec::new)
    }

    /// The second key of a hotkey preview was accepted: the command that was previewed runs, for the run it named.
    fn run_hotkey(&mut self) -> Vec<Effect> {
        let Some(armed) = self.armed.take() else {
            return vec![];
        };
        if (self.config_rev)() != armed.rev() {
            self.panel = Some(Panel::not_run(
                &commands::command_title(armed.argv()),
                "The settings changed while the preview was open, so nothing ran. Start it again to see a fresh preview.",
            ));
            return vec![];
        }
        match armed.invocation().map(|i| &i.command) {
            // The dashboard's cancel keeps the work. A typed `cancel <runId> --discard` is not this effect: the client's keys
            // never discard a run.
            Some(Command::Cancel {
                run_id,
                discard: false,
            }) => vec![Effect::Cancel {
                run_id: run_id.clone(),
            }],
            // `R`: the same command as `/resume --all`; its report is the result panel's lines. A typed
            // `cancel <runId> --discard` runs as the command does, and its lines are the result panel's too.
            Some(Command::Resume { .. } | Command::Cancel { discard: true, .. }) => {
                let (Some(invocation), argv) = (armed.invocation().cloned(), armed.argv().to_vec())
                else {
                    return vec![];
                };
                self.panel = Some(Panel::running(&argv));
                vec![Effect::RunCommand { invocation, argv }]
            }
            _ => vec![],
        }
    }

    /// `R` on a run's screen: the preview of `ham resume --all`, with the count of the runs read; the same key again, 300 ms or more
    /// later, starts the follow-up runs and the panel reports what each did. With no list to count from
    /// the preview names no count and nothing is refused: the command reads the
    /// list itself.
    fn resume_key(&mut self) -> Vec<Effect> {
        let plan = self.resume_plan();
        let uncounted = self.runs.is_empty() || self.runs_behind_view() || !self.runs_whole();
        if plan.resume.is_empty() && !uncounted {
            self.say("no paused or stalled run to resume");
            return vec![];
        }
        let outcome = prepare_argv(&["resume".to_string(), "--all".to_string()], false);
        let line = if uncounted {
            "press R again to resume every paused and stalled run".to_string()
        } else {
            format!(
                "press R again to resume {} paused or stalled run{}",
                plan.resume.len(),
                if plan.resume.len() == 1 { "" } else { "s" }
            )
        };
        let gesture = Gesture { key: 'R', line };
        self.armed = Armed::hotkey(&outcome, self.key_ms, (self.config_rev)(), gesture);
        self.asked();
        vec![]
    }

    /// The plan of `R` for the list held ([`ham_core::resume::plan`]), less the runs whose resume this app started:
    /// each is left with the words of a run that a later run continues.
    pub(crate) fn resume_plan(&self) -> ham_core::resume::ResumePlan {
        let mut plan = ham_core::resume::plan(&self.runs);
        if self.resumed_here.is_empty() {
            return plan;
        }
        let (left, kept): (Vec<String>, Vec<String>) = std::mem::take(&mut plan.resume)
            .into_iter()
            .partition(|id| self.resumed_here.contains_key(id));
        plan.resume = kept;
        plan.skipped.extend(left.into_iter().map(|id| {
            let why = match self.resumed_here.get(&id).filter(|n| !n.is_empty()) {
                Some(new) => format!("already continued by run {}", sanitize_line(new)),
                None => "already resumed from this app".to_string(),
            };
            ham_core::resume::Skipped { run_id: id, why }
        }));
        plan
    }

    /// `c`: the same prepared command as `/cancel` for the focused run, shown as the preview of that command; the same key again, 300 ms or
    /// more later, cancels the run the preview named.
    fn cancel_key(&mut self) -> Vec<Effect> {
        let Some(run) = self.focused_run().map(str::to_string) else {
            return vec![];
        };
        let outcome = prepare_argv(&["cancel".to_string(), run.clone()], false);
        // The preview names the engine the run is on, as the typed `/cancel` does.
        let engined = commands::name_run_engine(&outcome, &|id| {
            self.known_engine(id).map(|e| e.name.to_string())
        });
        let outcome = engined.unwrap_or(outcome);
        let gesture = Gesture {
            key: 'c',
            line: format!("{ASK_CANCEL}{run}"),
        };
        self.armed = Armed::hotkey(&outcome, self.key_ms, (self.config_rev)(), gesture);
        self.asked();
        vec![]
    }

    /// Drops the notice when it is the one that starts with `prefix`; a notice that something else wrote since stays.
    fn clear_notice_starting(&mut self, prefix: &str) {
        if self
            .notice
            .as_deref()
            .is_some_and(|n| n.starts_with(prefix))
        {
            self.notice = None;
        }
    }

    fn browse_action(&mut self, action: Action, finishing: bool) -> Vec<Effect> {
        match action {
            Action::Quit => self.quit_request(),
            Action::Runs => {
                self.screen = Screen::Runs;
                vec![Effect::LoadRuns]
            }
            Action::NewRun => self.open_composer(),
            Action::ScrollDown => self.scroll_chat(ScrollAction::LineDown),
            Action::ScrollUp => self.scroll_chat(ScrollAction::LineUp),
            Action::PageDown => self.scroll_chat(ScrollAction::PageDown),
            Action::PageUp => self.scroll_chat(ScrollAction::PageUp),
            Action::Top => self.scroll_chat(ScrollAction::Top),
            Action::Bottom => self.scroll_chat(ScrollAction::Bottom),
            Action::SelectNext => {
                self.chat.get_mut().select(Step::Next);
                vec![]
            }
            Action::SelectPrev => {
                self.chat.get_mut().select(Step::Prev);
                vec![]
            }
            Action::ToggleFold => {
                self.chat.get_mut().toggle_selected_fold();
                vec![]
            }
            Action::Artifacts => {
                self.screen = Screen::Artifacts;
                self.artifacts = ArtifactList::Loading;
                self.artifact_download = None;
                self.run_effect(|run_id| Effect::LoadArtifacts { run_id })
            }
            Action::Retry => self.retry_action(),
            Action::ResumeAll => self.resume_key(),
            // A run that has ended has nothing to stop: `r` retries a blocked one, `R` resumes a paused or stalled one.
            Action::Cancel if self.run_has_ended() => {
                let words = self.ended_words();
                self.say(&words);
                vec![]
            }
            Action::Cancel => self.cancel_key(),
            Action::Clone => self.clone_key(),
            Action::Open => self.open_key(),
            Action::Download => self.download_key(),
            Action::Message => self.open_reply(InstructAction::ContinueWithPrompt),
            Action::FreshSession => self.open_reply(InstructAction::NewSessionWithPrompt),
            Action::Model => self.open_models(),
            Action::Finish if finishing => self.finish_run(),
            Action::Finish => self.ask_finish(),
            Action::Copy => self.copy_key(),
            Action::Withdraw => self.send_withdraw_action(),
            Action::ConfirmHeld => self.send_confirm_action(),
            Action::ChooseHeld => self.send_choose_action(),
            Action::OpenAnything => {
                self.openbox_open("");
                vec![]
            }
            Action::StartTyping => {
                self.mode = Mode::Typing;
                vec![]
            }
            _ => vec![],
        }
    }

    /// Typing mode: letters are text. The key table comes first (Enter sends, Ctrl-J and Shift-Enter add a line, Esc leaves for browse
    /// mode); then Alt and a hotkey letter, which crossterm reads when Esc and the letter arrive in one chunk, acts as Esc then the
    /// letter; every other key goes to the box.
    fn typing_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        // Ctrl-R is open: the search takes every key; the box keeps its draft until a match is taken.
        if self.hsearch.is_some() {
            return self.hsearch_key(&key);
        }
        // A long result panel is open: PgUp and PgDn scroll it, as its border says. The arrow keys stay with the box (the caret, the history).
        if key.modifiers.is_empty()
            && matches!(key.code, KeyCode::PageUp | KeyCode::PageDown)
            && self.panel.as_ref().is_some_and(Panel::overflows)
            && let Some(effects) = self.panel_key(&key)
        {
            return effects;
        }
        let before = self.chat_text();
        let effects = if let Some(effects) = self.armed_key(&key) {
            effects
        } else if let Some(effects) = self.chip_key(&key) {
            effects
        } else if let Some(effects) = self.popup_key(&key) {
            effects
        } else {
            self.typing_key_in_box(key)
        };
        // A changed draft starts the popup's marker at the top again, and an edit of a recalled text ends the walk through the history.
        if self.chat_text() != before {
            self.popup_sel = 0;
            if !std::mem::take(&mut self.recalled) {
                self.history.cancel();
            }
        }
        self.recalled = false;
        // Text that arrives as a burst of keys is a paste from a terminal without bracketed paste: the draft is tainted as a paste's is.
        let inserts = match key.code {
            KeyCode::Char(_) => !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT),
            KeyCode::Enter => true,
            _ => false,
        };
        if inserts && !self.calm {
            self.taint();
        }
        // An emptied box ends the taint, and with it the phrases the user dismissed.
        if self.chat_box().is_some_and(ChatBox::is_empty) {
            self.untaint();
            self.chip_dismissed.clear();
        }
        effects
    }

    /// The commands the popup lists for the draft: the built commands whose name or alias starts with the word typed after the slash. The
    /// popup shows only while the person types in the run's box, on one line that is a bare `/word`, and not after Esc closed it at this text.
    pub(crate) fn popup_entries(&self) -> Vec<&'static registry::Entry> {
        if self.screen != Screen::Dashboard
            || self.mode != Mode::Typing
            || self.armed.is_some()
            || self.chip.is_some()
            // A recalled text is not being typed: its Up and Down walk the history and its Esc gives the draft back.
            || self.history.is_browsing()
        {
            return Vec::new();
        }
        let Some(text) = self.chat_text() else {
            return Vec::new();
        };
        let Some(prefix) = text.strip_prefix('/') else {
            return Vec::new();
        };
        if prefix.contains(char::is_whitespace)
            || self.popup_closed.as_deref() == Some(text.as_str())
        {
            return Vec::new();
        }
        self.popup_for(prefix)
    }

    /// Keys while the popup is open: Up and Down move the marker, Tab completes the marked word, Enter completes a command
    /// with arguments and sends one without through the router, Esc closes the popup. Any other key goes to the box.
    fn popup_key(&mut self, key: &KeyEvent) -> Option<Vec<Effect>> {
        if !key.modifiers.is_empty() {
            return None;
        }
        let entries = self.popup_entries();
        let last = entries.len().checked_sub(1)?;
        self.popup_sel = self.popup_sel.min(last);
        match key.code {
            KeyCode::Up => {
                self.popup_sel = self.popup_sel.saturating_sub(1);
                Some(vec![])
            }
            KeyCode::Down => {
                self.popup_sel = (self.popup_sel + 1).min(last);
                Some(vec![])
            }
            KeyCode::Tab => {
                self.popup_complete(entries[self.popup_sel]);
                Some(vec![])
            }
            // An Enter inside a burst is a line break, never a send: the box handles it. A word that is already whole (`/cancel`, or an
            // alias) has nothing left to complete: Enter sends it, as it did before the popup.
            KeyCode::Enter if self.calm && !self.popup_word_is_whole(&entries) => {
                let entry = entries[self.popup_sel];
                if entry.has_args() {
                    self.popup_complete(entry);
                    Some(vec![])
                } else {
                    self.set_chat_text(&format!("/{}", entry.name));
                    Some(self.send_box())
                }
            }
            KeyCode::Esc => {
                self.popup_closed = self.chat_text();
                Some(vec![])
            }
            _ => None,
        }
    }

    /// The draft is `/word` and `word` is the name or an alias of an entry in the list: the word is complete.
    fn popup_word_is_whole(&self, entries: &[&registry::Entry]) -> bool {
        let text = self.chat_text().unwrap_or_default();
        let word = text.trim_start_matches('/').to_ascii_lowercase();
        entries
            .iter()
            .any(|e| e.name == word || e.aliases.iter().any(|a| *a == word))
    }

    /// Writes `/word` into the box, with a blank after it when the command takes arguments (the caret is then ready for them).
    fn popup_complete(&mut self, entry: &registry::Entry) {
        let blank = if entry.has_args() { " " } else { "" };
        self.set_chat_text(&format!("/{}{blank}", entry.name));
        self.popup_sel = 0;
    }

    fn set_chat_text(&mut self, text: &str) {
        if let Some(b) = self.chat_mut() {
            b.set_text(text);
        }
    }

    /// A text that was not taken goes back into the message box of `run`, before what was typed there since.
    pub(crate) fn restore_text_of(&mut self, run: &str, text: &str) {
        let draft = self.drafts.entry(run.to_string());
        let draft = draft.or_insert_with(|| ChatBox::new(Kind::Multi));
        let now = draft.text();
        if now.is_empty() {
            draft.set_text(text);
        } else if !format!("\n{now}\n").contains(&format!("\n{text}\n")) {
            draft.set_text(&format!("{text}\n{now}"));
        }
    }

    /// A typed submission that is exactly a fixed phrase is not sent: the chip asks first. Only the user's own typing gets
    /// one: not a tainted draft (a paste, a recall, an editor's answer), not a command attempt, not a phrase the user dismissed.
    fn offer_chip(&mut self, line: &str) -> Option<Vec<Effect>> {
        if self.draft_is_tainted() || is_command_attempt(line) {
            return None;
        }
        let word = registry::phrase_command(line)?;
        let phrase = registry::normalize_phrase(line)?;
        if self.chip_dismissed.contains(&phrase) {
            return None;
        }
        let run = self.focused_run()?.to_string();
        let entry = registry::subcommand(word)?;
        let mut argv = vec![word.to_string()];
        if entry.run_arg != registry::RunArg::None {
            argv.push(run);
        }
        self.chip = Some(Chip { phrase, argv });
        Some(vec![])
    }

    /// Keys while the chip waits: Enter prepares the command through the router (its preview and second Enter follow), Esc dismisses the
    /// chip and keeps the draft, and any other key edits the draft, which drops the chip.
    fn chip_key(&mut self, key: &KeyEvent) -> Option<Vec<Effect>> {
        self.chip.as_ref()?;
        match key.code {
            KeyCode::Enter if self.calm => {
                let chip = self.chip.take()?;
                let outcome = self.prepare_chip(&chip.argv);
                Some(self.outcome_effects(outcome))
            }
            KeyCode::Esc => {
                let chip = self.chip.take()?;
                self.chip_dismissed.push(chip.phrase);
                Some(vec![])
            }
            _ => {
                self.chip = None;
                None
            }
        }
    }

    /// The router's reading of the command a chip stands for. `push` lacks its URL, so it is read as the line `ham push` is, and the URL
    /// is asked for in the slot of the preview; every other command goes through [`prepare_argv`] as before.
    fn prepare_chip(&self, argv: &[String]) -> RouteOutcome {
        if argv.first().map(String::as_str) == Some("push") {
            let ctx = RouteContext {
                focused_run: self.focused_run().map(str::to_string),
                tainted: false,
            };
            return route("ham push", &ctx);
        }
        prepare_argv(argv, false)
    }

    fn typing_key_in_box(&mut self, key: KeyEvent) -> Vec<Effect> {
        if let Some(action) = keys::alt_as_browse(&key) {
            self.mode = Mode::Browse;
            return self.browse_action(action, false);
        }
        match keys::lookup(Mode::Typing, &key) {
            Some(Action::Send) => self.enter_in_box(),
            Some(Action::SendLiteral) => self.send_literal(),
            Some(Action::NewLine) => {
                if let Some(b) = self.chat_mut() {
                    b.newline();
                }
                vec![]
            }
            Some(Action::LeaveTyping) => {
                // The first Esc on a recalled text gives the draft back; the next one leaves the box.
                if let Some(draft) = self.history.cancel() {
                    self.recalled = true;
                    if let Some(p) = self.pastes_mut() {
                        p.clear();
                    }
                    self.set_chat_text(&draft.text);
                    if draft.tainted {
                        self.taint();
                    } else {
                        self.untaint();
                    }
                    return vec![];
                }
                self.mode = Mode::Browse;
                vec![]
            }
            Some(Action::ClearOrQuit) => self.ctrl_c(),
            Some(Action::HistorySearch) => {
                let text = self.expanded_chat_text().unwrap_or_default();
                self.hsearch = Some(self.history.search(&text, self.draft_is_tainted()));
                vec![]
            }
            Some(Action::Expand) => self.expand_placeholder(),
            Some(Action::Edit) => self.start_edit(),
            Some(Action::ClineMessage) => self.add_cline_message(),
            Some(Action::Undo) => {
                if let Some(b) = self.chat_mut() {
                    b.undo();
                }
                vec![]
            }
            Some(Action::Redo) => {
                if let Some(b) = self.chat_mut() {
                    b.redo();
                }
                vec![]
            }
            Some(_) => vec![],
            None => {
                // Up on the first row and Down on the last row of the box walk the history; elsewhere they move the caret.
                let plain = key.modifiers.is_empty();
                if plain && key.code == KeyCode::Backspace && self.delete_token(true) {
                    return vec![];
                }
                if plain && key.code == KeyCode::Delete && self.delete_token(false) {
                    return vec![];
                }
                if plain && key.code == KeyCode::Up && self.caret_on_first_row() {
                    let text = self.expanded_chat_text().unwrap_or_default();
                    if let Some(recall) = self.history.prev(&text, self.draft_is_tainted()) {
                        return self.apply_recall(recall);
                    }
                }
                if plain
                    && key.code == KeyCode::Down
                    && self.caret_on_last_row()
                    && let Some(recall) = self.history.next()
                {
                    return self.apply_recall(recall);
                }
                if let Some(b) = self.chat_mut() {
                    b.handle_key(key);
                }
                vec![]
            }
        }
    }

    /// A box that was never typed in has one empty row, and the caret is on it.
    fn caret_on_first_row(&self) -> bool {
        self.chat_box().is_none_or(|b| b.cursor().0 == 0)
    }

    fn caret_on_last_row(&self) -> bool {
        self.chat_box()
            .is_none_or(|b| b.cursor().0 + 1 == b.lines().len())
    }

    /// The history puts `recall` in the box, and asks for the full prompt when the recall holds only the short form of an earlier run's
    /// (`earlier.rs`).
    fn apply_recall(&mut self, recall: Recall) -> Vec<Effect> {
        self.recalled = true;
        self.put_recall(&recall);
        self.earlier_wait(&recall)
    }

    /// `recall` is now the text of the box: tainted as it says (a recalled text never runs a command at once), and the popup, the chip
    /// and the preview of the old text are gone.
    fn put_recall(&mut self, recall: &Recall) {
        // The whole text of the box is replaced by text that holds no token.
        if let Some(p) = self.pastes_mut() {
            p.clear();
        }
        self.set_chat_text(&recall.text);
        self.armed = None;
        self.chip = None;
        self.popup_closed = None;
        if recall.tainted {
            self.taint();
        } else {
            self.untaint();
        }
    }

    /// Keys while Ctrl-R is open: letters and Backspace edit the query, Ctrl-R finds an older match, Enter takes the match into the box
    /// (tainted), Esc gives the draft back.
    fn hsearch_key(&mut self, key: &KeyEvent) -> Vec<Effect> {
        let held = key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        match key.code {
            KeyCode::Enter => {
                if let Some(search) = self.hsearch.take()
                    && let Some(recall) = self.history.accept_search(search)
                {
                    return self.apply_recall(recall);
                }
            }
            KeyCode::Esc => {
                // The box was not changed while the search was open: the draft is still there.
                self.hsearch = None;
            }
            KeyCode::Char('r') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if let Some(s) = self.hsearch.as_mut() {
                    s.older();
                }
            }
            KeyCode::Backspace if !held => {
                if let Some(s) = self.hsearch.as_mut() {
                    s.backspace();
                }
            }
            KeyCode::Char(c) if !held => {
                if let Some(s) = self.hsearch.as_mut() {
                    s.type_char(c);
                }
            }
            _ => {}
        }
        vec![]
    }

    /// Enter in the message box. A line that ends in a backslash continues (the backslash goes, a line starts); an Enter inside a burst
    /// is a line break, never a send; otherwise the line is sent.
    fn enter_in_box(&mut self) -> Vec<Effect> {
        let calm = self.calm;
        let Some(b) = self.chat_mut() else {
            return vec![];
        };
        let ends_in_backslash = b.char_before_cursor() == Some('\\');
        if ends_in_backslash {
            b.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        }
        if ends_in_backslash || !calm {
            b.newline();
            return vec![];
        }
        self.send_box()
    }

    /// Alt-Enter: the whole box is sent as chat exactly as typed. No command is read from it, no chip is
    /// offered, the command sink does not see it, and nothing is trimmed: a leading space, a `//` or a second line stay. A pasted block is
    /// put back, as for every send. Inside a burst it is a line break, like Enter, and a box with only blanks sends nothing.
    fn send_literal(&mut self) -> Vec<Effect> {
        if !self.calm {
            if let Some(b) = self.chat_mut() {
                b.newline();
            }
            return vec![];
        }
        let shown = self.chat_text().unwrap_or_default();
        if self
            .pastes_ref()
            .is_some_and(|p| !p.dangling(&shown).is_empty())
        {
            self.say("A pasted block in this message is gone: paste it again before sending.");
            return vec![];
        }
        let raw = self.expanded_chat_text().unwrap_or_default();
        if raw.trim().is_empty() {
            return vec![];
        }
        self.answer_with(&raw)
    }

    /// Sends the message box: the command sink looks at the trimmed line first; what it passes on goes to the router, which
    /// reads the text as typed.
    fn send_box(&mut self) -> Vec<Effect> {
        // The box holds the short form of an earlier run's prompt and the full one is on its way: nothing is sent (`earlier.rs`).
        if self.earlier_blocks_send() {
            return vec![];
        }
        let shown = self.chat_text().unwrap_or_default();
        // A token whose paste is gone (an edit brought its label back) is refused, not sent as plain text.
        if self
            .pastes_ref()
            .is_some_and(|p| !p.dangling(&shown).is_empty())
        {
            self.say("A pasted block in this message is gone: paste it again before sending.");
            return vec![];
        }
        let raw = self.expanded_chat_text().unwrap_or_default();
        let line = raw.trim().to_string();
        if line.is_empty() {
            // The title of a blocked run's box says that Enter retries it, so an empty box is answered too.
            return if self.run_is_blocked() {
                self.send_enter("").unwrap_or_default()
            } else {
                vec![]
            };
        }
        let sink = self.sink;
        match sink(self, &line) {
            Submit::Handled(effects) => {
                self.clear_chat();
                effects
            }
            Submit::Refused(reason) => {
                self.say(&reason);
                vec![]
            }
            Submit::Pass => match self.offer_chip(&line) {
                Some(effects) => effects,
                None => self.route_line(raw.trim_end()),
            },
        }
    }

    /// The router's reading of a sent line, acted on: chat answers the open question; a refusal goes to the result panel and the text
    /// stays; a start form fills the New run form; a word of the screen is handled here; a command runs at once or waits for its
    /// second Enter.
    fn route_line(&mut self, text: &str) -> Vec<Effect> {
        // A `//word` the engine advertises goes to the engine.
        if let Some(effects) = self.forward_engine_command(text) {
            return effects;
        }
        let ctx = RouteContext {
            focused_run: self.focused_run().map(str::to_string),
            tainted: self.draft_is_tainted(),
        };
        // Issue 1350: the line is read with the session watch's threshold of the file, as the shell reads it.
        let file = ham_core::command::FileInputs {
            no_progress_after_s: self.watch_no_progress_after_s,
        };
        let outcome = route_with_file(text, &ctx, &file);
        self.outcome_effects(outcome)
    }

    /// What the router's reading of a line (or of a chip's argv) does.
    fn outcome_effects(&mut self, outcome: RouteOutcome) -> Vec<Effect> {
        match outcome {
            RouteOutcome::Empty => vec![],
            RouteOutcome::Message { text, .. } => self.answer_with(&text),
            RouteOutcome::Refused { reason, .. } => {
                self.panel = Some(Panel::not_run("Nothing was sent", &reason));
                vec![]
            }
            RouteOutcome::StartForm { args } => {
                self.clear_chat();
                self.open_composer_with(&args)
            }
            RouteOutcome::Ui { word, args } => self.ui_word(word, &args),
            RouteOutcome::Incomplete { argv, missing, .. } => {
                // The command lacks one argument: its preview has a slot to type it in. Keys queued behind the Enter that
                // opened it are dropped, as for any preview.
                self.armed = Some(Armed::ask(argv, missing, (self.config_rev)()));
                self.asked();
                vec![]
            }
            command @ RouteOutcome::Command { .. } => self.command_outcome(&command),
        }
    }

    /// A parsed command: one that changes something waits for its second Enter, the rest run at once. A command that needs the terminal
    /// (`push`, `rules edit`) has a preview as well and, after its second Enter, hands the terminal to a child `ham` ([`Effect::RunTerminal`]).
    /// `update` is the exception: it runs from a shell, so every form of it goes to the runner at once, which answers with the line that says so.
    fn command_outcome(&mut self, outcome: &RouteOutcome) -> Vec<Effect> {
        // The first `config set` of a table key waits for its second Enter with the one-way-door note on the preview.
        let door = commands::door_preview(outcome, &ham_core::envnames::os_env);
        let outcome = door.as_ref().unwrap_or(outcome);
        // A typed follow-up names the target the screen already knows for its run; the line itself is untouched.
        let named = commands::name_continue_target(outcome, &|id| self.known_target(id));
        let outcome = named.as_ref().unwrap_or(outcome);
        // A cancel, a finish and a fresh session name the engine the run is on.
        let engined = commands::name_run_engine(outcome, &|id| {
            self.known_engine(id).map(|e| e.name.to_string())
        });
        let outcome = engined.as_ref().unwrap_or(outcome);
        let RouteOutcome::Command {
            argv,
            invocation,
            preview,
            ..
        } = outcome
        else {
            return vec![];
        };
        // `ham update` runs from a shell: the box asks for no second Enter before the runner's answer, the line that says so.
        if preview.is_some() && !matches!(invocation.command, Command::Update { .. }) {
            self.armed = Armed::new(outcome, self.key_ms, (self.config_rev)());
            // Keys that were queued behind the Enter that armed the preview must not answer it.
            self.asked();
            return vec![];
        }
        self.execute(invocation, argv)
    }

    /// The target of run `id` when the screen holds its summary: the run on screen, else a row of the run list. A run's target never changes.
    pub(super) fn known_target(&self, id: &str) -> Option<harness_protocol::target::RunTarget> {
        self.detail
            .as_ref()
            .filter(|d| d.summary.run_id == id)
            .map(|d| d.summary.target.clone())
            .or_else(|| {
                self.runs
                    .iter()
                    .find(|r| r.run_id == id)
                    .map(|r| r.target.clone())
            })
    }

    /// The engine of run `id` as far as the screen knows it. The run on screen: the engine its session named, before that the engine the
    /// service's answer names or this app started it on, else the default engine (`run_engine`). Any other run: the engine its row of the
    /// run list names (`answered_engine`), else the engine this app started it on; a run with neither is `None`.
    pub(super) fn known_engine(&self, id: &str) -> Option<&'static ham_core::engines::Engine> {
        if self.focused_run() != Some(id) {
            return self
                .answered_engine(id)
                .or_else(|| self.engine_started_on(id));
        }
        self.cached.as_ref().map(|_| self.run_engine())
    }

    /// Runs a command that is allowed to run: `watch` opens the run on this screen (the runner refuses it), the rest become
    /// [`Effect::RunCommand`] with a panel that says it is running. The box is emptied: the line was sent.
    fn execute(&mut self, invocation: &Invocation, argv: &[String]) -> Vec<Effect> {
        match &invocation.command {
            // `/engine <name>` chooses the engine of the runs this session starts; nothing is run.
            Command::Engine(EngineCommand {
                engine,
                action: EngineAction::Choose,
            }) => self.engine_word(std::slice::from_ref(engine)),
            // The router put the focused run into the argv when the line named none, so a confirmed `watch` never reads the live focus.
            // A watch with `--no-download` or `--once` (issues 1068, 1079) goes to the runner, which says they are for a shell.
            Command::Watch {
                run_id,
                no_download: false,
                once: false,
            } => {
                self.clear_chat();
                self.panel = None;
                match run_id {
                    Some(id) => self.open_from_box(id),
                    None => vec![],
                }
            }
            // Issue 1245: a session watch follows a session in a shell; the runner answers with the sentence that says so and starts nothing.
            Command::WatchSession(_) => {
                self.clear_chat();
                self.panel = Some(Panel::running(argv));
                vec![Effect::RunCommand {
                    invocation: invocation.clone(),
                    argv: argv.to_vec(),
                }]
            }
            // The editor and git's prompts need the terminal: the event loop hands it to a child `ham` (the in-process runner has none).
            // `ham update` is never handed over: it waits for runs and gives the terminal to setup for up to an hour, so it runs
            // from a shell, and the in-process runner answers with the line that says so.
            command
                if registry::effects_of(command).contains(registry::Effects::TERMINAL_HANDOFF)
                    && !matches!(command, Command::Update { .. }) =>
            {
                self.clear_chat();
                self.panel = Some(Panel::running(argv));
                vec![Effect::RunTerminal {
                    argv: argv.to_vec(),
                }]
            }
            _ => {
                self.clear_chat();
                self.panel = Some(Panel::running(argv));
                vec![Effect::RunCommand {
                    invocation: invocation.clone(),
                    argv: argv.to_vec(),
                }]
            }
        }
    }

    /// Opens a run from a word typed in the box and stays in typing mode, so the person can go on typing.
    fn open_from_box(&mut self, run_id: &str) -> Vec<Effect> {
        let effects = self.open_run(run_id);
        self.mode = Mode::Typing;
        effects
    }

    /// The words that belong to the screen itself.
    fn ui_word(&mut self, word: &str, args: &[String]) -> Vec<Effect> {
        match word {
            "help" => {
                let text = match args.first() {
                    Some(w) => registry::command_help(w)
                        .unwrap_or_else(|| registry::no_command_text(registry::entries(), w)),
                    None => format!("{}{}", self.engine_help(), registry::help_text()),
                };
                self.clear_chat();
                self.panel = Some(Panel::info("Commands", &text));
                vec![]
            }
            "new" => {
                self.clear_chat();
                self.open_composer()
            }
            // The router put the focused run into `args` when the line named none. A run id opens the run; other words open the search box.
            "open" if args.len() != 1 || !harness_protocol::common::is_ulid(&args[0]) => {
                self.clear_chat();
                self.panel = None;
                self.openbox_open(&args.join(" "));
                vec![]
            }
            "open" => args.first().map_or_else(Vec::new, |id| {
                self.clear_chat();
                self.panel = None;
                self.open_from_box(id)
            }),
            "engines" => {
                self.engines_panel();
                vec![]
            }

            "sessions" => {
                self.clear_chat();
                self.screen = Screen::Runs;
                vec![Effect::LoadRuns]
            }
            "now" => args
                .first()
                .map_or_else(Vec::new, |text| self.send_now(text)),
            "tag" => self.tag_word(args),
            "retry" => self.retry_word(args),
            "copy" => {
                self.clear_chat();
                self.copy_last_answer()
            }
            "export" => self.export_chat(args),
            "mouse" => self.mouse_word(args),
            "settings" => {
                self.clear_chat();
                self.panel = None;
                self.open_settings()
            }
            // A planned word never gets here: the router refuses it.
            _ => vec![],
        }
    }

    /// `/mouse [on|off]`: the mouse reports go on or off for this session, and nothing is written to the config file. The word
    /// alone says where the mouse stands. `HAMH_NO_MOUSE=1` keeps it off whatever is asked.
    fn mouse_word(&mut self, args: &[String]) -> Vec<Effect> {
        let want = match args {
            [] => None,
            [word] if word.eq_ignore_ascii_case("on") => Some(true),
            [word] if word.eq_ignore_ascii_case("off") => Some(false),
            _ => {
                self.panel = Some(Panel::not_run(
                    "ham /mouse",
                    "usage: /mouse [on|off]\n/mouse turns the mouse reports on or off for this session.\nIt does not change the config file; mouse = false there turns them off for good.",
                ));
                return vec![];
            }
        };
        self.clear_chat();
        let state = self.mouse;
        let stands = |on: bool| if on { "on" } else { "off" };
        let Some(want) = want else {
            let mut text = format!(
                "The mouse is {} for this session.\n/mouse on|off changes it for this session only; the config file is not touched.",
                stands(state.on)
            );
            if state.forced_off {
                text.push_str("\nHAMH_NO_MOUSE is set, so the mouse stays off until ham is started without it.");
            }
            self.panel = Some(Panel::info("Mouse", &text));
            return vec![];
        };
        if want && state.forced_off {
            self.panel = Some(Panel::info(
                "Mouse",
                "HAMH_NO_MOUSE is set, so the mouse stays off for this run of ham.\nUnset it and start ham again to use the mouse.",
            ));
            return vec![];
        }
        if want == state.on {
            self.panel = Some(Panel::info(
                "Mouse",
                &format!("The mouse is already {}.", stands(want)),
            ));
            return vec![];
        }
        self.mouse.on = want;
        // A drag that was under way, and a first click that waits for its second, belong to the mouse that is gone.
        self.pointer.reset();
        let text = if want {
            "The mouse is on for this session.\nClick a box to type in it, a run to select it, a fold to open it; the wheel scrolls.\nEvery click has a key. The config file is not touched."
        } else {
            "The mouse is off for this session.\nEvery click has a key (the footer lists them), and your terminal selects text again.\nThe config file is not touched; mouse = false there turns it off for good."
        };
        self.panel = Some(Panel::info("Mouse", text));
        vec![Effect::SetMouse { on: want }]
    }

    /// Copies `text` as the person chose it: cleaned and masked by [`copy::prepare`], then one [`Effect::Copy`]; text that cannot be
    /// copied says why in the notice row.
    pub(crate) fn copy_text(&mut self, text: &str) -> Vec<Effect> {
        match copy::prepare_within(text, self.copy_limit) {
            Ok(prepared) => vec![Effect::Copy(prepared)],
            Err(e) => {
                self.say(&e.to_string());
                vec![]
            }
        }
    }

    /// `/copy`: the last answer Cline wrote, as it stands now.
    fn copy_last_answer(&mut self) -> Vec<Effect> {
        let text = {
            let chat = self.chat.borrow();
            copy::last_answer(chat.model()).map(copy::block_text)
        };
        match text {
            Some(t) => self.copy_text(&t),
            None => self.copy_text(""),
        }
    }

    /// `y`: the selected block of the conversation; with none selected, the pull request link when the delivery card shows one (the card
    /// names the key); else the last answer. The link of the zip is a bearer link and is never copied.
    fn copy_key(&mut self) -> Vec<Effect> {
        let selected = {
            let chat = self.chat.borrow();
            chat.selected_id()
                .and_then(|id| chat.model().blocks.iter().find(|b| b.id == id))
                .map(copy::block_text)
        };
        if let Some(text) = selected {
            return self.copy_text(&text);
        }
        if let Some(url) = self.view().and_then(|v| v.pr_url) {
            return self.copy_text(&url);
        }
        let text = {
            let chat = self.chat.borrow();
            copy::last_answer(chat.model()).map(copy::block_text)
        };
        self.copy_text(&text.unwrap_or_default())
    }

    /// `/export [file]`: the conversation (not the cards of the screen) as Markdown, built here from the model and written by
    /// [`Effect::Export`]. A line that was pasted or recalled never writes a file.
    fn export_chat(&mut self, args: &[String]) -> Vec<Effect> {
        if self.draft_is_tainted() {
            self.panel = Some(Panel::not_run(
                "Export",
                "A pasted line does not write files. Type /export yourself.",
            ));
            return vec![];
        }
        let Some(run_id) = self.focused_run().map(str::to_string) else {
            self.say("There is no chat to export here.");
            return vec![];
        };
        let model = self.chat.borrow().conversation();
        if model.blocks.is_empty() {
            self.say("Nothing to export yet.");
            return vec![];
        }
        let now = self.now.unwrap_or(0);
        let (y, mo, d, h, mi, s) = utc_civil(now);
        let exported_at = format!(
            "{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC ({})",
            self.clock_text(now)
        );
        let stamp = format!("{y:04}{mo:02}{d:02}T{h:02}{mi:02}{s:02}Z");
        let model_name = self
            .view()
            .and_then(|v| v.direct_model_id().map(ham_core::render::model_name))
            .filter(|m| !m.is_empty());
        let content = export::to_markdown(
            &model,
            &export::Meta {
                run_id: &run_id,
                model: model_name.as_deref(),
                exported_at: &exported_at,
            },
        );
        self.clear_chat();
        vec![Effect::Export {
            run_id,
            arg: args.first().cloned(),
            stamp,
            content,
            blocks: model.blocks.len(),
        }]
    }

    /// The New run form with the values of a start line typed in the box. Nothing starts: the form's own Ctrl-S does that.
    fn open_composer_with(&mut self, args: &DirectArgs) -> Vec<Effect> {
        let effects = self.open_composer();
        if let Some(e) = args
            .engine
            .as_deref()
            .and_then(|w| ham_core::engines::choose(w).ok())
        {
            self.composer.engine = EnginePick {
                id: e.id,
                chosen: true,
            };
            // Issue 524: an engine's own rows are the Model list.
            self.repick_default_model();
        }
        let models = self.direct.models;
        let c = &mut self.composer;
        c.prompt.set_text(&args.prompt);
        match &args.target {
            TargetArg::Repo(t) => {
                c.kind = TargetKind::Repo;
                c.repo.set_text(&t.to_string());
            }
            TargetArg::NewRepo(t) => {
                c.kind = TargetKind::NewRepo;
                c.repo.set_text(&t.to_string());
            }
            TargetArg::S3Only => c.kind = TargetKind::S3Only,
        }
        c.base.set_text(args.base.as_deref().unwrap_or(""));
        c.options.set_text(&option_text(args));
        c.region.clone_from(&args.model_region);
        self.repick_default_model();
        // Issue 518: `--model latest` resolves as the shell does: the typed flag beats `HAMH_MODEL` and `default_model`, then the stage's
        // default or the list's default row decides (`models::choose` with the flag, [`Self::pick_typed_latest`]).
        if args
            .model
            .as_deref()
            .is_some_and(ham_core::models::is_latest)
        {
            // The app read the stage's defaults at start only when nothing set chooses the model. With `HAMH_MODEL` or `default_model` set it
            // holds none, so the line reads them now (once, for this line), as a start with `--model latest` in the shell does, and the pick
            // follows the answer. With several backends the form's own list of the picked backend serves the line: a list it holds at once,
            // a read of it that is out (the one this opening sent among them) when it answers, so no second read goes to the same stage.
            let mut stage = self.direct.stage_models.clone();
            let typed = args.model.clone().unwrap_or_default();
            if self.composer_stage_model().is_none()
                && self.reads_stage_for_latest
                && !ham_core::models::wants_stage_default(None, &self.direct.settings.prefs)
            {
                use super::backend_models::BackendList;
                let picked = self.backend_picked();
                let held = picked.as_ref().and_then(|a| self.backend_lists.get(a));
                if let Some(BackendList::Read(list)) = held {
                    stage = ham_core::models::StageModels::of_list(list);
                } else {
                    let reading = matches!(held, Some(BackendList::Reading));
                    self.latest_next += 1;
                    let id = self.latest_next;
                    self.latest_wait = Some(LatestWait {
                        id,
                        typed: typed.clone(),
                        backend: picked.clone().filter(|_| reading),
                    });
                    self.composer.notice = Some(format!("--model {typed}: {LATEST_READING}"));
                    let mut effects = effects;
                    if !reading {
                        effects.push(Effect::ReadLatestModels {
                            id,
                            backend: picked,
                        });
                    }
                    return effects;
                }
            }
            self.pick_typed_latest(&typed, &stage);
            return effects;
        }
        if let Some(m) = &args.model {
            match ham_core::models::resolve_given(models, m) {
                Ok(r) => {
                    if let Some(i) = models.models().iter().position(|x| x.id == r.model.id) {
                        self.pick_by_hand(i);
                        self.composer.direct.fallback = false;
                    }
                }
                Err(e) => self.composer.notice = Some(format!("--model {m}: {e}")),
            }
        }
        effects
    }

    /// Issue 518: the pick of a typed `--model latest` (`typed`, as typed) with the stage's default models `stage`, as
    /// the shell resolves it (`models::choose` with the flag, the form's engine and its agreement to AWS data review). Where that is the row the form opened on, the form keeps its own
    /// pick (its source and its Model box read as for a line without `--model`); where `HAMH_MODEL` or `default_model` had picked another
    /// row, the form moves to that default as a model named on the line, so a later repick of the defaults (a backend's list arriving) does
    /// not bring the stored choice back. A latest that resolves to no model this build can start is named, as a named model it cannot pick
    /// is, so the pick on the screen is never sent as if latest had chosen it.
    fn pick_typed_latest(&mut self, typed: &str, stage: &ham_core::models::StageModels) {
        let models = self.direct.models;
        let picked = choose_default(
            &self.direct,
            Some(typed),
            stage,
            self.form_engine(),
            self.form_agrees(),
        )
        .map(|(r, _)| models.models().iter().position(|x| x.id == r.model.id));
        match picked {
            Ok(Some(i)) => {
                // The typed latest chose this row: it is no fallback of a setting that names no model, whatever the form opened on.
                if i != self.composer.direct.index {
                    self.pick_by_hand(i);
                }
                self.composer.direct.fallback = false;
                self.composer.direct.note = None;
            }
            Ok(None) => {}
            Err(e) => {
                let why = format!("--model {typed}: {e}");
                self.composer.notice = Some(why.clone());
                // The shell refuses this start; Submit refuses it too until a model is picked by hand, so the pick on the screen is never
                // sent as if latest had chosen it.
                self.latest_refused = Some(why);
            }
        }
    }

    /// Issue 518: the answer to [`Effect::ReadLatestModels`]. The answer of the read the form waits for picks the stage's default of the
    /// form's engine; a read that failed leaves the stage out, as the shell does (a start resolves without the stage's list then), and the
    /// form says so. An answer of an earlier line, or one that comes after the form closed, changes nothing.
    fn latest_models_read(&mut self, id: u64, result: Result<ham_core::models::ModelList, String>) {
        let Some(wait) = self.latest_wait.take_if(|w| w.id == id) else {
            return;
        };
        self.latest_answer(&wait, result.as_ref());
    }

    /// Issue 518: the stage's list (or why it could not be read) that the typed latest of `wait` waited for: it picks that list's default of
    /// the form's engine, or the list's default row with a sentence on why.
    fn latest_answer(
        &mut self,
        wait: &LatestWait,
        result: Result<&ham_core::models::ModelList, &String>,
    ) {
        // A model picked by hand while the read was out stays, as it does when a backend's list arrives.
        if self.screen != Screen::Composer || self.composer.direct.source == PickSource::Here {
            return;
        }
        self.composer.notice = None;
        match result {
            Ok(list) => {
                let stage = ham_core::models::StageModels::of_list(list);
                self.pick_typed_latest(&wait.typed, &stage);
            }
            Err(why) => {
                self.pick_typed_latest(&wait.typed, &Default::default());
                if self.composer.notice.is_none() {
                    self.composer.notice = Some(format!(
                        "--model {}: the stage's default model could not be read ({}), so the form is on the default of its list",
                        wait.typed,
                        sanitize_line(why)
                    ));
                }
            }
        }
    }

    /// A question a key can confirm was just put up. Every place that puts one up calls this: the event loop then takes no key for an answer
    /// that was read before the frame of the question was on the screen.
    pub(crate) fn asked(&mut self) {
        if let Some(panel) = self.panel.as_ref().filter(|p| p.asks()) {
            self.question_panel = Some(panel.clone());
        }
        self.flush = self.questions() != 0;
    }

    /// The questions that a key can confirm and that a frame drawn now would show, one bit for each kind. A question that waits on another
    /// screen, or whose row or panel something else took, is not among them: no key reaches it, or the key asks it again. So a kind that was
    /// not on the last frame is new to the person, also when the question itself is old ([`super::inbox::Seen`]).
    pub(super) fn questions(&self) -> u16 {
        let in_a_panel = self.panel.as_ref().is_some_and(Panel::asks);
        let kinds = match self.screen {
            // The tag explorer and the open-anything box take every key while they are open.
            Screen::Runs if self.tags.open => [self.tags_asks(), false, false, false],
            _ if self.find_typing_text() => [false; 4],
            Screen::Runs => [self.resume_ask_shows(), false, false, false],
            Screen::Composer => [
                self.composer.sharing.is_some(),
                self.composer.help.is_some(),
                self.composer
                    .help
                    .as_ref()
                    .is_some_and(|h| h.suggestion.is_some()),
                false,
            ],
            Screen::Dashboard => [
                self.armed.is_some(),
                self.finish_ask_shows(),
                self.send_asks() && in_a_panel,
                self.tags_confirms() && in_a_panel,
            ],
            Screen::Settings => [self.settings.asks(), false, false, false],
            Screen::Artifacts | Screen::Models | Screen::Reply => [false; 4],
        };
        // Each screen has bits of its own, and so has the explorer, which stands over the Runs list. The warning about unsent text can come
        // on any screen.
        let place = match self.screen {
            Screen::Runs if self.tags.open => 0,
            Screen::Runs => 1,
            Screen::Settings => 2,
            Screen::Composer => 3,
            _ => 6,
        };
        let bits = (0..)
            .zip(kinds)
            .filter(|(_, up)| *up)
            .fold(0, |bits, (n, _)| bits | 1 << (place + n));
        bits | u16::from(self.quit_armed) << 15
    }

    /// The question of `f` waits and still stands on the row of the notices.
    fn finish_ask_shows(&self) -> bool {
        let asks = |n: &str| n.starts_with(ASK_FINISH);
        self.confirm_finish && self.notice.as_deref().is_some_and(asks)
    }

    /// The question of `R` waits and still stands on the row of the notices.
    fn resume_ask_shows(&self) -> bool {
        self.resume_ask
            .as_ref()
            .and_then(|ask| ham_core::resume::confirm_line(&ask.plan))
            .zip(self.runs_notice.as_deref())
            .is_some_and(|(line, notice)| notice.starts_with(&line))
    }

    /// Tells the event loop (once) that a question was just asked: the keys it has queued were read before the question was drawn.
    pub fn take_flush(&mut self) -> bool {
        std::mem::take(&mut self.flush)
    }

    /// The question that was asked came on the screen at `at`: the time in which a key does not confirm it runs from here, not from the key
    /// that asked it. The two are far apart when the frame waited for a slow terminal.
    pub(super) fn question_drawn_at(&mut self, at: Instant) {
        let now_ms = self.ms_at(at);
        if let Some(armed) = &mut self.armed {
            armed.appeared(now_ms);
        }
        if let Some(ask) = &mut self.resume_ask {
            ask.shown_ms = now_ms;
        }
        self.send_appeared(now_ms);
        self.tags_appeared(now_ms);
        self.settings.appeared(now_ms);
    }

    /// `at` on the app's own clock.
    fn ms_at(&self, at: Instant) -> u64 {
        u64::try_from(at.saturating_duration_since(self.epoch).as_millis()).unwrap_or(u64::MAX)
    }

    /// `key` was read at `at`, before the question was on the screen, and is dropped. A hotkey that was pressed again is not dropped without a
    /// word.
    pub(super) fn key_before_drawn(&mut self, key: &KeyEvent, at: Instant) {
        let now_ms = self.ms_at(at);
        if let (KeyCode::Char(c), Some(armed)) = (key.code, self.armed.as_mut())
            && key.kind != KeyEventKind::Release
        {
            armed.pressed_before_drawn(c, now_ms);
        }
    }

    /// A paste that was read before the question was on the screen: it answers nothing and the question stays. The slot of a preview and the
    /// form behind the question of AWS data review keep it; everywhere else it is refused with a word, behind a question that stands on the
    /// row of the notices. The keys right after it confirm nothing, as after any paste.
    pub(super) fn paste_before_drawn(&mut self, text: &str, at: Instant) {
        self.burst.paste(at);
        // A paste takes the warning about unsent text away, as everywhere (`handle_paste`); with no other question up it is a paste like any.
        self.quit_armed = false;
        if self.questions() == 0 {
            self.handle_paste(text.to_string());
            return;
        }
        let clean = clean_paste(text);
        let row = match self.screen {
            Screen::Dashboard if self.armed.as_mut().is_some_and(|a| a.slot_paste(&clean)) => {
                return;
            }
            Screen::Composer if self.composer.sharing.is_some() => {
                self.composer_paste(&clean);
                return;
            }
            Screen::Runs if self.tags.open => {
                self.tags_say(PASTE_EARLY);
                return;
            }
            Screen::Dashboard if self.finish_ask_shows() => &mut self.notice,
            Screen::Runs if self.resume_ask_shows() => &mut self.runs_notice,
            _ => {
                self.say(PASTE_EARLY);
                return;
            }
        };
        if let Some(question) = row
            && !question.contains(PASTE_EARLY)
        {
            question.push_str(" \u{b7} ");
            question.push_str(PASTE_EARLY);
        }
    }

    /// Sets the function that reads the revision of the config file; a preview freezes it and a command whose preview was made under
    /// another revision does not run. The process passes [`commands::config_revision`].
    pub fn set_config_revision(&mut self, revision: fn() -> u64) {
        self.config_rev = revision;
    }

    /// A key while a preview is up. `Some` when the key was the preview's (it ran the command, waited, or cancelled); `None` when it
    /// cancelled the preview and goes on to the box like any other key.
    fn armed_key(&mut self, key: &KeyEvent) -> Option<Vec<Effect>> {
        let armed = self.armed.as_ref()?;
        // A preview that waits for an argument takes every key into its slot.
        if armed.is_ask() {
            return Some(self.ask_key(key));
        }
        // The preview of a hotkey belongs to browse mode (its own key confirms it there): a key in the box withdraws it.
        if armed.gesture_key().is_some() {
            self.armed = None;
            return None;
        }
        let expects = armed.expected().is_some();
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let confirm = match key.code {
            KeyCode::Esc => ConfirmKey::Esc,
            KeyCode::Enter if key.modifiers.is_empty() => ConfirmKey::Enter,
            KeyCode::Backspace if expects && plain => ConfirmKey::Backspace,
            KeyCode::Char(c) if expects && plain => ConfirmKey::Char(c),
            // Alt and a letter would act as Esc then the letter, and Alt-Enter would send the box as chat; with a preview up either only
            // cancels the preview.
            KeyCode::Char(_) | KeyCode::Enter if key.modifiers.contains(KeyModifiers::ALT) => {
                self.armed = None;
                return Some(vec![]);
            }
            _ => {
                self.armed = None;
                return None;
            }
        };
        // A key inside a burst, or soon after a paste, cannot answer a preview; Esc always can.
        if !self.calm && confirm != ConfirmKey::Esc {
            return Some(vec![]);
        }
        let armed = self.armed.as_mut()?;
        let now = self.key_ms;
        let want = armed.expected().map(str::to_string);
        match armed.press(confirm, now) {
            ConfirmStep::Run => Some(self.run_armed()),
            ConfirmStep::Cancelled | ConfirmStep::Spent => {
                self.armed = None;
                Some(vec![])
            }
            ConfirmStep::Waiting(Wait::TypeAnswer) => {
                self.say(&format!(
                    "Type {}, then press Enter",
                    want.unwrap_or_default()
                ));
                Some(vec![])
            }
            ConfirmStep::Waiting(Wait::Mismatch) => {
                self.say(&format!(
                    "That is not {}: change what you typed, or Esc cancels",
                    want.unwrap_or_default()
                ));
                Some(vec![])
            }
            ConfirmStep::Waiting(_) => Some(vec![]),
        }
    }

    /// The second Enter was accepted: run what was previewed, unless the config file changed under it.
    fn run_armed(&mut self) -> Vec<Effect> {
        let Some(armed) = self.armed.take() else {
            return vec![];
        };
        if (self.config_rev)() != armed.rev() {
            self.panel = Some(Panel::not_run(
                &commands::command_title(armed.argv()),
                "The settings changed while the preview was open, so nothing ran. Press Enter to preview it again.",
            ));
            return vec![];
        }
        let Some(invocation) = armed.invocation().cloned() else {
            return vec![];
        };
        let argv = armed.argv().to_vec();
        self.execute(&invocation, &argv)
    }

    /// A key while the preview of a command waits for its missing argument: the slot takes the
    /// characters; Esc closes it and keeps the box; Enter, when calm, goes through the same parser as a typed line. An empty answer or a URL
    /// that carries a credential is refused in the slot and nothing runs; a good one makes the confirmation that asks for the last four
    /// characters of the run id.
    fn ask_key(&mut self, key: &KeyEvent) -> Vec<Effect> {
        match key.code {
            KeyCode::Esc => {
                self.armed = None;
            }
            KeyCode::Enter if key.modifiers.is_empty() => {
                // An Enter inside a burst, or soon after a paste, is not an answer.
                if self.calm {
                    return self.answer_ask();
                }
            }
            KeyCode::Enter => {
                self.armed = None;
            }
            _ => {
                if let Some(armed) = self.armed.as_mut() {
                    armed.slot_key(*key);
                }
            }
        }
        vec![]
    }

    /// The slot's Enter: the known words and what was typed go to the router's `complete`.
    fn answer_ask(&mut self) -> Vec<Effect> {
        let Some((argv, value)) = self
            .armed
            .as_ref()
            .and_then(Armed::answer)
            .map(|(argv, value)| (argv.to_vec(), value))
        else {
            return vec![];
        };
        match complete(&argv, &value) {
            RouteOutcome::Refused { reason, .. } => {
                if let Some(armed) = self.armed.as_mut() {
                    armed.refuse(&reason);
                }
                vec![]
            }
            outcome => {
                self.armed = None;
                self.outcome_effects(outcome)
            }
        }
    }

    /// A key of the search inside the chat: `/` opens the bar; while it is open every character is the query's (an `n` or a `q`
    /// too); Enter accepts, so that `n` and `N` walk the matches; Esc comes to the search first, and cancels or clears it. `None` for any
    /// other key, which is the screen's.
    fn search_key(&mut self, key: &KeyEvent) -> Option<Vec<Effect>> {
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT);
        if self.search.takes_text() {
            match key.code {
                KeyCode::Down => {
                    self.search_step(true);
                }
                KeyCode::Up => {
                    self.search_step(false);
                }
                KeyCode::Char('n') if ctrl => {
                    self.search_step(true);
                }
                KeyCode::Char('p') if ctrl => {
                    self.search_step(false);
                }
                KeyCode::Char('w') if ctrl => self.search_text(SearchKey::DeleteWord),
                KeyCode::Char('u') if ctrl => self.search_text(SearchKey::Clear),
                KeyCode::Char(c) if plain => self.search_text(SearchKey::Char(c)),
                KeyCode::Backspace => self.search_text(SearchKey::Backspace),
                KeyCode::Enter => self.search_text(SearchKey::Enter),
                KeyCode::Esc => self.search_text(SearchKey::Esc),
                // Any other key does nothing while the bar is open.
                _ => {}
            }
            return Some(vec![]);
        }
        if key.code == KeyCode::Esc && self.search.is_active() {
            self.search_text(SearchKey::Esc);
            return Some(vec![]);
        }
        if self.search.walks_matches() && plain {
            match key.code {
                KeyCode::Char('n') => return Some(self.search_step(true)),
                KeyCode::Char('N') => return Some(self.search_step(false)),
                _ => {}
            }
        }
        if key.code == KeyCode::Char('/') && plain {
            let chat = self.chat.get_mut();
            let area = chat.transcript_area();
            let search = &mut self.search;
            chat.with_state(|state, model| search.open(state, model, area));
            return Some(vec![]);
        }
        None
    }

    fn search_text(&mut self, key: SearchKey) {
        let chat = self.chat.get_mut();
        let search = &mut self.search;
        chat.with_state(|state, model| search.key(key, state, model));
    }

    fn search_step(&mut self, next: bool) -> Vec<Effect> {
        let chat = self.chat.get_mut();
        let search = &mut self.search;
        chat.with_state(|state, model| {
            if next {
                search.next(state, model);
            } else {
                search.prev(state, model);
            }
        });
        vec![]
    }

    /// A key in browse mode while a result panel is open: Esc closes it, the arrow keys scroll a long one, `o` opens the bearer link
    /// the command returned. `None` for any other key.
    fn panel_key(&mut self, key: &KeyEvent) -> Option<Vec<Effect>> {
        let panel = self.panel.as_mut()?;
        let overflows = panel.overflows();
        let page = panel.page();
        let has_link = panel.bearer().is_some();
        match key.code {
            KeyCode::Esc => {
                self.panel = None;
                Some(vec![])
            }
            KeyCode::Up if overflows => {
                panel.scroll_by(-1);
                Some(vec![])
            }
            KeyCode::Down if overflows => {
                panel.scroll_by(1);
                Some(vec![])
            }
            KeyCode::PageUp if overflows => {
                panel.scroll_by(-page);
                Some(vec![])
            }
            KeyCode::PageDown if overflows => {
                panel.scroll_by(page);
                Some(vec![])
            }
            // The link opens on the user's own key: unmodified, and not part of a burst.
            KeyCode::Char('o') if has_link && key.modifiers.is_empty() && self.calm => {
                let bearer = panel.bearer()?.clone();
                let program = crate::open::program(self.open_command.as_deref());
                self.notice = Some("opening the download link…".to_string());
                Some(vec![Effect::OpenBearer {
                    program,
                    bearer,
                    what: "download link",
                }])
            }
            KeyCode::Char('u') if has_link && key.modifiers.is_empty() && self.calm => {
                self.notice = Some(
                    "copying the link is not built yet: press o to open it in the browser"
                        .to_string(),
                );
                Some(vec![])
            }
            _ => None,
        }
    }

    /// The default route of a sent line: it answers the open question in the same Cline session (what `p` and Ctrl-S do), else the
    /// text stays in the box and the screen says that Cline is not waiting.
    fn answer_with(&mut self, line: &str) -> Vec<Effect> {
        // An open question is answered through the input route below; otherwise the run's state decides.
        if let Some(effects) = self.send_enter(line) {
            return effects;
        }
        let Some(q) = self.prelude(InstructAction::ContinueWithPrompt) else {
            return vec![];
        };
        // The refusal names the engine the run is on.
        if let Err(why) = check_text_for(Some(self.run_engine().id), line) {
            self.say(&why);
            return vec![];
        }
        // The answer is a sent message: a pending row shows it, and the conversation holds it once the service has taken it.
        self.clear_chat();
        let answer = InputAnswer {
            request_id: q.request_id,
            action: InstructAction::ContinueWithPrompt,
            text: Some(line.to_string()),
            model: None,
        };
        self.send_answer(answer, true)
    }

    /// The pastes of the focused run's draft, made on first use.
    fn pastes_mut(&mut self) -> Option<&mut PasteStore> {
        let id = self.focused_run()?.to_string();
        Some(self.pastes.entry(id).or_default())
    }

    fn pastes_ref(&self) -> Option<&PasteStore> {
        self.pastes.get(self.focused_run()?)
    }

    /// The text of the box as it will be read: every `[Pasted n lines]` token replaced by the text that was pasted.
    pub fn expanded_chat_text(&self) -> Option<String> {
        let text = self.chat_text()?;
        Some(match self.pastes_ref() {
            Some(p) => p.expand_all(&text),
            None => text,
        })
    }

    /// The character ranges of the tokens in the box, for drawing them apart.
    pub(crate) fn paste_marks(&self) -> Vec<std::ops::Range<usize>> {
        match (self.pastes_ref(), self.chat_text()) {
            (Some(p), Some(text)) => p.placeholders_in(&text),
            _ => Vec::new(),
        }
    }

    /// Ctrl-G: the draft, with every pasted block put back, goes to the user's editor. The loop runs it and answers with [`Msg::Edited`].
    fn start_edit(&mut self) -> Vec<Effect> {
        let text = self.expanded_chat_text().unwrap_or_default();
        vec![Effect::EditDraft { text }]
    }

    /// What the editor came to: another text replaces the box (its pastes are gone with the old text, and it is tainted as the editor's answer
    /// says); an unchanged draft or a cancelled edit leaves the box, with the editor's hint when it returned at once; an error goes to
    /// the notice row.
    fn edited(&mut self, result: Result<ham_core::editor::Report, String>) -> Vec<Effect> {
        use ham_core::editor::Outcome;
        match result {
            Err(why) => self.say(&why),
            Ok(report) => match &report.outcome {
                Outcome::Edited { text, tainted } => {
                    self.history.cancel();
                    if let Some(p) = self.pastes_mut() {
                        p.clear();
                    }
                    self.set_chat_text(text);
                    self.armed = None;
                    self.chip = None;
                    self.popup_closed = None;
                    if *tainted {
                        self.taint();
                    } else if text.is_empty() {
                        self.untaint();
                    }
                }
                Outcome::Unchanged => {
                    if let Some(hint) = report.hint() {
                        self.say(hint);
                    }
                }
                Outcome::Cancelled => {}
            },
        }
        vec![]
    }

    /// Tab: the placeholder under the caret becomes the text that was pasted, and the caret goes after it.
    fn expand_placeholder(&mut self) -> Vec<Effect> {
        let (Some(text), Some(caret)) =
            (self.chat_text(), self.chat_box().map(ChatBox::caret_index))
        else {
            return vec![];
        };
        if let Some(done) = self.pastes_ref().and_then(|p| p.expand_at(&text, caret))
            && let Some(b) = self.chat_mut()
        {
            b.set_text_caret(&done.text, done.caret);
        }
        vec![]
    }

    /// Backspace at the end of a token and Delete at the start of one take the whole token. `true` when one was taken.
    fn delete_token(&mut self, backward: bool) -> bool {
        let (Some(text), Some(caret)) =
            (self.chat_text(), self.chat_box().map(ChatBox::caret_index))
        else {
            return false;
        };
        let range = self.pastes_ref().and_then(|p| {
            if backward {
                p.token_ending_at(&text, caret)
            } else {
                p.token_starting_at(&text, caret)
            }
        });
        match (range, self.chat_mut()) {
            (Some(r), Some(b)) => {
                b.remove_chars(r);
                true
            }
            _ => false,
        }
    }

    fn clear_chat(&mut self) {
        // A line the box gave up because it was sent (a message or a command) is the newest entry of the history, with the text of its pastes.
        if let Some(text) = self.expanded_chat_text() {
            self.history.record(&text);
        }
        if let Some(p) = self.pastes_mut() {
            p.clear();
        }
        if let Some(b) = self.chat_mut() {
            b.clear();
        }
        self.armed = None;
        self.chip = None;
        self.chip_dismissed.clear();
        self.untaint();
    }

    /// The draft of the focused run holds pasted text.
    fn taint(&mut self) {
        if let Some(id) = self.focused_run().map(str::to_string) {
            self.tainted.insert(id);
        }
    }

    /// The draft of the focused run is clean again (the box was emptied).
    fn untaint(&mut self) {
        self.closed_banner = None;
        if let Some(id) = self.focused_run().map(str::to_string) {
            self.tainted.remove(&id);
        }
    }

    /// The message box of the focused run holds text that was pasted (or arrived as a burst of keys): every command in it shows its
    /// preview. A custom command sink that runs commands must apply the same rule.
    pub fn draft_is_tainted(&self) -> bool {
        self.focused_run()
            .is_some_and(|id| self.tainted.contains(id))
    }

    fn artifacts_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let n = match &self.artifacts {
            ArtifactList::Loaded(list) => list.len(),
            _ => 0,
        };
        match key.code {
            KeyCode::Char('q') => self.quit_request(),
            KeyCode::Esc => {
                self.screen = Screen::Dashboard;
                self.poll_effect()
            }
            KeyCode::Char('r') => {
                self.artifacts = ArtifactList::Loading;
                self.run_effect(|run_id| Effect::LoadArtifacts { run_id })
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.artifact_cursor = self.artifact_cursor.saturating_sub(1);
                vec![]
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.artifact_cursor + 1 < n {
                    self.artifact_cursor += 1;
                }
                vec![]
            }
            KeyCode::Enter => {
                let (Some(run_id), ArtifactList::Loaded(list)) =
                    (self.focused_run().map(str::to_string), &self.artifacts)
                else {
                    return vec![];
                };
                let Some(a) = list.get(self.artifact_cursor) else {
                    return vec![];
                };
                self.artifact_download = Some((local_name(&run_id, a), DownloadState::Pending));
                vec![Effect::DownloadArtifact {
                    run_id,
                    artifact_id: a.artifact_id.clone(),
                }]
            }
            _ => vec![],
        }
    }

    fn move_focus(&mut self, forward: bool) {
        let fields: Vec<Field> = FIELDS
            .into_iter()
            .filter(|f| match f {
                Field::Backend => self.backend_choices().len() >= 2,
                Field::Region => self.region_choice().is_some(),
                _ => true,
            })
            .collect();
        let i = fields
            .iter()
            .position(|f| *f == self.composer.focus)
            .unwrap_or(0);
        let n = fields.len();
        let j = if forward {
            (i + 1) % n
        } else {
            (i + n - 1) % n
        };
        self.composer.focus = fields[j];
    }

    /// A key while the composer holds an ask of the helper. Enter sends the start with the typed text, at once, whether or not
    /// the helper has answered. `s` sends the start with the suggestion as its prompt, and only once the last row of the suggestion has
    /// been on the screen (`help_panel.rs`): before that it starts nothing. Both send only when the key is calm (`burst.rs`), as the `y`
    /// of the question about AWS data review does: a key in a burst or right after a paste leaves the ask up and starts nothing,
    /// so a pasted text that holds an `s` or a line break cannot start a run. The first key of a burst is no exception:
    /// while the ask is up no letter is text ([`App::typing_text`]), so the event loop's entry holds an `s` as it holds Enter, and a
    /// key that follows inside the window makes it a key that is not calm. The arrow keys and the page keys scroll a suggestion that
    /// has more rows than the panel. Esc drops the ask and leaves the form as it was, and only when it is calm, as Ctrl-C does
    /// there (`key_to_screen`): inside a burst it does nothing and the ask stays, so the keys behind it in a pasted text never
    /// reach the form, where a later Ctrl-S or a line break on Submit would act. Every other key, Ctrl-S too, leaves the
    /// ask up and does nothing.
    fn help_key(&mut self, mut ask: HelpAsk, key: &KeyEvent) -> Vec<Effect> {
        let plain = key.modifiers.difference(KeyModifiers::SHIFT).is_empty();
        let end_seen = ask.suggestion.is_some() && ask.seen.get() != EndSeen::No;
        match key.code {
            KeyCode::Enter if key.modifiers.is_empty() && self.calm => self.send_start(ask.start),
            KeyCode::Char('s' | 'S') if plain && self.calm && end_seen => {
                if let Some(text) = ask.suggestion.take() {
                    ask.start.args.prompt = text;
                }
                self.send_start(ask.start)
            }
            KeyCode::Esc if self.calm => vec![],
            _ => {
                if key.modifiers.is_empty() {
                    self.help_scroll(&mut ask, key.code);
                }
                self.composer.help = Some(ask);
                vec![]
            }
        }
    }

    /// The arrow keys and the page keys on the panel of prompt help: they move the window onto a suggestion that has more rows than the
    /// panel, and keep it inside the suggestion. The room is the one of the last draw. Every other key moves nothing.
    fn help_scroll(&self, ask: &mut HelpAsk, code: KeyCode) {
        let Some(text) = ask.suggestion.as_deref() else {
            return;
        };
        let (width, rows) = self.help_room.get();
        let view = help_panel::view(text, &ask.start.args.prompt, width, rows, ask.offset);
        let page = isize::try_from(view.page()).unwrap_or(isize::MAX);
        ask.offset = match code {
            KeyCode::Up => view.moved(-1),
            KeyCode::Down => view.moved(1),
            KeyCode::PageUp => view.moved(-page),
            KeyCode::PageDown => view.moved(page),
            _ => view.first,
        };
    }

    /// The answer to an ask of the helper. It acts only when the composer holds that ask and shows no suggestion yet: an answer
    /// that comes after Esc, after Enter, after a newer ask or while the panel shows sends nothing and opens nothing.
    fn help_answered(&mut self, id: u64, answer: HelpAnswer) -> Vec<Effect> {
        let Some(ask) = self
            .composer
            .help
            .take_if(|a| a.id == id && a.suggestion.is_none())
        else {
            return vec![];
        };
        match answer {
            HelpAnswer::Suggestion(text) => {
                // The form on the screen has room for the whole suggestion: the frame that follows this answer shows it, so `s` may
                // send it. A longer one is scrolled to its end first.
                let (width, rows) = self.help_room.get();
                let whole =
                    help_panel::view(&text, &ask.start.args.prompt, width, rows, 0).end_shown();
                let seen = if whole { EndSeen::Fits } else { EndSeen::No };
                self.composer.help = Some(HelpAsk {
                    suggestion: Some(text),
                    offset: 0,
                    seen: std::cell::Cell::new(seen),
                    ..ask
                });
                self.asked();
                vec![]
            }
            HelpAnswer::Nothing => self.send_start(ask.start),
            HelpAnswer::Off => {
                self.help_off.insert(ask.start.backend.clone());
                self.send_start(ask.start)
            }
            HelpAnswer::Failed => {
                self.help_line = Some(HELP_FAILED_LINE.to_string());
                self.send_start(ask.start)
            }
            HelpAnswer::OldStage => {
                self.help_off.insert(ask.start.backend.clone());
                if !self.help_update_said {
                    self.help_update_said = true;
                    self.help_line = Some(HELP_OLD_STAGE_LINE.to_string());
                }
                self.send_start(ask.start)
            }
        }
    }

    /// A key while the composer asks about AWS data review. `y` sends the start again with the agreement for this run (the same nonce,
    /// so the same start) and with what the question showed: the start switches the account's mode first, and only while the account is in the
    /// state the person saw; `n` and Esc drop it with one line and send nothing; the arrow and page keys scroll a question that has more rows than its box, and any
    /// other key leaves the question as it is.
    fn sharing_answer(&mut self, ask: SharingAsk, key: &KeyEvent) -> Vec<Effect> {
        let plain = key.modifiers.difference(KeyModifiers::SHIFT).is_empty();
        match key.code {
            KeyCode::Char('y' | 'Y') if plain && self.calm => {
                let SharingAsk {
                    mut args,
                    nonce,
                    backend,
                    shown,
                    ..
                } = ask;
                args.provider_sharing = Some(true);
                self.composer.submitting = true;
                vec![Effect::SubmitAgreed {
                    args,
                    nonce,
                    backend,
                    shown,
                }]
            }
            KeyCode::Char('n' | 'N') if plain => {
                self.composer.error = Some(ham_core::sharing::declined(&ask.model, &ask.id));
                vec![]
            }
            KeyCode::Esc => {
                self.composer.error = Some(ham_core::sharing::declined(&ask.model, &ask.id));
                vec![]
            }
            _ => {
                if key.modifiers.is_empty() {
                    self.sharing_first = self.sharing_scrolled(&ask, key.code);
                }
                self.composer.sharing = Some(ask);
                vec![]
            }
        }
    }

    /// The first row of the question that shows after `code`: the arrow keys and the page keys move the window onto a question that has more
    /// rows than its box on the last frame, as they move the suggestion of prompt help; every other key moves nothing.
    fn sharing_scrolled(&self, ask: &SharingAsk, code: KeyCode) -> usize {
        let (width, rows) = self.sharing_room.get();
        let view = help_panel::text_view(&ask.question, width, rows, self.sharing_first);
        let page = isize::try_from(view.page()).unwrap_or(isize::MAX);
        match code {
            KeyCode::Up => view.moved(-1),
            KeyCode::Down => view.moved(1),
            KeyCode::PageUp => view.moved(-page),
            KeyCode::PageDown => view.moved(page),
            _ => view.first,
        }
    }

    /// Moves the composer's pick `by` selectable rows (clamped at the ends); `None` goes to the first or last.
    fn pick_model(&mut self, to: PickMove) {
        let rows: Vec<usize> = self
            .direct
            .models
            .models()
            .iter()
            .enumerate()
            .filter(|(_, m)| m.selectable())
            .map(|(i, _)| i)
            .collect();
        let at = rows
            .iter()
            .position(|i| *i == self.composer.direct.index)
            .unwrap_or(0);
        let next = match to {
            PickMove::Up => at.saturating_sub(1),
            PickMove::Down => (at + 1).min(rows.len().saturating_sub(1)),
            PickMove::First => 0,
            PickMove::Last => rows.len().saturating_sub(1),
        };
        if let Some(i) = rows.get(next) {
            // Issue 518: a key that picks a row is the user's pick, also when the row stays (Home or Up on the first row).
            self.pick_by_hand(*i);
        }
        self.composer.direct.saved = None;
        self.composer.direct.fallback = false;
        self.composer.region = None;
        // Issue 518: a key that picks a row is a pick by hand, also when the row stays: a typed latest no longer holds Submit.
        self.drop_typed_latest();
    }

    /// Issue 520: the New run screen shows the form with the focus on `field`. In the form view it only moves the focus when the screen came
    /// from the prompt view; a form already on the screen keeps its focus, as before.
    fn show_form_at(&mut self, field: Field) {
        if self.composer.view == ComposerView::Prompt {
            self.composer.view = ComposerView::Form;
            self.composer.focus = field;
        }
    }

    fn composer_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        self.composer.notice = None;
        if let Some(ask) = self.composer.help.take() {
            return self.help_key(ask, &key);
        }
        if let Some(ask) = self.composer.sharing.take() {
            return self.sharing_answer(ask, &key);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let prompt_view = self.composer.view == ComposerView::Prompt;
        match key.code {
            KeyCode::Esc => {
                self.screen = Screen::Runs;
                return vec![];
            }
            // Issue 520: in the prompt view a calm Tab shows the form with the focus where today's Tab from the Prompt goes (Target); a Tab
            // inside a burst (a paste without bracketed paste) shows nothing and moves nothing, so the rest of the text stays in the prompt.
            KeyCode::Tab if prompt_view => {
                if self.calm {
                    self.composer.view = ComposerView::Form;
                    self.composer.focus = Field::Prompt;
                    self.move_focus(true);
                }
                return vec![];
            }
            // Shift-Tab moves between the two fields the prompt view shows.
            KeyCode::BackTab if prompt_view => {
                self.composer.focus = if self.composer.focus == Field::Submit {
                    Field::Prompt
                } else {
                    Field::Submit
                };
                return vec![];
            }
            KeyCode::Tab => {
                self.move_focus(true);
                return vec![];
            }
            KeyCode::BackTab => {
                self.move_focus(false);
                return vec![];
            }
            KeyCode::Char('s') if ctrl => return self.submit(),
            _ => {}
        }
        // The text boxes take control and alt keys (word moves, delete a word, undo and redo, line start and end); the other fields
        // ignore them.
        let text_field = matches!(
            self.composer.focus,
            Field::Prompt | Field::Repo | Field::Base | Field::Options
        );
        if ctrl && !text_field {
            return vec![];
        }
        // `d` on the Model field writes the person's file: only a calm key does, never a key of a burst.
        let calm = self.calm;
        let c = &mut self.composer;
        match (c.focus, key.code) {
            (Field::Prompt, KeyCode::Enter) => c.prompt.newline(),
            (Field::Prompt, _) => {
                c.prompt.handle_key(key);
            }
            (Field::Repo, _) => {
                c.repo.handle_key(key);
            }
            (Field::Base, _) => {
                c.base.handle_key(key);
            }
            (Field::Options, _) => {
                let before = self.form_agrees();
                self.composer.options.handle_key(key);
                self.follow_agreement(before);
            }
            (Field::Target, KeyCode::Right | KeyCode::Char(' ')) => c.kind = c.kind.next(),
            (Field::Target, KeyCode::Left) => c.kind = c.kind.prev(),
            (Field::Target, KeyCode::Down) => self.pick_engine(true),
            (Field::Target, KeyCode::Up) => self.pick_engine(false),
            (
                Field::Backend,
                KeyCode::Right | KeyCode::Down | KeyCode::Char(' ') | KeyCode::Left | KeyCode::Up,
            ) => {
                self.pick_backend(!matches!(key.code, KeyCode::Left | KeyCode::Up));
                return self.backend_models_for_pick(false);
            }
            // `r` reads the picked backend's models again (issue 1271).
            (Field::Backend, KeyCode::Char('r')) if calm => {
                return self.backend_models_for_pick(true);
            }
            (Field::Region, code) => self.region_key(code),
            (Field::Model, KeyCode::Up | KeyCode::Left) => self.pick_model(PickMove::Up),
            (Field::Model, KeyCode::Down | KeyCode::Right) => self.pick_model(PickMove::Down),
            (Field::Model, KeyCode::Home | KeyCode::PageUp) => self.pick_model(PickMove::First),
            (Field::Model, KeyCode::End | KeyCode::PageDown) => self.pick_model(PickMove::Last),
            (Field::Model, KeyCode::Enter) => {
                // Confirms the model on the screen (see `DirectPick::fallback`): it is the user's pick from then on, so a list that arrives
                // later does not pick the defaults again, and it picks it by hand after a typed latest.
                self.pick_by_hand(self.composer.direct.index);
                self.composer.direct.fallback = false;
                self.drop_typed_latest();
            }
            (Field::Model, KeyCode::Char('d')) if calm => {
                if let Some(id) = self.chosen_model().map(str::to_string) {
                    self.composer.error = None;
                    return vec![Effect::SaveDefaultModel { model_id: id }];
                }
            }
            (Field::Submit, KeyCode::Enter) => return self.submit(),
            _ => {}
        }
        vec![]
    }

    /// The argv the composer stands for, parsed by `ham_core::command::parse`. The Options box adds the words of the options it takes.
    fn argv(&self) -> Result<Vec<String>, String> {
        let c = &self.composer;
        // Issue 1331 review: `--prompt -` reads standard input, which the form has none of; a typed prompt of a lone dash is refused as on the
        // command line.
        if c.prompt.text() == "-" {
            return Err(ham_core::command::LONE_DASH_PROMPT.to_string());
        }
        let mut v = vec!["--prompt".to_string(), c.prompt.text()];
        let (repo, base) = (c.repo.text(), c.base.text());
        match c.kind {
            TargetKind::Repo => v.extend(["--repo".to_string(), repo.trim().to_string()]),
            TargetKind::NewRepo => v.extend(["--new-repo".to_string(), repo.trim().to_string()]),
            TargetKind::S3Only => v.push("--s3-only".to_string()),
        }
        if !base.trim().is_empty() {
            v.extend(["--base".to_string(), base.trim().to_string()]);
        }
        v.extend(
            option_words(&c.options.text())?
                .into_iter()
                .filter(|w| w != CUSTOMER_CONTENT_FLAG),
        );
        Ok(v)
    }

    /// Whether the Options box marks the run as customer content.
    fn customer_content_marked(&self) -> bool {
        option_words(&self.composer.options.text())
            .is_ok_and(|words| words.iter().any(|w| w == CUSTOMER_CONTENT_FLAG))
    }

    /// The backend a start goes to and the refusal that stops it before any call: `Ok(None)` for a client with one backend.
    fn start_backend(&self) -> Result<Option<String>, String> {
        let choices = self.backend_choices();
        if choices.len() < 2 {
            // One backend leaves nothing to choose, but its declaration still decides whether a run marked as customer content may start; a
            // client that was told nothing about it counts as not declared, as on the command line.
            if self.customer_content_marked() {
                let (alias, safe) = self
                    .declared
                    .first()
                    .cloned()
                    .unwrap_or_else(|| (ham_core::backends::DEFAULT_ALIAS.to_string(), false));
                if !safe {
                    return Err(ham_core::backends::Local::CustomerContent { alias }.to_string());
                }
            }
            return Ok(None);
        }
        let Some(alias) = self.backend_picked() else {
            return Err(format!(
                "choose the backend for this run: Tab to the Backend field and pick one ({})",
                choices
                    .iter()
                    .map(|(a, _)| a.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        };
        if self.customer_content_marked() && choices.iter().any(|(a, safe)| *a == alias && !*safe) {
            return Err(ham_core::backends::Local::CustomerContent { alias }.to_string());
        }
        Ok(Some(alias))
    }

    /// The composer's Submit: the argv form of the same words (`--direct --model <id>`) goes through the parser, so the
    /// repository is checked as `ham` checks it; the chosen model travels as an explicit choice.
    ///
    /// This is the first half: every check the form can make, in the order it always made them. It returns the checked start, or sets the
    /// form's error (a model that cannot be named and a command that is no start return nothing, silently, as before).
    fn start_ready(&mut self) -> Option<HeldStart> {
        if let Some(why) = self.stage_engine_refusal() {
            self.composer.error = Some(why);
            return None;
        }
        let model = self.chosen_model().map(str::to_string)?;
        if self.composer.direct.fallback {
            let name = self.direct_view().map_or_else(String::new, |v| v.title);
            self.composer.error = Some(format!(
                "the model setting you made names no supported model, so the composer is on {name}; press Enter on the Model field to confirm it, or pick another, then send"
            ));
            // Issue 520: the prompt view has no Model field; the form shows it, with the focus there.
            self.show_form_at(Field::Model);
            return None;
        }
        let backend = match self.start_backend() {
            Ok(b) => b,
            Err(why) => {
                // With two backends and none picked the refusal names the Backend field, which the prompt view does not show.
                if self.backend_choices().len() >= 2 && self.backend_picked().is_none() {
                    self.show_form_at(Field::Backend);
                }
                self.composer.error = Some(why);
                return None;
            }
        };
        // Issue 1271: a model the picked backend's list refuses (absent, or a quota of 0 in its account) is refused here, with the stage's own
        // sentence, before any call.
        if let Some(why) = self
            .picked_backend_list()
            .zip(harness_protocol::common::Engine::new(self.composer.engine.id).ok())
            .and_then(|(list, engine)| {
                super::backend_models::refusal(list, engine, &model, self.form_region())
            })
        {
            self.composer.error = Some(why);
            return None;
        }
        let mut argv = match self.argv() {
            Ok(argv) => argv,
            Err(why) => {
                self.composer.error = Some(why);
                return None;
            }
        };
        argv.extend(["--direct".to_string(), "--model".to_string(), model]);
        if let Some(region) = &self.composer.region {
            argv.extend(["--model-region".to_string(), region.clone()]);
        }
        // The engine goes into the start when the person chose one, and when the box shows the stage's own default engine (issue 1065), which the
        // start does not read for itself: the file's `default_engine` decides otherwise, at the start.
        let alone = ham_core::engines::resolve_with_stage(None, self.file_engine.as_deref(), None)
            .map_or(ham_core::engines::default_engine().id, |(e, _)| e.id);
        if self.composer.engine.chosen || self.composer.engine.id != alone {
            argv.extend(["--engine".to_string(), self.composer.engine.id.to_string()]);
        }
        match parse(&argv) {
            Ok(inv) => match inv.command {
                Command::StartDirect(mut args) => {
                    // Issue 16: `--context` of the Options box is checked against the model and the engine on the screen, as the start
                    // checks it, so the refusal shows here and nothing is sent.
                    if let Some(why) = args.context.as_ref().and_then(|c| {
                        let id = args.model.as_deref()?;
                        let row = self.direct.models.models().iter().find(|m| m.id == id)?;
                        let engine = ham_core::engines::find(self.composer.engine.id)?;
                        ham_core::request::context_refusal(engine, row, c)
                    }) {
                        self.composer.error = Some(why);
                        return None;
                    }
                    let d = &self.direct;
                    // The Options box decides when it names rules; the settings the process started with fill in otherwise.
                    args.rules = args.rules.or_else(|| d.settings.rules.clone());
                    args.no_rules |= d.settings.no_rules;
                    let nonce = format!("{}-{}", self.nonce, d.started);
                    Some(HeldStart {
                        args,
                        nonce,
                        backend,
                    })
                }
                _ => None,
            },
            Err(e) => {
                let text = e.to_string();
                self.composer.error =
                    Some(text.strip_prefix("usage: ").unwrap_or(&text).to_string());
                None
            }
        }
    }

    /// The second half of the composer's Submit: the checked start goes out, with the prompt it holds.
    fn send_start(&mut self, start: HeldStart) -> Vec<Effect> {
        let HeldStart {
            args,
            nonce,
            backend,
        } = start;
        self.composer.error = None;
        self.composer.submitting = true;
        self.default_start = match self.composer.direct.source {
            PickSource::Default(s) if s.is_default() => self
                .direct
                .models
                .models()
                .iter()
                .find(|m| Some(&m.id) == args.model.as_ref())
                .map(|m| m.name.clone()),
            _ => None,
        };
        self.model_asked(args.model.clone());
        // The engine in the Engine box is the one this start runs on: chosen there, or what the file's `default_engine` gave.
        self.engine_asked(ham_core::engines::find(self.composer.engine.id));
        self.name_asked(&args.prompt);
        match backend {
            Some(backend) => vec![Effect::SubmitDirectOn {
                args,
                nonce,
                backend,
            }],
            None => vec![Effect::SubmitDirect { args, nonce }],
        }
    }

    /// The composer's Submit. An error the form can know shows at once, before any wait. With prompt help on, a prompt the
    /// helper is asked about and a backend that serves it, the checked start is held and the helper is asked once, whatever the length
    /// of the prompt; otherwise the start goes out as it always did.
    fn submit(&mut self) -> Vec<Effect> {
        // A key that began a burst is the first key of a paste: it starts no run. Ctrl-S and the Enter of the Submit field
        // never asked whether a key is calm, and a later key of a burst still starts the run here.
        if self.began_burst {
            return vec![];
        }
        if self.composer.prompt.text().trim().is_empty() {
            self.composer.error = Some("a prompt is required".into());
            return vec![];
        }
        self.help_line = None;
        // Issue 518: the form's model waits for the stage's default of a typed `--model latest`; the pick on the screen is not the one the
        // shell would start on.
        if let Some(wait) = &self.latest_wait {
            self.composer.notice = Some(format!("--model {}: {LATEST_READING}", wait.typed));
            return vec![];
        }
        // Issue 518: a typed latest the shell would refuse is refused here until a model is picked by hand.
        if let Some(why) = &self.latest_refused
            && self.composer.direct.source != PickSource::Here
        {
            self.composer.error = Some(format!("{why}; pick a model on the Model field"));
            self.show_form_at(Field::Model);
            return vec![];
        }
        let Some(start) = self.start_ready() else {
            return vec![];
        };
        let asks = self.prompt_help
            && !self.help_off.contains(&start.backend)
            && ham_core::prompthelp::worth_asking(&start.args.prompt);
        if !asks {
            return self.send_start(start);
        }
        self.help_next += 1;
        let id = self.help_next;
        let (prompt, backend) = (start.args.prompt.clone(), start.backend.clone());
        self.composer.error = None;
        self.composer.help = Some(HelpAsk {
            id,
            start,
            suggestion: None,
            offset: 0,
            seen: std::cell::Cell::new(EndSeen::No),
        });
        self.asked();
        vec![Effect::PromptHelp {
            id,
            prompt,
            backend,
        }]
    }

    pub fn update(&mut self, msg: Msg) -> Vec<Effect> {
        match msg {
            Msg::Runs(Ok(runs)) => {
                // A probe run is not the user's; `ham runs --probes` lists it.
                self.runs_error = None;
                self.runs_older = Older::No;
                self.tags_note_full_read();
                self.set_runs(runs);
                self.runs_notes_follow_list();
                self.alert_effects()
            }
            Msg::Runs(Err(e)) => {
                self.runs_error = Some(e);
                vec![]
            }
            Msg::RunsRead(Ok(read)) => {
                // Applied against the list held now, never a copy from when the request began: a timer read and a manual read can be in
                // flight together.
                self.runs_inflight = false;
                self.runs_error = None;
                self.tags_note_read(&read);
                self.runs_older_ends_with(&read);
                let merged = read.apply(&self.runs);
                self.set_runs(merged);
                self.runs_notes_follow_list();
                self.alert_effects()
            }
            Msg::RunsIndexed(Ok(IndexedRead { read, mut index })) => {
                // The tags of an edit that was answered while this read was out are newer than the read (`tags.rs`).
                self.tags_unpin(&mut index);
                self.runs_inflight = false;
                self.runs_error = None;
                self.tags_note_read(&read);
                self.runs_older_ends_with(&read);
                // A read of every page is the whole list: it replaces what was known. A read of the newest page lays over it.
                if matches!(read, RunsRead::All(_)) {
                    self.run_index.clear();
                }
                for e in index {
                    self.run_index.insert(e.run_id.clone(), e);
                }
                let merged = read.apply(&self.runs);
                self.set_runs(merged);
                self.runs_notes_follow_list();
                // The answer the compiled app gets for the 5 s timer's read and for a whole read that is one answer (a first page without a
                // next token, a client with several backends). A whole read whose first page has a next token sends `Msg::RunsNewest` and
                // `Msg::RunsOlder` instead. The bell and the notification for a run that starts to wait come from each of them by one rule:
                // the first read only seeds.
                self.alert_effects()
            }
            Msg::RunsIndexed(Err(e)) => {
                self.runs_inflight = false;
                self.runs_error = Some(e);
                vec![]
            }
            Msg::RunsNewest(IndexedRead { read, mut index }) => {
                // The newest page of a whole read, laid as a timer's page is laid, with one rule more: a held run that started after this
                // page was read stays on top (`lay_read`). The flag of the timer's read is the timer's: this message leaves it alone.
                self.tags_unpin(&mut index);
                self.runs_error = None;
                self.tags_note_read(&read);
                for e in index {
                    self.run_index.insert(e.run_id.clone(), e);
                }
                let merged = ham_core::runfilter::lay_read(&self.runs, read);
                self.set_runs(merged);
                self.runs_older = Older::Loading;
                self.runs_notes_follow_list();
                self.alert_effects()
            }
            Msg::RunsOlder(Ok(IndexedRead { read, mut index })) => {
                // The whole list of the read that sent `Msg::RunsNewest`. Noted first, before the claim is set: whether the list was whole,
                // the runs held and the creation time of the oldest of them.
                let was_whole = self.runs_whole();
                let held: HashSet<String> = self.runs.iter().map(|r| r.run_id.clone()).collect();
                let oldest = self.runs.last().map(|r| r.created_at.clone());
                let in_read: HashSet<String> = match &read {
                    RunsRead::All(runs) | RunsRead::First { runs, .. } => {
                        runs.iter().map(|r| r.run_id.clone()).collect()
                    }
                };
                self.tags_unpin(&mut index);
                self.runs_error = None;
                self.tags_note_read(&read);
                let merged = ham_core::runfilter::lay_read(&self.runs, read);
                // The read is the whole list: the run index forgets what it knew, but for the rows that stay on top of it.
                let stay: HashSet<&str> = merged
                    .iter()
                    .map(|r| r.run_id.as_str())
                    .filter(|id| !in_read.contains(*id))
                    .collect();
                self.run_index.retain(|id, _| stay.contains(id.as_str()));
                for e in index {
                    self.run_index.insert(e.run_id.clone(), e);
                }
                self.set_runs(merged);
                if !was_whole {
                    // The runs that the older pages show for the first time make no sound, as the first read of a session makes none:
                    // every run that was not held and is not newer than the oldest run held (every run, when none was held). A run that
                    // started meanwhile is newer than that and still rings; so does a held run that begins to wait.
                    let quiet: Vec<String> = self
                        .runs
                        .iter()
                        .filter(|r| !r.status.is_terminal() && !held.contains(&r.run_id))
                        .filter(|r| {
                            oldest.as_deref().is_none_or(|edge| {
                                ham_core::runfilter::not_after(&r.created_at, edge)
                            })
                        })
                        .filter_map(|r| {
                            r.needs_input
                                .as_ref()
                                .map(|n| format!("{}|{}", r.run_id, n.request_id))
                        })
                        .collect();
                    let refs: Vec<&str> = quiet.iter().map(String::as_str).collect();
                    self.alerts.seed_more(&refs);
                }
                self.runs_older = Older::No;
                self.runs_notes_follow_list();
                self.alert_effects()
            }
            Msg::RunsOlder(Err(e)) => {
                // A later page failed: the list stays. Over a part of the list the border and the note say that the older runs are missing,
                // and the reason is held with that state: the answer of another read says nothing about the older runs and
                // leaves it. Over a whole list (the read was a refresh) the words are those of every failed read.
                if self.runs_whole() {
                    self.runs_older = Older::No;
                    self.runs_error = Some(e);
                } else {
                    self.runs_older = Older::Failed(e);
                }
                self.runs_notes_follow_list();
                vec![]
            }
            Msg::Backends(view) => {
                self.backend_view = view;
                vec![]
            }
            Msg::StageModels { backend, result } => {
                self.stage_models_read(backend, result);
                vec![]
            }
            Msg::LatestModels { id, result } => {
                self.latest_models_read(id, result);
                vec![]
            }
            // Issue 1283: the newest answer replaces what was held; a read that failed (a stage before the route among them) holds nothing.
            Msg::Limits(result) => {
                self.limits = result.unwrap_or_default();
                vec![]
            }
            Msg::RunsRead(Err(e)) => {
                // A failed read keeps the held list and frees the timer for the next interval.
                self.runs_inflight = false;
                self.runs_error = Some(e);
                vec![]
            }
            Msg::Started(Ok(r)) => {
                // The prompt went out: the next `n` starts from an empty composer.
                self.composer = Composer::new(self.default_repo.as_deref(), &self.direct);
                self.direct.started += 1;
                self.model_started(&r.run_id);
                self.name_started(&r.run_id);
                self.engine_started(&r.run_id);
                let effects = self.open_run(&r.run_id);
                // The line of prompt help for this start: the helper failed, or the stage has no prompt help yet.
                if let Some(line) = self.help_line.take() {
                    self.say(&line);
                }
                // The stage holds the run in its queue until its update has ended.
                if r.waits_for_update {
                    self.say(crate::cli::UPDATE_WAIT_WORDS);
                }
                effects
            }
            Msg::PromptHelp { id, answer } => self.help_answered(id, answer),
            Msg::RunName { run_id, name } => {
                self.name_read(&run_id, name);
                vec![]
            }
            Msg::TagsEdited { origin, results } => self.tags_edited(origin, results),
            Msg::TagSynonyms { load, result } => {
                self.tags_synonyms_read(load, result);
                vec![]
            }
            Msg::TagSynonymsPartial {
                load,
                entries,
                partial,
            } => {
                self.tags_synonyms_partial(load, entries, partial);
                vec![]
            }
            Msg::DefaultSaved(result) => {
                let (d, p) = (&mut self.direct, &mut self.composer.direct);
                match result {
                    Ok(id) => {
                        let name = ham_core::models::resolve_given(d.models, &id)
                            .map_or(id.clone(), |r| r.model.name.clone());
                        let shadowed = d
                            .settings
                            .prefs
                            .env
                            .as_ref()
                            .is_some_and(|e| !e.trim().is_empty());
                        d.settings.prefs.config = Some(id);
                        p.saved = Some(if shadowed {
                            format!(
                                "Saved {name} as your default (config default_model). HAMH_MODEL is set and still wins until you unset it."
                            )
                        } else {
                            format!(
                                "Saved {name} as your default (config default_model); new composers open on it."
                            )
                        });
                    }
                    Err(e) => {
                        self.composer.error = Some(format!("could not save the default: {e}"));
                    }
                }
                vec![]
            }
            Msg::Started(Err(e)) => {
                self.composer.submitting = false;
                // Issue 1490: the start named the model of the form, so only the form knows that it was the default.
                self.composer.error = Some(match self.default_start.take() {
                    Some(name) => {
                        ham_core::sharing::with_ways_out(&e, &name, ham_core::sharing::BY_OPTION)
                    }
                    None => e,
                });
                self.help_line = None;
                vec![]
            }
            Msg::SharingAsk(ask) => {
                self.composer.submitting = false;
                self.composer.error = None;
                self.composer.sharing = Some(*ask);
                self.asked();
                self.sharing_first = 0;
                vec![]
            }
            Msg::StartedWith { response, note } => {
                self.sharing_notes
                    .insert(response.run_id.clone(), note.clone());
                // The line of prompt help for this start stands before the note of the start.
                let line = self.help_line.take();
                let fx = self.update(Msg::Started(Ok(response)));
                match line {
                    Some(line) => self.say(&format!("{line} {note}")),
                    None => self.say(&note),
                }
                fx
            }
            Msg::Pages(result) => {
                self.polling = false;
                match result {
                    Ok(pages) => {
                        self.plan.record(self.clock, &pages);
                        self.next_poll_at = self.clock + self.plan.interval();
                        self.dashboard_error = None;
                        self.link.on_ok(self.now_ms());
                        self.read_at = self.now;
                        self.read_clock = Some(self.clock);
                        if let Some(state) = &mut self.run {
                            for (shard, page) in pages {
                                if page.events.iter().all(|e| e.run_id == state.run_id()) {
                                    for e in &page.events {
                                        match e.event_type {
                                            EventType::RunCreated => {
                                                self.run_started = self
                                                    .run_started
                                                    .or_else(|| parse_utc_unix(&e.ts));
                                            }
                                            EventType::RunCompleted => {
                                                self.run_ended = parse_utc_unix(&e.ts);
                                            }
                                            EventType::TurnEnded => {
                                                self.turn_ids.insert(e.event_id.clone());
                                            }
                                            _ => {}
                                        }
                                    }
                                    state.apply_page(shard, page);
                                }
                            }
                        }
                        self.refresh();
                        let mut effects = self.track_input();
                        effects.extend(self.maybe_download());
                        // A run that ended paused or stalled while its screen was open: the held list is older than these events.
                        effects.extend(self.runs_catch_up());
                        // The totals are as of the last turn that ended: a turn that ends after the first read asks for them again.
                        let turns = self.turn_ids.len();
                        let asked = self.turns_asked.replace(turns);
                        if asked.is_some_and(|asked| turns > asked)
                            && let Some(run_id) = self.focused_run()
                        {
                            effects.push(Effect::LoadDetail {
                                run_id: run_id.to_string(),
                            });
                        }
                        effects
                    }
                    Err(e) => {
                        // A failed poll is tried again at the next tick.
                        self.next_poll_at = self.clock + TICK;
                        self.link.on_err(self.now_ms());
                        self.dashboard_error = Some(e);
                        vec![]
                    }
                }
            }
            Msg::Downloaded { run_id, result: r } => {
                // The zip of a run that is no longer on screen is on the disk and nowhere else: this card is another run's, and it asks for its own.
                if self.focused_run() != Some(run_id.as_str()) {
                    return vec![];
                }
                // A download that `d` started on a card that already had a zip: the earlier zip stays when this one fails.
                let earlier = match std::mem::replace(&mut self.download, DownloadState::None) {
                    DownloadState::Refresh(p) => Some(p),
                    _ => None,
                };
                self.download = match (r, earlier) {
                    (Ok(p), earlier) => {
                        self.link_expires = None;
                        if earlier.is_some() {
                            self.say_download(format!(
                                "saved {} (sha256 matched)",
                                p.path.display()
                            ));
                        }
                        self.read_tests(&p, earlier.is_none());
                        // The flow the run declared is read with it, once.
                        self.flow = (p.artifact.kind == harness_protocol::store::ArtifactKind::Zip)
                            .then(|| crate::flow::flow_word_of_zip(&p.path))
                            .flatten();
                        // Issue 1354: the check of the delivered head, read with it, once.
                        self.check = crate::flow::check_line_of_pulled(&p);
                        DownloadState::Done(p)
                    }
                    (Err(e), Some(earlier)) => {
                        self.say_download(format!("download failed: {e}"));
                        DownloadState::Done(earlier)
                    }
                    (Err(e), None) => DownloadState::Failed(e),
                };
                self.refresh();
                vec![]
            }
            Msg::Opened(r) => {
                let fallback = self.open_fallback.take();
                match r {
                    Ok(o) => {
                        if o.expires_at.is_some() {
                            self.link_expires = o.expires_at;
                        }
                        self.notice = Some(format!("opened the {} in your browser", o.what));
                        vec![]
                    }
                    // No browser opened the pull request link: it is copied on the same key press, so it can be pasted where a browser is.
                    Err(_) if fallback.is_some() => {
                        self.notice = Some(
                            "could not open a browser: copying the PR link instead".to_string(),
                        );
                        self.copy_prefix =
                            Some("could not open a browser: the PR link is copied. ".to_string());
                        self.copy_text(&fallback.unwrap_or_default())
                    }
                    Err(e) => {
                        self.notice = Some(open_failed_words(&e));
                        vec![]
                    }
                }
            }
            Msg::Cloned { run_id, result } => {
                if self.focused_run() == Some(run_id.as_str()) {
                    // The card shows the clone once the zip is on it; the notice row says how it ended either way.
                    self.clear_notice_starting(CLONING);
                    self.clone = match result {
                        Ok(c) => {
                            self.notice = Some(format!("cloned into {}", c.dir.display()));
                            CloneState::Done(c)
                        }
                        Err(e) => {
                            self.notice = Some(format!("clone failed: {e}"));
                            CloneState::Failed(e)
                        }
                    };
                }
                vec![]
            }
            Msg::Detail(r) => {
                if let Ok(d) = r
                    && self.focused_run() == Some(d.summary.run_id.as_str())
                {
                    self.detail = Some(*d);
                    // Issue 1151: the view on screen takes the reason the detail brings. Issue 1470: and its count of uploaded files.
                    if let Some(v) = self.cached.take() {
                        let reason = self.detail_reason(&v.run_id);
                        let uploads = self.detail_uploads(&v.run_id);
                        self.cached = Some(
                            v.with_status_reason(reason.as_deref())
                                .with_uploads(uploads),
                        );
                    }
                    // The prompt comes from the detail.
                    self.rebuild_chat();
                }
                vec![]
            }
            Msg::Artifacts(r) => {
                self.artifact_download = None;
                self.artifacts = match r {
                    Ok(list) => {
                        if self.artifact_cursor >= list.len() {
                            self.artifact_cursor = 0;
                        }
                        ArtifactList::Loaded(list)
                    }
                    Err(e) => ArtifactList::Failed(e),
                };
                vec![]
            }
            Msg::ArtifactPulled(r) => {
                let name = self
                    .artifact_download
                    .take()
                    .map(|(n, _)| n)
                    .unwrap_or_default();
                self.artifact_download = Some(match r {
                    Ok(p) => (name, DownloadState::Done(p)),
                    Err(e) => (name, DownloadState::Failed(e)),
                });
                vec![]
            }
            Msg::Cancelled(r) => {
                self.notice = Some(match r {
                    // With what the service recorded, the notice says that the cancel stands and what follows.
                    Ok(c) => match c
                        .cancel
                        .as_ref()
                        .and_then(ham_core::cancel_note::CancelNote::of)
                    {
                        Some(note) => format!(
                            "run {} {}. {}",
                            c.run_id,
                            status_word(c.status),
                            note.notice_line(&c.run_id)
                        ),
                        None => format!("run {} {}", c.run_id, status_word(c.status)),
                    },
                    Err(e) => e,
                });
                self.poll_effect()
            }
            Msg::Answered {
                run_id,
                request_id,
                result,
            } => self.answered(&run_id, &request_id, result),
            Msg::CommandDone { argv, out } => {
                // A resume that started by the command (`/resume <id>`, `/resume --all`, `R` on a run's screen) takes the card of a resume of
                // that run that did not start away, as one that started from the Runs screen does.
                // Issue 876: the runs it resumed are left out of every later plan of `R`, and the list is read again so it shows the new runs.
                let mut effects = Vec::new();
                if argv.first().is_some_and(|w| w == "resume") {
                    let started = ham_core::resume::started_run_ids(&out.lines());
                    for id in &started {
                        self.start_refusals.remove(id);
                        self.resumed_here.entry(id.clone()).or_default();
                    }
                    if !started.is_empty() {
                        effects.push(Effect::LoadRuns);
                    }
                }
                // The editor `e` opened on the Settings screen came back: the screen reads the file again; its panel is not for this screen.
                if let Some(effects) = self.settings.edit_done(&argv, &out) {
                    return effects;
                }
                self.panel = Some(Panel::done(&argv, &out));
                effects
            }
            Msg::Ext(done) => self.ext_done(done),
            Msg::Settings(done) => self.settings_done(done),
            Msg::UpdateLook {
                generation,
                outcome,
                source,
            } => self.update_looked(generation, outcome, source),
            Msg::UpdatePage { url, result } => self.update_page_opened(&url, result),
            Msg::Edited(result) => self.edited(result),
            Msg::Copied(result) => {
                let lead = self.copy_prefix.take();
                match (result, lead) {
                    (Ok(text), Some(lead)) => self.say(&format!("{lead}{text}")),
                    (Err(text), Some(_)) => self.say(&format!(
                        "could not open a browser, and the link could not be copied: {text}"
                    )),
                    (Ok(text) | Err(text), None) => self.say(&text),
                }
                vec![]
            }
            Msg::Exported(Ok(text) | Err(text)) => {
                self.say(&text);
                vec![]
            }
            Msg::Tests { run_id, words } => self.tests_read(&run_id, words),
        }
    }

    /// `C`: open the shared clone flow of `ham clone <run>` for the run on screen: the default directory, the path on the card when it is
    /// done, and the zip fetched by the flow itself when it is not on this machine yet. Nothing happens while a clone runs or after one succeeded
    /// (the card says where), and a failed clone may be tried again.
    fn clone_key(&mut self) -> Vec<Effect> {
        let run_id = self.focused_run().unwrap_or_default().to_string();
        let delivered = self.view().is_some_and(|v| v.zip.is_some())
            || matches!(self.download, DownloadState::Done(_));
        if !delivered {
            // A run that ended without a zip is told where its work is.
            self.notice = Some(
                ham_core::saved_copy::no_delivery(self.view().and_then(|v| v.status))
                    .unwrap_or_else(|| {
                        "nothing is delivered yet, so there is nothing to clone".to_string()
                    }),
            );
            return vec![];
        }
        match self.clone {
            CloneState::None | CloneState::Failed(_) => {
                self.clone = CloneState::Pending;
                self.notice = Some(CLONING.to_string());
                vec![Effect::Clone {
                    run_id,
                    cwd: self.clone_dir.clone(),
                }]
            }
            CloneState::Pending | CloneState::Done(_) => vec![],
        }
    }

    /// `o`: open the pull request in the browser; without one, a download link made now. The link is never put in a notice.
    fn open_key(&mut self) -> Vec<Effect> {
        let program = crate::open::program(self.open_command.as_deref());
        let Some(view) = self.view() else {
            return vec![];
        };
        self.open_fallback = None;
        if let Some(url) = view.pr_url.clone() {
            self.notice = Some("opening the PR link…".to_string());
            // If no browser opens it, the link is copied (the zip's bearer link is never copied).
            self.open_fallback = Some(url.clone());
            return vec![Effect::OpenUrl {
                program,
                url,
                what: "PR link",
            }];
        }
        match view.zip {
            Some(zip) => {
                self.notice = Some("opening the download link…".to_string());
                vec![Effect::OpenDownload {
                    program,
                    run_id: view.run_id.clone(),
                    artifact_id: zip.artifact_id,
                }]
            }
            None => {
                self.notice = Some(
                    ham_core::saved_copy::no_delivery(view.status).unwrap_or_else(|| {
                        "there is no link yet: nothing is delivered".to_string()
                    }),
                );
                vec![]
            }
        }
    }

    /// `d`: download the delivered zip again, through the code path of `ham pull` (a fresh link, ranged GETs, the SHA-256 check, a file
    /// that already verifies is kept). A zip on the card stays there while the new one comes.
    fn download_key(&mut self) -> Vec<Effect> {
        let Some(view) = self.view() else {
            return vec![];
        };
        if view.zip.is_none() {
            self.notice = Some(
                ham_core::saved_copy::no_delivery(view.status).unwrap_or_else(|| {
                    "nothing is delivered yet, so there is nothing to download".to_string()
                }),
            );
            return vec![];
        }
        let next = match std::mem::replace(&mut self.download, DownloadState::None) {
            DownloadState::Done(p) => DownloadState::Refresh(p),
            busy @ (DownloadState::Pending | DownloadState::Refresh(_)) => {
                self.download = busy;
                self.notice = Some(ZIP_DOWNLOADS.to_string());
                return vec![];
            }
            DownloadState::None | DownloadState::Failed(_) => DownloadState::Pending,
        };
        self.download = next;
        self.notice = None;
        vec![Effect::Download {
            run_id: view.run_id,
        }]
    }

    /// What the link keys can do now: `o` opens the pull request when the run has one, else the download link of a delivered zip; `d`
    /// needs a delivered zip.
    pub(crate) fn link_keys(&self) -> LinkKeys {
        let (pr, zip) = self
            .cached
            .as_ref()
            .map_or((false, false), |v| (v.pr_url.is_some(), v.zip.is_some()));
        LinkKeys { pr, zip }
    }

    /// On `delivery.ready` the zip downloads once, and once more with a report that came later (issue 1527).
    fn maybe_download(&mut self) -> Vec<Effect> {
        let Some(view) = self.view() else {
            return vec![];
        };
        match (&view.zip, &self.download) {
            (Some(_), DownloadState::None) if finished(&view) => {
                self.download = DownloadState::Pending;
                vec![
                    Effect::Download {
                        run_id: view.run_id.clone(),
                    },
                    Effect::LoadDetail {
                        run_id: view.run_id.clone(),
                    },
                ]
            }
            (None, _)
                if view.status == Some(harness_protocol::goal::GoalStatus::Blocked)
                    && self.tests.is_none() =>
            {
                self.tests = Some(String::new());
                vec![Effect::ReadTests {
                    run_id: view.run_id,
                }]
            }
            (_, DownloadState::Done(p)) if self.tests.as_deref() == Some(REPORT_COMES) => {
                self.take_report(p.clone())
            }
            _ => vec![],
        }
    }

    fn tests_read(&mut self, run_id: &str, words: Option<String>) -> Vec<Effect> {
        if self.focused_run() == Some(run_id) {
            // Issue 1541: after a failed read the next answer about the run asks again, until three have failed or the person opens the run again.
            self.tests_failed += u32::from(words.is_none());
            self.tests = words.or_else(|| (self.tests_failed > 2).then(String::new));
        }
        vec![]
    }

    /// The words of the `Tests` line, read from the zip `p` once and not on every redraw of the card. Issue 1527: a `first` zip that was
    /// made before the report was ready waits for the run's word that the report has ended.
    fn read_tests(&mut self, p: &Pulled, first: bool) {
        let report = crate::report::summary_of_pulled(p);
        if !report.as_ref().is_some_and(|r| r.not_ready()) {
            self.tests = report.as_ref().map(crate::report::screen_text);
        } else if first {
            self.tests = Some(REPORT_COMES.to_string());
        }
    }

    /// The `Tests` line as it is drawn. Issue 1541: a report that is not here once none can still run does not come; one that does is still taken.
    pub(crate) fn tests_line(&self) -> Option<String> {
        let waited = self.now.zip(self.run_ended).map(|(now, end)| now - end);
        if waited <= Some(REPORT_TAKES_S) || self.tests.as_deref() != Some(REPORT_COMES) {
            return self.tests.clone();
        }
        let run = self.run.as_ref().filter(|r| r.report_added().is_none());
        let Some(run_id) = run.map(RunState::run_id) else {
            return self.tests.clone();
        };
        Some(format!(
            "No result of the clean-checkout test report came; `ham pull {run_id}` downloads the newest zip."
        ))
    }

    /// How the download of a zip in place of another ended. Issue 1527: nobody pressed a key for the zip with the report, so the line of the
    /// person's last key stays, unless it says that the zip is downloading.
    fn say_download(&mut self, how: String) {
        let own = self.tests.as_deref() == Some(REPORT_DOWNLOADS);
        if own {
            self.tests = Some(REPORT_ENDED.to_string());
        }
        if !own || self.notice.as_deref() == Some(ZIP_DOWNLOADS) {
            self.notice = Some(how);
        }
    }

    /// Issue 1527: the report that followed the delivery has ended: the zip with it is downloaded, once, while `first` stays on the card.
    fn take_report(&mut self, first: Pulled) -> Vec<Effect> {
        let Some(packaged) = self.run.as_ref().and_then(RunState::report_added) else {
            return vec![];
        };
        if !packaged {
            self.tests = Some(REPORT_ZIP_NOT_MADE.to_string());
            return vec![];
        }
        self.tests = Some(REPORT_DOWNLOADS.to_string());
        self.download = DownloadState::Refresh(first);
        let run_id = self.focused_run().unwrap_or_default().to_string();
        vec![Effect::Download { run_id }]
    }
}

/// What `d` says while a zip downloads.
const ZIP_DOWNLOADS: &str = "the zip is already downloading";

/// Issue 1527: the `Tests` line of a run delivered before its report: until the report has ended, while the zip with it downloads, when that
/// failed, and when the stage could not make that zip.
const REPORT_COMES: &str =
    "The clean-checkout test report is not in this zip; its result comes here when it is ready.";
const REPORT_DOWNLOADS: &str =
    "The clean-checkout test report has ended; the zip with it is downloading.";
const REPORT_ENDED: &str = "The clean-checkout test report has ended; d downloads the zip with it.";
const REPORT_ZIP_NOT_MADE: &str = "The zip with the clean-checkout test report was not made.";
/// Issue 1541: more seconds than the states behind the delivery can take (`AwaitReport` to `ReportAdded` of `statemachines/direct.asl.json`). When
/// one of them failed for good, no event says so.
const REPORT_TAKES_S: i64 = 10 * 3_600;

/// The notice that asks for a second `c` (the run id follows) and the one that asks for a second `f`.
const ASK_CANCEL: &str = "press c again to cancel run ";

/// What the helper answered to an ask of prompt help, as the form reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelpAnswer {
    /// A clearer wording: the form shows it beside the typed text and the person chooses.
    Suggestion(String),
    /// The helper has nothing to add: the run starts with the typed text and no line.
    Nothing,
    /// The stage serves no prompt help: the run starts with the typed text, and that backend is not asked again until the app exits.
    Off,
    /// The helper failed or was slow: the run starts with the typed text and one line says so.
    Failed,
    /// The stage has no such route (a release before prompt help): the run starts, one line names `ham update`, once, and that backend
    /// is not asked again.
    OldStage,
}

/// The line of a run that started with the typed text because the helper failed or was slow.
pub const HELP_FAILED_LINE: &str = "Prompt help was not available; your prompt was sent as typed.";

/// The line, shown once, of a run on a stage that has no prompt help yet.
pub const HELP_OLD_STAGE_LINE: &str = "Prompt help needs a newer backend: run `ham update`.";

/// A start the composer has checked and not sent yet: what [`App::send_start`] sends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldStart {
    pub args: DirectArgs,
    pub nonce: String,
    /// The backend the start is aimed at, when the client holds several.
    pub backend: Option<String>,
}

/// The composer's ask of the helper while it waits for the answer or for the person's choice: the checked start it holds, and the
/// suggestion once there is one. Nothing is sent while it is up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HelpAsk {
    /// Counts up and is never used twice, so an answer finds its own ask or none.
    pub id: u64,
    pub start: HeldStart,
    /// The helper's suggestion: with it the panel shows, and `s` sends it once its last row has been on the screen.
    pub suggestion: Option<String>,
    /// The first row of the suggestion that the panel shows when the suggestion has more rows than the panel: the arrow keys and the
    /// page keys move it.
    pub offset: usize,
    /// Whether the last row of the suggestion has been on the screen. A draw sets it (it takes `&self`, hence the cell).
    pub seen: std::cell::Cell<EndSeen>,
}

/// The composer's question before a run on a model that needs AWS data review: the start it holds, and its words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharingAsk {
    /// The start as it was submitted. `y` sends it again with `--provider-sharing on` and the same nonce, so it is the same start.
    pub args: DirectArgs,
    pub nonce: String,
    /// The backend the start was aimed at, when the client holds several.
    pub backend: Option<String>,
    /// The model's display name and id, for the words of the answer `n`.
    pub model: String,
    pub id: String,
    /// The model, what AWS data review means, the account and the Region, and what ham changes there (`ham_core::sharing::ask_text`).
    pub question: String,
    /// What the question showed: `y` agrees to this, and the start that follows changes the account only while it is in this state.
    pub shown: ham_core::sharing::Shown,
}

/// The question `R` asks on the Runs screen: the plan it named and the time it was shown.
#[derive(Clone, Debug)]
pub(crate) struct ResumeAsk {
    pub plan: ham_core::resume::ResumePlan,
    pub shown_ms: u64,
}

/// The whole text of a Runs notice: `row` is the short notice on the note row; the panel above it shows `title` and each paragraph wrapped
/// to the width.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RunsDetail {
    pub(crate) row: String,
    pub(crate) title: String,
    pub(crate) paragraphs: Vec<String>,
}

/// The title of the Runs panel and of the card that hold a line of AWS data review.
pub(crate) const SHARING_TITLE: &str = "AWS data review";

/// What did not start from a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    Retry,
    FollowUp,
    Resume,
}

impl Refused {
    /// The title of the card.
    pub(crate) fn title(self) -> &'static str {
        match self {
            Refused::Retry => "retry did not start",
            Refused::FollowUp => "follow-up did not start",
            Refused::Resume => "resume did not start",
        }
    }

    /// What did not start, in the words of a notice.
    fn word(self) -> &'static str {
        match self {
            Refused::FollowUp => "follow-up",
            Refused::Retry => "retry",
            Refused::Resume => "resume",
        }
    }

    /// The notice off the Runs screen: the whole sentence when it fits [`NOTICE_COLUMNS`]. A longer one is cut to a short sentence, which
    /// points to the card above when `here` holds (the screen shows the run the start came from, which keeps the card) and names the run
    /// otherwise, because the card is on that run's screen only. `kept` says that the box of the run holds a text: a retry or a
    /// follow-up then ends with "your text is kept".
    fn notice(self, source: &str, why: &str, here: bool, kept: bool) -> String {
        let subject = match self {
            Refused::FollowUp => "the follow-up run",
            Refused::Retry => "the retry",
            Refused::Resume => "the resume",
        };
        let tail = if kept && self != Refused::Resume {
            "; your text is kept"
        } else {
            ""
        };
        let whole = format!("{subject} did not start: {why}{tail}");
        let short = format!("{subject} did not start (the card above says why){tail}");
        if ratatui::text::Span::raw(whole.as_str()).width() <= NOTICE_COLUMNS {
            whole
        } else if here {
            short
        } else {
            format!(
                "the {} of run {} did not start: open it to see why",
                self.word(),
                short_id(source)
            )
        }
    }

    /// The short notice on the Runs screen, above which the panel shows why.
    fn runs_row(self, source: &str) -> String {
        let source = sanitize_line(source);
        match self {
            Refused::Retry => format!("the retry of run {source} did not start"),
            Refused::FollowUp => format!("the follow-up of run {source} did not start"),
            Refused::Resume => format!("the resume of run {source} did not start"),
        }
    }
}

/// Why a start from a run did not start: the paragraphs of the run's card (the line of AWS data review, when the account was
/// switched first, then the reason).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub(crate) what: Refused,
    pub(crate) paragraphs: Vec<String>,
}

/// The widest notice the run screen's one notice row shows whole on the narrowest screen ham is made for.
pub(crate) const NOTICE_COLUMNS: usize = 80;

/// The first eight characters of a run id, made safe to print.
/// What the app says when the opener could not open a link: the opener's own sentence, which never holds the link.
fn open_failed_words(e: &str) -> String {
    format!("could not open the link: {e}")
}

fn short_id(id: &str) -> String {
    sanitize_line(id).chars().take(8).collect()
}
/// The notice while `C` clones: the shared flow fetches the zip first when it is not on this machine.
const CLONING: &str = "cloning… (the zip is fetched first when it is not on this machine)";
const ASK_FINISH: &str = "press f again to finish run ";

/// The notice when nothing waits for the user.
const NOT_WAITING: &str = "{engine} is not waiting for an answer from you.";

/// The status in the words of [`crate::api::ApiError`] for an answer of the service (`HTTP 409: ...`); `None` for any other failure.
fn status_of(e: &str) -> Option<u16> {
    e.strip_prefix("HTTP ")?.get(..3)?.parse().ok()
}

/// Why `action` cannot be chosen for `q`, in one line; `None` when it can.
pub(crate) fn refusal(q: &InputRequest, action: InstructAction) -> Option<String> {
    use InstructAction::{ContinueWithPrompt, TryModel};
    if q.offers(action) && !(action == TryModel && q.models.is_empty()) {
        return None;
    }
    Some(match action {
        ContinueWithPrompt if !q.can_continue => format!(
            "{} cannot take a message now: s starts a fresh session, f f finishes.",
            q.engine
        ),
        TryModel if !q.can_continue => format!(
            "Another model needs a live {} session: s starts a fresh one, f f finishes.",
            q.engine
        ),
        TryModel => "There is no other model to try for this run.".to_string(),
        _ => "That choice is not offered for this question.".to_string(),
    })
}

/// What the notice says once the server has queued an answer. Queued is not applied: Cline takes it at its next step.
fn sent_notice(engine: &str, action: InstructAction) -> String {
    let what = match action {
        InstructAction::ContinueWithPrompt => "Your message",
        InstructAction::NewSessionWithPrompt => "Your request for a fresh session",
        InstructAction::TryModel => "Your model choice",
        InstructAction::Finish => "Your request to finish",
    };
    format!("{what} was sent to the run; waiting for {engine} to take it.")
}

/// The notice that keeps the end of a question on the dashboard after its card is gone. `engine` is the display name of the run's
/// engine.
fn outcome_words(how: &str, engine: &str) -> Option<String> {
    let words = match how {
        "answered:continue_with_prompt" => {
            return Some(format!("answered: message sent to {engine}"));
        }
        "answered:new_session_with_prompt" => "answered: fresh session",
        "answered:try_model" => "answered: other model",
        "finish" | "answered:finish" => "answered: finish",
        "expired" => "window closed: nobody answered",
        "cancelled" => "the run was cancelled",
        "deadline" => "the run reached its time limit",
        "superseded" => "the question was replaced by a newer one",
        "recovered" => "model routes answer again",
        _ => return None,
    };
    Some(words.to_string())
}

/// The answer keys and the typing screen.
impl App {
    /// The open question that wants an answer. The outage notice (`blocking: false`) is not one.
    pub(crate) fn question(&self) -> Option<&InputRequest> {
        let v = self.cached.as_ref()?;
        // A blocked run has no session left to take an answer: a question it asked before it ended is not waiting.
        if v.status == Some(harness_protocol::goal::GoalStatus::Blocked) {
            return None;
        }
        v.input.waiting()
    }

    /// True (with a notice) while an answer is on its way: the server has it, and the run's events do not show Cline took it yet.
    fn answer_pending(&mut self) -> bool {
        let open = self.question().map(|q| q.request_id.clone());
        let out = |a: &send::AnswerRow| a.is_out() && Some(&a.answer.request_id) == open.as_ref();
        if self.resending.is_some() || self.send.answers.iter().any(out) {
            self.notice = Some("Your answer is being sent.".into());
            return true;
        }
        // Issue 1519: the service may hold it, and a question takes one answer.
        if open.as_ref().is_some_and(|id| self.answer_is_unsure(id)) {
            self.notice = Some(format!("Your answer is {}.", send::ON_ITS_WAY));
            return true;
        }
        let waiting = self.answer_waiting();
        if waiting {
            // The notice names the engine of the run.
            let engine = self.question().map_or_else(
                || ham_core::engines::default_engine().name.to_string(),
                |q| q.engine.clone(),
            );
            self.notice = Some(format!(
                "Your answer is on its way: wait for {engine} to take it."
            ));
        }
        waiting
    }

    /// The seconds left in the open question's window, from the app's clock; `None` before the clock is set.
    pub(crate) fn secs_left(&self, q: &InputRequest) -> Option<i64> {
        q.secs_left_at(self.now?)
    }

    /// True while an answer was queued and Cline has not shown it took it.
    pub(crate) fn answer_waiting(&self) -> bool {
        let open = self.question().map(|q| &q.request_id);
        self.send.answers.iter().any(|a| {
            Some(&a.answer.request_id) == open
                && a.phase == send::AnswerPhase::Taken
                && self.clock.saturating_sub(a.sent) < ACK_WAIT
        })
    }

    fn prelude(&mut self, action: InstructAction) -> Option<InputRequest> {
        let Some(q) = self.question().cloned() else {
            // Issue 1375: a question that has an answer says where that is.
            let answered = self
                .cached
                .as_ref()
                .and_then(|v| v.input.answered())
                .map(|a| format!("The last question was {}.", a.phrase));
            self.notice = Some(answered.unwrap_or_else(|| self.engine_say(NOT_WAITING)));
            return None;
        };
        if let Some(why) = refusal(&q, action) {
            self.notice = Some(why);
            return None;
        }
        if self.answer_pending() {
            return None;
        }
        Some(q)
    }

    fn open_reply(&mut self, action: InstructAction) -> Vec<Effect> {
        if let Some(q) = self.prelude(action) {
            self.begin_reply(&q, action, None);
        }
        vec![]
    }

    /// Opens the typing screen for `request_id`; the text of the same question and action is kept.
    fn begin_reply(&mut self, q: &InputRequest, action: InstructAction, model: Option<String>) {
        let request_id = q.request_id.as_str();
        let keep = self.reply.as_ref().is_some_and(|r| {
            r.request_id == request_id
                && r.action == action
                && r.model == model
                && r.closed.is_none()
        });
        if keep {
            if let Some(r) = &mut self.reply {
                r.error = None;
            }
        } else {
            self.leave_reply();
            self.reply = Some(Reply {
                action,
                request_id: request_id.to_string(),
                text: String::new(),
                model,
                title: q.title.clone(),
                last_words: q.last_message.clone(),
                error: None,
                sending: false,
                closed: None,
            });
        }
        self.notice = None;
        self.screen = Screen::Reply;
    }

    /// `s` on the Runs list and `/settings`: the Settings screen opens over this one and asks for the file; Esc comes back.
    fn open_settings(&mut self) -> Vec<Effect> {
        // The built-in list: a composer left on an engine with its own models holds that engine's rows, which `default_model` does not take.
        self.settings.open(self.screen, self.direct.base_models);
        self.screen = Screen::Settings;
        vec![Effect::Settings(settings::Job::Load)]
    }

    fn settings_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let cx = settings::Cx {
            now_ms: self.key_ms,
            calm: self.calm,
        };
        let asked_before = self.settings.asks();
        let (effects, exit) = self.settings.key(key, &cx);
        if self.settings.asks() && !asked_before {
            self.asked();
        }
        match exit {
            settings::Exit::Stay => effects,
            settings::Exit::Back => {
                self.screen = self.settings.back();
                effects
            }
            settings::Exit::Quit => self.quit_request(),
        }
    }

    /// The answer of the Settings screen's work. A key it wrote that the running app reads takes effect now: the bell and the notification,
    /// the model and the repository the next composer opens with, and `default_engine` for the Engine box, `/engine` and
    /// the composer. The rest apply to the next run or after a restart, as their rows say.
    fn settings_done(&mut self, done: settings::Done) -> Vec<Effect> {
        let Some(key) = self.settings.done(done) else {
            return vec![];
        };
        // A write of the source or of the switch of the update notice: the notice goes at once and the app looks again.
        let effects = if matches!(key, SettingKey::UpdateSource | SettingKey::UiUpdateNotice) {
            self.update_settings_changed()
        } else {
            vec![]
        };
        let Some(snap) = self.settings.snapshot() else {
            return effects;
        };
        let (notify, bell, mascot) = (snap.notify, snap.bell, snap.mascot);
        let snap_motion = snap.mascot_motion;
        let snap_layout = snap.new_run_layout;
        let snap_help = snap.prompt_help;
        let (model, repo) = (snap.default_model.clone(), snap.default_repo.clone());
        let engine = snap.default_engine.clone();
        let quiet = snap.watch_no_progress_after_s;
        let (agrees, allowed) = (snap.provider_sharing, snap.allowed_models.clone());
        let row = snap.rows.iter().find(|r| r.key == key);
        let in_file = row.and_then(|r| r.in_file.clone());
        match key {
            SettingKey::UiNotify => self.set_notify(notify),
            SettingKey::UiBell => self.set_bell(bell),
            SettingKey::RunPromptHelp => self.set_prompt_help(snap_help),
            SettingKey::TagsMeaningSearch => self.set_meaning_search(snap.meaning_search),
            SettingKey::UiMascot => self.head = Head::for_mode(mascot, self.env_look),
            SettingKey::UiMascotMotion => self.set_mascot_motion(snap_motion),
            SettingKey::UiNewRunLayout => self.set_new_run_layout(snap_layout),
            SettingKey::RunModelRegion => self.set_model_region(in_file),
            SettingKey::DefaultModel => self.direct.settings.prefs.config = model,
            // Issue 1490: the agreement to AWS data review and the approved list decide the default model of the form and its line, as a restart would.
            SettingKey::RunProviderSharing | SettingKey::RunAllowedModels => {
                self.set_review_choice(agrees, allowed);
            }
            // Issue 524: `default_engine` reaches the Engine box, `/engine` and the composer now, as a restart would.
            SettingKey::DefaultEngine => {
                self.set_default_engine(engine.as_deref());
                if !self.composer.engine.chosen {
                    self.composer.engine = self.initial_engine_pick();
                    self.repick_default_model();
                }
            }
            // Issue 1350: a typed session watch reads the new threshold now, as a shell started afterwards would.
            SettingKey::RunWatchNoProgressAfterMinutes => self.set_watch_no_progress_after_s(quiet),
            SettingKey::DefaultRepo => {
                // The box of the New run form follows while it still holds the old prefill; text the person typed there stays.
                let was = self.default_repo.clone().unwrap_or_default();
                if self.composer.repo.text() == was {
                    self.composer
                        .repo
                        .set_text(repo.as_deref().unwrap_or_default());
                }
                self.default_repo = repo;
            }
            _ => {}
        }
        effects
    }

    fn open_models(&mut self) -> Vec<Effect> {
        if self.prelude(InstructAction::TryModel).is_some() {
            self.model_cursor = 0;
            self.notice = None;
            self.screen = Screen::Models;
        }
        vec![]
    }

    fn models_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(q) = self.question().cloned() else {
            self.screen = Screen::Dashboard;
            return vec![];
        };
        let last = q.models.len().saturating_sub(1);
        match key.code {
            KeyCode::Esc => self.screen = Screen::Dashboard,
            KeyCode::Up | KeyCode::Char('k') => {
                self.model_cursor = self.model_cursor.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.model_cursor = (self.model_cursor + 1).min(last);
            }
            KeyCode::Enter => {
                if let Some(m) = q.models.get(self.model_cursor) {
                    let pick = Some(m.id.clone());
                    self.begin_reply(&q, InstructAction::TryModel, pick);
                }
            }
            _ => {}
        }
        vec![]
    }

    fn reply_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(r) = self.reply.as_mut() else {
            self.screen = Screen::Dashboard;
            return vec![];
        };
        // The warning about unsent text ends with the next key.
        r.error.take_if(|e| e == UNSENT_NOTICE);
        match key.code {
            KeyCode::Esc => {
                // The question stays open and the text stays with it; the text of a closed one goes to the message box.
                if r.closed.is_some() && !r.sending {
                    self.leave_reply();
                }
                self.screen = Screen::Dashboard;
                return vec![];
            }
            KeyCode::Char('s') if ctrl => return self.send_reply(),
            _ => {}
        }
        if ctrl || r.sending || r.closed.is_some() {
            return vec![];
        }
        match key.code {
            KeyCode::Enter => r.text.push('\n'),
            KeyCode::Backspace => {
                r.text.pop();
            }
            KeyCode::Char(c) => r.text.push(c),
            _ => return vec![],
        }
        r.error = None;
        vec![]
    }

    /// Issue 1519: the typing screen gives its text up (its question is closed, another run or another action takes its place): it goes to the message box
    /// of its run, unless it was sent and has not come back.
    fn leave_reply(&mut self) {
        let Some(r) = self.reply.take() else {
            return;
        };
        let run = self.focused_run().map(str::to_string);
        if let Some(run) = run
            && !r.text.trim().is_empty()
            && !self.answer_is_out(&r.request_id, r.text.trim())
        {
            self.restore_text_of(&run, r.text.trim());
        }
    }

    /// Ctrl-S on the typing screen: checks the text the way the server will and sends it.
    fn send_reply(&mut self) -> Vec<Effect> {
        // A Ctrl-S that began a burst is the first key of a paste: it sends nothing. A later key of a burst still sends here.
        if self.began_burst {
            return vec![];
        }
        let open = self.question().map(|q| q.request_id.clone());
        // The refusal of a text names the engine the run is on.
        let engine = self.run_engine().id;
        let Some(r) = self.reply.as_mut() else {
            return vec![];
        };
        if r.sending || r.closed.is_some() {
            return vec![];
        }
        if open.as_deref() != Some(r.request_id.as_str()) {
            r.closed = Some("it is no longer open".into());
            return vec![];
        }
        let text = r.text.trim().to_string();
        // The server's rule for a text, checked before anything is sent (ham_core::input::check_text_for): a message needs some text of at most
        // 262,144 bytes; the text of a fresh session or a model switch is optional but has the same limit.
        if (r.action == InstructAction::ContinueWithPrompt || !text.is_empty())
            && let Err(why) = check_text_for(Some(engine), &text)
        {
            r.error = Some(why);
            return vec![];
        }
        r.sending = true;
        r.error = None;
        let answer = InputAnswer {
            request_id: r.request_id.clone(),
            action: r.action,
            text: (!text.is_empty()).then_some(text),
            model: r.model.clone(),
        };
        self.send_answer(answer, false)
    }

    /// The first `f`: asks for the second, like `c` before a cancel.
    fn ask_finish(&mut self) -> Vec<Effect> {
        if self.prelude(InstructAction::Finish).is_some() {
            self.confirm_finish = true;
            self.asked();
            self.notice = self
                .focused_run()
                .map(|r| format!("{ASK_FINISH}{r} with what exists"));
        }
        vec![]
    }

    /// The second `f`: finish the run with what exists.
    fn finish_run(&mut self) -> Vec<Effect> {
        let Some(q) = self.prelude(InstructAction::Finish) else {
            return vec![];
        };
        self.notice = None;
        let answer = InputAnswer {
            request_id: q.request_id,
            action: InstructAction::Finish,
            text: None,
            model: None,
        };
        self.send_answer(answer, false)
    }

    /// The server's reply to [`Effect::Answer`], the first one or that to a repeat (the same answer once more is one answer). A refusal gives the typed
    /// text back, into the box of its run, and shows the server's plain message; after any other failure the typed answer stays on its way (issue
    /// 1519). News asks for a poll at once, so the card shows what really happened. `run_id` and `request_id` name what was sent: another run, or
    /// another question, can be on screen by now.
    fn answered(
        &mut self,
        run_id: &str,
        request_id: &str,
        result: Result<InputAccepted, String>,
    ) -> Vec<Effect> {
        let repeated = self.resending.take_if(|a| a.request_id == request_id);
        let of_it = |a: &send::AnswerRow| a.answer.request_id == request_id;
        let newest = self.send.answers.last().is_some_and(of_it);
        let held = self.kept_answers.get_mut(run_id);
        let row = send::reply_to_row(
            held.map_or(&mut self.send.answers, |h| &mut h.rows),
            (self.clock, self.now),
            request_id,
            repeated.as_ref(),
            &result,
        );
        self.rebuild_chat();
        let Some(row) = row else {
            return vec![];
        };
        let notice = match &result {
            Ok(_) => sent_notice(self.run_engine().name, row.answer.action),
            Err(e) if row.is_unsure() => format!("{} and is sent again: {e}", send::UNSURE_NOTICE),
            Err(e) => e.clone(),
        };
        if send::is_refusal(&result)
            && let Some(text) = &row.answer.text
        {
            self.answer_comes_back(run_id, request_id, text);
        }
        if self.focused_run() != Some(run_id) {
            if let Some(held) = self.kept_answers.get_mut(run_id)
                && result.is_err()
            {
                held.notice = Some(notice);
            }
            return vec![];
        }
        // The typing screen can hold the answer to a newer question by now.
        let mut typed = self.reply.as_mut();
        if let Some(r) = typed.as_mut().filter(|r| r.request_id == request_id) {
            // Issue 1519: a typed answer that the service may hold stays sent.
            r.sending = row.is_unsure() && r.closed.is_none();
            r.error = result.as_ref().err().cloned();
        }
        let this = typed.is_none_or(|r| r.request_id == request_id);
        if this && result.is_ok() {
            if self.screen == Screen::Reply {
                self.screen = Screen::Dashboard;
            }
            // The text was on its way until now, so nothing was added to it. Another draft was never sent.
            if repeated.is_some() {
                let sent = |r: &mut Reply| row.answer.text.as_deref() == Some(r.text.trim());
                self.reply.take_if(sent);
            }
        }
        // A late yes to an earlier answer says nothing of the newest one.
        if newest || result.is_err() {
            self.notice = Some(notice);
        }
        self.next_poll_at = self.clock;
        self.poll_effect()
    }

    /// After a poll: the bell for a question the screen had not shown, and the end of the one it was showing.
    fn track_input(&mut self) -> Vec<Effect> {
        let open = self.cached.as_ref().and_then(|v| v.input.open.clone());
        let open_id = open.as_ref().map(|o| o.request_id.clone());
        if self.open_id != open_id
            && let Some(prev) = self.open_id.take()
        {
            self.close_input(&prev);
        }
        self.open_id = open_id;
        self.track_answer();
        let mut effects = self.send_answers_read();
        let run = self.focused_run().unwrap_or_default().to_string();
        if let Some(o) = open
            && self.rung.screen_rings(&run, &o.request_id)
        {
            if self.bell_on {
                effects.push(Effect::Bell);
            }
            // Away from the screen: a terminal notification too, when the person asked for it.
            if self.notify_on
                && !self.focused
                && let Some(run_id) = self.focused_run()
            {
                effects.push(Effect::Notify(Alert {
                    run_id: run_id.to_string(),
                    bell: false,
                    notify: true,
                    tmux: self.tmux,
                }));
            }
        }
        effects
    }

    /// Issue 1375: a notice that says where an answer is follows the answer: to the session that took it, then to how the question closed. A
    /// notice about anything else stays.
    fn track_answer(&mut self) {
        let now = self.cached.as_ref().and_then(|v| {
            v.input
                .answered()
                .map(|h| (h.request_id.clone(), h.phrase.clone()))
        });
        if self.answer_said == now {
            return;
        }
        let before = std::mem::replace(&mut self.answer_said, now.clone());
        if let Some((request, said)) = before
            && self.notice.as_ref().is_some_and(|n| n.contains(&said))
        {
            self.notice = match now {
                Some((_, phrase)) => Some(phrase),
                None => self.closed_words(&request),
            };
        }
    }

    /// Issue 1375: each answer this app sent, again, every [`RESEND_EVERY`] by the rule of `ham say` ([`Repeat`]): the question takes no key while its
    /// answer waits, and only the same answer again makes the service queue one that never reached its session. The service tells the repeats
    /// apart by the question's id, so they are one answer. On whichever screen the person is, a repeat goes out only from a view of the run
    /// that was just read; a repeat that is due asks for that read first. Issue 1519: a typed answer that the service has not confirmed goes out until
    /// the service replies, also while its question is open or closed.
    fn resend_answer(&mut self) -> Vec<Effect> {
        if self.resending.is_some() {
            return vec![];
        }
        let clock = self.clock;
        let rows = &self.send.answers;
        // The reply to another answer to the question would be taken for the reply to the repeat.
        let beside = |a: &InputAnswer| {
            let same = |b: &&send::AnswerRow| b.answer.request_id == a.request_id;
            let mut same = rows.iter().filter(same);
            same.clone().count() > 1 && same.any(send::AnswerRow::is_out)
        };
        let due = rows.iter().enumerate().find_map(|(n, a)| {
            let repeat = a.repeats(self.cached.as_ref());
            let late = clock.saturating_sub(a.sent) >= RESEND_EVERY;
            (late && repeat != Repeat::No && !beside(&a.answer)).then_some((n, repeat))
        });
        let Some((n, repeat)) = due else {
            return vec![];
        };
        if !self.just_read() {
            if clock < self.next_look_at {
                return vec![];
            }
            let look = self.poll_effect();
            if !look.is_empty() {
                self.next_look_at = clock + LOOK_EVERY;
            }
            return look;
        }
        let row = &mut self.send.answers[n];
        row.sent = clock;
        row.repeat = repeat;
        let answer = row.answer.clone();
        self.resending = Some(answer.clone());
        let run_id = self.focused_run().unwrap_or_default().to_string();
        vec![Effect::Answer { run_id, answer }]
    }

    /// Keeps the answers of the run on screen for their repeats before another run takes the screen, or the same one is built again.
    pub(super) fn keep_answer(&mut self) {
        self.leave_reply();
        let rows = self.take_answers();
        if let Some(run) = self.focused_run().map(str::to_string)
            && !rows.is_empty()
        {
            self.kept_answers.insert(run, Held { rows, notice: None });
        }
    }

    /// Whether the view of the run is the one of a read that succeeded within the last tick, by the app's clock and by the wall clock.
    fn just_read(&self) -> bool {
        let read = self.read_clock;
        read.is_some_and(|at| self.clock.saturating_sub(at) <= TICK)
            && self
                .now
                .zip(self.read_at)
                .is_none_or(|(now, at)| now.saturating_sub(at) <= FRESH_S)
    }

    /// How the question `request` ended, or where its answer is while it is not closed; `None` for one the run's history does not hold.
    fn closed_words(&self, request: &str) -> Option<String> {
        let v = self.cached.as_ref()?;
        let h = v
            .input
            .history
            .iter()
            .rev()
            .find(|h| h.request_id == request)?;
        // Issue 1375: a question that left the screen because it has an answer says where that is, in the words of the commands.
        if !h.closed
            && h.answer
                .as_ref()
                .is_some_and(|a| a.state != AnswerState::Answered)
        {
            return Some(h.phrase.clone());
        }
        // Issue 1375: so does a question whose session was lost, with what follows, and one that closed without using its answer.
        let over = [CLOSED_SESSION_LOST, CLOSED_SESSION_ENDED].contains(&h.how.as_str());
        if over || h.unused_answer {
            return Some(h.phrase.clone());
        }
        // The words name the engine of the run.
        outcome_words(&h.how, ham_core::engines::of_view(v).name)
    }

    /// The question `prev` is no longer the open one: it was answered, expired, replaced or ended.
    fn close_input(&mut self, prev: &str) {
        self.confirm_finish = false;
        let words = self.closed_words(prev);
        if let Some(words) = &words {
            self.notice = Some(words.clone());
        }
        let ended = words.unwrap_or_else(|| "it ended".to_string());
        // A half-written answer stays in the box; the box says that the question it was for has closed.
        if self.screen == Screen::Dashboard && self.chat_box().is_some_and(|b| !b.is_empty()) {
            self.closed_banner = Some(ended.clone());
        }
        if self.screen == Screen::Models {
            self.screen = Screen::Dashboard;
        }
        if let Some(r) = &mut self.reply
            && r.request_id == prev
        {
            if self.screen == Screen::Reply {
                r.closed = Some(ended);
                r.sending = false;
            } else {
                self.leave_reply();
            }
        }
    }
}

impl Composer {
    /// A fresh composer: the repository prefilled from `default_repo`, the model on the user's default. A stored choice that
    /// names nothing selectable falls back to the list's default with a note.
    fn new(default_repo: Option<&str>, d: &Direct) -> Self {
        Self {
            prompt: ChatBox::new(Kind::Multi),
            kind: TargetKind::Repo,
            repo: ChatBox::with_text(Kind::Token, default_repo.unwrap_or_default()),
            base: ChatBox::new(Kind::Token),
            options: ChatBox::new(Kind::Line),
            focus: Field::Prompt,
            error: None,
            notice: None,
            submitting: false,
            // A fresh composer is on the default engine, so the stage's default model of that engine applies.
            direct: initial_pick(d, harness_protocol::common::Engine::DEFAULT, d.agrees),
            hand: None,
            region: None,
            engine: EnginePick::default_pick(),
            sharing: None,
            help: None,
            view: ComposerView::Form,
        }
    }
}

/// The model of a run of the form that names none, or names `latest` (`flag`): the function of every start (`ham_core::models::choose_for_run`,
/// issues 1490 and 524), with the form's list, the stage's defaults `stage`, the engine of its Engine box and its agreement to AWS data review.
fn choose_default<'a>(
    d: &Direct,
    flag: Option<&str>,
    stage: &'a ham_core::models::StageModels,
    engine: harness_protocol::common::Engine,
    agrees: bool,
) -> Result<
    (
        ham_core::models::Resolved<'a>,
        Option<(ModelSource, String)>,
    ),
    ModelError,
> {
    ham_core::models::choose_for_run(d.models, engine, flag, &d.settings.prefs, stage, agrees)
}

/// The composer's pick at its opening: the user's default; a stored choice that names nothing selectable falls back to the list's
/// default with a note.
fn initial_pick(d: &Direct, engine: harness_protocol::common::Engine, agrees: bool) -> DirectPick {
    let index_of = |id: &str| d.models.models().iter().position(|m| m.id == id);
    let first = d
        .models
        .models()
        .iter()
        .position(|m| m.selectable())
        .unwrap_or(0);
    match choose_default(d, None, &d.stage_models, engine, agrees) {
        Ok((r, gave_way)) => DirectPick {
            index: index_of(&r.model.id).unwrap_or(first),
            source: PickSource::Default(r.source),
            note: gave_way.and_then(|(from, named)| {
                let e = ham_core::engines::find(engine.as_str())?;
                Some(ham_core::engines::model_note(
                    e,
                    from,
                    &named,
                    &r.model.name,
                ))
            }),
            fallback: false,
            saved: None,
        },
        Err(e) => {
            let fallback = d
                .models
                .default_model()
                .and_then(|m| index_of(&m.id))
                .unwrap_or(first);
            let name = d
                .models
                .models()
                .get(fallback)
                .map_or("", |m| m.name.as_str());
            DirectPick {
                index: fallback,
                source: PickSource::Default(ModelSource::BuiltIn),
                fallback: true,
                note: Some(match &e {
                    ModelError::Unknown { input, from, .. } => format!(
                        "{} {input:?} is not a supported model; this run starts on {name}. Pick another here; ham models lists them.",
                        from.label()
                    ),
                    ModelError::NotSmoked { input, from, .. } => format!(
                        "{} {input:?} has no passing smoke record yet; this run starts on {name}. Pick another here; ham models lists them.",
                        from.label()
                    ),
                    other => format!("{other}; this run starts on {name}."),
                }),
                saved: None,
            }
        }
    }
}

/// What the Options box takes, for its error lines and its empty-box hint.
const OPTIONS_TAKE: &str = "--rules <dir>, --no-rules, --skills <dir>, --no-skills, --continue <file>, --input-wait <minutes>, --goal on|off, --research, --no-research, --allow-third-party, --compute auto|microvm|instances, --container-signals <signals>, --max-run-hours <hours>, --stall-window-minutes <minutes>, --command-grace-minutes <minutes>, --silence-minutes <minutes>, --check-wait <minutes>, --context <n|max>, --provider-sharing on|off, --attach <file>, --allow-attached-secrets, --keep-uploads and --customer-content";

/// The words of the Options box, split as a shell would split them for quotes (single and double quotes keep a word with a space whole;
/// there are no escapes). An option the box does not take, a word that belongs to no option, and an option that is missing its value
/// are refused with a line that names what the box takes.
/// The Options box text for the start options of `args`: the words of the command line, a word with a space in quotes.
fn option_text(args: &DirectArgs) -> String {
    let quote = |w: &str| {
        if !w.contains(char::is_whitespace) && !w.contains(['"', '\'']) {
            w.to_string()
        } else if !w.contains('"') {
            format!("\"{w}\"")
        } else if !w.contains('\'') {
            format!("'{w}'")
        } else {
            // Both quote kinds: pieces that `option_words` joins back into one word, a double quote inside single quotes and every other
            // character inside double quotes (`"a "'"'"b's"'"'`).
            let mut out = String::new();
            let mut open: Option<char> = None;
            for ch in w.chars() {
                let q = if ch == '"' { '\'' } else { '"' };
                if open != Some(q) {
                    if let Some(o) = open {
                        out.push(o);
                    }
                    out.push(q);
                    open = Some(q);
                }
                out.push(ch);
            }
            if let Some(o) = open {
                out.push(o);
            }
            out
        }
    };
    let mut words: Vec<String> = Vec::new();
    if let Some(r) = &args.rules {
        words.extend(["--rules".to_string(), quote(r)]);
    }
    if args.no_rules {
        words.push("--no-rules".to_string());
    }
    // Issue 654: the skills choice of a typed start line, which the form lost as it once lost `--compute`.
    if let Some(d) = &args.skills {
        words.extend(["--skills".to_string(), quote(d)]);
    }
    if args.no_skills {
        words.push("--no-skills".to_string());
    }
    if let Some(c) = &args.continue_file {
        words.extend(["--continue".to_string(), quote(c)]);
    }
    if let Some(m) = args.input_wait {
        words.extend(["--input-wait".to_string(), m.to_string()]);
    }
    if let Some(g) = args.goal {
        words.extend([
            "--goal".to_string(),
            if g { "on" } else { "off" }.to_string(),
        ]);
    }
    match args.research {
        Some(true) => words.push("--research".to_string()),
        Some(false) => words.push("--no-research".to_string()),
        None => {}
    }
    if args.allow_third_party {
        words.push("--allow-third-party".to_string());
    }
    // Every word, `auto` too: an explicit `--compute auto` wins over `run.compute` of the file, so the form keeps it.
    if let Some(c) = args.compute {
        words.extend(["--compute".to_string(), c.word().to_string()]);
    }
    // Issue 1165: the container signals of this run, in the text of the setting (`none` for an empty list).
    if let Some(list) = &args.container_signals {
        words.extend([
            "--container-signals".to_string(),
            quote(&ham_core::container_signals::setting_text(list)),
        ]);
    }
    if let Some(h) = args.max_run_hours {
        words.extend(["--max-run-hours".to_string(), h.to_string()]);
    }
    if let Some(m) = args.stall_window_minutes {
        words.extend(["--stall-window-minutes".to_string(), m.to_string()]);
    }
    if let Some(m) = args.command_grace_minutes {
        words.extend(["--command-grace-minutes".to_string(), m.to_string()]);
    }
    if let Some(m) = args.silence_minutes {
        words.extend(["--silence-minutes".to_string(), m.to_string()]);
    }
    if let Some(m) = args.check_wait {
        words.extend(["--check-wait".to_string(), m.to_string()]);
    }
    // Issue 16: the context window of this run, as the option takes it (`200000`, `max`, `sonnet=200000`).
    if let Some(c) = &args.context {
        words.extend(["--context".to_string(), quote(&c.word())]);
    }
    if let Some(p) = args.provider_sharing {
        words.extend([
            "--provider-sharing".to_string(),
            if p { "on" } else { "off" }.to_string(),
        ]);
    }
    for f in &args.attach {
        words.extend(["--attach".to_string(), quote(f)]);
    }
    // Issue 1400: the switch that lets a run go on with findings of the scan of its attached files.
    if args.allow_attached_secrets {
        words.push("--allow-attached-secrets".to_string());
    }
    // Issue 1157: the switch that keeps the uploaded files after the run ends.
    if args.keep_uploads {
        words.push("--keep-uploads".to_string());
    }
    words.join(" ")
}

/// The word in the Options box that marks a run as customer content; the parser never sees it.
const CUSTOMER_CONTENT_FLAG: &str = "--customer-content";

fn option_words(text: &str) -> Result<Vec<String>, String> {
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut has_word = false;
    for ch in text.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                has_word = true;
            }
            None if ch.is_whitespace() => {
                if has_word {
                    words.push(std::mem::take(&mut cur));
                    has_word = false;
                }
            }
            None => {
                cur.push(ch);
                has_word = true;
            }
        }
    }
    if quote.is_some() {
        return Err("Options has an unclosed quote".to_string());
    }
    if has_word {
        words.push(cur);
    }
    let takes = |why: &str| format!("Options takes only {OPTIONS_TAKE}: {why}");
    let mut wants_value: Option<&str> = None;
    for (i, w) in words.iter().enumerate() {
        if let Some(flag) = wants_value.take() {
            if w.starts_with("--") {
                return Err(format!("{flag} needs a value: {}", value_hint(flag)));
            }
            continue;
        }
        match w.as_str() {
            // Issue 1331 review: the form reads no file and no standard input, so it answers both sources as the message box does.
            "--prompt-file" => return Err(ham_core::command::PROMPT_SOURCE_IN_A_SHELL.to_string()),
            "--prompt" if words.get(i + 1).is_some_and(|v| v == "-") => {
                return Err(ham_core::command::PROMPT_SOURCE_IN_A_SHELL.to_string());
            }
            "--no-rules"
            | "--no-skills"
            | "--research"
            | "--no-research"
            | "--allow-third-party"
            | "--allow-attached-secrets"
            | "--keep-uploads"
            | CUSTOMER_CONTENT_FLAG => {}
            "--rules" => wants_value = Some("--rules"),
            "--skills" => wants_value = Some("--skills"),
            "--continue" => wants_value = Some("--continue"),
            "--input-wait" => wants_value = Some("--input-wait"),
            "--goal" => wants_value = Some("--goal"),
            "--compute" => wants_value = Some("--compute"),
            "--container-signals" => wants_value = Some("--container-signals"),
            "--max-run-hours" => wants_value = Some("--max-run-hours"),
            "--stall-window-minutes" => wants_value = Some("--stall-window-minutes"),
            "--command-grace-minutes" => wants_value = Some("--command-grace-minutes"),
            "--silence-minutes" => wants_value = Some("--silence-minutes"),
            // Issue 1354: the wait for one check result, as on the command line.
            "--check-wait" => wants_value = Some("--check-wait"),
            "--context" => wants_value = Some("--context"),
            "--provider-sharing" => wants_value = Some("--provider-sharing"),
            "--attach" => wants_value = Some("--attach"),
            "--model-region" => {
                return Err(takes(
                    "choose the Region in the Region box, which shows for a model with more than one",
                ));
            }
            "--engine" => {
                return Err(takes(
                    "choose the engine in the Engine box: the up and down keys on the Target field",
                ));
            }
            other => return Err(takes(&format!("not {other}"))),
        }
    }
    if let Some(flag) = wants_value {
        return Err(format!("{flag} needs a value: {}", value_hint(flag)));
    }
    Ok(words)
}

fn value_hint(flag: &str) -> &'static str {
    match flag {
        "--rules" => "a directory or a .md file",
        "--skills" => "a directory of skill folders",
        "--continue" | "--attach" => "a file",
        "--goal" | "--provider-sharing" => "on or off",
        "--compute" => "auto, microvm or instances",
        "--container-signals" => {
            "signals separated by semicolons, default for the built-in list, or none"
        }
        "--max-run-hours" => "whole hours from 1 to 720",
        "--stall-window-minutes" => "whole minutes from 1 to 240",
        "--command-grace-minutes" => "whole minutes from 0 to 1440",
        "--silence-minutes" => "whole minutes from 1 to 60",
        "--context" => "a positive whole number or max, or <model>=<n|max> for the run's model",
        _ => "whole minutes from 0 to 43200",
    }
}

/// Unix seconds as UTC civil time: year, month, day, hour, minute, second (days to a date by the civil-from-days algorithm).
fn utc_civil(epoch: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = epoch.div_euclid(86_400);
    let secs = u32::try_from(epoch.rem_euclid(86_400)).unwrap_or(0);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day, secs / 3600, (secs % 3600) / 60, secs % 60)
}

#[cfg(test)]
mod refused_tests {
    use super::*;

    /// The longest run id the service makes.
    const ID: &str = "01K6A0000000000000000000R1";

    /// Each sentence a start that did not start can say on the notice row, for each of the three starts, fits the one row of the
    /// narrowest screen with the longest run id; a long reason is cut to a short sentence that points to the card on the run's own screen and
    /// names the run on every other screen. The resume's wording is not reached through `start_refused` (the Runs screen's answer writes it
    /// whole), so this test is the only thing that holds it.
    #[test]
    fn b832_every_notice_of_a_start_that_did_not_start_fits_one_row() {
        for what in [Refused::Retry, Refused::FollowUp, Refused::Resume] {
            for (here, kept) in [(true, true), (true, false), (false, true), (false, false)] {
                let short = what.notice(ID, "the service did not answer", here, kept);
                assert!(short.contains("the service did not answer"), "{short}");
                // The text is called kept only when the box holds one, and never for a resume.
                assert_eq!(
                    short.contains("your text is kept"),
                    kept && what != Refused::Resume,
                    "{short}"
                );
                let long = what.notice(ID, &"x".repeat(600), here, kept);
                assert!(long.chars().count() <= NOTICE_COLUMNS, "{long}");
                assert_eq!(long.contains("the card above says why"), here, "{long}");
                assert_eq!(long.contains(&short_id(ID)), !here, "{long}");
                assert!(long.contains(what.word()), "{long}");
                assert_eq!(
                    long.contains("your text is kept"),
                    here && kept && what != Refused::Resume,
                    "{long}"
                );
            }
            let row = what.runs_row(ID);
            assert!(row.chars().count() <= NOTICE_COLUMNS, "{row}");
            assert!(row.contains(ID) && row.contains(what.word()), "{row}");
            assert!(!what.title().is_empty());
        }
    }
}

#[cfg(test)]
mod engine_word_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// The text of the panel `engine_word` leaves.
    fn panel_text(app: &App) -> String {
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 40)).unwrap();
        t.draw(|f| app.panel.as_ref().unwrap().draw(f, f.area(), false))
            .unwrap();
        let buf = t.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Point 9: the panel of `/engine` with no name says where the engine of new runs comes from. With `default_engine` unset and no
    /// choice in the session the stage's own default engine (issue 1065) decides, and the panel names it as the stage's default; the file's
    /// `default_engine` and the built-in engine read "the default" as before, and a choice of the session reads as before.
    #[test]
    fn b1062_the_panel_names_the_stages_default_engine_as_where_new_runs_start() {
        let cases: [(Option<&str>, Option<&str>, &str, &str); 5] = [
            (
                None,
                Some("opencode"),
                "OpenCode",
                "the stage's default engine",
            ),
            (None, Some("cline"), "Cline", "the default"),
            (Some("cline"), Some("opencode"), "Cline", "the default"),
            (Some("opencode"), None, "OpenCode", "the default"),
            (None, None, "Cline", "the default"),
        ];
        for (file, stage, name, source) in cases {
            let mut app = App::new_direct("n".into(), None, DirectSettings::default());
            app.set_default_engine(file);
            app.set_stage_engine(stage.map(str::to_string));
            let effects = app.engine_word(&[]);
            assert!(effects.is_empty(), "{effects:?}");
            let text = panel_text(&app);
            assert!(
                text.contains(&format!("New runs start on {name} ({source}).")),
                "{file:?} {stage:?}: {text}"
            );
        }
        // A choice of the session is said as one, whatever the stage names.
        let mut app = App::new_direct("n".into(), None, DirectSettings::default());
        app.set_stage_engine(Some("opencode".into()));
        app.engine_word(&["cline".to_string()]);
        let text = panel_text(&app);
        assert!(
            text.contains("New runs start on Cline (your choice for this session)."),
            "{text}"
        );
    }
}

#[cfg(test)]
mod model_region_tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use ham_core::models::Models;

    const OPUS: &str = "us.anthropic.claude-opus-5-5";

    /// The New run form over the shipped list with a second Region on Claude Opus 5.5.
    fn form() -> App {
        let text = include_str!("../../../../engine/catalog/models.json");
        let mut v: serde_json::Value = serde_json::from_str(text).unwrap();
        let rows = v["models"].as_array_mut().unwrap();
        for m in rows.iter_mut() {
            m.as_object_mut().unwrap().remove("moreRegions");
        }
        let row = rows.iter_mut().find(|m| m["id"] == OPUS).unwrap();
        row["moreRegions"] =
            serde_json::json!([{"region": "us-west-2", "smokeRecordId": "test:west"}]);
        let two: &'static Models = Box::leak(Box::new(Models::parse(&v.to_string()).unwrap()));
        let settings = DirectSettings {
            prefs: ModelPrefs::default(),
            rules: None,
            no_rules: true,
        };
        let mut app = App::new_direct("nonce-1".into(), Some("cc:x".into()), settings);
        app.direct.base_models = two;
        app.direct.models = two;
        press(&mut app, KeyCode::Char('n'));
        app.composer.view = ComposerView::Form;
        app
    }

    fn press(app: &mut App, code: KeyCode) -> Vec<Effect> {
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    /// An engine that serves only the models of its own list, so its default is another model.
    fn own_list_engine() -> Option<String> {
        let mut all = ham_core::engines::available().into_iter();
        let own = all.find(|e| ham_core::models::own_list(e.id).is_some());
        Some(own.unwrap().id.to_string())
    }

    fn drawn(app: &App) -> String {
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
        t.draw(|f| app.draw(f)).unwrap();
        let cells = t.backend().buffer().content.iter();
        cells.map(ratatui::buffer::Cell::symbol).collect()
    }

    fn sent(app: &mut App) -> Option<String> {
        app.composer.prompt.set_text("build x");
        let effects = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        match effects.as_slice() {
            [Effect::SubmitDirect { args, .. }] => args.model_region.clone(),
            other => panic!("{other:?} {:?}", app.composer.error),
        }
    }

    /// Issue 1502: the Region box shows for a model with two Regions, the arrows pick one, the start names it, and another model drops it.
    #[test]
    fn i1502_the_form_offers_the_regions_of_its_model_and_starts_in_the_picked_one() {
        let mut app = form();
        assert!(drawn(&app).contains("us-east-1"), "{}", drawn(&app));
        assert_eq!(sent(&mut app), None, "no pick names no Region");

        let mut app = form();
        for _ in 0..FIELDS.len() {
            if app.composer.focus != Field::Region {
                app.move_focus(true);
            }
        }
        assert_eq!(app.composer.focus, Field::Region);
        press(&mut app, KeyCode::Right);
        assert!(drawn(&app).contains("us-west-2"), "{}", drawn(&app));
        assert_eq!(sent(&mut app).as_deref(), Some("us-west-2"));

        let mut app = form();
        app.composer.region = Some("us-west-2".into());
        app.composer.focus = Field::Model;
        press(&mut app, KeyCode::Down);
        assert_eq!((app.region_choice(), &app.composer.region), (None, &None));
        assert!(!drawn(&app).contains("Region ("), "{}", drawn(&app));
    }

    /// Issue 1502: a Region of the file that the model lacks shows the box, so that the form can start in one it has.
    #[test]
    fn i1502_a_region_of_the_file_that_the_model_lacks_can_be_changed_in_the_form() {
        let mut app = form();
        app.set_model_region(Some("us-east-2".into()));
        assert!(
            drawn(&app).contains("not one of the model's"),
            "{}",
            drawn(&app)
        );
        app.region_key(KeyCode::Right);
        assert_eq!(sent(&mut app).as_deref(), Some("us-east-1"));
    }

    /// Issue 1502: the box goes away when the pick leaves one Region, or when a message gives the form another model: the focus goes to the Model box.
    #[test]
    fn i1502_the_focus_leaves_the_region_box_that_goes_away() {
        let mut app = form();
        app.set_model_region(Some("us-east-2".into()));
        app.composer.focus = Field::Model;
        press(&mut app, KeyCode::Down);
        app.composer.focus = Field::Region;
        press(&mut app, KeyCode::Right);
        assert_eq!(app.region_choice(), None);
        assert_eq!(app.composer.focus, Field::Model);

        let mut app = form();
        app.composer.focus = Field::Region;
        app.set_stage_engine(own_list_engine());
        assert_eq!(app.region_choice(), None);
        assert_eq!(app.composer.focus, Field::Model);

        // A typed latest that resolves late picks its model while the focus is on the box.
        let mut app = form();
        app.composer.focus = Field::Region;
        app.pick_by_hand(app.composer.direct.index + 1);
        assert_eq!(app.region_choice(), None);
        assert_eq!(app.composer.focus, Field::Model);
    }

    /// Issue 1502: a default of the stage that arrives late keeps the Region of a typed line.
    #[test]
    fn i1502_a_late_default_keeps_the_typed_region() {
        let mut app = form();
        app.composer.region = Some("us-west-2".into());
        app.set_stage_engine(own_list_engine());
        assert_ne!(app.chosen_model(), Some(OPUS));
        assert_eq!(app.composer.region.as_deref(), Some("us-west-2"));
    }

    /// Issue 1502: a Region is picked for the model on the form, so a default that changes later brings no other model under it.
    #[test]
    fn i1502_a_picked_region_keeps_its_model() {
        let mut app = form();
        app.region_key(KeyCode::Right);
        app.set_stage_model(Some("global.anthropic.claude-sonnet-5-5".into()));
        assert_eq!(app.chosen_model(), Some(OPUS));
        assert_eq!(app.composer.region.as_deref(), Some("us-west-2"));
    }

    /// Issue 1502: a click on the place of a Region box that went away before the next draw does not focus the hidden box.
    #[test]
    fn i1502_a_click_on_a_region_box_that_went_away_leaves_no_hidden_focus() {
        let mut app = form();
        app.composer.focus = Field::Model;
        press(&mut app, KeyCode::Down);
        app.focus_box(BOX_REGION);
        assert_eq!(app.region_choice(), None);
        assert_eq!(app.composer.focus, Field::Model);
    }

    /// Issue 1502: an engine with a list of its own brings another model, which drops the Region that was picked for the one before.
    #[test]
    fn i1502_an_engine_that_brings_another_model_drops_the_picked_region() {
        let mut app = form();
        app.region_key(KeyCode::Right);
        while app.chosen_model() == Some(OPUS) {
            app.pick_engine(true);
        }
        assert_eq!((app.region_choice(), &app.composer.region), (None, &None));
        assert_eq!(sent(&mut app), None);
    }

    /// Issue 1502: each engine has smoke records of its own, so the box holds the Regions of the row of the form's engine.
    #[test]
    fn i1502_the_form_offers_the_regions_of_the_row_of_its_engine() {
        let mut app = form();
        assert_eq!(app.region_choice().unwrap().0, ["us-east-1", "us-west-2"]);
        app.pick_engine(true);
        assert_ne!(app.form_engine(), harness_protocol::common::Engine::DEFAULT);
        let list = ham_core::models::builtin_catalog().for_engine(app.form_engine());
        let row = list.unwrap().check(OPUS).unwrap().regions();
        let shown = app.region_choice().map(|(regions, _)| regions);
        assert_eq!(shown, (row.len() > 1).then_some(row));
    }

    /// Issue 1502: a model with no smoke record has no Region to pick, whatever the file names: no box shows and no key fails.
    #[test]
    fn i1502_a_model_without_a_record_offers_no_region() {
        let mut app = form();
        let mut rows: serde_json::Value =
            serde_json::from_str(include_str!("../../../../engine/catalog/models.json")).unwrap();
        let rows_of = rows["models"].as_array_mut().unwrap();
        let row = rows_of.iter_mut().find(|m| m["alias"] == "glm").unwrap();
        for member in ["smokeRecordId", "moreRegions"] {
            row.as_object_mut().unwrap().remove(member);
        }
        let list: &'static Models = Box::leak(Box::new(Models::parse(&rows.to_string()).unwrap()));
        app.direct.models = list;
        let at = list.models().iter().position(|m| !m.selectable());
        app.composer.direct.index = at.unwrap();
        app.set_model_region(Some("us-west-2".into()));
        app.region_key(KeyCode::Right);
        app.region_key(KeyCode::Left);
        assert_eq!((app.region_choice(), &app.composer.region), (None, &None));
    }

    /// Issue 1502: the model goes back to the default when the form opens again, and so does the Region.
    #[test]
    fn i1502_a_region_picked_before_the_form_was_left_does_not_come_back() {
        let mut app = form();
        app.region_key(KeyCode::Right);
        assert_eq!(app.composer.region.as_deref(), Some("us-west-2"));
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(
            (app.screen, &app.composer.region),
            (Screen::Composer, &None)
        );
    }

    /// Issue 1502: the form refuses a start for a quota of 0 in the Region of the run, and for no other Region of the model.
    #[test]
    fn i1502_the_form_reads_the_quota_of_the_region_of_the_run() {
        let app = form();
        let engine = harness_protocol::common::Engine::DEFAULT;
        let mut list = app.direct.models.list();
        let row = list.models.iter_mut().find(|m| m.id == OPUS).unwrap();
        for (region, place) in row.quota_places() {
            let state = if region == "us-west-2" {
                "zero"
            } else {
                "available"
            };
            let quota = serde_json::json!({"code": "L-A4430697", "account": (["1111", "2222", "3333"].concat()), "region": region, "state": state});
            *place = Some(serde_json::from_value(quota).unwrap());
        }
        let why = |region| super::super::backend_models::refusal(&list, engine, OPUS, region);
        assert_eq!((why(None), why(Some("us-east-1"))), (None, None));
        assert!(why(Some("us-west-2")).is_some_and(|w| w.contains("(us-west-2)")));
    }
}
