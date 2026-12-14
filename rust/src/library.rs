//! 라이브러리: 폴더 = 장소 이름, 사진과 장소는 library.db(SQLite)에 기록한다.
//! Python 판과 같은 폴더 구조라 기존 라이브러리를 그대로 연다.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};

use crate::media;
use crate::phone::Result;

pub const INBOX: &str = "_가져오기";
pub const NOWHERE: &str = "위치없음";
const RADIUS_KM: f64 = 1.0;

#[derive(Clone)]
pub struct Photo {
    pub id: i64,
    /// 라이브러리 기준 상대 경로 ('/' 구분)
    pub path: String,
    pub orig: String,
    pub size: u64,
    pub taken: String,
    pub gps: Option<(f64, f64)>,
    pub place: String,
    pub backed: bool,
    /// 미백업이지만 같은 사진(원래 이름+크기)이 이미 백업돼 있다
    pub duplicate: bool,
}

pub struct Library {
    pub root: PathBuf,
    db: Connection,
}

fn sql(e: rusqlite::Error) -> String {
    format!("DB 오류: {e}")
}

fn io(e: std::io::Error) -> String {
    format!("파일 오류: {e}")
}

pub fn safe_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c < ' ' || "<>:\"/\\|?*".contains(c) { '_' } else { c })
        .collect();
    let mut s: String = cleaned.trim_matches([' ', '.']).chars().take(60).collect();
    s = s.trim_end_matches([' ', '.']).to_string();
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")));
    if reserved { format!("_{s}") } else { s }
}

/// 가져올 때 이름이 겹쳐 붙은 _1 을 뗀 원래 이름 (소문자). "IMG_1673.JPG" 의 번호는 남긴다.
pub fn original_name(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if let Some((stem, ext)) = lower.rsplit_once('.') {
        if let Some((base, n)) = stem.rsplit_once('_') {
            let base_has_number = base.rsplit_once('_').is_some_and(|(_, d)| d.trim_start_matches(['e', 'o']).parse::<u32>().is_ok());
            if base_has_number && n.len() <= 2 && n.parse::<u32>().is_ok() {
                return format!("{base}.{ext}");
            }
        }
    }
    lower
}

/// IMG_1673.JPG, IMG_E1673.JPG, IMG_O1673.AAE 는 같은 사진이다.
pub fn photo_key(folder: &str, name: &str) -> (String, String) {
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s).to_ascii_uppercase();
    let key = match stem.split_once('_') {
        Some((prefix, rest)) => {
            let digits = rest.strip_prefix(['E', 'O']).unwrap_or(rest);
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                format!("{prefix}_{digits}")
            } else {
                stem.clone()
            }
        }
        None => stem.clone(),
    };
    (folder.to_string(), key)
}

/// 아이폰에서는 한 장인 원본과 편집본(IMG_1.JPG, IMG_E1.JPG)인가. 번호는 돌려 쓰이므로 촬영시각도 본다.
pub fn same_shot(a: &Photo, b: &Photo) -> bool {
    a.taken == b.taken && photo_key("", &a.orig) == photo_key("", &b.orig)
}

pub fn km(a: (f64, f64), b: (f64, f64)) -> f64 {
    let (la1, lo1, la2, lo2) = (a.0.to_radians(), a.1.to_radians(), b.0.to_radians(), b.1.to_radians());
    let h = ((la2 - la1) / 2.0).sin().powi(2) + la1.cos() * la2.cos() * ((lo2 - lo1) / 2.0).sin().powi(2);
    12742.0 * h.sqrt().asin()
}

/// root 아래의 사진/동영상 (점으로 시작하는 작업 폴더 제외)
fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        match e.file_type() {
            Ok(t) if t.is_dir() && !name.starts_with('.') => walk(&e.path(), out),
            Ok(t) if t.is_file() && media::is_media(&name) => out.push(e.path()),
            _ => {}
        }
    }
}

impl Library {
    pub fn open(root: &Path) -> Result<Library> {
        std::fs::create_dir_all(root.join(INBOX)).map_err(io)?;
        std::fs::create_dir_all(root.join(".staging")).map_err(io)?;
        let db = Connection::open(root.join("library.db")).map_err(sql)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS places(id INTEGER PRIMARY KEY, name TEXT NOT NULL, lat REAL, lon REAL);
             CREATE TABLE IF NOT EXISTS photos(id INTEGER PRIMARY KEY, path TEXT UNIQUE NOT NULL, orig TEXT NOT NULL,
                 size INTEGER NOT NULL, taken TEXT NOT NULL, lat REAL, lon REAL,
                 place INTEGER NOT NULL REFERENCES places(id), backed INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS imported(key TEXT PRIMARY KEY);",
        )
        .map_err(sql)?;
        let lib = Library { root: root.to_path_buf(), db };
        lib.migrate()?;
        Ok(lib)
    }

