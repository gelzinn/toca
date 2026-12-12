//! Thumbnails in the freedesktop cache that file managers and image viewers share: one made
//! here is reused by the others, and theirs by toca.
//!
//! The cache keeps one PNG per file and size, named after the MD5 of the file's URI, and
//! records the file's modification time inside it, so a thumbnail of an older version of the
//! file is never shown.

use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Child, ExitStatus},
    process::{Command, Stdio},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use image::{DynamicImage, ImageReader, RgbaImage};
use md5::{Digest, Md5};

use crate::mime::data_dirs;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Size {
    Normal,
    Large,
    XLarge,
}

impl Size {
    pub fn pixels(self) -> u32 {
        match self {
            Size::Normal => 128,
            Size::Large => 256,
            Size::XLarge => 512,
        }
    }

    fn dir(self) -> &'static str {
        match self {
            Size::Normal => "normal",
            Size::Large => "large",
            Size::XLarge => "x-large",
        }
    }

    /// This size and the larger ones, any of which can stand in for it scaled down.
    fn and_larger(self) -> &'static [Size] {
        match self {
            Size::Normal => &[Size::Normal, Size::Large, Size::XLarge],
            Size::Large => &[Size::Large, Size::XLarge],
            Size::XLarge => &[Size::XLarge],
        }
    }
}

/// The version of a file a thumbnail is for.
#[derive(Clone, Copy, Debug)]
pub struct Source<'a> {
    pub path: &'a Path,
    /// Seconds since the epoch, as the cache records it.
    pub mtime: u64,
    pub size: u64,
    pub mime: Option<&'a str>,
}

/// `$XDG_CACHE_HOME/thumbnails`.
pub fn cache_root() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| crate::places::home().join(".cache"))
        .join("thumbnails")
}

/// The file's URI the way GLib writes it, which is what the cache's names are hashed from: one
/// differing escape and the thumbnails other programs made are never found.
pub fn uri(path: &Path) -> String {
    const KEEP: &[u8] = b"!$&'()*+,-./:=@_~";
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || KEEP.contains(&byte) {
            uri.push(byte as char);
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

fn hash(uri: &str) -> String {
    Md5::digest(uri.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn path_in(root: &Path, dir: &str, uri: &str) -> PathBuf {
    root.join(dir).join(format!("{}.png", hash(uri)))
}

/// A thumbnail already in the cache for this version of the file, in `size` or larger.
pub fn lookup(root: &Path, source: Source, size: Size) -> Option<PathBuf> {
    let uri = uri(source.path);
    size.and_larger().iter().map(|s| path_in(root, s.dir(), &uri)).find(|candidate| is_current(candidate, source))
}

/// Whether making a thumbnail of this version of the file already failed, here or in an
/// earlier run, so it isn't tried again on every visit to its folder.
pub fn failed(root: &Path, source: Source) -> bool {
    is_current(&path_in(root, FAIL_DIR, &uri(source.path)), source)
}

const FAIL_DIR: &str = "fail/toca";

fn is_current(thumbnail: &Path, source: Source) -> bool {
    let Ok(data) = fs::read(thumbnail) else { return false };
    text_chunks(&data).get("Thumb::MTime").is_some_and(|mtime| *mtime == source.mtime.to_string())
}

/// The `tEXt` chunks of a PNG, which the cache uses for its metadata. They come before the
/// image data, so reading stops there.
pub fn text_chunks(png: &[u8]) -> HashMap<String, String> {
    let mut chunks = HashMap::new();
    let mut at = 8;
    while let Some(header) = png.get(at..at + 8) {
        let length = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let kind = &header[4..8];
        if kind == b"IDAT" || kind == b"IEND" {
            break;
        }
        if kind == b"tEXt"
            && let Some(data) = png.get(at + 8..at + 8 + length)
            && let Some(nul) = data.iter().position(|&b| b == 0)
        {
            // tEXt is Latin-1, which maps byte for byte onto the first 256 code points.
            let latin1 = |bytes: &[u8]| bytes.iter().map(|&b| b as char).collect::<String>();
            chunks.insert(latin1(&data[..nul]), latin1(&data[nul + 1..]));
        }
        at += 12 + length;
    }
    chunks
}

/// Formats decoded here, with the same decoders the window draws images with. The rest go to
/// the thumbnailers the system has installed.
fn decoded_here(mime: Option<&str>) -> bool {
    matches!(
        mime,
        Some(
            "image/png"
                | "image/jpeg"
                | "image/gif"
                | "image/webp"
                | "image/bmp"
                | "image/vnd.microsoft.icon"
                | "image/tiff"
                | "image/x-tga"
                | "image/x-portable-anymap"
                | "image/x-portable-bitmap"
                | "image/x-portable-graymap"
                | "image/x-portable-pixmap"
                | "image/qoi"
        )
    )
}

/// Files larger than this aren't decoded here: a thumbnail isn't worth that much memory.
const MAX_DECODED_BYTES: u64 = 64 * 1024 * 1024;

/// Makes the thumbnail and stores it in the cache. A failure is recorded too, so the file isn't
/// tried again until it changes.
pub fn generate(root: &Path, source: Source, size: Size, thumbnailers: &Thumbnailers) -> io::Result<PathBuf> {
    // The spec keeps the cache from thumbnailing itself.
    if source.path.starts_with(root) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "inside the thumbnail cache"));
    }
    let uri = uri(source.path);
    let made = make(source, &uri, size, thumbnailers).and_then(|image| {
        let path = path_in(root, size.dir(), &uri);
        store(&path, &image, &uri, source)?;
        Ok(path)
    });
    // An Office document the list's thumbnailer had no picture of may still have its page
    // drawn for the preview pane: the failure isn't kept for it.
    let drawable = size != Size::XLarge && office_drawn(source.mime);
    // Nor for a file in a cloud account, where it may be the service that failed, for now.
    if made.is_err() && !drawable && !crate::cloud::holds(source.path) {
        let _ = store(&path_in(root, FAIL_DIR, &uri), &RgbaImage::new(1, 1), &uri, source);
    }
    made
}

fn make(source: Source, uri: &str, size: Size, thumbnailers: &Thumbnailers) -> io::Result<RgbaImage> {
    let image = if decoded_here(source.mime) && source.size <= MAX_DECODED_BYTES {
        decode(source.path)?
    } else {
        let mime = source.mime.ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "unknown type"))?;
        let made = thumbnailers
            .find(mime)
            .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, format!("no thumbnailer for {mime}")))
            .and_then(|thumbnailer| {
                let scratch = tempfile::tempdir()?;
                let output = scratch.path().join("thumbnail.png");
                thumbnailer.run(source.path, uri, &output, size.pixels())?;
                decode(&output)
            });
        match made {
            Err(_) if size == Size::XLarge && office_drawn(source.mime) => first_page(source.path)?,
            made => made?,
        }
    };
    let edge = size.pixels();
    // Never enlarged: a small icon stays small rather than turning to mush.
    let image = if image.width() > edge || image.height() > edge { image.thumbnail(edge, edge) } else { image };
    Ok(image.into_rgba8())
}

