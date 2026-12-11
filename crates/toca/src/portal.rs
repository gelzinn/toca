//! `toca --portal`: the desktop's file chooser, as xdg-desktop-portal's FileChooser backend.
//! Each request runs a chooser window, `toca --choose`, as a process of its own: the request
//! goes to it in a file and the answer comes back in another, both in a private folder made for
//! that request. D-Bus starts the service on the first request, and it leaves once idle.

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
};
use futures::task::{FutureObj, Spawn, SpawnError};
use toca_core::chooser::{self, Choice, FileFilter, Mode, Reply, Request};

pub const NAME: &str = "org.freedesktop.impl.portal.desktop.toca";
/// D-Bus starts the service again for the next request, so it doesn't stay around for one.
const IDLE: Duration = Duration::from_secs(30);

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
        _app_id: Option<MaybeAppID>,
        _window: Option<WindowIdentifierType>,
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
        self.run(request, filters).await
    }

    async fn save_file(
        &self,
        _token: HandleToken,
        _app_id: Option<MaybeAppID>,
        _window: Option<WindowIdentifierType>,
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
        self.run(request, filters).await
    }

    async fn save_files(
        &self,
        _token: HandleToken,
        _app_id: Option<MaybeAppID>,
        _window: Option<WindowIdentifierType>,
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
        self.run(request, Vec::new()).await
    }
}

impl Chooser {
    async fn run(&self, request: Request, filters: Vec<PortalFilter>) -> Result<SelectedFiles> {
        let _busy = self.activity.begin();
        let failed = |error: std::io::Error| PortalError::Failed(error.to_string());
        let exchange = exchange_dir().map_err(failed)?;
        chooser::write(&chooser::request_file(exchange.path()), &request).map_err(failed)?;
        let mut window = smol::process::Command::new(std::env::current_exe().map_err(failed)?)
            .arg("--choose")
            .arg(exchange.path())
            .kill_on_drop(true)
            .spawn()
            .map_err(failed)?;
        let status = window.status().await.map_err(failed)?;
        match chooser::read::<Reply>(&chooser::reply_file(exchange.path())) {
            Ok(reply) if !reply.uris.is_empty() => {
                let mut selected = SelectedFiles::default();
                for uri in &reply.uris {
                    selected = selected.uri(Uri::parse(uri).map_err(|e| PortalError::Failed(e.to_string()))?);
                }
                for (id, value) in &reply.choices {
                    selected = selected.choice(id, value);
                }
                Ok(selected.current_filter(reply.filter.and_then(|f| filters.get(f).cloned())))
            }
            _ if status.success() => Err(PortalError::Cancelled("Nothing was chosen".into())),
            _ => Err(PortalError::Failed(format!("The chooser stopped: {status}"))),
        }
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
