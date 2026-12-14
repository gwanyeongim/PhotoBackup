@echo off
cd /d "%~dp0.."
echo Building dist\PhotoBackup.exe - takes about 30-60 seconds. Close PhotoBackup first. Do not click this window.
.venv\Scripts\pyinstaller.exe --noconfirm --log-level ERROR --onefile --windowed --name PhotoBackup --icon "%CD%\icon.ico" --add-data "%CD%\icon.ico;." --collect-all imageio_ffmpeg --collect-all pillow_heif --distpath dist --workpath build --specpath build python\photo.py
if errorlevel 1 (echo BUILD FAILED - is PhotoBackup.exe still running? & exit /b 1)
echo Done: dist\PhotoBackup.exe
