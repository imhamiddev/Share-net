; ShareNet installer (Windows 10/11, 64-bit) - fully offline.
; adb, Wintun, the tunnel, the phone APK, the Microsoft WebView2 runtime (standalone installer)
; and the Visual C++ runtime are all inside this file. Nothing is downloaded while installing.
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
Source: "..\build\stage\MicrosoftEdgeWebView2RuntimeInstallerX64.exe"; DestDir: "{tmp}"; Flags: deleteafterinstall; Check: not WebView2Installed
Source: "..\build\stage\vc_redist.x64.exe"; DestDir: "{tmp}"; Flags: deleteafterinstall; Check: not VCRedistInstalled

[Icons]
Name: "{group}\ShareNet";           Filename: "{app}\ShareNet.exe"
Name: "{group}\Uninstall ShareNet"; Filename: "{uninstallexe}"
Name: "{autodesktop}\ShareNet";     Filename: "{app}\ShareNet.exe"; Tasks: desktopicon

[Run]
Filename: "{tmp}\vc_redist.x64.exe"; Parameters: "/install /quiet /norestart"; StatusMsg: "Installing Visual C++ runtime..."; Flags: waituntilterminated; Check: not VCRedistInstalled
Filename: "{tmp}\MicrosoftEdgeWebView2RuntimeInstallerX64.exe"; Parameters: "/silent /install"; StatusMsg: "Installing Microsoft WebView2 runtime (offline, takes a minute)..."; Flags: waituntilterminated; Check: not WebView2Installed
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

function VCRedistInstalled: Boolean;
var
  v: Cardinal;
begin
  Result := RegQueryDWordValue(HKLM, 'SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\X64', 'Installed', v) and (v = 1);
end;

{ Remove an older ShareNet that was installed by the previous (NSIS) installer. }
procedure RemoveOldNsisInstall;
var
  s, dir: String;
  code: Integer;
begin
  if RegQueryStringValue(HKLM, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\ShareNet', 'UninstallString', s) or
     RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\ShareNet', 'UninstallString', s) then
  begin
    s := RemoveQuotes(s);
    dir := ExtractFileDir(s);
    if FileExists(s) then
      Exec(s, '/S _?=' + dir, '', SW_HIDE, ewWaitUntilTerminated, code);
  end;
end;

function InitializeSetup: Boolean;
begin
  RemoveOldNsisInstall;
  Result := True;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if (CurPageID = wpFinished) and (not WebView2Installed) then
    MsgBox('Microsoft WebView2 could not be installed. ShareNet needs it to open. ' +
           'Run this installer again as administrator.', mbError, MB_OK);
end;
