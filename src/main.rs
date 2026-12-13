#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

use std::cell::RefCell;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use image::imageops::FilterType;
use lofty::prelude::*;
use rand::seq::SliceRandom;
use global_hotkey::{
    hotkey::{Code, HotKey},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};
use symphonia::core::{
    audio::SampleBuffer,
    codecs::{Decoder as SymDecoder, DecoderOptions, CODEC_TYPE_NULL},
    errors::Error as SymError,
    formats::{FormatOptions, FormatReader, SeekMode, SeekTo},
    io::MediaSourceStream,
    meta::MetadataOptions,
    probe::Hint,
    units::Time,
};
use rodio::decoder::Mp4Type;
use rodio::source::SeekError;
use rodio::{Decoder, OutputStream, OutputStreamHandle, Sample, Sink, Source};
use slint::{
    ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, Timer,
    TimerMode, VecModel,
};

slint::include_modules!();

const ALL_SONGS: &str = "All songs";
const FOLDER_NAMES: [&str; 5] = ["music", "musica", "música", "songs", "canciones"];
const EXTENSIONS: [&str; 5] = ["mp3", "ogg", "wav", "flac", "m4a"];
const COVER_PX: u32 = 64;
const BIG_PX: u32 = 384;

static GEN: AtomicUsize = AtomicUsize::new(0);

static COVER_GEN: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static COVER_FOR: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

thread_local! {
    static MODEL: RefCell<Option<Rc<VecModel<Song>>>> = const { RefCell::new(None) };
}

// ---------- filesystem helpers ----------

fn base_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

fn playlists_dir() -> PathBuf {
    base_dir().join("playlists")
}

fn is_audio(p: &Path) -> bool {
    p.is_file()
        && p.extension()
            .and_then(|e| e.to_str())
            .map(|e| EXTENSIONS.contains(&e.to_lowercase().as_str()))
            .unwrap_or(false)
}

fn list_audio(folder: &Path, recursive: bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(folder) else { return out };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() && recursive {
            out.extend(list_audio(&p, true));
        } else if is_audio(&p) {
            out.push(p);
        }
    }
    out
}

fn sort_by_name(v: &mut [PathBuf]) {
    v.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
}

fn find_songs() -> Vec<PathBuf> {
    let base = base_dir();
    let mut subdirs: Vec<PathBuf> = fs::read_dir(&base)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    let n = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                    p.is_dir() && !n.starts_with('.') && !n.starts_with('_') && n != "playlists" && n != "assets"
                })
                .collect()
        })
        .unwrap_or_default();
    subdirs.sort();
    for d in &subdirs {
        let n = d.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        if FOLDER_NAMES.contains(&n.as_str()) {
            let found = list_audio(d, true);
            if !found.is_empty() {
                return found;
            }
        }
    }
    let mut found = list_audio(&base, false);
    for d in &subdirs {
        found.extend(list_audio(d, false));
    }
    found
}

fn list_playlists() -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(playlists_dir())
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().is_dir())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|s| s.to_lowercase());
    v
}

fn playlist_songs(name: &str) -> Vec<PathBuf> {
    let mut v = list_audio(&playlists_dir().join(name), false);
    sort_by_name(&mut v);
    v
}

fn clean_name(name: &str) -> String {
    let s: String = name
        .chars()
        .filter(|c| !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') && !c.is_control())
        .collect();
    s.trim().trim_matches('.').chars().take(60).collect()
}

fn add_to_playlist(name: &str, paths: &[PathBuf]) -> usize {
    let folder = playlists_dir().join(name);
    if fs::create_dir_all(&folder).is_err() {
        return 0;
    }
    let mut added = 0;
    for src in paths {
        let Some(fname) = src.file_name() else { continue };
        let dst = folder.join(fname);
        if dst.exists() {
            continue;
        }
        if fs::hard_link(src, &dst).is_ok() || fs::copy(src, &dst).is_ok() {
            added += 1;
        }
    }
    added
}

// ---------- metadata ----------

fn extract_cover(p: &Path, px: u32, fill: bool) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let tf = lofty::read_from_path(p).ok()?;
    let tag = tf.primary_tag().or_else(|| tf.first_tag())?;
    let pic = tag.pictures().first()?;
    let img = image::load_from_memory(pic.data()).ok()?;
    let img = if fill {
        img.resize_to_fill(px, px, FilterType::Triangle)
    } else if img.width() <= px && img.height() <= px {
        img
    } else {
        img.resize(px, px, FilterType::Triangle)
    }
    .to_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(img.as_raw(), img.width(), img.height()))
}

