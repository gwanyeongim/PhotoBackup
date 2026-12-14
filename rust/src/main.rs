#![windows_subsystem = "windows"]
//! Photo Backup: 아이폰 사진을 월 단위로 가져와 촬영 장소별 폴더로 백업한다.
mod library;
mod media;
mod phone;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use chrono::Datelike;
use eframe::egui::{self, Color32, RichText};

use library::{INBOX, Library, Photo};
use phone::{Phone, PhoneFile, Result};

const ACCENT: Color32 = Color32::from_rgb(61, 139, 253);
const DANGER: Color32 = Color32::from_rgb(200, 62, 72);
const OK_GREEN: Color32 = Color32::from_rgb(46, 160, 110);
const WARN: Color32 = Color32::from_rgb(214, 138, 40);
const TILE: f32 = 176.0;
const GAP: f32 = 10.0;

enum Job {
    Open(PathBuf),
    Refresh,
    Import(String),
    Backup(Vec<i64>, bool),
    Assign(Vec<i64>, String),
    Rename(String, String),
    FindDelete(Vec<i64>),
    Delete(Vec<PhoneFile>),
}

enum Msg {
    Status(String, usize, usize),
    Data(PathBuf, Vec<Photo>),
    Info(String),
    Confirm(Vec<PhoneFile>, usize),
    Done,
}

// ───────────────────────── 작업 스레드 ─────────────────────────

struct Worker {
    lib: Option<Library>,
    tx: Sender<Msg>,
    cancel: Arc<AtomicBool>,
    ctx: egui::Context,
}

impl Worker {
    fn send(&self, m: Msg) {
        let _ = self.tx.send(m);
        self.ctx.request_repaint();
    }

    fn status(&self, text: impl Into<String>, step: usize, total: usize) {
        self.send(Msg::Status(text.into(), step, total));
    }

    fn lib(&self) -> Result<&Library> {
        self.lib.as_ref().ok_or_else(|| "라이브러리 폴더를 선택하세요".into())
    }

    fn publish(&self) -> Result<()> {
        let lib = self.lib()?;
        self.send(Msg::Data(lib.root.clone(), lib.photos()?));
        Ok(())
    }

    fn scan(&self) -> Result<()> {
        self.lib()?.scan(&|i, n| self.status("사진 분석 중", i, n))?;
        self.publish()
    }

    fn name_places(&self) -> Result<()> {
        let todo = self.lib()?.unnamed_places()?;
        for (i, (old, gps)) in todo.iter().enumerate() {
            if self.cancel.load(Ordering::Relaxed) {
                break;
            }
            self.status("지명 확인 중", i + 1, todo.len());
            if let Some(name) = library::place_name(*gps) {
                self.lib()?.rename_place(old, &name)?;
            }
        }
        self.publish()
    }

