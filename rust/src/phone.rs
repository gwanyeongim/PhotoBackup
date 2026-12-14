//! 아이폰 접근 (WPD). 셸 복사를 쓰지 않으므로 Windows 오류창이 뜨지 않는다.
use std::ffi::c_void;
use std::io::Write;

use windows::Win32::Devices::PortableDevices::*;
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IStream, STGM_READ,
};
use windows::Win32::System::Variant::{VT_DATE, VT_LPWSTR};
use windows::Win32::UI::Shell::SHStrDupW;
use windows::core::{HSTRING, PCWSTR, PWSTR};

pub type Result<T> = std::result::Result<T, String>;

fn err(e: windows::core::Error) -> String {
    format!("아이폰 통신 오류: {} (0x{:08X})", e.message(), e.code().0)
}

/// COM 이 할당한 문자열을 가져오고 해제한다.
unsafe fn take(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = unsafe { p.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(p.0 as *const c_void)) };
    s
}

#[derive(Clone)]
pub struct PhoneFile {
    pub id: String,
    pub folder: String,
    pub name: String,
    pub size: u64,
    /// 파일 날짜의 "YYYY-MM" (없으면 폴더 이름의 월)
    pub month: String,
    pub modified: Option<std::time::SystemTime>,
}

pub struct Phone {
    content: IPortableDeviceContent,
    keys: IPortableDeviceKeyCollection,
}

impl Phone {
    pub fn open() -> Result<Phone> {
        unsafe {
            let manager: IPortableDeviceManager =
                CoCreateInstance(&PortableDeviceManager, None, CLSCTX_INPROC_SERVER).map_err(err)?;
            let mut count = 0u32;
            manager.GetDevices(std::ptr::null_mut(), &mut count).map_err(err)?;
            let mut ids = vec![PWSTR::null(); count as usize];
            if count > 0 {
                manager.GetDevices(ids.as_mut_ptr(), &mut count).map_err(err)?;
            }
            let mut found = None;
            for id in ids.into_iter().take(count as usize) {
                let id = take(id);
                let mut name = [0u16; 256];
                let mut len = name.len() as u32;
                let wide = HSTRING::from(id.as_str());
                if manager
                    .GetDeviceFriendlyName(&wide, PWSTR(name.as_mut_ptr()), &mut len)
                    .is_ok()
                    && String::from_utf16_lossy(&name).contains("iPhone")
                {
                    found = Some(wide);
                }
            }
            let id = found.ok_or("아이폰을 찾을 수 없습니다. USB 연결, 잠금 해제, '이 컴퓨터 신뢰'를 확인하세요.")?;
            let info: IPortableDeviceValues =
                CoCreateInstance(&PortableDeviceValues, None, CLSCTX_INPROC_SERVER).map_err(err)?;
            info.SetStringValue(&WPD_CLIENT_NAME, windows::core::w!("PhotoBackup")).map_err(err)?;
            info.SetUnsignedIntegerValue(&WPD_CLIENT_MAJOR_VERSION, 2).map_err(err)?;
            let device: IPortableDevice =
                CoCreateInstance(&PortableDeviceFTM, None, CLSCTX_INPROC_SERVER).map_err(err)?;
            device.Open(&id, &info).map_err(err)?;
            let keys: IPortableDeviceKeyCollection =
                CoCreateInstance(&PortableDeviceKeyCollection, None, CLSCTX_INPROC_SERVER).map_err(err)?;
            for key in [&WPD_OBJECT_ORIGINAL_FILE_NAME, &WPD_OBJECT_NAME, &WPD_OBJECT_SIZE, &WPD_OBJECT_DATE_MODIFIED] {
                keys.Add(key).map_err(err)?;
            }
            Ok(Phone { content: device.Content().map_err(err)?, keys })
        }
    }

    fn children(&self, parent: &str) -> Result<Vec<String>> {
        unsafe {
            let e = self
                .content
                .EnumObjects(0, &HSTRING::from(parent), None::<&IPortableDeviceValues>)
                .map_err(err)?;
            let mut all = Vec::new();
            loop {
                let mut batch = [PWSTR::null(); 64];
                let mut got = 0u32;
                let hr = e.Next(&mut batch, &mut got);
                hr.ok().map_err(err)?;
                if got == 0 {
                    return Ok(all);
                }
                all.extend(batch.iter().take(got as usize).map(|p| take(*p)));
            }
        }
    }

    /// (이름, 크기, 수정일)
    fn props(&self, id: &str) -> Result<(String, u64, Option<std::time::SystemTime>)> {
        unsafe {
            let props = self.content.Properties().map_err(err)?;
            let v = props.GetValues(&HSTRING::from(id), &self.keys).map_err(err)?;
            let text = |k: &PROPERTYKEY| v.GetStringValue(k).map(|p| take(p)).unwrap_or_default();
            let mut name = text(&WPD_OBJECT_ORIGINAL_FILE_NAME);
            if name.is_empty() {
                name = text(&WPD_OBJECT_NAME);
            }
            let size = v.GetUnsignedLargeIntegerValue(&WPD_OBJECT_SIZE).unwrap_or(0);
            let modified = v.GetValue(&WPD_OBJECT_DATE_MODIFIED).ok().and_then(|p| ole_date(&p));
            Ok((name, size, modified))
        }
    }