fn duration_of(p: &Path) -> f64 {
    lofty::read_from_path(p)
        .map(|t| t.properties().duration().as_secs_f64())
        .unwrap_or(0.0)
}

fn fmt_time(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}

fn load_covers(paths: Vec<PathBuf>, gen: usize) {
    std::thread::spawn(move || {
        for (i, p) in paths.into_iter().enumerate() {
            if GEN.load(Ordering::Relaxed) != gen {
                return;
            }
            let Some(buf) = extract_cover(&p, COVER_PX, true) else { continue };
            let _ = slint::invoke_from_event_loop(move || {
                if GEN.load(Ordering::Relaxed) != gen {
                    return;
                }
                MODEL.with(|m| {
                    if let Some(m) = &*m.borrow() {
                        if let Some(mut row) = m.row_data(i) {
                            row.cover = Image::from_rgba8(buf);
                            m.set_row_data(i, row);
                        }
                    }
                });
            });
        }
    });
}

// ---------- panic-safe decoding ----------

/// Wraps a source so a panic inside the decoder (audio thread) ends the track
/// instead of killing the whole program.
struct Safe<S>(S);

impl<S: Source> Iterator for Safe<S>
where
    S::Item: Sample,
{
    type Item = S::Item;
    fn next(&mut self) -> Option<S::Item> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.0.next())).unwrap_or(None)
    }
}

impl<S: Source> Source for Safe<S>
where
    S::Item: Sample,
{
    fn current_frame_len(&self) -> Option<usize> {
        self.0.current_frame_len()
    }
    fn channels(&self) -> u16 {
        self.0.channels()
    }
    fn sample_rate(&self) -> u32 {
        self.0.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.0.total_duration()
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.0.try_seek(pos))).unwrap_or(Err(
            SeekError::NotSupported { underlying_source: "decoder panicked" },
        ))
    }
}

fn open_source(path: &Path) -> Result<Safe<Decoder<BufReader<File>>>, String> {
    let is_m4a = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("m4a"))
        .unwrap_or(false);

    let attempt = |m4a: bool| -> Result<Decoder<BufReader<File>>, String> {
        let reader = BufReader::new(File::open(path).map_err(|e| e.to_string())?);
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if m4a {
                Decoder::new_mp4(reader, Mp4Type::M4a)
            } else {
                Decoder::new(reader)
            }
        }))
        .map_err(|_| "The decoder crashed on this file".to_string())?
        .map_err(|e| format!("Cannot decode: {e}"))
    };

    let dec = if is_m4a { attempt(true).or_else(|_| attempt(false))? } else { attempt(false)? };
    Ok(Safe(dec))
}

// ---------- m4a / AAC / ALAC via symphonia directly ----------

struct M4aSource {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn SymDecoder>,
    track_id: u32,
    buf: Option<SampleBuffer<f32>>,
    pos: usize,
    len: usize,
    channels: u16,
    rate: u32,
}

fn open_m4a(path: &Path) -> Result<M4aSource, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<M4aSource, String> {
        // Passing the File itself lets symphonia know its size and that it is seekable.
        let file = File::open(path).map_err(|e| e.to_string())?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        hint.with_extension("m4a");
        let probed = symphonia::default::get_probe()
            .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
            .map_err(|e| format!("Cannot read m4a: {e}"))?;
        let format = probed.format;
        let (track_id, params) = {
            let t = format
                .tracks()
                .iter()
                .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
                .ok_or("No audio track")?;
            (t.id, t.codec_params.clone())
        };
        let decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .map_err(|e| format!("Unsupported codec: {e}"))?;
        Ok(M4aSource {
            format,
            decoder,
            track_id,
            buf: None,
            pos: 0,
            len: 0,
            channels: params.channels.map(|c| c.count() as u16).unwrap_or(2),
            rate: params.sample_rate.unwrap_or(44100),
        })
    }))
    .map_err(|_| "The m4a decoder crashed on this file".to_string())?
}