    /// Python 판의 places.json, imported.json 을 처음 한 번 옮긴다.
    fn migrate(&self) -> Result<()> {
        let count: i64 = self.db.query_row("SELECT count(*) FROM places", [], |r| r.get(0)).map_err(sql)?;
        if count > 0 {
            return Ok(());
        }
        let json = |name: &str| -> Option<serde_json::Value> {
            serde_json::from_str(&std::fs::read_to_string(self.root.join(name)).ok()?).ok()
        };
        for p in json("places.json").and_then(|v| v.as_array().cloned()).unwrap_or_default() {
            if let (Some(name), Some(lat), Some(lon)) = (p["name"].as_str(), p["gps"][0].as_f64(), p["gps"][1].as_f64()) {
                self.db.execute("INSERT INTO places(name,lat,lon) VALUES(?,?,?)", params![name, lat, lon]).map_err(sql)?;
            }
        }
        for k in json("imported.json").and_then(|v| v.as_array().cloned()).unwrap_or_default() {
            if let Some(k) = k.as_str() {
                self.remember(k)?;
            }
        }
        Ok(())
    }

    pub fn remember(&self, key: &str) -> Result<()> {
        self.db.execute("INSERT OR IGNORE INTO imported(key) VALUES(?)", [key]).map_err(sql)?;
        Ok(())
    }

    /// 이미 가져왔거나 같은 사진이 라이브러리에 있는가
    pub fn has(&self, folder: &str, name: &str, size: u64) -> Result<bool> {
        let n: i64 = self
            .db
            .query_row(
                "SELECT (SELECT count(*) FROM imported WHERE key=?1) + (SELECT count(*) FROM photos WHERE orig=?2 AND size=?3)",
                params![format!("{folder}/{name}|{size}"), name.to_ascii_lowercase(), size as i64],
                |r| r.get(0),
            )
            .map_err(sql)?;
        Ok(n > 0)
    }

    fn named_place(&self, name: &str, gps: Option<(f64, f64)>) -> Result<i64> {
        let found: Option<i64> = self
            .db
            .query_row("SELECT id FROM places WHERE name=? ORDER BY lat IS NULL LIMIT 1", [name], |r| r.get(0))
            .optional()
            .map_err(sql)?;
        if let Some(id) = found {
            return Ok(id);
        }
        self.db
            .execute("INSERT INTO places(name,lat,lon) VALUES(?,?,?)", params![name, gps.map(|g| g.0), gps.map(|g| g.1)])
            .map_err(sql)?;
        Ok(self.db.last_insert_rowid())
    }

