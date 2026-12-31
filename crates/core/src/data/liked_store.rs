//! Постоянный кэш любимых треков в обычной папке: десктоп и путь Android по умолчанию.

use crate::api::{self, Api, Track};
use crate::audio::stream::Buf;
use crate::config::{self, log, Config};
use crate::data::liked_cache::LikedCache;
use crate::data::save::{audio_ext, save_track, Naming};
use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};

const EXTS: [&str; 4] = ["mp3", "m4a", "aac", "flac"];

enum Job {
    Download(Box<Track>),
    Remove(String),
    Clear,
}

#[derive(Clone)]
struct Settings {
    on: bool,
    dir: String,
}

static JOBS: OnceLock<Sender<Job>> = OnceLock::new();
static API: Mutex<Option<Arc<Api>>> = Mutex::new(None);
static SETTINGS: Mutex<Settings> = Mutex::new(Settings { on: false, dir: String::new() });
/// stem → расширение. На тике плеера папку не перебираем.
static INDEX: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

struct Store;

impl LikedCache for Store {
    fn open(&self, id: &str) -> Option<File> {
        if !enabled() {
            return None;
        }
        open_file(&stem(id))
    }

    fn contains(&self, id: &str) -> bool {
        enabled() && cached_ext(&stem(id)).is_some_and(|ext| quality_ok(&ext))
    }

    fn store_buf(&self, id: &str, buf: &Buf) -> Result<(), String> {
        if !enabled() {
            return Ok(());
        }
        let stem = stem(id);
        if cached_ext(&stem).is_some_and(|ext| quality_ok(&ext)) {
            return Ok(());
        }
        let tmp_dir = tmp_dir();
        std::fs::create_dir_all(&tmp_dir).map_err(|e| e.to_string())?;
        let part = tmp_dir.join(format!("{stem}.part"));
        {
            let mut out = File::create(&part).map_err(|e| e.to_string())?;
            buf.copy_to(&mut out)?;
        }
        finish_part(&stem, &part)
    }

    fn liked_changed(&self, track: Track, liked: bool, api: Option<Api>) {
        if !enabled() {
            if !liked {
                remove_id(&track.id);
            }
            return;
        }
        if let Some(api) = api {
            *API.lock().unwrap() = Some(Arc::new(api));
        }
        if liked {
            if !cached_ext(&stem(&track.id)).is_some_and(|ext| quality_ok(&ext)) {
                let _ = jobs().send(Job::Download(Box::new(track)));
            }
        } else {
            let _ = jobs().send(Job::Remove(track.id));
        }
    }

    fn remove(&self, id: &str) {
        remove_id(id);
    }
}

/// Поставить хук плеера и очередь фоновых загрузок.
pub fn start() {
    reload_settings();
    let (tx, rx) = mpsc::channel();
    if JOBS.set(tx).is_err() {
        return;
    }
    std::thread::Builder::new()
        .name("liked-cache".into())
        .spawn(move || {
            rebuild_index();
            while let Ok(job) = rx.recv() {
                match job {
                    Job::Download(t) => {
                        if let Err(e) = download_track(&t) {
                            log(format!("кэш {}: {e}", t.id));
                        }
                    }
                    Job::Remove(id) => remove_id(&id),
                    Job::Clear => clear_files(),
                }
            }
        })
        .ok();
    crate::data::liked_cache::set(Some(Arc::new(Store)));
}

pub fn set_api(api: Arc<Api>) {
    *API.lock().unwrap() = Some(api);
}

pub fn reload_settings() {
    let c = Config::load();
    *SETTINGS.lock().unwrap() = Settings { on: c.cache_liked, dir: c.cache_liked_uri };
    *INDEX.lock().unwrap() = None;
}

pub fn display_path() -> String {
    cache_dir().display().to_string()
}

/// Запомнить выбранную папку. Старые файлы остаются на прежнем месте.
pub fn set_folder(path: String) {
    if path.is_empty() {
        return;
    }
    let mut c = Config::load();
    c.cache_liked_uri = path;
    c.save();
    reload_settings();
    rebuild_index();
}

pub fn clear() {
    let _ = jobs().send(Job::Clear);
}

fn jobs() -> Sender<Job> {
    JOBS.get().cloned().expect("liked cache started")
}

fn settings() -> Settings {
    SETTINGS.lock().unwrap().clone()
}

fn enabled() -> bool {
    settings().on
}

fn stem(id: &str) -> String {
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

fn default_dir() -> PathBuf {
    config::dir().join("liked")
}

fn cache_dir() -> PathBuf {
    let dir = settings().dir;
    if dir.is_empty() {
        default_dir()
    } else {
        PathBuf::from(dir)
    }
}

fn tmp_dir() -> PathBuf {
    config::cache_dir().join("liked")
}

fn wants_lossless() -> bool {
    api::QUALITY.load(Relaxed) == 0
}

fn quality_ok(ext: &str) -> bool {
    !wants_lossless() || ext == "flac" || ext == "m4a"
}

fn cached_ext(stem: &str) -> Option<String> {
    ensure_index();
    INDEX.lock().unwrap().as_ref()?.get(stem).cloned().filter(|ext| file_still_there(stem, ext))
}

fn file_still_there(stem: &str, ext: &str) -> bool {
    cache_dir().join(format!("{stem}.{ext}")).is_file()
}

fn ensure_index() {
    if INDEX.lock().unwrap().is_none() {
        rebuild_index();
    }
}

fn rebuild_index() {
    *INDEX.lock().unwrap() = Some(scan_dir(&cache_dir()));
}

fn scan_dir(dir: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return map };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || path.metadata().is_ok_and(|m| m.len() == 0) {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        if let Some((stem, ext)) = split_cache_name(name) {
            map.insert(stem, ext);
        }
    }
    map
}

