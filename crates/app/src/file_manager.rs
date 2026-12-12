//! The file manager's own service on the session bus, `org.freedesktop.FileManager1`: what a
//! browser's "Show in folder" asks, among other programs. Each request opens a toca window on
//! what it names. The bus starts the service when it's asked for, and it ends once it's been
//! idle a while.

use std::{
    process::ExitCode,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use toca_core::{launch, shown};

pub const NAME: &str = "org.freedesktop.FileManager1";

const PATH: &str = "/org/freedesktop/FileManager1";

/// How long the service waits for another request before it ends.
const IDLE: Duration = Duration::from_secs(30);

struct FileManager {
    asked: Arc<Mutex<Instant>>,
}

impl FileManager {
    fn open(&self, uris: &[String], items: bool, startup_id: &str) {
        *self.asked.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
        for path in shown::to_open(uris, items) {
            if let Err(error) = launch::open_in_toca(&path, startup_id) {
                eprintln!("toca: couldn't open {}: {error}", path.display());
            }
        }
    }
}

#[zbus::interface(name = "org.freedesktop.FileManager1")]
impl FileManager {
    fn show_folders(&self, uris: Vec<String>, startup_id: String) {
        self.open(&uris, false, &startup_id);
    }

    fn show_items(&self, uris: Vec<String>, startup_id: String) {
        self.open(&uris, true, &startup_id);
    }

    /// toca shows a file's properties beside it, Ctrl+I away: the file opens selected.
    fn show_item_properties(&self, uris: Vec<String>, startup_id: String) {
        self.open(&uris, true, &startup_id);
    }
}

pub fn serve() -> ExitCode {
    let asked = Arc::new(Mutex::new(Instant::now()));
    let manager = FileManager { asked: asked.clone() };
    let served = smol::block_on(async move {
        let _connection = zbus::connection::Builder::session().name(NAME).serve_at(PATH, manager).build().await?;
        while asked.lock().unwrap_or_else(PoisonError::into_inner).elapsed() < IDLE {
            smol::Timer::after(Duration::from_secs(5)).await;
        }
        Ok::<_, zbus::Error>(())
    });
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("toca: the file manager service couldn't start: {error}");
            ExitCode::FAILURE
        }
    }
}