    fn import(&self, month: &str) -> Result<()> {
        self.scan()?;
        self.status("아이폰 목록 읽는 중", 0, 0);
        let phone = Phone::open()?;
        let files = phone.files(month, &|n| self.status(format!("아이폰 목록 읽는 중 ({n}개)"), 0, 0))?;
        let lib = self.lib()?;
        let mut new = Vec::new();
        for f in files.into_iter().filter(|f| f.month == month && media::is_media(&f.name)) {
            if !lib.has(&f.folder, &f.name, f.size)? {
                new.push(f);
            }
        }
        let cancelled = || self.cancel.load(Ordering::Relaxed);
        let (mut done, mut failed) = (0, Vec::new());
        // 실패한 파일은 맨 뒤에서 두 번 더 시도한다
        let total = new.len();
        let mut queue: std::collections::VecDeque<(PhoneFile, u32)> = new.into_iter().map(|f| (f, 0)).collect();
        // 아이폰이 파일 하나를 보내지 못하면, 그 뒤로는 요청마다 바로 앞 요청의 응답이 온다(실기기 확인).
        // 그래서 실패가 한 번 생긴 뒤에는 같은 파일을 두 번 요청해 두 번째 것을 쓴다. 밀림이 풀렸어도 결과는 같다.
        let mut lagged = false;
        while let Some((f, tries)) = queue.pop_front() {
            if cancelled() {
                break;
            }
            self.status(format!("가져오는 중  {}", f.name), total - queue.len(), total);
            let staged = lib.root.join(".staging").join(library::safe_name(&f.name));
            let mut copied = phone.copy(&f, &staged, &cancelled);
            lagged |= copied.is_err();
            if lagged && !cancelled() {
                copied = phone.copy(&f, &staged, &cancelled);
            }
            match copied {
                Ok(()) => {
                    let folder = lib.root.join(INBOX).join(library::safe_name(&f.folder));
                    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
                    let mut dst = folder.join(library::safe_name(&f.name));
                    let (stem, ext) = f.name.rsplit_once('.').unwrap_or((&f.name, ""));
                    let mut n = 1;
                    while dst.exists() {
                        dst = folder.join(library::safe_name(&format!("{stem}_{n}.{ext}")));
                        n += 1;
                    }
                    std::fs::rename(&staged, &dst).map_err(|e| e.to_string())?;
                    lib.remember(&format!("{}/{}|{}", f.folder, f.name, f.size))?;
                    done += 1;
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&staged);
                    if tries < 2 && !cancelled() {
                        queue.push_back((f, tries + 1));
                    } else {
                        failed.push(format!("{}  ({e})", f.name));
                    }
                }
            }
        }
        self.scan()?;
        self.name_places()?;
        if !failed.is_empty() {
            let list = failed.iter().take(10).cloned().collect::<Vec<_>>().join("\n");
            self.send(Msg::Info(format!("{done}개 가져옴, {}개 실패\n\n{list}", failed.len())));
        }
        Ok(())
    }

    /// 고른 사진의 아이폰 파일 묶음. 묶음의 모든 사진/동영상이 PC 에 있어야 대상이 된다.
    fn find_delete(&self, ids: &[i64]) -> Result<()> {
        // PC 에서 지워진 파일이 DB 에 남아 있으면 아이폰 원본까지 지우게 되므로 먼저 다시 검사한다
        self.scan()?;
        let photos = self.lib()?.photos()?;
        let on_pc: HashSet<(&str, u64)> = photos.iter().map(|p| (p.orig.as_str(), p.size)).collect();
        let chosen: HashSet<(&str, u64)> =
            photos.iter().filter(|p| ids.contains(&p.id)).map(|p| (p.orig.as_str(), p.size)).collect();
        let months: HashSet<String> =
            photos.iter().filter(|p| ids.contains(&p.id)).filter_map(|p| p.taken.get(..7).map(String::from)).collect();
        self.status("아이폰에서 삭제할 파일 확인 중", 0, 0);
        let phone = Phone::open()?;
        let mut files: BTreeMap<String, PhoneFile> = BTreeMap::new();
        for month in months {
            for f in phone.files(&month, &|_| {})? {
                files.insert(f.id.clone(), f);
            }
        }
        let mut groups: BTreeMap<(String, String), Vec<PhoneFile>> = BTreeMap::new();
        for f in files.into_values() {
            groups.entry(library::photo_key(&f.folder, &f.name)).or_default().push(f);
        }
        let (mut targets, mut kept) = (Vec::new(), 0);
        for group in groups.into_values() {
            let key = |f: &PhoneFile| (f.name.to_ascii_lowercase(), f.size);
            let media: Vec<_> = group.iter().filter(|f| media::is_media(&f.name)).map(key).collect();
            if !media.iter().any(|(n, s)| chosen.contains(&(n.as_str(), *s))) {
                continue;
            }
            if media.iter().all(|(n, s)| on_pc.contains(&(n.as_str(), *s))) {
                targets.extend(group);
            } else {
                kept += media.len();
            }
        }
        self.send(Msg::Confirm(targets, kept));
        Ok(())
    }

    fn delete(&self, targets: &[PhoneFile]) -> Result<()> {
        self.status(format!("아이폰에서 {}개 삭제 중", targets.len()), 0, 0);
        let phone = Phone::open()?;
        let result = phone.delete(&targets.iter().map(|f| f.id.clone()).collect::<Vec<_>>());
        let mut left = 0;
        let months: HashSet<&String> = targets.iter().map(|f| &f.month).collect();
        let mut now = HashSet::new();
        for month in months {
            now.extend(phone.files(month, &|_| {})?.into_iter().map(|f| (f.folder, f.name)));
        }
        for f in targets {
            left += now.contains(&(f.folder.clone(), f.name.clone())) as usize;
        }
        let mut text = format!("아이폰에서 {}개 파일을 삭제했습니다.", targets.len() - left);
        if left > 0 {
            text += &format!("\n{left}개는 남아 있습니다. {}", result.err().unwrap_or_default());
        }
        self.send(Msg::Info(text));
        Ok(())
    }

    fn run(&mut self, job: Job) -> Result<()> {
        match job {
            Job::Open(root) => {
                self.lib = None;
                self.lib = Some(Library::open(&root)?);
                self.publish()?;
                self.scan()?;
                self.name_places()
            }
            Job::Refresh => {
                self.scan()?;
                self.name_places()
            }
            Job::Import(month) => self.import(&month),
            Job::Backup(ids, erase) => {
                let (moved, same) = self.lib()?.backup(&ids)?;
                self.publish()?;
                if erase {
                    self.find_delete(&ids)
                } else {
                    let extra = if same > 0 { format!("\n이미 백업된 같은 사진 {same}개는 건너뛰었습니다.") } else { String::new() };
                    self.send(Msg::Info(format!("{moved}개를 백업했습니다.{extra}")));
                    Ok(())
                }
            }
            Job::Assign(ids, name) => {
                self.lib()?.assign(&ids, &name)?;
                self.publish()
            }
            Job::Rename(old, new) => {
                self.lib()?.rename_place(&old, &new)?;
                self.publish()
            }
            Job::FindDelete(ids) => self.find_delete(&ids),
            Job::Delete(targets) => self.delete(&targets),
        }
    }

    fn log(&self, error: &str) {
        use std::io::Write;
        if let Some(lib) = &self.lib {
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(lib.root.join("log.txt")) {
                let _ = writeln!(f, "[{}] {error}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
            }
        }
    }
}