impl Iterator for M4aSource {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        loop {
            if self.pos < self.len {
                let v = self.buf.as_ref()?.samples()[self.pos];
                self.pos += 1;
                return Some(v);
            }
            let packet = self.format.next_packet().ok()?;
            if packet.track_id() != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    let spec = *decoded.spec();
                    let need = decoded.capacity() * spec.channels.count();
                    if self.buf.as_ref().map(|b| b.capacity() < need).unwrap_or(true) {
                        self.buf = Some(SampleBuffer::new(decoded.capacity() as u64, spec));
                    }
                    let b = self.buf.as_mut()?;
                    b.copy_interleaved_ref(decoded);
                    self.len = b.samples().len();
                    self.pos = 0;
                    self.channels = spec.channels.count() as u16;
                    self.rate = spec.rate;
                }
                Err(SymError::DecodeError(_)) => continue,
                Err(_) => return None,
            }
        }
    }
}

impl Source for M4aSource {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        self.channels
    }
    fn sample_rate(&self) -> u32 {
        self.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
    fn try_seek(&mut self, pos: Duration) -> Result<(), SeekError> {
        let time = Time::new(pos.as_secs(), pos.subsec_nanos() as f64 / 1e9);
        self.format
            .seek(SeekMode::Coarse, SeekTo::Time { time, track_id: Some(self.track_id) })
            .map_err(|_| SeekError::NotSupported { underlying_source: "m4a seek" })?;
        self.decoder.reset();
        self.pos = 0;
        self.len = 0;
        Ok(())
    }
}

fn append_source(sink: &Sink, path: &Path) -> Result<(), String> {
    let is_m4a = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("m4a"))
        .unwrap_or(false);
    if is_m4a {
        sink.append(Safe(open_m4a(path)?));
    } else {
        sink.append(open_source(path)?);
    }
    Ok(())
}

// ---------- player state ----------

struct State {
    library: Vec<PathBuf>,
    view: Vec<PathBuf>,
    queue: Vec<PathBuf>,
    order: Vec<usize>,
    order_idx: usize,
    index: Option<usize>,
    playlist: Option<String>,
    shuffle: bool,
    duration: f64,
    paused: bool,
    volume: f32,
    sink: Sink,
    handle: OutputStreamHandle,
}

impl State {
    fn current_path(&self) -> Option<&PathBuf> {
        self.index.and_then(|i| self.queue.get(i))
    }

    fn position(&self) -> f64 {
        self.sink.get_pos().as_secs_f64()
    }

    fn rebuild_order(&mut self) {
        let n = self.queue.len();
        let cur = self.index;
        if self.shuffle {
            let mut rest: Vec<usize> = (0..n).filter(|i| Some(*i) != cur).collect();
            rest.shuffle(&mut rand::thread_rng());
            self.order = cur.into_iter().chain(rest).collect();
        } else {
            self.order = (0..n).collect();
        }
        self.order_idx = cur.and_then(|c| self.order.iter().position(|&x| x == c)).unwrap_or(0);
    }

    fn play(&mut self, idx: usize) -> Result<(), String> {
        let path = self.queue.get(idx).ok_or("Invalid index")?.clone();
        let sink = Sink::try_new(&self.handle).map_err(|e| e.to_string())?;
        sink.set_volume(self.volume);
        append_source(&sink, &path)?;
        self.sink.stop();
        self.sink = sink;
        self.index = Some(idx);
        self.duration = duration_of(&path);
        self.paused = false;
        Ok(())
    }

    fn next(&mut self) -> Result<(), String> {
        if self.queue.is_empty() {
            return Ok(());
        }
        let mut i = if self.index.is_none() { 0 } else { self.order_idx + 1 };
        if i >= self.order.len() {
            if self.shuffle && self.order.len() > 1 {
                self.order.shuffle(&mut rand::thread_rng());
                if Some(self.order[0]) == self.index {
                    let last = self.order.len() - 1;
                    self.order.swap(0, last);
                }
            }
            i = 0;
        }
        self.order_idx = i;
        self.play(self.order[i])
    }

    fn prev(&mut self) -> Result<(), String> {
        if self.queue.is_empty() {
            return Ok(());
        }
        if self.index.is_some() && self.position() > 3.0 {
            let _ = self.sink.try_seek(Duration::ZERO);
            return Ok(());
        }
        let n = self.order.len();
        self.order_idx = (self.order_idx + n - 1) % n;
        self.play(self.order[self.order_idx])
    }

