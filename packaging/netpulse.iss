; NetPulse Windows x64 安装包构建脚本（Inno Setup 6）
#ifndef MyAppVersion
  #error Pass MyAppVersion from Cargo metadata via packaging/package.ps1
#endif

#ifndef MyRepository
  #error Pass MyRepository from Cargo metadata via packaging/package.ps1
#endif

#ifndef MyRuntimeDir
  #error Pass MyRuntimeDir from Cargo metadata via packaging/package.ps1
#endif

#define MyAppMutex "Global\NetPulseSingleInstanceMutex"
#define DriverName "WinDivert64.sys"
#define DriverHash GetSHA256OfFile(MyRuntimeDir + "\" + DriverName)

[Setup]
AppId={{8E2C6C2B-4F8B-4B9E-9F2A-7B4E3C92D1A5}
AppName=NetPulse
AppVersion={#MyAppVersion}
VersionInfoVersion={#MyAppVersion}
VersionInfoProductVersion={#MyAppVersion}
AppVerName=NetPulse {#MyAppVersion}
AppPublisher=lee-lipeng
AppPublisherURL={#MyRepository}
AppSupportURL={#MyRepository}/issues
AppUpdatesURL={#MyRepository}/releases
DefaultDirName={autopf}\NetPulse
DefaultGroupName=NetPulse
UninstallDisplayIcon={app}\netpulse.exe
SetupIconFile=..\assets\netpulse.ico
LicenseFile=..\LICENSE
OutputDir=..\dist
OutputBaseFilename=NetPulse-v{#MyAppVersion}-win64-setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
AppMutex={#MyAppMutex}
CloseApplications=yes
CloseApplicationsFilter=netpulse.exe
RestartApplications=no
; 每次按当前 Windows 显示语言匹配。旧安装记录不能覆盖本次检测，应用内更新仍可显式指定 /LANG。
LanguageDetectionMethod=uilanguage
UsePreviousLanguage=no
ShowLanguageDialog=no

[Languages]
; 未匹配的语言回退到英文。固定使用已校验的资源，避免编译机语言包不同造成文案变化。
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "chinesesimplified"; MessagesFile: "languages\ChineseSimplified.isl"; LicenseFile: "{#MyRuntimeDir}\License.zh-CN.txt"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
; 已加载的驱动即使退出程序也可能仍被占用。先处理它，失败时保留原主程序。
Source: "{#MyRuntimeDir}\{#DriverName}"; DestDir: "{app}"; Flags: ignoreversion; Check: DriverNeedsUpdate
Source: "{#MyRuntimeDir}\netpulse.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MyRuntimeDir}\WinDivert.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MyRuntimeDir}\WinDivert-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\NetPulse"; Filename: "{app}\netpulse.exe"
Name: "{group}\{cm:UninstallProgram,NetPulse}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\NetPulse"; Filename: "{app}\netpulse.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\netpulse.exe"; Description: "{cm:LaunchProgram,NetPulse}"; Flags: nowait postinstall skipifsilent shellexec

[Code]
function DriverNeedsUpdate: Boolean;
var
  Target: String;
begin
  Result := True;
  Target := ExpandConstant('{app}\{#DriverName}');
  if not FileExists(Target) then Exit;
  try
    Result := CompareText(GetSHA256OfFile(Target), '{#DriverHash}') <> 0;
    if not Result then Log('NetPulse: identical driver retained');
  except
    // 无法读取时仍交给安装器正常校验和报错，不默认信任已有文件。
    Log(GetExceptionMessage);
  end;
end;

const
  PollMs = 100;
  ExitTimeoutMs = 5000;

function InitializeSetup: Boolean;
var
  I, Attempt: Integer;
begin
  Result := True;
  // 应用内更新先启动安装器，再保存数据并退出。超时后沿用 AppMutex 的提示。
  for I := 1 to ParamCount do
    if CompareText(ParamStr(I), '/CLOSEAPPLICATIONS') = 0 then
    begin
      for Attempt := 1 to ExitTimeoutMs div PollMs do
      begin
        if not CheckForMutexes('{#MyAppMutex}') then Exit;
        Sleep(PollMs);
      end;
      Exit;
    end;
end;

// 仅在启用安装日志时记录向导实际加载的语言与许可页文案，便于排查覆盖安装问题。
procedure InitializeWizard;
begin
  Log('NetPulse wizard: ' + ActiveLanguage + ' | ' + SetupMessage(msgWizardLicense) +
      ' | ' + SetupMessage(msgButtonNext) + ' | ' + WizardForm.LicenseAcceptedRadio.Caption);
  if WizardForm.LicenseMemo.Lines.Count > 0 then
    Log('NetPulse license: ' + WizardForm.LicenseMemo.Lines[0]);
end;
