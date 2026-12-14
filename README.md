# Photo Backup

아이폰 사진과 동영상을 USB 로 Windows PC 에 백업하고, 아이폰의 저장 공간을 비우는 프로그램입니다.
아이폰에 앱을 설치하지 않으며, 촬영 장소별 폴더로 정리합니다.

## 주요 기능

- **월 단위 가져오기**: 월 버튼을 누르면 그 달의 새 사진을 가져옵니다.
- **장소별 폴더**: 사진의 GPS 좌표가 1km 안이면 같은 장소로 묶습니다. 장소 이름은 바꿀 수 있고, 위치가 없는 사진은 폴더를 직접 지정합니다.
- **백업 표시**: 백업한 사진과 이미 백업된 같은 사진을 표시합니다.
- **폰 / PC 구분**: `폰+PC`, `PC에만`, `폰에만` 으로 나눠 봅니다.
- **선택 삭제**: 아이폰에서만, PC에서만, 또는 양쪽에서 삭제합니다.

## 필요한 것

- Windows 10 또는 11 (64비트)
- USB 케이블로 연결한 아이폰: 잠금을 해제하고 "이 컴퓨터를 신뢰"를 누릅니다.
- 아이폰에서 `설정 → 사진 → Mac 또는 PC로 전송` 을 **원본 유지** 로 두는 것을 권장합니다.
- iCloud 사진은 끄고 사용했습니다. 켠 상태는 확인하지 않았습니다.

## 설치

[설치 프로그램 만들기](#빌드)로 `dist\PhotoBackupSetup.exe` 를 만들어 실행합니다.
관리자 권한 없이 현재 사용자에게 설치합니다. 코드 서명이 없어 "Windows의 PC 보호" 경고가 뜰 수 있습니다.

## 사용 방법

1. 처음 실행하면 `폴더 변경` 으로 백업할 폴더(라이브러리)를 고릅니다. 빈 폴더나 전에 쓰던 라이브러리를 선택합니다. 고르지 않으면 `사진\iPhone_백업` 을 씁니다.
2. 연도를 고르고 월 버튼을 누릅니다. 새 사진이 `라이브러리\_가져오기` 로 **복사** 됩니다. 아이폰의 사진은 그대로 있습니다.
3. 사진을 눌러 선택합니다. 오른쪽 클릭하면 원본이 열립니다.
4. `선택한 사진 백업` 을 누르면 `라이브러리\장소이름` 폴더로 옮깁니다. `백업 후 아이폰에서 삭제` 를 고르면 이어서 삭제 확인창이 뜹니다.

장소 이름은 왼쪽 목록을 더블클릭해 바꿉니다. 다른 폴더로 옮기려면 사진을 고른 뒤 폴더 이름을 입력하거나 `⏶` 에서 고르고 `이 폴더로 옮기기` 를 누릅니다.

### 삭제

| 버튼 | 아이폰 | PC |
|---|---|---|
| 아이폰에서 삭제 | 삭제 | 그대로 |
| PC에서 삭제 | 그대로 | 휴지통 |
| 아이폰 + PC 삭제 | 삭제 | 휴지통 |

- **아이폰에서 지운 사진은 되돌릴 수 없습니다.** 처음에는 없어져도 되는 사진으로 시험하세요.
- 아이폰에서는 PC 에 사본이 있는 것이 확인된 사진만 지웁니다.
- 편집한 사진은 원본(`IMG_1234`)과 편집본(`IMG_E1234`)이 함께 선택되고 함께 삭제됩니다.

## 알아둘 점

- PC 에서 아이폰으로 사진을 보내는 기능은 없습니다. USB 로 쓰기를 시도하면 아이폰이 거절합니다.
- 일부 파일은 아이폰이 내용을 보내지 않아 가져오기에 실패할 수 있습니다. 실패한 파일은 목록으로 알려 줍니다.
- `폰에만` 사진은 썸네일 없이 파일 이름과 크기만 보입니다.
- 지명을 알아내기 위해 **사진의 좌표를 [OpenStreetMap Nominatim](https://nominatim.org/) 서버로 보냅니다.** 지명 데이터 © OpenStreetMap contributors.
- 오류는 라이브러리의 `log.txt` 에 기록합니다. 사진 기록은 `library.db`(SQLite)에 있습니다.

## 빌드

[Rust](https://rustup.rs/), Visual Studio Build Tools(C++), 설치 프로그램까지 만들려면 [Inno Setup 6](https://jrsoftware.org/isinfo.php)(사용자 범위 설치)이 필요합니다.

```bat
cd rust
cargo test
cargo build --release      :: rust\target\release\photobackup.exe
build-installer.bat        :: dist\PhotoBackupSetup.exe
```

| 파일 | 역할 |
|---|---|
| `rust/src/main.rs` | 화면과 작업 스레드 (egui) |
| `rust/src/phone.rs` | 아이폰 접근 (Windows Portable Devices) |
| `rust/src/library.rs` | 라이브러리 DB, 장소, 파일 이동 |
| `rust/src/media.rs` | 촬영일, 위치, 썸네일 |

## Python 판

처음 만든 버전(PySide6)은 [python/](python/) 폴더에 있습니다. 기능은 Rust 판이 더 많습니다. 두 프로그램을 동시에 실행하지 마세요.

```bat
python -m venv .venv
.venv\Scripts\pip install PySide6 Pillow pillow-heif imageio-ffmpeg pywin32 pyinstaller
.venv\Scripts\python python\photo.py
python\build.bat
```

## 라이선스

[MIT](LICENSE)
