; ShareNet installer (Windows 10/11, 64-bit) - fully offline.
; adb, Wintun, the tunnel and the phone APK are all inside this file. Nothing is downloaded while
; installing. The app itself is a native Slint program: no WebView2 or other runtime is needed.
; Build: ISCC.exe /DAppVersion=1.0.0 ShareNet.iss   (expects ..\build\stage)

#ifndef AppVersion
  #define AppVersion "1.0.0"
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
UninstallDisplayIcon={app}\ShareNet-orange.ico
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ChangesAssociations=yes
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; GroupDescription: "Shortcuts:"

[Files]
Source: "..\build\stage\ShareNet.exe";          DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\assets\icon.ico";                DestDir: "{app}"; DestName: "ShareNet-orange.ico"; Flags: ignoreversion
Source: "..\build\stage\tun2proxy-bin.exe";     DestDir: "{app}"; Flags: ignoreversion
Source: "..\build\stage\sing-box.exe";           DestDir: "{app}"; Flags: ignoreversion
Source: "..\build\stage\wintun.dll";            DestDir: "{app}"; Flags: ignoreversion
Source: "..\build\stage\adb.exe";               DestDir: "{app}"; Flags: ignoreversion
Source: "..\build\stage\AdbWinApi.dll";         DestDir: "{app}"; Flags: ignoreversion
Source: "..\build\stage\AdbWinUsbApi.dll";      DestDir: "{app}"; Flags: ignoreversion
Source: "..\build\stage\sharenet.apk";          DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\ShareNet";           Filename: "{app}\ShareNet.exe"; IconFilename: "{app}\ShareNet-orange.ico"
Name: "{group}\Uninstall ShareNet"; Filename: "{uninstallexe}"
Name: "{autodesktop}\ShareNet";     Filename: "{app}\ShareNet.exe"; IconFilename: "{app}\ShareNet-orange.ico"; Tasks: desktopicon

[Run]
; refresh the Windows icon cache so an old icon is not shown
Filename: "{sys}\ie4uinit.exe"; Parameters: "-show"; Flags: runhidden skipifdoesntexist
Filename: "{app}\ShareNet.exe"; Description: "Launch ShareNet"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM tun2proxy-bin.exe"; Flags: runhidden; RunOnceId: "KillTun"
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM sing-box.exe"; Flags: runhidden; RunOnceId: "KillSingBox"
Filename: "{sys}\netsh.exe";    Parameters: "advfirewall firewall delete rule name=""ShareNet KillSwitch"""; Flags: runhidden; RunOnceId: "DelKillSwitch"
Filename: "{sys}\netsh.exe";    Parameters: "advfirewall firewall delete rule name=""ShareNet AppBlock"""; Flags: runhidden; RunOnceId: "DelAppBlock"
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM adb.exe";            Flags: runhidden; RunOnceId: "KillAdb"
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM ShareNet.exe";       Flags: runhidden; RunOnceId: "KillApp"

[Code]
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
