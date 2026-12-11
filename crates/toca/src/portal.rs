//! `toca --portal`: the desktop's file chooser, as xdg-desktop-portal's FileChooser backend.
//! Each request runs a chooser window, `toca --choose`, as a process of its own: the request
//! goes to it in a file and the answer comes back in another, both in a private folder made for
//! that request. D-Bus starts the service on the first request, and it leaves once idle.
//!
//! A chooser that can't open, such as one that finds no display, doesn't fail the request: it
//! goes on to the next chooser the desktop has, Folio's and then GTK's, as it came.

use std::{
    path::PathBuf,
    process::ExitCode,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use ashpd::{
    MaybeAppID, PortalError, Uri, WindowIdentifierType,
    async_trait::async_trait,
    backend::{Builder, Result, file_chooser::FileChooserImpl, request::RequestImpl},
    desktop::{
        HandleToken,
        file_chooser::{
            Choice as PortalChoice, FileFilter as PortalFilter, OpenFileOptions, SaveFileOptions, SaveFilesOptions,
            SelectedFiles,
        },
    },
    zbus::{self, ObjectPath, export::serde::Serialize, zvariant::Type},
};
use futures::task::{FutureObj, Spawn, SpawnError};
use toca_core::chooser::{self, Choice, FileFilter, Mode, Reply, Request};

pub const NAME: &str = "org.freedesktop.impl.portal.desktop.toca";
/// D-Bus starts the service again for the next request, so it doesn't stay around for one.
const IDLE: Duration = Duration::from_secs(30);
/// The choosers a request goes on to when toca's can't open, in turn: those the desktop lists
/// after toca, Folio's and GTK's. One that isn't there is skipped.
const NEXT: [&str; 2] = ["org.freedesktop.impl.portal.desktop.folio", "org.freedesktop.impl.portal.desktop.gtk"];

pub fn serve() -> ExitCode {
    let activity = Arc::new(Activity::default());
    let chooser = Chooser { activity: activity.clone() };
    // Serving runs until the connection closes; the service ends sooner, once idle.
    let serving = async move {
        Builder::new(NAME)?
            .file_chooser(chooser)
            .with_spawn(Spawner)
            // Another service took the name: this one has nothing left to answer.
            .with_name_lost(|| std::process::exit(0))
            .build()
            .await?;
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let idle = async move {
        while activity.idle_for() < IDLE {
            smol::Timer::after(Duration::from_secs(5)).await;
        }
        Ok(())
    };
    let served = smol::block_on(smol::future::or(serving, idle));
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("toca: the file chooser service couldn't start: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Runs the futures ashpd hands over on smol's executor.
struct Spawner;

impl Spawn for Spawner {
    fn spawn_obj(&self, future: FutureObj<'static, ()>) -> std::result::Result<(), SpawnError> {
        smol::spawn(future).detach();
        Ok(())
    }
}

/// How many choosers are open, and since when none has been.
struct Activity {
    open: AtomicUsize,
    quiet_since: Mutex<Instant>,
}

impl Default for Activity {
    fn default() -> Self {
        Self { open: AtomicUsize::new(0), quiet_since: Mutex::new(Instant::now()) }
    }
}

impl Activity {
    fn begin(self: &Arc<Self>) -> Busy {
        self.open.fetch_add(1, Ordering::SeqCst);
        Busy(self.clone())
    }

    fn idle_for(&self) -> Duration {
        if self.open.load(Ordering::SeqCst) > 0 {
            return Duration::ZERO;
        }
        self.quiet_since.lock().map(|since| since.elapsed()).unwrap_or_default()
    }
}

/// One chooser open. Dropped when it answers, and also when the caller withdraws the request,
/// which drops the whole future.
struct Busy(Arc<Activity>);

impl Drop for Busy {
    fn drop(&mut self) {
        if let Ok(mut since) = self.0.quiet_since.lock() {
            *since = Instant::now();
        }
        self.0.open.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Chooser {
    activity: Arc<Activity>,
}

#[async_trait]
impl RequestImpl for Chooser {
    // A closed request drops the future waiting on its chooser, and with it the process,
    // which is killed then: there's nothing else to undo.
    async fn close(&self, _token: HandleToken) {}
}

#[async_trait]
impl FileChooserImpl for Chooser {
    async fn open_file(
        &self,
        _token: HandleToken,
        app_id: Option<MaybeAppID>,
        window: Option<WindowIdentifierType>,
        title: &str,
        options: OpenFileOptions,
    ) -> Result<SelectedFiles> {
        let mut request = Request::new(Mode::Open, title);
        request.accept_label = options.accept_label().map(str::to_string);
        request.directory = options.directory().unwrap_or(false);
        request.multiple = options.multiple().unwrap_or(false);
        request.folder = options.current_folder().map(|f| f.as_ref().to_path_buf());
        request.choices = options.choices().iter().map(choice).collect();
        let filters = offered(options.filters(), options.current_filter(), &mut request);
        self.run(request, filters, Call::new("OpenFile", app_id, window, title, options)).await
    }

    async fn save_file(
        &self,
        _token: HandleToken,
        app_id: Option<MaybeAppID>,
        window: Option<WindowIdentifierType>,
        title: &str,
        options: SaveFileOptions,
    ) -> Result<SelectedFiles> {
        let mut request = Request::new(Mode::Save, title);
        request.accept_label = options.accept_label().map(str::to_string);
        request.folder = options.current_folder().map(|f| f.as_ref().to_path_buf());
        request.name = options.current_name().map(str::to_string);
        // Saving a file that exists already: it starts where that file is, under its name.
        if let Some(file) = options.current_file().map(|f| f.as_ref().to_path_buf()) {
            request.folder = file.parent().map(PathBuf::from).or(request.folder);
            request.name = file.file_name().map(|n| n.to_string_lossy().into_owned()).or(request.name);
        }
        request.choices = options.choices().iter().map(choice).collect();
        let filters = offered(options.filters(), options.current_filter(), &mut request);
        self.run(request, filters, Call::new("SaveFile", app_id, window, title, options)).await
    }

    async fn save_files(
        &self,
        _token: HandleToken,
        app_id: Option<MaybeAppID>,
        window: Option<WindowIdentifierType>,
        title: &str,
        options: SaveFilesOptions,
    ) -> Result<SelectedFiles> {
        let mut request = Request::new(Mode::SaveFiles, title);
        request.accept_label = options.accept_label().map(str::to_string);
        request.folder = options.current_folder().map(|f| f.as_ref().to_path_buf());
        request.files = options
            .files()
            .iter()
            .filter_map(|f| f.as_ref().file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        request.choices = options.choices().iter().map(choice).collect();
        self.run(request, Vec::new(), Call::new("SaveFiles", app_id, window, title, options)).await
    }
}

impl Chooser {
    async fn run<O: Serialize + Type>(
        &self,
        request: Request,
        filters: Vec<PortalFilter>,
        call: Call<O>,
    ) -> Result<SelectedFiles> {
        let _busy = self.activity.begin();
        match choose(request, &filters).await {
            Chosen::Files(selected) => Ok(selected),
            Chosen::Cancelled => Err(PortalError::Cancelled("Nothing was chosen".into())),
            Chosen::Failed(why) => {
                eprintln!("toca: the chooser failed ({why}); the request goes on to the next one");
                call.hand_on().await.unwrap_or(Err(PortalError::Failed(why)))
            }
        }
    }
}

/// How a chooser window ended.
enum Chosen {
    Files(SelectedFiles),
    Cancelled,
    /// It couldn't open, or stopped without an answer: why, in words.
    Failed(String),
}

/// Runs a chooser window for `request` and reads its answer once it's gone.
async fn choose(request: Request, filters: &[PortalFilter]) -> Chosen {
    let exchange = match exchange_dir() {
        Ok(exchange) => exchange,
        Err(error) => return Chosen::Failed(format!("no folder for the request: {error}")),
    };
    if let Err(error) = chooser::write(&chooser::request_file(exchange.path()), &request) {
        return Chosen::Failed(format!("the request couldn't be written: {error}"));
    }
    let started = std::env::current_exe().and_then(|exe| {
        smol::process::Command::new(exe).arg("--choose").arg(exchange.path()).kill_on_drop(true).spawn()
    });
    let mut window = match started {
        Ok(window) => window,
        Err(error) => return Chosen::Failed(format!("the window couldn't start: {error}")),
    };
    let status = match window.status().await {
        Ok(status) => status,
        Err(error) => return Chosen::Failed(error.to_string()),
    };
    match chooser::read::<Reply>(&chooser::reply_file(exchange.path())) {
        Ok(reply) if !reply.uris.is_empty() => {
            let mut selected = SelectedFiles::default();
            for uri in &reply.uris {
                match Uri::parse(uri) {
                    Ok(uri) => selected = selected.uri(uri),
                    Err(error) => return Chosen::Failed(format!("{uri}: {error}")),
                }
            }
            for (id, value) in &reply.choices {
                selected = selected.choice(id, value);
            }
            Chosen::Files(selected.current_filter(reply.filter.and_then(|f| filters.get(f).cloned())))
        }
        _ if status.success() => Chosen::Cancelled,
        _ => Chosen::Failed(format!("the window stopped: {status}")),
    }
}

/// A request as the portal made it, to make again of another chooser.
struct Call<O> {
    method: &'static str,
    app_id: String,
    window: String,
    title: String,
    options: O,
}

impl<O: Serialize + Type> Call<O> {
    fn new(
        method: &'static str,
        app_id: Option<MaybeAppID>,
        window: Option<WindowIdentifierType>,
        title: &str,
        options: O,
    ) -> Self {
        let text = |value: Option<String>| value.unwrap_or_default();
        Self {
            method,
            app_id: text(app_id.map(|id| id.to_string())),
            window: text(window.map(|w| w.to_string())),
            title: title.to_string(),
            options,
        }
    }

    /// The answer of the first chooser after toca's that's there, or `None` if none is.
    async fn hand_on(&self) -> Option<Result<SelectedFiles>> {
        let connection = zbus::Connection::session().await.ok()?;
        for name in NEXT {
            let handle = Withdraw::new(&connection, name);
            let args = (&handle.path, &self.app_id, &self.window, &self.title, &self.options);
            let answer = connection
                .call_method(
                    Some(name),
                    "/org/freedesktop/portal/desktop",
                    Some("org.freedesktop.impl.portal.FileChooser"),
                    self.method,
                    &args,
                )
                .await;
            let message = match answer {
                Ok(message) => message,
                // Not installed: the next one, then.
                Err(zbus::Error::MethodError(error, _, _))
                    if matches!(
                        error.as_str(),
                        "org.freedesktop.DBus.Error.ServiceUnknown" | "org.freedesktop.DBus.Error.NameHasNoOwner"
                    ) =>
                {
                    handle.answered();
                    continue;
                }
                Err(error) => {
                    handle.answered();
                    return Some(Err(PortalError::Failed(format!("{name}: {error}"))));
                }
            };
            handle.answered();
            let answer = message.body().deserialize::<(u32, SelectedFiles)>();
            return Some(match answer {
                Ok((0, selected)) => Ok(selected),
                Ok((1, _)) => Err(PortalError::Cancelled("Nothing was chosen".into())),
                Ok((code, _)) => Err(PortalError::Failed(format!("{name} answered {code}"))),
                Err(error) => Err(PortalError::Failed(format!("{name}: {error}"))),
            });
        }
        None
    }
}

/// A request handed on, under a path of its own. If the caller withdraws it before the other
/// chooser answers, the future waiting on it is dropped, and the request is closed there too.
struct Withdraw {
    connection: zbus::Connection,
    name: &'static str,
    path: ObjectPath<'static>,
    open: std::cell::Cell<bool>,
}

impl Withdraw {
    fn new(connection: &zbus::Connection, name: &'static str) -> Self {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = format!("/org/freedesktop/portal/desktop/request/toca/p{}_{id}", std::process::id());
        let path = ObjectPath::try_from(path).expect("only letters, digits and underscores");
        Self { connection: connection.clone(), name, path, open: std::cell::Cell::new(true) }
    }

    fn answered(&self) {
        self.open.set(false);
    }
}

impl Drop for Withdraw {
    fn drop(&mut self) {
        if !self.open.get() {
            return;
        }
        let (connection, name, path) = (self.connection.clone(), self.name, self.path.clone());
        smol::spawn(async move {
            let close =
                connection.call_method(Some(name), path, Some("org.freedesktop.impl.portal.Request"), "Close", &());
            let _ = close.await;
        })
        .detach();
    }
}

/// The folder a request and its answer pass through, private to the user and gone with it.
fn exchange_dir() -> std::io::Result<tempfile::TempDir> {
    let base = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    tempfile::Builder::new().prefix("toca-chooser-").tempdir_in(base)
}

/// The program's filters as the chooser takes them, with the one asked for selected, and the
/// same list as the portal has them, to name the one picked in the answer.
fn offered(filters: &[PortalFilter], current: Option<&PortalFilter>, request: &mut Request) -> Vec<PortalFilter> {
    let mut offered = filters.to_vec();
    request.filters = offered.iter().map(filter).collect();
    if let Some(current) = current {
        if !offered.contains(current) {
            offered.push(current.clone());
        }
        request.choose_filter(filter(current));
    }
    offered
}

fn choice(portal: &PortalChoice) -> Choice {
    let options = portal.pairs().into_iter().map(|(id, label)| (id.to_string(), label.to_string())).collect();
    Choice::new(portal.id(), portal.label(), options, portal.initial_selection())
}

fn filter(portal: &PortalFilter) -> FileFilter {
    FileFilter {
        label: portal.label().to_string(),
        mimes: portal.mimetype_filters().into_iter().map(str::to_string).collect(),
        globs: portal.pattern_filters().into_iter().map(str::to_string).collect(),
    }
}