    /// 좌표 → 1km 안의 가장 가까운 장소. 없으면 좌표 이름으로 만든다.
    fn place_for(&self, gps: Option<(f64, f64)>) -> Result<i64> {
        let Some(gps) = gps else { return self.named_place(NOWHERE, None) };
        let mut st = self.db.prepare_cached("SELECT id,lat,lon FROM places WHERE lat IS NOT NULL").map_err(sql)?;
        let all = st
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, (r.get::<_, f64>(1)?, r.get::<_, f64>(2)?))))
            .map_err(sql)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(sql)?;
        match all.into_iter().map(|(id, at)| (km(gps, at), id)).min_by(|a, b| a.0.total_cmp(&b.0)) {
            Some((d, id)) if d <= RADIUS_KM => Ok(id),
            _ => {
                self.db
                    .execute(
                        "INSERT INTO places(name,lat,lon) VALUES(?,?,?)",
                        params![format!("장소_{:.3}_{:.3}", gps.0, gps.1), gps.0, gps.1],
                    )
                    .map_err(sql)?;
                Ok(self.db.last_insert_rowid())
            }
        }
    }

    /// 폴더의 실제 파일과 DB 를 맞춘다. 새 파일만 메타데이터를 읽는다.
    pub fn scan(&self, progress: &dyn Fn(usize, usize)) -> Result<()> {
        let mut files = Vec::new();
        walk(&self.root, &mut files);
        let known: HashMap<String, i64> = {
            let mut st = self.db.prepare("SELECT path,id FROM photos").map_err(sql)?;
            let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(sql)?;
            rows.collect::<std::result::Result<_, _>>().map_err(sql)?
        };
        let mut seen = HashSet::new();
        let tx = self.db.unchecked_transaction().map_err(sql)?;
        for (i, file) in files.iter().enumerate() {
            let rel = file.strip_prefix(&self.root).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
            seen.insert(rel.clone());
            if known.contains_key(&rel) {
                continue;
            }
            progress(i + 1, files.len());
            let parts: Vec<&str> = rel.split('/').collect();
            let backed = parts.len() == 2 && parts[0] != INBOX;
            let (taken, gps) = media::read_meta(file);
            let place = if backed { self.named_place(parts[0], gps)? } else { self.place_for(gps)? };
            let size = std::fs::metadata(file).map_err(io)?.len();
            self.db
                .execute(
                    "INSERT INTO photos(path,orig,size,taken,lat,lon,place,backed) VALUES(?,?,?,?,?,?,?,?)",
                    params![rel, original_name(parts[parts.len() - 1]), size as i64, taken,
                            gps.map(|g| g.0), gps.map(|g| g.1), place, backed],
                )
                .map_err(sql)?;
        }
        for (path, id) in known {
            if !seen.contains(&path) {
                self.db.execute("DELETE FROM photos WHERE id=?", [id]).map_err(sql)?;
            }
        }
        tx.commit().map_err(sql)
    }

    pub fn photos(&self) -> Result<Vec<Photo>> {
        let mut st = self
            .db
            .prepare(
                "SELECT p.id,p.path,p.orig,p.size,p.taken,p.lat,p.lon,l.name,p.backed,
                    (p.backed=0 AND EXISTS(SELECT 1 FROM photos b WHERE b.backed=1 AND b.orig=p.orig AND b.size=p.size))
                 FROM photos p JOIN places l ON l.id=p.place ORDER BY p.taken DESC, p.path",
            )
            .map_err(sql)?;
        let rows = st
            .query_map([], |r| {
                let (lat, lon): (Option<f64>, Option<f64>) = (r.get(5)?, r.get(6)?);
                Ok(Photo {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    orig: r.get(2)?,
                    size: r.get::<_, i64>(3)? as u64,
                    taken: r.get(4)?,
                    gps: lat.zip(lon),
                    place: r.get(7)?,
                    backed: r.get(8)?,
                    duplicate: r.get(9)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    /// 백업폴더/장소/ 로 이동. 같은 이름이 있으면 번호를 붙이고 덮어쓰지 않는다.
    fn move_file(&self, id: i64, place: &str) -> Result<()> {
        let rel: String = self.db.query_row("SELECT path FROM photos WHERE id=?", [id], |r| r.get(0)).map_err(sql)?;
        let src = self.root.join(&rel);
        let file = src.file_name().ok_or("잘못된 경로")?.to_string_lossy().into_owned();
        let folder = self.root.join(place);
        std::fs::create_dir_all(&folder).map_err(io)?;
        let mut dst = folder.join(&file);
        if dst != src {
            let (stem, ext) = file.rsplit_once('.').unwrap_or((&file, ""));
            let mut n = 1;
            while dst.exists() {
                dst = folder.join(format!("{stem}_{n}.{ext}"));
                n += 1;
            }
            std::fs::rename(&src, &dst).map_err(io)?;
            let mut dir = src.parent();
            while let Some(d) = dir.filter(|d| *d != self.root && !d.ends_with(INBOX)) {
                if std::fs::remove_dir(d).is_err() {
                    break; // 비어 있지 않다
                }
                dir = d.parent();
            }
        }
        let new_rel = format!("{place}/{}", dst.file_name().ok_or("잘못된 경로")?.to_string_lossy());
        self.db.execute("UPDATE photos SET path=?, backed=1 WHERE id=?", params![new_rel, id]).map_err(sql)?;
        Ok(())
    }

    /// 고른 사진을 각자의 장소 폴더로 백업한다. 같은 사진이 이미 백업돼 있으면 건너뛴다.
    pub fn backup(&self, ids: &[i64]) -> Result<(usize, usize)> {
        let (mut moved, mut same) = (0, 0);
        for photo in self.photos()?.into_iter().filter(|p| ids.contains(&p.id) && !p.backed) {
            let exists: i64 = self
                .db
                .query_row("SELECT count(*) FROM photos WHERE backed=1 AND orig=? AND size=?",
                           params![photo.orig, photo.size as i64], |r| r.get(0))
                .map_err(sql)?;
            if exists > 0 {
                same += 1;
                continue;
            }
            self.move_file(photo.id, &photo.place)?;
            moved += 1;
        }
        Ok((moved, same))
    }

    /// 고른 사진의 PC 파일을 휴지통으로 보낸다. 보낸 수를 돌려준다.
    pub fn trash(&self, ids: &[i64]) -> Result<usize> {
        use windows::Win32::UI::Shell::*;
        let mut from: Vec<u16> = Vec::new();
        let mut count = 0;
        for photo in self.photos()?.into_iter().filter(|p| ids.contains(&p.id)) {
            from.extend(media::windows_path(&self.root.join(&photo.path)).encode_utf16());
            from.push(0);
            count += 1;
        }
        if count == 0 {
            return Ok(0);
        }
        from.push(0); // 목록의 끝
        let mut op = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: windows::core::PCWSTR(from.as_ptr()),
            // 휴지통이 없는 드라이브면 영구 삭제 전에 Windows 가 묻는다
            fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_WANTNUKEWARNING).0 as u16,
            ..Default::default()
        };
        let code = unsafe { SHFileOperationW(&mut op) };
        self.scan(&|_, _| {})?;
        if code != 0 {
            return Err(format!("파일 삭제 실패 (0x{code:X})"));
        }
        Ok(count)
    }

    fn valid_name(name: &str) -> Result<String> {
        let name = safe_name(name);
        if name.is_empty() || name == INBOX || name == NOWHERE || name.starts_with('.') {
            return Err("사용할 수 없는 이름입니다".into());
        }
        Ok(name)
    }

    /// 장소 이름 변경. 그 좌표의 다음 사진도 새 이름을 따른다. 백업한 파일은 새 폴더로 옮긴다.
    pub fn rename_place(&self, old: &str, new: &str) -> Result<()> {
        let name = Self::valid_name(new)?;
        let moved: Vec<i64> = self.photos()?.into_iter().filter(|p| p.place == old && p.backed).map(|p| p.id).collect();
        self.db.execute("UPDATE places SET name=? WHERE name=?", params![name, old]).map_err(sql)?;
        for id in moved {
            self.move_file(id, &name)?;
        }
        Ok(())
    }

    /// 고른 사진을 다른 장소로 지정한다. 새 이름이면 사진의 좌표로 장소를 만들어 기억한다.
    pub fn assign(&self, ids: &[i64], new: &str) -> Result<()> {
        let name = Self::valid_name(new)?;
        let mut old = HashSet::new();
        for photo in self.photos()?.into_iter().filter(|p| ids.contains(&p.id)) {
            let before: i64 = self.db.query_row("SELECT place FROM photos WHERE id=?", [photo.id], |r| r.get(0)).map_err(sql)?;
            old.insert(before);
            let place = self.named_place(&name, photo.gps)?;
            self.db.execute("UPDATE photos SET place=? WHERE id=?", params![place, photo.id]).map_err(sql)?;
            if photo.backed {
                self.move_file(photo.id, &name)?;
            }
        }
        for id in old {
            // 사진이 모두 옮겨간 옛 장소는 지운다. 남겨 두면 다음 사진이 옛 이름을 따라간다.
            self.db
                .execute("DELETE FROM places WHERE id=?1 AND NOT EXISTS(SELECT 1 FROM photos WHERE place=?1)", [id])
                .map_err(sql)?;
        }
        Ok(())
    }

    /// 좌표 이름(장소_…)의 (이전 이름, 좌표)
    pub fn unnamed_places(&self) -> Result<Vec<(String, (f64, f64))>> {
        let mut st = self
            .db
            .prepare("SELECT name,lat,lon FROM places WHERE substr(name,1,3)='장소_' AND lat IS NOT NULL")
            .map_err(sql)?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?)))).map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }
}

