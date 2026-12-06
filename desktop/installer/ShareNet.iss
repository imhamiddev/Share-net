; ShareNet offline installer - Windows 7 SP1 to Windows 11, 32-bit and 64-bit.
; Everything (adb, Wintun, tun2socks, the phone APK) is inside this file: no internet needed.
; Build: ISCC.exe /DAppVersion=1.1.0 ShareNet.iss   (expects ..\build\{x64,x86,common})

#ifndef AppVersion
  #define AppVersion "1.1.0"
#endif

[Setup]
AppId={{B6A1F3F2-4D10-4B0C-9E55-5A1C2B7E9D10}
AppName=ShareNet
AppVersion={#AppVersion}
AppVerName=ShareNet {#AppVersion}
AppPublisher=imhamiddev
AppPublisherURL=https://github.com/imhamiddev/Share-net
DefaultDirName={autopf}\ShareNet
DefaultGroupName=ShareNet
DisableProgramGroupPage=yes
PrivilegesRequired=admin
MinVersion=6.1sp1
ArchitecturesAllowed=x86compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\dist
OutputBaseFilename=ShareNet-Windows-Setup
SetupIconFile=..\..\assets\icon.ico
UninstallDisplayIcon={app}\ShareNet.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; GroupDescription: "Shortcuts:"

[Files]
; --- 64-bit Windows ---
Source: "..\build\x64\ShareNet.exe";   DestDir: "{app}"; Flags: ignoreversion; Check: Is64BitInstallMode
Source: "..\build\x64\tun2socks.exe";  DestDir: "{app}"; Flags: ignoreversion; Check: Is64BitInstallMode
Source: "..\build\x64\wintun.dll";     DestDir: "{app}"; Flags: ignoreversion; Check: Is64BitInstallMode
; --- 32-bit Windows ---
Source: "..\build\x86\ShareNet.exe";   DestDir: "{app}"; Flags: ignoreversion; Check: not Is64BitInstallMode
Source: "..\build\x86\tun2socks.exe";  DestDir: "{app}"; Flags: ignoreversion; Check: not Is64BitInstallMode
Source: "..\build\x86\wintun.dll";     DestDir: "{app}"; Flags: ignoreversion; Check: not Is64BitInstallMode
; --- common ---
Source: "..\build\common\adb.exe";            DestDir: "{app}"; Flags: ignoreversion
Source: "..\build\common\AdbWinApi.dll";      DestDir: "{app}"; Flags: ignoreversion
Source: "..\build\common\AdbWinUsbApi.dll";   DestDir: "{app}"; Flags: ignoreversion
Source: "..\build\common\sharenet.apk";       DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\ShareNet";          Filename: "{app}\ShareNet.exe"
Name: "{group}\Uninstall ShareNet"; Filename: "{uninstallexe}"
Name: "{autodesktop}\ShareNet";    Filename: "{app}\ShareNet.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\ShareNet.exe"; Description: "Launch ShareNet"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM tun2socks.exe"; Flags: runhidden; RunOnceId: "KillTun"
Filename: "{app}\adb.exe";      Parameters: "kill-server";          Flags: runhidden; RunOnceId: "KillAdb"
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM adb.exe";       Flags: runhidden; RunOnceId: "KillAdb2"
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM ShareNet.exe";  Flags: runhidden; RunOnceId: "KillApp"
