; Inno Setup script for the Windows installer. Built by the release workflow:
;   iscc /DAppVersion=0.0.1 /DBundleDir=... /DOutDir=... assets\installer.iss
#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef BundleDir
  #define BundleDir "..\target\windows-bundle"
#endif
#ifndef OutDir
  #define OutDir "..\dist"
#endif
#ifndef OutName
  #define OutName "V9-Code-setup"
#endif

[Setup]
AppId={{6E0C5B7A-3D2F-4A59-9B1E-0A9C0DE00001}
AppName=V9 Code
AppVersion={#AppVersion}
AppPublisher=V9 Code
DefaultDirName={autopf}\V9 Code
DefaultGroupName=V9 Code
DisableProgramGroupPage=yes
; per-user by default (no admin prompt); the user can choose all users in the dialog
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=v9.ico
UninstallDisplayIcon={app}\v9.ico
OutputDir={#OutDir}
OutputBaseFilename={#OutName}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#BundleDir}\v9-client.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\*.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\browser\*"; DestDir: "{app}\browser"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#BundleDir}\playwright\*"; DestDir: "{app}\playwright"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "v9.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\V9 Code"; Filename: "{app}\v9-client.exe"; IconFilename: "{app}\v9.ico"
Name: "{autodesktop}\V9 Code"; Filename: "{app}\v9-client.exe"; IconFilename: "{app}\v9.ico"; Tasks: desktopicon

[Run]
; offer to start it from the installer: launched directly, not through a shell or command line
Filename: "{app}\v9-client.exe"; Description: "{cm:LaunchProgram,V9 Code}"; Flags: nowait postinstall skipifsilent