fn init_com() {
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
    }
}

fn spawn_worker(ctx: egui::Context, cancel: Arc<AtomicBool>) -> (Sender<Job>, Receiver<Msg>) {
    let (job_tx, job_rx) = channel::<Job>();
    let (msg_tx, msg_rx) = channel();
    std::thread::spawn(move || {
        init_com();
        let mut worker = Worker { lib: None, tx: msg_tx, cancel, ctx };
        for job in job_rx {
            worker.cancel.store(false, Ordering::Relaxed);
            if let Err(e) = worker.run(job) {
                worker.log(&e);
                let _ = worker.publish();
                worker.send(Msg::Info(e));
            }
            worker.send(Msg::Done);
        }
    });
    (job_tx, msg_rx)
}

type Thumb = Option<(usize, usize, Vec<u8>)>;

/// 썸네일은 화면에 보이는 것만 4개 스레드가 만든다.
fn spawn_thumbs(ctx: egui::Context) -> (Sender<(i64, PathBuf)>, Receiver<(i64, Thumb)>) {
    let (req_tx, req_rx) = channel::<(i64, PathBuf)>();
    let (res_tx, res_rx) = channel();
    let req_rx = Arc::new(Mutex::new(req_rx));
    for _ in 0..4 {
        let (rx, tx, ctx) = (req_rx.clone(), res_tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            init_com();
            loop {
                let next = rx.lock().unwrap().recv();
                let Ok((id, path)) = next else { break };
                if tx.send((id, media::thumbnail(&path, 320))).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
    }
    (req_tx, res_rx)
}

// ───────────────────────── 화면 ─────────────────────────

struct App {
    jobs: Sender<Job>,
    msgs: Receiver<Msg>,
    thumb_req: Sender<(i64, PathBuf)>,
    thumb_res: Receiver<(i64, Thumb)>,
    textures: HashMap<i64, Option<egui::TextureHandle>>,
    cancel: Arc<AtomicBool>,
    root: PathBuf,
    photos: Vec<Photo>,
    year: i32,
    month: Option<u32>,
    place: Option<String>,
    selected: HashSet<i64>,
    name: String,
    erase_after: bool,
    busy: usize,
    status: (String, usize, usize),
    info: Option<String>,
    confirm: Option<(Vec<PhoneFile>, usize)>,
    rename: Option<(String, String)>,
}

fn settings_file() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("PhotoBackup").join("library.txt")
}

/// 저장된 라이브러리. 처음이면 Python 판이 레지스트리에 남긴 값을 이어받는다.
fn saved_library() -> PathBuf {
    if let Ok(s) = std::fs::read_to_string(settings_file()) {
        return PathBuf::from(s.trim());
    }
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    let mut buf = [0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    let found = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            windows::core::w!("Software\\photo-organizer\\photo-organizer"),
            windows::core::w!("library"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut len),
        )
    };
    if found.is_ok() {
        let n = buf.iter().position(|&c| c == 0).unwrap_or(0);
        return PathBuf::from(String::from_utf16_lossy(&buf[..n]));
    }
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default();
    home.join("Pictures").join("iPhone_백업")
}

