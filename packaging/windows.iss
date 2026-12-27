; Inno Setup script: makes the Windows installer. package.sh passes in Version.
[Setup]
AppId={{6E0B1C53-3E0F-4B7C-9B7E-5A0C6B2D8F41}
AppName=Stepmaker
AppVersion={#Version}
AppPublisher=Andrew Cromar
AppPublisherURL=https://github.com/AndrewCromar/stepmania-stepmaker
DefaultDirName={autopf}\Stepmaker
DisableProgramGroupPage=yes
; For the current user only, so no administrator password is needed.
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SourceDir=..
OutputDir=dist
OutputBaseFilename=stepmania-stepmaker-windows-setup
SetupIconFile=assets\icon.ico
UninstallDisplayIcon={app}\stepmania-stepmaker.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "dist\stepmania-stepmaker-windows\*"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Stepmaker"; Filename: "{app}\stepmania-stepmaker.exe"; AppUserModelID: "AndrewCromar.Stepmaker"
Name: "{autodesktop}\Stepmaker"; Filename: "{app}\stepmania-stepmaker.exe"; Tasks: desktopicon

[Run]
; Also runs after a silent install, which is how the app updates itself.
Filename: "{app}\stepmania-stepmaker.exe"; Description: "{cm:LaunchProgram,Stepmaker}"; Flags: nowait postinstall
