@echo off
cd /d "%~dp0"
.venv\Scripts\pyinstaller.exe --noconfirm --log-level ERROR --onefile --windowed --name PhotoBackup --icon "%~dp0icon.ico" --add-data "%~dp0icon.ico;." --collect-all imageio_ffmpeg --collect-all pillow_heif --distpath dist --workpath build --specpath build photo.py
