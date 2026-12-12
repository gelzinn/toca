//! Adding a cloud account, or signing one in again, through rclone's own questions, asked one at
//! a time without a terminal: rclone is started with `--non-interactive`, says what it would ask
//! next as JSON, and is started again with the answer, until it's done. Each answer goes in its
//! environment, never its command line, which any program can read. Signing in to the service
//! happens in the browser rclone opens, which the answer to `config_is_local` starts.

use std::{
    io::{BufRead, BufReader, Read},
    process::{Command, Stdio},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

use serde::Deserialize;

/// A service an account can be added for from toca's window: one that signs in in the browser.
pub struct Service {
    /// rclone's name for it.
    pub kind: &'static str,
    pub label: &'static str,
    /// What the account is called in rclone unless the name is taken.
    pub name: &'static str,
}

pub const SERVICES: &[Service] = &[
    Service { kind: "drive", label: "Google Drive", name: "gdrive" },
    Service { kind: "onedrive", label: "OneDrive", name: "onedrive" },
    Service { kind: "dropbox", label: "Dropbox", name: "dropbox" },
    Service { kind: "box", label: "Box", name: "box" },
    Service { kind: "pcloud", label: "pCloud", name: "pcloud" },
];

/// The question rclone asks before it signs in in the browser, answered by toca, not the user.
pub const IN_BROWSER: &str = "config_is_local";

/// What a question takes as its answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    YesNo,
    /// One of these values, with what each means; `open` when something else may be typed too.
    Choice {
        choices: Vec<(String, String)>,
        open: bool,
    },
    Text,
}

