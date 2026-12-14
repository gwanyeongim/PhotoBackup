@echo off
chcp 65001 >nul
cd /d "%~dp0"
cargo build --release || goto :fail
"%LOCALAPPDATA%\Programs\Inno Setup 6\ISCC.exe" /Q installer.iss || goto :fail
echo 완료: ..\dist\PhotoBackupSetup.exe
exit /b 0
:fail
echo 실패했습니다. 위의 오류를 확인하세요.
exit /b 1
