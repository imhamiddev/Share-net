; ShareNet installer (Windows 10/11, 64-bit).
; adb, Wintun, the tunnel and the phone APK are inside this file, so no download is needed.
; The only exception: if the Microsoft WebView2 runtime is missing (rare on Win10/11),
; its small bootstrapper is started and needs internet once.
; Build: ISCC.exe /DAppVersion=1.1.0 ShareNet.iss   (expects ..\build\stage)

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
MinVersion=10.0
ArchitecturesAllowed=x64compatible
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
Source: "..\build\stage\ShareNet.exe";          DestDir: "{app}"; Flags: ignoreversion
Source: "..\build\stage\tun2proxy-bin.exe";     DestDir: "{app}"; Flags: ignoreversion
Source: "..\build\stage\wintun.dll";            DestDir: "{app}"; Flags: ignoreversion
Source: "..\build\stage\adb.exe";               DestDir: "{app}"; Flags: ignoreversion
Source: "..\build\stage\AdbWinApi.dll";         DestDir: "{app}"; Flags: ignoreversion
Source: "..\build\stage\AdbWinUsbApi.dll";      DestDir: "{app}"; Flags: ignoreversion
Source: "..\build\stage\sharenet.apk";          DestDir: "{app}"; Flags: ignoreversion
Source: "..\build\stage\MicrosoftEdgeWebview2Setup.exe"; DestDir: "{tmp}"; Flags: deleteafterinstall

[Icons]
Name: "{group}\ShareNet";           Filename: "{app}\ShareNet.exe"
Name: "{group}\Uninstall ShareNet"; Filename: "{uninstallexe}"
Name: "{autodesktop}\ShareNet";     Filename: "{app}\ShareNet.exe"; Tasks: desktopicon

[Run]
Filename: "{tmp}\MicrosoftEdgeWebview2Setup.exe"; Parameters: "/silent /install"; StatusMsg: "Installing Microsoft WebView2 (internet needed once)..."; Flags: waituntilterminated; Check: not WebView2Installed
Filename: "{app}\ShareNet.exe"; Description: "Launch ShareNet"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM tun2proxy-bin.exe"; Flags: runhidden; RunOnceId: "KillTun"
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM adb.exe";            Flags: runhidden; RunOnceId: "KillAdb"
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM ShareNet.exe";       Flags: runhidden; RunOnceId: "KillApp"

[Code]
const
  WV2Key = 'Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';

function WebView2Installed: Boolean;
var
  v: String;
begin
  Result :=
    (RegQueryStringValue(HKLM, 'SOFTWARE\WOW6432Node\' + WV2Key, 'pv', v) and (v <> '') and (v <> '0.0.0.0')) or
    (RegQueryStringValue(HKLM, 'SOFTWARE\' + WV2Key, 'pv', v) and (v <> '') and (v <> '0.0.0.0')) or
    (RegQueryStringValue(HKCU, WV2Key, 'pv', v) and (v <> '') and (v <> '0.0.0.0'));
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if (CurPageID = wpFinished) and (not WebView2Installed) then
    MsgBox('Microsoft WebView2 could not be installed (no internet?). ShareNet needs it to open. ' +
           'Connect to the internet once and run this installer again.', mbError, MB_OK);
end;