fn split_cache_name(name: &str) -> Option<(String, String)> {
    if name.ends_with(".part") {
        return None;
    }
    let (stem, ext) = name.rsplit_once('.')?;
    EXTS.contains(&ext).then(|| (stem.to_string(), ext.to_string()))
}

fn remember(stem: &str, ext: &str) {
    ensure_index();
    if let Some(map) = INDEX.lock().unwrap().as_mut() {
        map.insert(stem.to_string(), ext.to_string());
    }
}

fn forget(stem: &str) {
    if let Some(map) = INDEX.lock().unwrap().as_mut() {
        map.remove(stem);
    }
}

fn open_file(stem: &str) -> Option<File> {
    let ext = cached_ext(stem).filter(|e| quality_ok(e))?;
    File::open(cache_dir().join(format!("{stem}.{ext}"))).ok()
}

fn remove_id(id: &str) {
    let stem = stem(id);
    let dir = cache_dir();
    for ext in EXTS {
        let _ = std::fs::remove_file(dir.join(format!("{stem}.{ext}")));
    }
    let _ = std::fs::remove_file(dir.join(format!("{stem}.part")));
    forget(&stem);
}

fn clear_files() {
    let dir = cache_dir();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    *INDEX.lock().unwrap() = Some(HashMap::new());
}

fn finish_part(stem: &str, part: &Path) -> Result<(), String> {
    let mut head = [0u8; 16];
    {
        use std::io::Read;
        let mut f = File::open(part).map_err(|e| e.to_string())?;
        let n = f.read(&mut head).map_err(|e| e.to_string())?;
        if n < head.len() {
            let _ = std::fs::remove_file(part);
            return Err("файл слишком короткий".into());
        }
    }
    let ext = audio_ext(&head);
    let name = format!("{stem}.{ext}");
    let dir = cache_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    if cached_ext(stem).is_some() {
        for old in EXTS {
            let _ = std::fs::remove_file(dir.join(format!("{stem}.{old}")));
        }
    }
    let dest = dir.join(&name);
    if std::fs::rename(part, &dest).is_err() {
        std::fs::copy(part, &dest).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(part);
    }
    remember(stem, ext);
    Ok(())
}

fn download_track(t: &Track) -> Result<(), String> {
    if !enabled() || cached_ext(&stem(&t.id)).is_some_and(|ext| quality_ok(&ext)) {
        return Ok(());
    }
    let api = API.lock().unwrap().clone().ok_or("нет входа")?;
    let tmp = tmp_dir().join(stem(&t.id));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let flac = wants_lossless();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let file = save_track(&api, &tmp, t, Naming::Plain, flac, concat!("yamusic-rs ", env!("CARGO_PKG_VERSION")), &stop)?;
    let stem = stem(&t.id);
    let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("mp3").to_string();
    let named = tmp.join(format!("{stem}.{ext}"));
    if file != named {
        let _ = std::fs::rename(&file, &named);
    }
    let named = if named.is_file() { named } else { file };
    let dir = cache_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    if cached_ext(&stem).is_some() {
        for old in EXTS {
            let _ = std::fs::remove_file(dir.join(format!("{stem}.{old}")));
        }
    }
    let dest = dir.join(format!("{stem}.{ext}"));
    let result = if std::fs::rename(&named, &dest).is_err() {
        std::fs::copy(&named, &dest).map(|_| ()).map_err(|e| e.to_string())
    } else {
        Ok(())
    };
    let _ = std::fs::remove_file(&named);
    let _ = std::fs::remove_dir(&tmp);
    result?;
    remember(&stem, &ext);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::stream::Buf;
    use std::sync::Mutex;

    static TEST: Mutex<()> = Mutex::new(());

    fn setup() -> PathBuf {
        let root = std::env::temp_dir().join(format!("yamusic-liked-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        config::init(root.clone(), root.join("cache"), config::Secrets::noop());
        api::QUALITY.store(2, Relaxed);
        let mut c = Config::load();
        c.cache_liked = true;
        c.cache_liked_uri.clear();
        c.save();
        reload_settings();
        root
    }

    #[test]
    fn stores_opens_and_clears_liked_file() {
        let _guard = TEST.lock().unwrap();
        let root = setup();
        let src = root.join("silence.mp3");
        std::fs::write(&src, include_bytes!("../../tests/fixtures/silence.mp3")).unwrap();
        let buf = Buf::from_file(File::open(&src).unwrap()).unwrap();
        Store.store_buf("42", &buf).unwrap();
        assert!(Store.contains("42"));
        assert!(Store.open("42").is_some());
        Store.remove("42");
        assert!(!Store.contains("42"));
        Store.store_buf("42", &buf).unwrap();
        clear_files();
        assert!(!Store.contains("42"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
