//! 촬영일, 위치, 썸네일.
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY};
use windows::core::HSTRING;

pub const PHOTO: &[&str] = &["heic", "heif", "jpg", "jpeg", "png", "gif", "webp", "dng"];
pub const VIDEO: &[&str] = &["mov", "mp4", "m4v"];

pub fn ext(name: &str) -> String {
    Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

pub fn is_media(name: &str) -> bool {
    let e = ext(name);
    PHOTO.contains(&e.as_str()) || VIDEO.contains(&e.as_str())
}

pub fn is_video(name: &str) -> bool {
    VIDEO.contains(&ext(name).as_str())
}

/// (촬영시각 "YYYY-MM-DDTHH:MM:SS", (위도, 경도))
pub fn read_meta(path: &Path) -> (String, Option<(f64, f64)>) {
    let name = path.to_string_lossy();
    let (date, gps) = if is_video(&name) { video_meta(path) } else { photo_meta(path) };
    let date = date.unwrap_or_else(|| {
        let t = std::fs::metadata(path).and_then(|m| m.modified()).unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%dT%H:%M:%S").to_string()
    });
    (date, gps.filter(|(a, b)| a.is_finite() && b.is_finite() && !(*a == 0.0 && *b == 0.0)))
}

fn photo_meta(path: &Path) -> (Option<String>, Option<(f64, f64)>) {
    use exif::{In, Tag, Value};
    let Ok(file) = std::fs::File::open(path) else { return (None, None) };
    let Ok(data) = exif::Reader::new().read_from_container(&mut std::io::BufReader::new(file)) else {
        return (None, None);
    };
    let date = [Tag::DateTimeOriginal, Tag::DateTime]
        .iter()
        .find_map(|t| data.get_field(*t, In::PRIMARY))
        .and_then(|f| match &f.value {
            Value::Ascii(v) => v.first().and_then(|b| iso(std::str::from_utf8(b).ok()?)),
            _ => None,
        });
    let coord = |tag: Tag, reference: Tag, negative: u8| -> Option<f64> {
        let Value::Rational(v) = &data.get_field(tag, In::PRIMARY)?.value else { return None };
        if v.len() < 3 {
            return None;
        }
        let d = v[0].to_f64() + v[1].to_f64() / 60.0 + v[2].to_f64() / 3600.0;
        let south_west = matches!(&data.get_field(reference, In::PRIMARY)?.value,
            Value::Ascii(r) if r.first().and_then(|b| b.first()) == Some(&negative));
        Some(if south_west { -d } else { d })
    };
    let gps = coord(Tag::GPSLatitude, Tag::GPSLatitudeRef, b'S').zip(coord(Tag::GPSLongitude, Tag::GPSLongitudeRef, b'W'));
    (date, gps)
}

/// "2026:05:03 10:00:00" 또는 "2026-05-03T10:00:00" 앞 19자를 ISO 로.
fn iso(s: &str) -> Option<String> {
    let t = s.get(..19)?;
    chrono::NaiveDateTime::parse_from_str(t, "%Y:%m:%d %H:%M:%S")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S"))
        .ok()
        .map(|d| d.format("%Y-%m-%dT%H:%M:%S").to_string())
}

/// ponytail: MOV 를 상자 단위로 파싱하지 않고 앞뒤 4MB 에서 애플 메타데이터 문자열을 찾는다.
/// 못 찾는 동영상이 나오면 moov/meta 파서를 넣는다.
fn video_meta(path: &Path) -> (Option<String>, Option<(f64, f64)>) {
    const SPAN: u64 = 4 << 20;
    let Ok(mut file) = std::fs::File::open(path) else { return (None, None) };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut data = Vec::new();
    let _ = file.by_ref().take(SPAN).read_to_end(&mut data);
    if len > SPAN && file.seek(SeekFrom::Start(len.saturating_sub(SPAN).max(SPAN))).is_ok() {
        let _ = file.read_to_end(&mut data);
    }
    (find_date(&data), find_gps(&data))
}

/// "2026-05-03T10:00:00+0900" 형태 (애플 creationdate).
fn find_date(data: &[u8]) -> Option<String> {
    data.windows(24).find_map(|w| {
        let shape = w[4] == b'-' && w[7] == b'-' && w[10] == b'T' && w[13] == b':' && (w[19] == b'+' || w[19] == b'-');
        if shape { iso(std::str::from_utf8(&w[..19]).ok()?) } else { None }
    })
}

/// ISO 6709: "+37.5665+126.9780+030.000/"
pub fn find_gps(data: &[u8]) -> Option<(f64, f64)> {
    data.windows(17).find_map(|w| {
        let sign = |b: u8| b == b'+' || b == b'-';
        if !(sign(w[0]) && w[3] == b'.' && sign(w[8]) && w[12] == b'.') {
            return None;
        }
        let lat = std::str::from_utf8(&w[..8]).ok()?.parse().ok()?;
        let lon = std::str::from_utf8(&w[8..17]).ok()?.parse().ok()?;
        Some((lat, lon))
    })
}

/// 셸(썸네일, 탐색기)은 '/' 가 섞인 경로를 받지 않는다.
pub fn windows_path(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\")
}

/// 탐색기와 같은 Windows 썸네일 (HEIC, 동영상 포함). (폭, 높이, RGBA)
pub fn thumbnail(path: &Path, side: i32) -> Option<(usize, usize, Vec<u8>)> {
    unsafe {
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(windows_path(path)), None).ok()?;
        let bitmap = item
            .GetImage(SIZE { cx: side, cy: side }, SIIGBF_BIGGERSIZEOK | SIIGBF_THUMBNAILONLY)
            .ok()?;
        let mut bm = BITMAP::default();
        GetObjectW(bitmap.into(), size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _));
        let (w, h) = (bm.bmWidth, bm.bmHeight);
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (w * h * 4).max(0) as usize];
        let dc = CreateCompatibleDC(None);
        let lines = GetDIBits(dc, bitmap, 0, h as u32, Some(pixels.as_mut_ptr() as *mut _), &mut info, DIB_RGB_COLORS);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(bitmap.into());
        if lines == 0 {
            return None;
        }
        for p in pixels.chunks_exact_mut(4) {
            p.swap(0, 2);
            p[3] = 255;
        }
        Some((w as usize, h as usize, pixels))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn thumbnail_accepts_slash_paths() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let path = std::path::PathBuf::from(format!("{}/icon.png", env!("CARGO_MANIFEST_DIR").replace('\\', "/")));
        assert!(super::thumbnail(&path, 64).is_some());
    }
}