/// Whether the file is an Office document that LibreOffice can draw the first page of: what a
/// word processor, a spreadsheet or a presentation saves mostly holds no picture of its own for
/// the thumbnailers to take.
fn office_drawn(mime: Option<&str>) -> bool {
    let office = mime.is_some_and(|mime| {
        mime.starts_with("application/vnd.openxmlformats-officedocument.")
            || mime.starts_with("application/vnd.oasis.opendocument.")
            || matches!(mime, "application/msword" | "application/vnd.ms-excel" | "application/vnd.ms-powerpoint")
    });
    office && crate::launch::on_path("soffice")
}

/// The first page of an Office document, drawn by LibreOffice with no window, in a profile of
/// toca's own so it never meets a LibreOffice the user has open. It takes a second or two, so
/// it's made only for the preview pane, one at a time.
fn first_page(path: &Path) -> io::Result<DynamicImage> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let profile = crate::store::cache_dir().join("office");
    let scratch = tempfile::tempdir()?;
    let child = Command::new("soffice")
        .arg(format!("-env:UserInstallation={}", uri(&profile)))
        .args(["--headless", "--norestore", "--convert-to", "png", "--outdir"])
        .arg(scratch.path())
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // The first run makes the profile, which takes a few seconds more.
    let status = wait_or_kill(child, "LibreOffice", Duration::from_secs(40))?;
    let page = fs::read_dir(scratch.path())?
        .flatten()
        .map(|entry| entry.path())
        .find(|page| page.extension().is_some_and(|extension| extension == "png"));
    match page {
        Some(page) if status.success() => decode(&page),
        _ => Err(io::Error::other("LibreOffice couldn't draw it")),
    }
}

