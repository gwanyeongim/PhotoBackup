; 설치 프로그램: build-installer.bat 으로 만든다 (Inno Setup 6)
[Setup]
AppId={{7C1B7E52-4A57-4E0B-9C57-6E0B0D8B8E31}
AppName=Photo Backup
AppVersion=0.1.0
DefaultDirName={autopf}\Photo Backup
DisableProgramGroupPage=yes
; 관리자 권한 없이 현재 사용자에게만 설치
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=PhotoBackupSetup
SetupIconFile=..\icon.ico
UninstallDisplayIcon={app}\PhotoBackup.exe
WizardStyle=modern

[Languages]
Name: "korean"; MessagesFile: "compiler:Languages\Korean.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"

[Files]
Source: "target\release\photobackup.exe"; DestDir: "{app}"; DestName: "PhotoBackup.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Photo Backup"; Filename: "{app}\PhotoBackup.exe"
Name: "{autodesktop}\Photo Backup"; Filename: "{app}\PhotoBackup.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\PhotoBackup.exe"; Description: "{cm:LaunchProgram,Photo Backup}"; Flags: nowait postinstall skipifsilent
