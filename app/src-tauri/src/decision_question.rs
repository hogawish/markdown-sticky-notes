use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{OnceLock, atomic::{AtomicBool, Ordering}},
};

use serde::{Deserialize, Serialize};
use tauri::{Manager, WebviewWindow};

use super::{AppState, CARD_PARENT_ALIVE, path_of_window};

#[derive(Deserialize, Serialize, Clone)]
#[serde(rename_all = "snake_case")]
enum Topic { PullRequest, Design, General }

#[derive(Deserialize, Serialize, Clone)]
pub(super) struct Question {
    #[serde(skip_serializing)]
    note: PathBuf,
    topic: Topic,
    question: String,
    context: Option<String>,
    #[serde(default)]
    options: Vec<String>,
    #[serde(default)]
    prompts: Vec<Prompt>,
    link: Option<String>,
    #[serde(skip_serializing)]
    completion_file: Option<PathBuf>,
    #[serde(skip_serializing)]
    expires_at_ms: Option<u64>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Choice { Proceed, Revise, Reply, Option, Form }

#[derive(Deserialize, Serialize, Clone)]
struct Prompt {
    question: String,
    options: Vec<PromptOption>,
    multiple: bool,
    #[serde(rename = "allowOther", default = "accept_free_text")]
    allow_other: bool,
}

fn accept_free_text() -> bool { true }

#[derive(Deserialize, Serialize, Clone)]
struct PromptOption {
    label: String,
    description: String,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Reply {
    choice: Choice,
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    option_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    answers: Option<Vec<String>>,
}

static QUESTION: OnceLock<Question> = OnceLock::new();
static ANSWERED: AtomicBool = AtomicBool::new(false);

pub(super) fn initialize() -> Option<Option<u64>> {
    let mut question: Question = serde_json::from_str(&env::var("BKSF_LIVE_QUESTION").ok()?).ok()?;
    question.note = question.note.canonicalize().ok()?;
    let expiry = question.expires_at_ms;
    QUESTION.set(question).ok()?;
    Some(expiry)
}

pub(super) fn is_card(path: &Path) -> bool {
    QUESTION.get().is_some_and(|question| question.note == path)
}

pub(super) fn completion_file() -> Option<PathBuf> {
    QUESTION.get()?.completion_file.clone()
}

#[tauri::command]
pub(super) fn live_decision_question(window: WebviewWindow, reply: Option<Reply>) -> Result<Option<Question>, String> {
    let Some(question) = QUESTION.get() else { return Ok(None) };
    let state = window.app_handle().state::<AppState>();
    let path = path_of_window(&state, &window).ok().and_then(|path| fs::canonicalize(path).ok());
    if path.as_ref() != Some(&question.note) { return Ok(None) }
    let now = chrono::Utc::now().timestamp_millis().max(0) as u64;
    if !CARD_PARENT_ALIVE.load(Ordering::SeqCst) || question.expires_at_ms.is_some_and(|expiry| now >= expiry)
        || question.completion_file.as_ref().is_some_and(|file| file.is_file())
    {
        return Err("この質問は終了しています".into());
    }
    let Some(mut reply) = reply else { return Ok(Some(question.clone())) };
    reply.text = reply.text.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty());
    let valid_choice = match reply.choice {
        Choice::Form => !question.prompts.is_empty() && reply.text.is_none() && reply.option_index.is_none()
            && reply.answers.as_ref().is_some_and(|answers| {
                answers.len() == question.prompts.len()
                    && answers.iter().all(|answer| !answer.trim().is_empty() && !answer.contains('\0'))
            }),
        _ if !question.prompts.is_empty() || reply.answers.is_some() => false,
        Choice::Proceed | Choice::Revise => question.options.is_empty() && reply.option_index.is_none(),
        Choice::Reply => reply.text.is_some() && reply.option_index.is_none(),
        Choice::Option => reply.option_index.is_some_and(|index| index < question.options.len()),
    };
    if reply.text.as_ref().is_some_and(|text| text.encode_utf16().count() > 4000 || text.contains('\0'))
        || !valid_choice
    {
        return Err("回答の内容を確認してください".into());
    }
    let payload = serde_json::to_string(&reply).map_err(|error| error.to_string())?;
    if ANSWERED.swap(true, Ordering::SeqCst) {
        return Err("この質問にはすでに回答しています".into());
    }
    let mut output = io::stdout().lock();
    writeln!(output, "BKSF_REPLY:{payload}").and_then(|_| output.flush())
        .map_err(|error| error.to_string())?;
    window.app_handle().exit(0);
    Ok(None)
}