/// Waits for `child` to finish, killing it once it's taken longer than `limit`.
fn wait_or_kill(mut child: Child, name: &str, limit: Duration) -> io::Result<ExitStatus> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if started.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(io::ErrorKind::TimedOut, format!("{name} took too long")));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn decode(path: &Path) -> io::Result<DynamicImage> {
    ImageReader::open(path)?.with_guessed_format()?.decode().map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Writes the PNG next to its final name and renames it into place, so a reader never sees half
/// a file; readable by the user only, as the spec asks.
fn store(path: &Path, image: &RgbaImage, uri: &str, source: Source) -> io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().expect("cache paths have a folder");
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let temp = dir.join(format!(
        ".{}.{}-{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        let file = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
        let mut writer = io::BufWriter::new(file);
        let mut encoder = png::Encoder::new(&mut writer, image.width(), image.height());
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let invalid = |e: png::EncodingError| io::Error::new(io::ErrorKind::InvalidData, e);
        for (key, value) in [
            ("Thumb::URI", uri.to_string()),
            ("Thumb::MTime", source.mtime.to_string()),
            ("Thumb::Size", source.size.to_string()),
            ("Software", "toca".to_string()),
        ] {
            encoder.add_text_chunk(key.to_string(), value).map_err(invalid)?;
        }
        let mut png = encoder.write_header().map_err(invalid)?;
        png.write_image_data(image.as_raw()).map_err(invalid)?;
        png.finish().map_err(invalid)?;
        writer.flush()?;
        fs::rename(&temp, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

/// An image's width and height, from its header alone.
pub fn image_size(path: &Path) -> Option<(u32, u32)> {
    ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_dimensions().ok()
}

/// Reads a cached thumbnail into pixels the GPU takes as they are: BGRA, not RGBA.
pub fn load_bgra(path: &Path) -> io::Result<RgbaImage> {
    let mut image = decode(path)?.into_rgba8();
    for pixel in image.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(image)
}

/// A program that makes thumbnails of some file types, from a `.thumbnailer` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumbnailer {
    exec: Vec<String>,
    mimes: Vec<String>,
}

/// A thumbnailer that takes longer than this is stuck; it's killed and the file gets an icon.
const THUMBNAILER_TIMEOUT: Duration = Duration::from_secs(20);

impl Thumbnailer {
    pub fn parse(text: &str) -> Option<Self> {
        let field = |key: &str| {
            text.lines().find_map(|line| line.strip_prefix(key)?.trim_start().strip_prefix('=').map(str::trim))
        };
        let exec: Vec<String> = field("Exec")?.split_whitespace().map(str::to_string).collect();
        let mimes = field("MimeType")?.split(';').filter(|m| !m.is_empty()).map(str::to_string).collect();
        (!exec.is_empty()).then_some(Self { exec, mimes })
    }

    /// The command line with the input, output and size filled in. Each piece stays one
    /// argument, so a path with spaces needs no quoting.
    fn command(&self, input: &Path, uri: &str, output: &Path, size: u32) -> Vec<String> {
        self.exec
            .iter()
            .map(|arg| {
                let mut out = String::new();
                let mut chars = arg.chars();
                while let Some(c) = chars.next() {
                    if c != '%' {
                        out.push(c);
                        continue;
                    }
                    match chars.next() {
                        Some('i') => out.push_str(&input.to_string_lossy()),
                        Some('u') => out.push_str(uri),
                        Some('o') => out.push_str(&output.to_string_lossy()),
                        Some('s') => out.push_str(&size.to_string()),
                        Some('%') => out.push('%'),
                        Some(other) => {
                            out.push('%');
                            out.push(other);
                        }
                        None => out.push('%'),
                    }
                }
                out
            })
            .collect()
    }

    fn run(&self, input: &Path, uri: &str, output: &Path, size: u32) -> io::Result<()> {
        let args = self.command(input, uri, output, size);
        let child = Command::new(&args[0])
            .args(&args[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let status = wait_or_kill(child, &args[0], THUMBNAILER_TIMEOUT)?;
        if !status.success() || !output.exists() {
            return Err(io::Error::other(format!("{} failed", args[0])));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Thumbnailers {
    list: Vec<Thumbnailer>,
}

impl Thumbnailers {
    /// The `.thumbnailer` files in every data directory, the user's first so theirs win.
    pub fn load() -> Self {
        let mut list = Vec::new();
        for dir in data_dirs() {
            let Ok(entries) = fs::read_dir(dir.join("thumbnailers")) else { continue };
            let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            files.sort();
            list.extend(
                files
                    .iter()
                    .filter(|p| p.extension().is_some_and(|e| e == "thumbnailer"))
                    .filter_map(|p| Thumbnailer::parse(&fs::read_to_string(p).ok()?)),
            );
        }
        Self { list }
    }

    pub fn from_list(list: Vec<Thumbnailer>) -> Self {
        Self { list }
    }

    pub fn find(&self, mime: &str) -> Option<&Thumbnailer> {
        self.list.iter().find(|t| t.mimes.iter().any(|m| m == mime))
    }

    /// Whether a thumbnail can be made for this type at all.
    pub fn handles(&self, mime: Option<&str>) -> bool {
        decoded_here(mime) || mime.is_some_and(|m| self.find(m).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_escapes_like_glib() {
        assert_eq!(
            uri(Path::new("/home/u/My Photos/ação #1 (b)+c.png")),
            "file:///home/u/My%20Photos/a%C3%A7%C3%A3o%20%231%20(b)+c.png"
        );
    }

    #[test]
    fn hash_matches_the_spec_example() {
        assert_eq!(hash("file:///home/jens/photos/me.png"), "c6ee772d9e49320e97ec29a7eb5b1697");
    }

    fn photo(dir: &Path, name: &str, width: u32, height: u32) -> PathBuf {
        let path = dir.join(name);
        RgbaImage::from_fn(width, height, |x, y| image::Rgba([x as u8, y as u8, 128, 255])).save(&path).unwrap();
        path
    }

    fn source(path: &Path, mime: &'static str) -> Source<'static> {
        let path: &'static Path = Box::leak(path.to_path_buf().into_boxed_path());
        Source { path, mtime: 1_700_000_000, size: fs::metadata(path).unwrap().len(), mime: Some(mime) }
    }

    #[test]
    fn makes_stores_and_finds_a_thumbnail() {
        let files = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let src = source(&photo(files.path(), "praia ação.png", 400, 300), "image/png");
        assert_eq!(lookup(cache.path(), src, Size::Normal), None);

        let made = generate(cache.path(), src, Size::Normal, &Thumbnailers::default()).unwrap();
        let data = fs::read(&made).unwrap();
        let chunks = text_chunks(&data);
        assert_eq!(chunks["Thumb::URI"], uri(src.path));
        assert_eq!(chunks["Thumb::MTime"], "1700000000");
        assert_eq!(image::image_dimensions(&made).unwrap(), (128, 96));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&made).unwrap().permissions().mode() & 0o777, 0o600);

        assert_eq!(lookup(cache.path(), src, Size::Normal), Some(made));
        // A changed file doesn't get its old thumbnail.
        assert_eq!(lookup(cache.path(), Source { mtime: 1, ..src }, Size::Normal), None);
        // A larger size doesn't make do with a smaller thumbnail.
        assert_eq!(lookup(cache.path(), src, Size::Large), None);
    }

    #[test]
    fn small_images_are_not_enlarged() {
        let files = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let src = source(&photo(files.path(), "icon.png", 32, 16), "image/png");
        let made = generate(cache.path(), src, Size::Large, &Thumbnailers::default()).unwrap();
        assert_eq!(image::image_dimensions(&made).unwrap(), (32, 16));
    }

    #[test]
    fn a_broken_file_is_remembered_as_failed() {
        let files = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        let path = files.path().join("broken.jpg");
        fs::write(&path, b"not a jpeg at all").unwrap();
        let src = source(&path, "image/jpeg");
        assert!(!failed(cache.path(), src));
        assert!(generate(cache.path(), src, Size::Normal, &Thumbnailers::default()).is_err());
        assert!(failed(cache.path(), src));
        assert!(!failed(cache.path(), Source { mtime: 2, ..src }));
    }

    #[test]
    fn thumbnailers_parse_and_fill_in_arguments() {
        let t = Thumbnailer::parse(
            "[Thumbnailer Entry]\nTryExec=x\nExec=thumb -s %s %u --out=%o %i 100%%\nMimeType=video/mp4;video/webm;\n",
        )
        .unwrap();
        assert_eq!(t.mimes, ["video/mp4", "video/webm"]);
        let args = t.command(Path::new("/a b/v.mp4"), "file:///a%20b/v.mp4", Path::new("/tmp/o.png"), 256);
        assert_eq!(args, ["thumb", "-s", "256", "file:///a%20b/v.mp4", "--out=/tmp/o.png", "/a b/v.mp4", "100%"]);
    }

    #[test]
    fn runs_a_thumbnailer_for_other_types() {
        let files = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        // Stands in for a video thumbnailer: "renders" a frame by copying a picture.
        let frame = photo(files.path(), "frame.png", 640, 360);
        let fake = Thumbnailer {
            exec: vec!["cp".into(), frame.display().to_string(), "%o".into()],
            mimes: vec!["video/mp4".into()],
        };
        let video = files.path().join("ferias.mp4");
        fs::write(&video, b"\0\0\0 ftypisom").unwrap();
        let src = source(&video, "video/mp4");
        let thumbnailers = Thumbnailers::from_list(vec![fake]);
        assert!(thumbnailers.handles(Some("video/mp4")));
        let made = generate(cache.path(), src, Size::Large, &thumbnailers).unwrap();
        assert_eq!(image::image_dimensions(&made).unwrap(), (256, 144));
    }

    #[test]
    fn nothing_inside_the_cache_is_thumbnailed() {
        let cache = tempfile::tempdir().unwrap();
        let inside = photo(cache.path(), "x.png", 10, 10);
        let src = source(&inside, "image/png");
        assert!(generate(cache.path(), src, Size::Normal, &Thumbnailers::default()).is_err());
    }
}