/// 좌표 → "시 구 동" (OpenStreetMap). 좌표가 외부 서버로 전송된다.
pub fn place_name(gps: (f64, f64)) -> Option<String> {
    let url = format!(
        "https://nominatim.openstreetmap.org/reverse?format=jsonv2&zoom=16&accept-language=ko&lat={:.5}&lon={:.5}",
        gps.0, gps.1
    );
    let body = ureq::get(&url).header("User-Agent", "photo-organizer/1.0").call().ok()?.body_mut().read_to_string().ok();
    std::thread::sleep(std::time::Duration::from_secs(1)); // 서비스 이용 규칙: 초당 1회
    let address = serde_json::from_str::<serde_json::Value>(&body?).ok()?["address"].clone();
    let mut parts: Vec<String> = Vec::new();
    for keys in [
        &["city", "province", "state", "country"][..],
        &["borough", "city_district", "county", "town"][..],
        &["suburb", "quarter", "neighbourhood", "village", "road"][..],
    ] {
        if let Some(v) = keys.iter().find_map(|k| address[*k].as_str()) {
            if !parts.iter().any(|p| p == v) {
                parts.push(v.to_string());
            }
        }
    }
    Some(safe_name(&parts.join(" "))).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_keys() {
        assert_eq!(original_name("IMG_1673.JPG"), "img_1673.jpg");
        assert_eq!(original_name("IMG_1673_1.JPG"), "img_1673.jpg");
        assert_eq!(original_name("IMG_E1673_2.HEIC"), "img_e1673.heic");
        assert_eq!(photo_key("a", "IMG_1673.JPG"), photo_key("a", "IMG_E1673.MOV"));
        assert_eq!(photo_key("a", "IMG_1673.JPG"), photo_key("a", "IMG_O1673.AAE"));
        assert_ne!(photo_key("a", "IMG_1673.JPG"), photo_key("a", "IMG_1674.JPG"));
        assert_eq!(safe_name("집/.."), "집_");
        assert_eq!(crate::media::find_gps(b"xx+37.5665+126.9780+030.000/"), Some((37.5665, 126.978)));
        assert_eq!(crate::phone::shift_month("2026-01", -1), "2025-12");
    }

    #[test]
    fn same_place_stays_in_one_folder() {
        let root = std::env::temp_dir().join(format!("pb_test_{}", std::process::id()));
        let inbox = root.join(INBOX).join("202605_a");
        std::fs::create_dir_all(&inbox).unwrap();
        std::fs::write(inbox.join("IMG_1.MOV"), b"+37.5665+126.9780/ 2026-05-03T10:00:00+0900").unwrap();
        let lib = Library::open(&root).unwrap();
        lib.scan(&|_, _| {}).unwrap();
        let first = lib.photos().unwrap()[0].place.clone();
        lib.rename_place(&first, "회사").unwrap();
        lib.backup(&[lib.photos().unwrap()[0].id]).unwrap();
        assert!(root.join("회사/IMG_1.MOV").exists());
        // 다른 달, 같은 좌표 → 같은 폴더. 같은 파일 → 중복 표시
        std::fs::create_dir_all(&inbox).unwrap();
        std::fs::write(inbox.join("IMG_2.MOV"), b"+37.5666+126.9781/ 2025-01-03T10:00:00+0900 extra").unwrap();
        std::fs::write(inbox.join("IMG_1.MOV"), b"+37.5665+126.9780/ 2026-05-03T10:00:00+0900").unwrap();
        lib.scan(&|_, _| {}).unwrap();
        let photos = lib.photos().unwrap();
        assert!(photos.iter().all(|p| p.place == "회사"));
        assert_eq!(photos.iter().filter(|p| p.duplicate).count(), 1);
        let shot = |orig: &str, taken: &str| Photo { orig: orig.into(), taken: taken.into(), ..photos[0].clone() };
        assert!(same_shot(&shot("img_5.jpg", "t"), &shot("img_e5.jpg", "t")));
        assert!(!same_shot(&shot("img_5.jpg", "t"), &shot("img_6.jpg", "t")));
        assert!(!same_shot(&shot("img_5.jpg", "t"), &shot("img_5.jpg", "u")));
        assert!(lib.has("202605_a", "IMG_1.MOV", photos.iter().find(|p| p.backed).unwrap().size).unwrap());
        assert_eq!(lib.backup(&photos.iter().map(|p| p.id).collect::<Vec<_>>()).unwrap(), (1, 1));
        let last = lib.photos().unwrap().remove(0);
        assert_eq!(lib.trash(&[last.id]).unwrap(), 1);
        assert!(!root.join(&last.path).exists());
        assert!(lib.photos().unwrap().iter().all(|p| p.id != last.id));
        drop(lib);
        let _ = std::fs::remove_dir_all(&root);
    }
}