    /// 월(YYYY-MM) 앞뒤 한 달 폴더의 모든 파일(.AAE 포함). PhoneFile.month 는 파일 날짜의 월.
    pub fn files(&self, month: &str, progress: &dyn Fn(usize)) -> Result<Vec<PhoneFile>> {
        // 빈 문자열이면 전체 기간
        let (lo, hi) = if month.is_empty() {
            (String::new(), "9999-99".to_string())
        } else {
            (shift_month(month, -1), shift_month(month, 1))
        };
        let mut out = Vec::new();
        let storage = self.children("DEVICE")?.into_iter().next().ok_or("아이폰 저장소가 보이지 않습니다. 잠금을 해제하세요.")?;
        for folder_id in self.children(&storage)? {
            let (folder, _, _) = self.props(&folder_id)?;
            let folder_month = match folder.get(..6) {
                Some(d) if d.bytes().all(|b| b.is_ascii_digit()) => format!("{}-{}", &d[..4], &d[4..]),
                _ => continue,
            };
            if folder_month < lo || folder_month > hi {
                continue;
            }
            for id in self.children(&folder_id)? {
                let (name, size, modified) = self.props(&id)?;
                let file_month = modified
                    .map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m").to_string())
                    .unwrap_or_else(|| folder_month.clone());
                // 달로 거르는 일은 부르는 쪽에서 한다: 삭제할 때는 같은 사진의 다른 달 파일도 필요하다
                out.push(PhoneFile { id, folder: folder.clone(), name, size, month: file_month, modified });
                if out.len() % 20 == 0 {
                    progress(out.len());
                }
            }
        }
        Ok(out)
    }

    pub fn copy(&self, file: &PhoneFile, to: &std::path::Path, cancel: &dyn Fn() -> bool) -> Result<()> {
        unsafe {
            let resources = self.content.Transfer().map_err(err)?;
            let mut chunk = 0u32;
            let mut stream: Option<IStream> = None;
            resources
                .GetStream(&HSTRING::from(file.id.as_str()), &WPD_RESOURCE_DEFAULT, STGM_READ.0, &mut chunk, &mut stream)
                .map_err(err)?;
            let stream = stream.ok_or("파일 스트림을 열 수 없습니다")?;
            let mut out = std::fs::File::create(to).map_err(|e| e.to_string())?;
            let mut buf = vec![0u8; (chunk as usize).clamp(64 * 1024, 1024 * 1024)];
            let mut total = 0u64;
            loop {
                if cancel() {
                    return Err("중지했습니다".into());
                }
                let mut read = 0u32;
                stream
                    .Read(buf.as_mut_ptr() as *mut c_void, buf.len() as u32, Some(&mut read))
                    .ok()
                    .map_err(err)?;
                if read == 0 {
                    break;
                }
                out.write_all(&buf[..read as usize]).map_err(|e| e.to_string())?;
                total += read as u64;
            }
            if total != file.size {
                return Err(format!("크기가 다릅니다 ({total}/{})", file.size));
            }
            if let Some(t) = file.modified {
                let _ = out.set_modified(t);
            }
            Ok(())
        }
    }

    /// 아이폰에서 삭제한다. 되돌릴 수 없다.
    pub fn delete(&self, ids: &[String]) -> Result<()> {
        unsafe {
            let list: IPortableDevicePropVariantCollection =
                CoCreateInstance(&PortableDevicePropVariantCollection, None, CLSCTX_INPROC_SERVER).map_err(err)?;
            for id in ids {
                // PROPVARIANT 가 해제될 때 SHStrDupW 로 만든 메모리를 함께 해제한다.
                let mut value = PROPVARIANT::default();
                let inner = &mut *value.Anonymous.Anonymous;
                inner.vt = VT_LPWSTR;
                inner.Anonymous.pwszVal = SHStrDupW(PCWSTR(HSTRING::from(id.as_str()).as_ptr())).map_err(err)?;
                list.Add(&value).map_err(err)?;
            }
            let mut results = None;
            self.content
                .Delete(PORTABLE_DEVICE_DELETE_NO_RECURSION.0 as u32, &list, &mut results)
                .map_err(err)
        }
    }
}

/// VT_DATE(1899-12-30 부터의 일수, 현지 시각) 를 SystemTime 으로.
fn ole_date(p: &PROPVARIANT) -> Option<std::time::SystemTime> {
    use chrono::TimeZone;
    unsafe {
        let inner = &p.Anonymous.Anonymous;
        if inner.vt != VT_DATE {
            return None;
        }
        let secs = ((inner.Anonymous.date - 25569.0) * 86400.0) as i64;
        let naive = chrono::DateTime::from_timestamp(secs, 0)?.naive_utc();
        chrono::Local.from_local_datetime(&naive).earliest().map(Into::into)
    }
}

pub fn shift_month(month: &str, delta: i32) -> String {
    let y: i32 = month.get(..4).and_then(|s| s.parse().ok()).unwrap_or(0);
    let m: i32 = month.get(5..7).and_then(|s| s.parse().ok()).unwrap_or(1);
    let total = y * 12 + m - 1 + delta;
    format!("{}-{:02}", total.div_euclid(12), total.rem_euclid(12) + 1)
}
