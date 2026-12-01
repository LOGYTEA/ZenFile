; Inno Setup script - produces ZenFile-Setup.exe
; Build:  ISCC ZenFile.iss
; Requires Inno Setup 6.x. Source tree: tools/build_dist.py

[Setup]
AppName=ZenFile
AppVersion=0.1.0
AppPublisher=ZenFile
DefaultDirName={localappdata}\Programs\ZenFile
DefaultGroupName=ZenFile
OutputBaseFilename=ZenFile-Setup
OutputDir=.
Compression=lzma2
SolidCompression=yes
PrivilegesRequired=lowest
ArchitecturesInstallIn64BitMode=x64compatible
UninstallDisplayIcon={app}\zenfile.ico
DisableProgramGroupPage=yes

[Files]
Source: "..\dist\ZenFile\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\ZenFile"; Filename: "{app}\ZenFile.exe"; WorkingDir: "{app}"; IconFilename: "{app}\zenfile.ico"

[Run]
Filename: "{app}\ZenFile.exe"; Description: "Launch ZenFile"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{app}"