    fn is_playing(&self) -> bool {
        self.index.is_some() && !self.paused && !self.sink.empty()
    }
}

// ---------- UI sync ----------

fn song_rows(paths: &[PathBuf], playing: Option<&Path>) -> Vec<Song> {
    paths
        .iter()
        .map(|p| Song {
            title: p.file_stem().unwrap_or_default().to_string_lossy().as_ref().into(),
            cover: Image::default(),
            playing: playing == Some(p.as_path()),
        })
        .collect()
}

fn mark_playing(st: &State) {
    let cur = st.current_path().cloned();
    MODEL.with(|m| {
        if let Some(m) = &*m.borrow() {
            for (i, p) in st.view.iter().enumerate() {
                if let Some(mut row) = m.row_data(i) {
                    let want = cur.as_ref().map(|c| c.file_name() == p.file_name()).unwrap_or(false);
                    if row.playing != want {
                        row.playing = want;
                        m.set_row_data(i, row);
                    }
                }
            }
        }
    });
}

fn sync_track(ui: &MainWindow, st: &State) {
    match st.current_path() {
        Some(p) => ui.set_track_title(p.file_stem().unwrap_or_default().to_string_lossy().as_ref().into()),
        None => ui.set_track_title("Select a song".into()),
    }
    ui.set_dur_text(fmt_time(st.duration).into());
    ui.set_is_playing(st.is_playing());
    mark_playing(st);
    update_big_cover(ui, st.current_path());
}

fn refresh_views(ui: &MainWindow, st: &State) {
    let mut names: Vec<SharedString> = vec![ALL_SONGS.into()];
    names.extend(list_playlists().into_iter().map(SharedString::from));
    ui.set_views(ModelRc::new(VecModel::from(names)));
    ui.set_current_view(st.playlist.as_deref().unwrap_or(ALL_SONGS).into());
    ui.set_in_playlist(st.playlist.is_some());
}

fn show_view(ui: &MainWindow, st: &mut State) {
    st.view = match &st.playlist {
        None => st.library.clone(),
        Some(n) => playlist_songs(n),
    };
    let rows = song_rows(&st.view, st.current_path().map(|p| p.as_path()));
    let model = Rc::new(VecModel::from(rows));
    MODEL.with(|m| *m.borrow_mut() = Some(model.clone()));
    ui.set_songs(ModelRc::from(model));
    ui.set_selected(-1);
    ui.set_in_playlist(st.playlist.is_some());
    let gen = GEN.fetch_add(1, Ordering::Relaxed) + 1;
    load_covers(st.view.clone(), gen);
    mark_playing(st);
}

// ---------- settings ----------

fn settings_path() -> PathBuf {
    base_dir().join("settings.ini")
}

fn load_dark() -> bool {
    fs::read_to_string(settings_path())
        .map(|s| s.lines().any(|l| l.trim().eq_ignore_ascii_case("theme=dark")))
        .unwrap_or(false)
}

fn save_dark(dark: bool) {
    let _ = fs::write(settings_path(), format!("theme={}\n", if dark { "dark" } else { "light" }));
}

// ---------- big cover under the title ----------

fn update_big_cover(ui: &MainWindow, cur: Option<&PathBuf>) {
    let changed = COVER_FOR.with(|c| {
        let mut c = c.borrow_mut();
        if c.as_ref() == cur {
            false
        } else {
            *c = cur.cloned();
            true
        }
    });
    if !changed {
        return;
    }
    let gen = COVER_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    ui.set_has_cover(false);
    ui.set_cover(Image::default());
    let Some(path) = cur.cloned() else { return };
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let Some(buf) = extract_cover(&path, BIG_PX, false) else { return };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if COVER_GEN.load(Ordering::Relaxed) != gen {
                return;
            }
            ui.set_cover(Image::from_rgba8(buf));
            ui.set_has_cover(true);
        });
    });
}

// ---------- main ----------