/// 남의 사진을 옮기지 않도록 빈 폴더나 기존 라이브러리만 받는다.
fn usable_library(folder: &Path) -> bool {
    folder.join("library.db").exists()
        || folder.join("cache.json").exists()
        || std::fs::read_dir(folder).map(|mut d| d.next().is_none()).unwrap_or(true)
}

fn style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    if let Ok(bytes) = std::fs::read("C:\\Windows\\Fonts\\malgun.ttf") {
        fonts.font_data.insert("korean".into(), egui::FontData::from_owned(bytes).into());
        fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "korean".into());
    }
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(14.0, 7.0);
        for w in [&mut s.visuals.widgets.inactive, &mut s.visuals.widgets.hovered, &mut s.visuals.widgets.active] {
            w.corner_radius = 8.into();
        }
        s.visuals.panel_fill = Color32::from_rgb(22, 24, 31);
        s.visuals.selection.bg_fill = ACCENT;
        s.visuals.selection.stroke.color = Color32::WHITE;
    });
}

fn accent_button(text: &str, color: Color32) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(Color32::WHITE).strong()).fill(color)
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> App {
        style(&cc.egui_ctx);
        let cancel = Arc::new(AtomicBool::new(false));
        let (jobs, msgs) = spawn_worker(cc.egui_ctx.clone(), cancel.clone());
        let (thumb_req, thumb_res) = spawn_thumbs(cc.egui_ctx.clone());
        let now = chrono::Local::now();
        let mut app = App {
            jobs, msgs, thumb_req, thumb_res, cancel,
            textures: HashMap::new(),
            root: saved_library(),
            photos: Vec::new(),
            year: now.year(),
            month: Some(now.month()),
            place: None,
            selected: HashSet::new(),
            name: String::new(),
            erase_after: false,
            busy: 0,
            status: Default::default(),
            info: None,
            confirm: None,
            rename: None,
        };
        app.run(Job::Open(app.root.clone()));
        app
    }

    fn run(&mut self, job: Job) {
        self.busy += 1;
        let _ = self.jobs.send(job);
    }

    fn month_key(&self) -> Option<String> {
        self.month.map(|m| format!("{}-{m:02}", self.year))
    }

    fn in_period(&self, p: &Photo) -> bool {
        match self.month_key() {
            Some(k) => p.taken.starts_with(&k),
            None => true,
        }
    }

    fn visible(&self) -> Vec<usize> {
        (0..self.photos.len())
            .filter(|&i| self.in_period(&self.photos[i]))
            .filter(|&i| self.place.as_ref().is_none_or(|p| *p == self.photos[i].place))
            .collect()
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.msgs.try_recv() {
            match m {
                Msg::Status(t, i, n) => self.status = (t, i, n),
                Msg::Data(root, photos) => {
                    if root != self.root {
                        self.textures.clear();
                        self.selected.clear();
                    }
                    self.root = root;
                    // 새 라이브러리의 id 와 섞이지 않게, 사라진 항목은 버린다
                    let alive: HashSet<i64> = photos.iter().map(|p| p.id).collect();
                    self.selected.retain(|id| alive.contains(id));
                    self.textures.retain(|id, _| alive.contains(id));
                    self.photos = photos;
                }
                Msg::Info(t) => self.info = Some(t),
                Msg::Confirm(files, kept) => self.confirm = Some((files, kept)),
                Msg::Done => self.busy = self.busy.saturating_sub(1),
            }
        }
        while let Ok((id, thumb)) = self.thumb_res.try_recv() {
            let texture = thumb.map(|(w, h, rgba)| {
                let image = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
                ctx.load_texture(format!("t{id}"), image, egui::TextureOptions::LINEAR)
            });
            self.textures.insert(id, texture);
        }
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        let idle = self.busy == 0;
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Photo Backup").size(22.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(idle, egui::Button::new("폴더 변경")).clicked() {
                    if let Some(folder) = rfd::FileDialog::new().set_directory(&self.root).pick_folder() {
                        if usable_library(&folder) {
                            let file = settings_file();
                            let _ = file.parent().map(std::fs::create_dir_all);
                            let _ = std::fs::write(file, folder.to_string_lossy().as_bytes());
                            self.run(Job::Open(folder));
                        } else {
                            self.info = Some("비어 있는 폴더나 이전에 쓰던 라이브러리 폴더를 선택하세요.".into());
                        }
                    }
                }
                if ui.add_enabled(idle, egui::Button::new("새로고침")).clicked() {
                    self.run(Job::Refresh);
                }
                ui.label(RichText::new(format!("📁 {}", self.root.display())).weak());
            });
        });
        ui.horizontal(|ui| {
            if ui.button("◀").clicked() {
                self.year -= 1;
            }
            ui.label(RichText::new(format!("{}년", self.year)).size(16.0).strong());
            if ui.button("▶").clicked() {
                self.year += 1;
            }
            ui.add_space(8.0);
            let mut counts = [0usize; 12];
            let prefix = format!("{}-", self.year);
            for p in &self.photos {
                if let Some(m) = p.taken.strip_prefix(&prefix).and_then(|r| r.get(..2)?.parse::<usize>().ok()) {
                    if (1..=12).contains(&m) {
                        counts[m - 1] += 1;
                    }
                }
            }
            for m in 1..=12u32 {
                let n = counts[m as usize - 1];
                let text = if n > 0 { format!("{m}월 · {n}") } else { format!("{m}월") };
                if ui.add_enabled(idle, egui::Button::selectable(self.month == Some(m), text)).clicked() {
                    // 월을 누르면 바로 아이폰에서 새 사진을 가져온다
                    self.month = Some(m);
                    self.place = None;
                    self.selected.clear();
                    let key = format!("{}-{m:02}", self.year);
                    self.run(Job::Import(key));
                }
            }
            if ui.add(egui::Button::selectable(self.month.is_none(), "전체 기간")).clicked() {
                self.month = None;
                self.selected.clear();
            }
        });
        ui.add_space(4.0);
    }

    fn places(&mut self, ui: &mut egui::Ui) {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for p in &self.photos {
            if self.in_period(p) {
                *counts.entry(p.place.clone()).or_default() += 1;
            }
        }
        ui.add_space(8.0);
        ui.label(RichText::new("촬영 장소").strong());
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                let total: usize = counts.values().sum();
                if ui.selectable_label(self.place.is_none(), format!("모든 장소  ({total})")).clicked() {
                    self.place = None;
                    self.selected.clear();
                }
                for (name, n) in counts {
                    let r = ui.selectable_label(self.place.as_ref() == Some(&name), format!("{name}  ({n})"));
                    if r.clicked() {
                        self.place = Some(name.clone());
                        self.selected.clear();
                    }
                    if r.double_clicked() {
                        self.rename = Some((name.clone(), name.clone()));
                    }
                    r.context_menu(|ui| {
                        if ui.button("이름 변경").clicked() {
                            self.rename = Some((name.clone(), name.clone()));
                            ui.close();
                        }
                    });
                }
            });
        });
    }

    fn actions(&mut self, ui: &mut egui::Ui) {
        let idle = self.busy == 0;
        ui.add_space(8.0);
        if !idle {
            ui.horizontal(|ui| {
                if ui.button("중지").clicked() {
                    self.cancel.store(true, Ordering::Relaxed);
                }
                let (text, i, n) = &self.status;
                if *n > 0 {
                    let fraction = *i as f32 / *n as f32;
                    ui.add(egui::ProgressBar::new(fraction).text(format!("{i}/{n}  {text}")).corner_radius(8));
                } else {
                    ui.spinner();
                    ui.label(text.as_str());
                }
            });
        }
        let ids: Vec<i64> = self.selected.iter().copied().collect();
        let has = idle && !ids.is_empty();
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{}개 선택", ids.len())).strong());
            if ui.button("전체 선택").clicked() {
                let all: Vec<i64> = self.visible().into_iter().map(|i| self.photos[i].id).collect();
                self.selected.extend(all);
            }
            if ui.button("해제").clicked() {
                self.selected.clear();
            }
            ui.separator();
            ui.add(egui::TextEdit::singleline(&mut self.name).hint_text("장소(폴더) 이름").desired_width(180.0));
            if ui.add_enabled(has && !self.name.trim().is_empty(), egui::Button::new("이 장소로 지정")).clicked() {
                self.run(Job::Assign(ids.clone(), self.name.trim().to_string()));
            }
            let map = self.photos.iter().filter(|p| self.selected.contains(&p.id)).find_map(|p| p.gps);
            if ui.add_enabled(map.is_some(), egui::Button::new("지도")).clicked() {
                let (lat, lon) = map.unwrap_or_default();
                ui.ctx().open_url(egui::OpenUrl::new_tab(format!("https://www.google.com/maps?q={lat},{lon}")));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(has, accent_button("아이폰에서 삭제", DANGER)).clicked() {
                    self.run(Job::FindDelete(ids.clone()));
                }
                if ui.add_enabled(has, accent_button("선택한 사진 백업", ACCENT)).clicked() {
                    self.run(Job::Backup(ids.clone(), self.erase_after));
                    self.selected.clear();
                }
                ui.radio_value(&mut self.erase_after, true, "백업 후 아이폰에서 삭제");
                ui.radio_value(&mut self.erase_after, false, "아이폰에 두기");
            });
        });
        ui.label(RichText::new("사진을 누르면 선택, 오른쪽 클릭하면 원본 열기 · 지명 © OpenStreetMap").weak().small());
        ui.add_space(4.0);
    }

    fn grid(&mut self, ui: &mut egui::Ui) {
        let visible = self.visible();
        if visible.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("사진이 없습니다. 위에서 월을 누르면 아이폰에서 가져옵니다.").weak().size(16.0));
            });
            return;
        }
        let columns = (((ui.available_width() - 16.0 + GAP) / (TILE + GAP)) as usize).max(1);
        let rows = visible.len().div_ceil(columns);
        ui.spacing_mut().item_spacing = egui::vec2(GAP, GAP);
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, TILE, rows, |ui, range| {
            for row in range {
                ui.horizontal(|ui| {
                    for &i in visible.iter().skip(row * columns).take(columns) {
                        self.tile(ui, i);
                    }
                });
            }
        });
    }

    fn tile(&mut self, ui: &mut egui::Ui, index: usize) {
        let (rect, response) = ui.allocate_exact_size(egui::vec2(TILE, TILE), egui::Sense::click());
        let p = &self.photos[index];
        let id = p.id;
        if !self.textures.contains_key(&id) {
            self.textures.insert(id, None);
            let _ = self.thumb_req.send((id, self.root.join(&p.path)));
        }
        let selected = self.selected.contains(&id);
        let painter = ui.painter_at(rect.expand(3.0));
        painter.rect_filled(rect, 12, Color32::from_rgb(38, 41, 52));
        if let Some(Some(texture)) = self.textures.get(&id) {
            // 가운데를 정사각형으로 잘라 꽉 채운다
            let size = texture.resolution_vec2();
            let side = size.x.min(size.y);
            let cut = egui::vec2((1.0 - side / size.x) / 2.0, (1.0 - side / size.y) / 2.0);
            let uv = egui::Rect::from_min_max(cut.to_pos2(), (egui::vec2(1.0, 1.0) - cut).to_pos2());
            egui::Image::from_texture(texture).uv(uv).corner_radius(12).paint_at(ui, rect);
        }
        if selected {
            painter.rect_filled(rect, 12, Color32::from_rgba_unmultiplied(61, 139, 253, 60));
            painter.rect_stroke(rect, 12, egui::Stroke::new(3.0, ACCENT), egui::StrokeKind::Inside);
        } else if response.hovered() {
            painter.rect_stroke(rect, 12, egui::Stroke::new(2.0, Color32::from_white_alpha(120)), egui::StrokeKind::Inside);
        }
        let center = rect.right_top() + egui::vec2(-19.0, 19.0);
        painter.circle_filled(center, 12.0, if selected { ACCENT } else { Color32::from_black_alpha(90) });
        painter.circle_stroke(center, 12.0, egui::Stroke::new(2.0, Color32::WHITE));
        if selected {
            let tick = [center + egui::vec2(-5.0, 0.0), center + egui::vec2(-1.0, 4.0), center + egui::vec2(6.0, -4.0)];
            painter.line(tick.to_vec(), egui::Stroke::new(2.5, Color32::WHITE));
        }
        let badge = |anchor: egui::Pos2, align: egui::Align2, text: &str, fill: Color32| {
            let font = egui::FontId::proportional(11.5);
            let galley = painter.layout_no_wrap(text.to_string(), font, Color32::WHITE);
            let area = align.anchor_size(anchor, galley.size() + egui::vec2(12.0, 6.0));
            painter.rect_filled(area, 7, fill);
            painter.galley(area.min + egui::vec2(6.0, 3.0), galley, Color32::WHITE);
        };
        let date = p.taken.get(5..10).unwrap_or("");
        badge(rect.left_bottom() + egui::vec2(8.0, -8.0), egui::Align2::LEFT_BOTTOM, date, Color32::from_black_alpha(160));
        let corner = rect.right_bottom() + egui::vec2(-8.0, -8.0);
        if p.backed {
            badge(corner, egui::Align2::RIGHT_BOTTOM, "✔ 백업", OK_GREEN);
        } else if p.duplicate {
            badge(corner, egui::Align2::RIGHT_BOTTOM, "✔ 이미 백업됨", WARN);
        }
        if media::is_video(&p.path) {
            badge(rect.left_top() + egui::vec2(8.0, 8.0), egui::Align2::LEFT_TOP, "▶ 동영상", Color32::from_black_alpha(160));
        }
        if response.clicked() {
            // 원본과 편집본은 아이폰에서 한 장이므로 함께 켜고 끈다
            let on = !self.selected.contains(&id);
            let shot: Vec<i64> = self.photos.iter().filter(|o| library::same_shot(o, p)).map(|o| o.id).collect();
            for other in shot {
                if on {
                    self.selected.insert(other);
                } else {
                    self.selected.remove(&other);
                }
            }
        }
        if response.secondary_clicked() {
            let _ = std::process::Command::new("explorer").arg(media::windows_path(&self.root.join(&p.path))).spawn();
        }
        response.on_hover_text(format!("{}\n{}", p.place, p.path));
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some((old, mut new)) = self.rename.take() {
            let mut keep = true;
            egui::Modal::new(egui::Id::unique("rename")).show(ctx, |ui| {
                ui.set_width(360.0);
                ui.heading("장소 이름 변경");
                ui.label(format!("'{old}' 의 모든 사진에 적용됩니다."));
                ui.add(egui::TextEdit::singleline(&mut new).desired_width(f32::INFINITY));
                ui.horizontal(|ui| {
                    if ui.add(accent_button("변경", ACCENT)).clicked() && self.busy == 0 {
                        self.run(Job::Rename(old.clone(), new.clone()));
                        if self.place.as_ref() == Some(&old) {
                            self.place = Some(library::safe_name(&new));
                        }
                        keep = false;
                    }
                    if ui.button("취소").clicked() {
                        keep = false;
                    }
                });
            });
            if keep {
                self.rename = Some((old, new));
            }
        } else if self.confirm.is_some() && self.busy == 0 {
            let (files, kept) = self.confirm.as_ref().map(|(f, k)| (f.clone(), *k)).unwrap_or_default();
            // 지워질 아이폰 파일에 해당하는 사진을 보여 준다
            let names: HashSet<(String, u64)> = files.iter().map(|f| (f.name.to_ascii_lowercase(), f.size)).collect();
            let mut seen = HashSet::new();
            let shown: Vec<(i64, PathBuf)> = self
                .photos
                .iter()
                .filter(|p| names.contains(&(p.orig.clone(), p.size)) && seen.insert((p.orig.clone(), p.size)))
                .map(|p| (p.id, self.root.join(&p.path)))
                .collect();
            egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
                ui.set_width(520.0);
                ui.heading("아이폰에서 삭제");
                if files.is_empty() {
                    ui.label("삭제할 파일이 없습니다.");
                } else {
                    ui.label(format!("아래 사진 {}개를 아이폰에서 지웁니다. PC의 파일은 그대로 남습니다.", shown.len()));
                    egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            for (id, path) in &shown {
                                if !self.textures.contains_key(id) {
                                    self.textures.insert(*id, None);
                                    let _ = self.thumb_req.send((*id, path.clone()));
                                }
                                match self.textures.get(id) {
                                    Some(Some(t)) => ui.add(egui::Image::from_texture(t).fit_to_exact_size(egui::vec2(96.0, 96.0)).corner_radius(8)),
                                    _ => ui.label(path.file_name().unwrap_or_default().to_string_lossy()),
                                };
                            }
                        });
                    });
                    ui.label(RichText::new(format!("아이폰 파일 {}개(편집본, 편집정보 포함) · 되돌릴 수 없습니다.", files.len())).weak());
                }
                if kept > 0 {
                    ui.label(format!("일부가 PC에 없는 사진의 파일 {kept}개는 남깁니다."));
                }
                ui.horizontal(|ui| {
                    if !files.is_empty() && ui.add(accent_button("삭제", DANGER)).clicked() {
                        if let Some((targets, _)) = self.confirm.take() {
                            self.run(Job::Delete(targets));
                            self.selected.clear();
                        }
                    }
                    if ui.button("닫기").clicked() {
                        self.confirm = None;
                    }
                });
            });
        } else if let Some(text) = self.info.clone() {
            egui::Modal::new(egui::Id::unique("info")).show(ctx, |ui| {
                ui.set_width(420.0);
                ui.label(text);
                if ui.button("확인").clicked() {
                    self.info = None;
                }
            });
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        egui::Panel::top("header").show(ui, |ui| self.header(ui));
        egui::Panel::bottom("actions").show(ui, |ui| self.actions(ui));
        egui::Panel::left("places").default_size(230.0).resizable(true).show(ui, |ui| self.places(ui));
        egui::CentralPanel::default().show(ui, |ui| self.grid(ui));
        self.dialogs(&ctx);
    }
}

/// 창 없이 가져오기만 실행해 결과를 <라이브러리>/selftest.txt 에 남긴다.
fn selftest(root: &Path, month: &str) {
    init_com();
    let (tx, rx) = channel();
    let mut worker = Worker { lib: None, tx, cancel: Default::default(), ctx: Default::default() };
    let started = std::time::Instant::now();
    let result = Library::open(root).and_then(|lib| {
        worker.lib = Some(lib);
        worker.import(month)
    });
    let mut report = format!("결과: {result:?}\n걸린 시간: {:.1}초\n", started.elapsed().as_secs_f32());
    for m in rx.try_iter() {
        match m {
            Msg::Info(t) => report += &format!("{t}\n"),
            Msg::Data(_, p) => report += &format!("라이브러리 사진 {}개\n", p.len()),
            _ => {}
        }
    }
    let _ = std::fs::write(root.join("selftest.txt"), report);
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 4 && args[1] == "--selftest" {
        selftest(Path::new(&args[2]), &args[3]);
        return Ok(());
    }
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../icon.png")).unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1200.0, 760.0])
            .with_maximized(true)
            .with_min_inner_size([1000.0, 600.0])
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native("Photo Backup", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