/// One question rclone asks while setting an account up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    /// Where rclone is, to answer it.
    pub state: String,
    /// The setting it asks for, as `client_id`.
    pub name: String,
    pub help: String,
    pub answer: Answer,
    pub default: String,
    /// What was wrong with the last answer, when rclone asks again.
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Ask(Question),
    Done,
    /// Why it stopped, in a plain sentence.
    Failed(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Said {
    state: String,
    option: Option<Asked>,
    #[serde(default)]
    error: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Asked {
    name: String,
    #[serde(default)]
    help: String,
    #[serde(default)]
    examples: Option<Vec<Example>>,
    #[serde(default)]
    exclusive: bool,
    #[serde(default, rename = "Type")]
    kind: String,
    #[serde(default)]
    default_str: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Example {
    value: String,
    #[serde(default)]
    help: String,
}

/// What rclone said it'll ask next, from its JSON.
fn parse(stdout: &str) -> Option<Step> {
    let start = stdout.find('{')?;
    let said: Said = serde_json::from_str(&stdout[start..]).ok()?;
    let Some(asked) = said.option else {
        return Some(match said.error.is_empty() {
            true => Step::Done,
            false => Step::Failed(plain(&said.error)),
        });
    };
    if said.state.is_empty() {
        return Some(Step::Done);
    }
    let answer = match (asked.kind.as_str(), asked.examples) {
        ("bool", _) => Answer::YesNo,
        (_, Some(examples)) if !examples.is_empty() => Answer::Choice {
            choices: examples.into_iter().map(|example| (example.value, example.help)).collect(),
            open: !asked.exclusive,
        },
        _ => Answer::Text,
    };
    Some(Step::Ask(Question {
        state: said.state,
        name: asked.name,
        help: asked.help.trim().to_string(),
        answer,
        default: asked.default_str,
        error: (!said.error.is_empty()).then(|| plain(&said.error)),
    }))
}

/// A sentence for what went wrong, from rclone's words, which could carry a token.
fn plain(said: &str) -> String {
    let said = said.to_lowercase();
    if ["access_denied", "access denied", "denied"].iter().any(|word| said.contains(word)) {
        "access wasn't allowed in the browser".into()
    } else if ["no such host", "dial tcp", "timeout", "network is unreachable"].iter().any(|word| said.contains(word)) {
        "couldn't reach the service".into()
    } else if said.contains("invalid_client") || said.contains("unauthorized_client") {
        "the service doesn't know that client id and secret".into()
    } else if said.contains("address already in use") {
        "another sign-in is going on; finish or close it, then try again".into()
    } else {
        "rclone couldn't set it up".into()
    }
}

/// A name for a new account of `service` that `taken` hasn't: its usual one, then "gdrive2"…
pub fn free_name(service: &Service, taken: &[String]) -> String {
    let free = |name: &str| !taken.iter().any(|other| other == name);
    if free(service.name) {
        return service.name.to_string();
    }
    (2..).map(|n| format!("{}{n}", service.name)).find(|name| free(name)).expect("some number is free")
}

/// The accounts being added, which rclone lists from their first question on: the rest of
/// toca leaves them out until they're done.
static ADDING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Whether the account `name` is still being added.
pub fn being_added(name: &str) -> bool {
    ADDING.lock().unwrap_or_else(PoisonError::into_inner).iter().any(|adding| adding == name)
}

/// One run of rclone's setup, which can be stopped from another thread while it waits on the
/// browser.
#[derive(Default)]
pub struct Asking {
    pid: AtomicU32,
    stopped: AtomicBool,
    /// Held while rclone runs, so the run can be waited for once it's stopped.
    running: Mutex<()>,
    /// The account this run made, to take out again if it's left halfway.
    made: Mutex<Option<String>>,
    /// The sign-in page's address, once rclone says it, for when the browser didn't open.
    pub page: Mutex<Option<String>>,
}

impl Asking {
    /// Starts adding an account of `service`, named as no account is, from rclone's list asked
    /// just now: making one under a name that's taken would empty that account. Gives the name
    /// and what rclone asks first.
    pub fn add(&self, service: &Service) -> (String, Step) {
        let listed = Command::new("rclone")
            .args(["listremotes", "--json", "--ask-password=false"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let taken = listed.ok().filter(|output| output.status.success()).and_then(|output| names(&output.stdout));
        let Some(taken) = taken else {
            return (String::new(), Step::Failed("rclone couldn't list its accounts".into()));
        };
        let name = free_name(service, &taken);
        ADDING.lock().unwrap_or_else(PoisonError::into_inner).push(name.clone());
        *self.made.lock().unwrap_or_else(PoisonError::into_inner) = Some(name.clone());
        let step = self.run(&["config", "create", &name, service.kind, "--non-interactive"], None);
        (name, step)
    }

    /// Starts signing the account `name` in again, keeping everything else it has.
    pub fn renew(&self, name: &str) -> Step {
        self.run(&["config", "update", name, "config_refresh_token=true", "--non-interactive"], None)
    }

    /// Answers the question asked at `state` of the account `name`.
    pub fn answer(&self, name: &str, state: &str, result: &str) -> Step {
        self.run(&["config", "update", name, "--continue", "--state", state, "--non-interactive"], Some(result))
    }

    /// Stops what's being asked, as the browser's sign-in, which then ends as `Failed`; nothing
    /// is asked after.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        let pid = self.pid.load(Ordering::SeqCst);
        if let Some(pid) = rustix::process::Pid::from_raw(pid as i32) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
    }

    /// Ends the run, waiting for rclone to stop: the account it made is kept when `done`, and
    /// taken out of rclone's config otherwise. Blocks, so off the window's thread.
    pub fn end(&self, done: bool) {
        self.stop();
        drop(self.running.lock().unwrap_or_else(PoisonError::into_inner));
        let Some(name) = self.made.lock().unwrap_or_else(PoisonError::into_inner).take() else { return };
        if !done {
            forget(&name);
        }
        ADDING.lock().unwrap_or_else(PoisonError::into_inner).retain(|adding| *adding != name);
    }

    fn run(&self, args: &[&str], result: Option<&str>) -> Step {
        let _running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        if self.stopped.load(Ordering::SeqCst) {
            return Step::Failed("stopped".into());
        }
        let mut command = Command::new("rclone");
        command.args(args).arg("--ask-password=false").env_remove("RCLONE_RESULT");
        if let Some(result) = result {
            command.env("RCLONE_RESULT", result);
        }
        let child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
        let Ok(mut child) = child else { return Step::Failed("rclone isn't installed".into()) };
        self.pid.store(child.id(), Ordering::SeqCst);
        // Stopped as it started: the stop found no rclone to stop.
        if self.stopped.load(Ordering::SeqCst) {
            let _ = child.kill();
        }
        let stderr = child.stderr.take().map(BufReader::new);
        let mut stdout = child.stdout.take();
        let said = std::thread::scope(|scope| {
            let errors = scope.spawn(|| {
                let mut said = String::new();
                for line in stderr.into_iter().flat_map(|reader| reader.lines().map_while(Result::ok)) {
                    if let Some(page) = sign_in_page(&line) {
                        *self.page.lock().unwrap_or_else(PoisonError::into_inner) = Some(page);
                    }
                    said.push_str(&line);
                    said.push('\n');
                }
                said
            });
            let mut out = String::new();
            if let Some(stdout) = stdout.as_mut() {
                let _ = stdout.read_to_string(&mut out);
            }
            (out, errors.join().unwrap_or_default())
        });
        let status = child.wait();
        self.pid.store(0, Ordering::SeqCst);
        let (out, errors) = said;
        if self.stopped.load(Ordering::SeqCst) {
            return Step::Failed("stopped".into());
        }
        match parse(&out) {
            Some(step) => step,
            None if status.is_ok_and(|status| status.success()) => Step::Done,
            None => Step::Failed(plain(&errors)),
        }
    }
}

/// The local page rclone serves to sign in, from a line of what it says.
fn sign_in_page(line: &str) -> Option<String> {
    let start = line.find("http://127.0.0.1:")?;
    let page: String = line[start..].chars().take_while(|c| !c.is_whitespace()).collect();
    page.contains("/auth").then_some(page)
}

/// The accounts' names in what `rclone listremotes --json` printed.
fn names(listed: &[u8]) -> Option<Vec<String>> {
    #[derive(Deserialize)]
    struct Listed {
        name: String,
    }
    let listed: Vec<Listed> = serde_json::from_slice(listed).ok()?;
    Some(listed.into_iter().map(|account| account.name).collect())
}

/// Takes the account `name` out of rclone's config, as after a setup left halfway.
fn forget(name: &str) {
    let _ = Command::new("rclone")
        .args(["config", "delete", name, "--ask-password=false"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_rclones_questions() {
        let warning = r#"{"State":"client_id_warning","Option":{"Name":"config_shared_client_id","Help":"Continue using the shared client_id anyway?","Default":false,"Examples":[{"Value":"true","Help":"Yes"},{"Value":"false","Help":"No"}],"Exclusive":true,"DefaultStr":"false","Type":"bool"},"Error":"","Result":""}"#;
        let Some(Step::Ask(question)) = parse(&format!("NOTICE: config not found\n{warning}")) else { panic!() };
        assert_eq!((question.state.as_str(), question.answer.clone()), ("client_id_warning", Answer::YesNo));
        assert_eq!(question.default, "false");

        let id = r#"{"State":"client_id_set","Option":{"Name":"client_id","Help":"Google Application Client Id","DefaultStr":"","Type":"string"},"Error":""}"#;
        let Some(Step::Ask(question)) = parse(id) else { panic!() };
        assert_eq!(question.answer, Answer::Text);

        let kind = r#"{"State":"choose_type","Option":{"Name":"config_type","Help":"Type of connection","Examples":[{"Value":"onedrive","Help":"OneDrive Personal or Business"},{"Value":"sharepoint","Help":"Root Sharepoint site"}],"Exclusive":false,"DefaultStr":"onedrive","Type":"string"},"Error":"bad answer"}"#;
        let Some(Step::Ask(question)) = parse(kind) else { panic!() };
        assert!(matches!(&question.answer, Answer::Choice { choices, open: true } if choices.len() == 2));
        assert_eq!(question.error.as_deref(), Some("rclone couldn't set it up"));

        assert_eq!(parse(r#"{"State":"","Option":null,"Error":"","Result":""}"#), Some(Step::Done));
        assert_eq!(
            parse(r#"{"State":"","Option":null,"Error":"failed to get token: access_denied","Result":""}"#),
            Some(Step::Failed("access wasn't allowed in the browser".into()))
        );
        assert_eq!(parse("nothing here"), None);
    }

    #[test]
    fn finds_the_sign_in_page_rclone_serves() {
        let line = "NOTICE: If your browser doesn't open automatically go to the following link: http://127.0.0.1:53682/auth?state=abc";
        assert_eq!(sign_in_page(line).as_deref(), Some("http://127.0.0.1:53682/auth?state=abc"));
        assert_eq!(sign_in_page("NOTICE: Log in and authorize rclone for access"), None);
    }

    #[test]
    #[ignore = "runs rclone: RCLONE_CONFIG must name a throwaway config"]
    fn walks_rclones_questions_up_to_the_browser() {
        let config = std::env::var("RCLONE_CONFIG").expect("a throwaway RCLONE_CONFIG");
        assert!(config.contains("scratchpad") || config.starts_with("/tmp/"), "not a throwaway config: {config}");
        let listed = |name: &str| {
            let listed = Command::new("rclone").args(["listremotes", "--json"]).output().unwrap();
            names(&listed.stdout).unwrap().iter().any(|listed| listed == name)
        };
        let asking = Asking::default();
        let (name, Step::Ask(warning)) = asking.add(&SERVICES[0]) else { panic!("no first question") };
        assert_eq!((name.as_str(), warning.state.as_str()), ("gdrive", "client_id_warning"));
        assert!(being_added("gdrive") && listed("gdrive"));
        let Step::Ask(id) = asking.answer(&name, &warning.state, "false") else { panic!() };
        assert_eq!(id.name, "client_id");
        let made_up = "made-up.apps.googleusercontent.com";
        let Step::Ask(secret) = asking.answer(&name, &id.state, made_up) else { panic!() };
        assert_eq!(secret.name, "client_secret");
        let Step::Ask(browser) = asking.answer(&name, &secret.state, "made-up") else { panic!() };
        // Answering this would open the browser: the test stops here.
        assert_eq!(browser.name, IN_BROWSER);
        let config = std::fs::read_to_string(&config).unwrap();
        assert!(config.contains(made_up), "the answer went through the environment");

        // A second one takes the next name; signing the first in again keeps what it has.
        let second = Asking::default();
        let (next, _) = second.add(&SERVICES[0]);
        assert_eq!(next, "gdrive2");
        second.end(false);
        assert!(!listed("gdrive2") && !being_added("gdrive2"));
        let again = Asking::default();
        let Step::Ask(browser) = again.renew(&name) else { panic!() };
        assert_eq!(browser.name, IN_BROWSER);
        again.end(false);
        assert!(listed("gdrive"), "signing in again never takes the account out");

        asking.end(false);
        assert!(!listed("gdrive") && !being_added("gdrive"));
    }

    #[test]
    fn names_a_new_account_apart_from_the_others() {
        let drive = &SERVICES[0];
        assert_eq!(free_name(drive, &[]), "gdrive");
        assert_eq!(free_name(drive, &["gdrive".into(), "gdrive2".into()]), "gdrive3");
    }
}