fn main() {
    // Write panics to crash.log (the release build has no console window).
    std::panic::set_hook(Box::new(|info| {
        let msg = format!("{info}\n{}\n\n", std::backtrace::Backtrace::force_capture());
        let _ = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(base_dir().join("crash.log"))
            .and_then(|mut f| std::io::Write::write_all(&mut f, msg.as_bytes()));
    }));

    let (_stream, handle) = OutputStream::try_default().expect("No audio output device");
    let sink = Sink::try_new(&handle).expect("Cannot create sink");
    sink.set_volume(0.7);

    let mut library = find_songs();
    sort_by_name(&mut library);

    let st = Rc::new(RefCell::new(State {
        queue: library.clone(),
        library,
        view: vec![],
        order: vec![],
        order_idx: 0,
        index: None,
        playlist: None,
        shuffle: false,
        duration: 0.0,
        paused: false,
        volume: 0.7,
        sink,
        handle,
    }));
    st.borrow_mut().rebuild_order();

    let ui = MainWindow::new().unwrap();
    ui.set_dark(load_dark());
    ui.on_theme_changed(save_dark);
    if st.borrow().library.is_empty() {
        ui.set_track_title(format!("No songs found in:\n{}", base_dir().display()).into());
    }
    refresh_views(&ui, &st.borrow());
    show_view(&ui, &mut st.borrow_mut());

    // play a row
    {
        let (w, st) = (ui.as_weak(), st.clone());
        ui.on_play_row(move |i| {
            let ui = w.unwrap();
            let mut s = st.borrow_mut();
            s.queue = s.view.clone();
            s.index = None;
            s.rebuild_order();
            match s.play(i as usize) {
                Ok(()) => {
                    s.rebuild_order();
                    ui.set_status("".into());
                }
                Err(e) => ui.set_status(e.into()),
            }
            sync_track(&ui, &s);
        });
    }
    // play / pause
    {
        let (w, st) = (ui.as_weak(), st.clone());
        ui.on_toggle(move || {
            let ui = w.unwrap();
            let mut s = st.borrow_mut();
            if s.index.is_none() {
                s.queue = s.view.clone();
                s.rebuild_order();
                let sel = ui.get_selected();
                let start = if sel >= 0 { sel as usize } else if s.shuffle && !s.queue.is_empty() {
                    rand::random::<usize>() % s.queue.len()
                } else { 0 };
                if !s.queue.is_empty() {
                    if let Err(e) = s.play(start) { ui.set_status(e.into()); }
                    s.rebuild_order();
                }
            } else if s.paused {
                s.sink.play();
                s.paused = false;
            } else {
                s.sink.pause();
                s.paused = true;
            }
            sync_track(&ui, &s);
        });
    }
    // next / prev
    {
        let (w, st) = (ui.as_weak(), st.clone());
        ui.on_next(move || {
            let ui = w.unwrap();
            let mut s = st.borrow_mut();
            if let Err(e) = s.next() { ui.set_status(e.into()); }
            sync_track(&ui, &s);
        });
    }
    {
        let (w, st) = (ui.as_weak(), st.clone());
        ui.on_prev(move || {
            let ui = w.unwrap();
            let mut s = st.borrow_mut();
            if let Err(e) = s.prev() { ui.set_status(e.into()); }
            sync_track(&ui, &s);
        });
    }
    // seek / volume / shuffle
    {
        let st = st.clone();
        ui.on_seek(move |v| {
            let s = st.borrow();
            if s.index.is_none() || s.duration <= 0.0 { return; }
            let mut t = v as f64 * s.duration;
            if s.duration > 1.0 { t = t.min(s.duration - 0.5); }
            let _ = s.sink.try_seek(Duration::from_secs_f64(t));
        });
    }
    {
        let st = st.clone();
        ui.on_volume_changed(move |v| {
            let mut s = st.borrow_mut();
            s.volume = v;
            s.sink.set_volume(v);
        });
    }
    {
        let st = st.clone();
        ui.on_shuffle_toggled(move |on| {
            let mut s = st.borrow_mut();
            s.shuffle = on;
            s.rebuild_order();
        });
    }
    // views & playlists
    {
        let (w, st) = (ui.as_weak(), st.clone());
        ui.on_view_changed(move |name| {
            let ui = w.unwrap();
            let mut s = st.borrow_mut();
            s.playlist = if name == ALL_SONGS { None } else { Some(name.to_string()) };
            show_view(&ui, &mut s);
        });
    }
    {
        let (w, st) = (ui.as_weak(), st.clone());
        ui.on_new_playlist(move |raw| {
            let ui = w.unwrap();
            let name = clean_name(&raw);
            if name.is_empty() { return; }
            let exists = list_playlists().iter().any(|n| n.eq_ignore_ascii_case(&name)) || name.eq_ignore_ascii_case(ALL_SONGS);
            if exists {
                ui.set_status(format!("A playlist named '{name}' already exists.").into());
                return;
            }
            if let Err(e) = fs::create_dir_all(playlists_dir().join(&name)) {
                ui.set_status(format!("Could not create the playlist: {e}").into());
                return;
            }
            let mut s = st.borrow_mut();
            s.playlist = Some(name.clone());
            refresh_views(&ui, &s);
            show_view(&ui, &mut s);
            ui.set_status(format!("Playlist '{name}' is empty. Select songs in '{ALL_SONGS}' and use the add box.").into());
        });
    }
    {
        let (w, st) = (ui.as_weak(), st.clone());
        ui.on_delete_playlist(move || {
            let ui = w.unwrap();
            let mut s = st.borrow_mut();
            let Some(name) = s.playlist.clone() else { return };
            // stop playback if the current song belongs to this playlist
            if s.current_path().map(|p| p.starts_with(playlists_dir().join(&name))).unwrap_or(false) {
                s.sink.stop();
                s.index = None;
                s.duration = 0.0;
                s.queue.clear();
                s.order.clear();
            }
            let _ = fs::remove_dir_all(playlists_dir().join(&name));
            s.playlist = None;
            refresh_views(&ui, &s);
            show_view(&ui, &mut s);
            sync_track(&ui, &s);
            ui.set_status(format!("Deleted playlist '{name}'.").into());
        });
    }
    {
        let (w, st) = (ui.as_weak(), st.clone());
        ui.on_add_to(move |name, sel| {
            let ui = w.unwrap();
            if name == ALL_SONGS || sel < 0 { return; }
            let s = st.borrow();
            let Some(p) = s.view.get(sel as usize) else { return };
            let n = add_to_playlist(&name, std::slice::from_ref(p));
            ui.set_status(format!("Added {n} song(s) to '{name}'.").into());
        });
    }
    {
        let (w, st) = (ui.as_weak(), st.clone());
        ui.on_remove(move |sel| {
            let ui = w.unwrap();
            let mut s = st.borrow_mut();
            let Some(pl) = s.playlist.clone() else { return };
            let Some(p) = s.view.get(sel as usize).cloned() else { return };
            if s.current_path() == Some(&p) {
                s.sink.stop();
                s.index = None;
                s.duration = 0.0;
            }
            let _ = fs::remove_file(&p);
            s.queue.retain(|q| q != &p);
            s.index = None.or(s.index);
            show_view(&ui, &mut s);
            sync_track(&ui, &s);
            ui.set_status(format!("Removed 1 song from '{pl}'.").into());
        });
    }

    // Global media keys (Fn+F5/F6/F7 on most laptops: previous / play-pause / next)
    let hk_prev = HotKey::new(None, Code::MediaTrackPrevious);
    let hk_play = HotKey::new(None, Code::MediaPlayPause);
    let hk_next = HotKey::new(None, Code::MediaTrackNext);
    let (id_prev, id_play, id_next) = (hk_prev.id(), hk_play.id(), hk_next.id());
    let hk_manager = GlobalHotKeyManager::new().ok();
    if let Some(m) = &hk_manager {
        for hk in [hk_prev, hk_play, hk_next] {
            let _ = m.register(hk);
        }
    }

    // light 250 ms tick, only does work while playing
    let timer = Timer::default();
    {
        let (w, st) = (ui.as_weak(), st.clone());
        timer.start(TimerMode::Repeated, Duration::from_millis(250), move || {
            let ui = w.unwrap();
            while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
                if ev.state == HotKeyState::Pressed {
                    if ev.id == id_prev { ui.invoke_prev(); }
                    else if ev.id == id_play { ui.invoke_toggle(); }
                    else if ev.id == id_next { ui.invoke_next(); }
                }
            }
            let mut s = st.borrow_mut();
            if s.index.is_none() || s.paused { return; }
            if s.sink.empty() {
                if let Err(e) = s.next() { ui.set_status(e.into()); }
                sync_track(&ui, &s);
                return;
            }
            if !ui.get_seeking() && s.duration > 0.0 {
                let pos = s.position().min(s.duration);
                ui.set_progress((pos / s.duration) as f32);
                ui.set_pos_text(fmt_time(pos).into());
            }
        });
    }

    ui.run().unwrap();
    drop(hk_manager);
}