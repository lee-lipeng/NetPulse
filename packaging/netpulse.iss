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
AppMutex=Global\NetPulseSingleInstanceMutex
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
Source: "{#MyRuntimeDir}\netpulse.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MyRuntimeDir}\WinDivert.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MyRuntimeDir}\WinDivert64.sys"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MyRuntimeDir}\WinDivert-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\NetPulse"; Filename: "{app}\netpulse.exe"
Name: "{group}\{cm:UninstallProgram,NetPulse}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\NetPulse"; Filename: "{app}\netpulse.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\netpulse.exe"; Description: "{cm:LaunchProgram,NetPulse}"; Flags: nowait postinstall skipifsilent shellexec

[Code]
// 仅在启用安装日志时记录向导实际加载的语言与许可页文案，便于排查覆盖安装问题。
procedure InitializeWizard;
begin
  Log('NetPulse wizard: ' + ActiveLanguage + ' | ' + SetupMessage(msgWizardLicense) +
      ' | ' + SetupMessage(msgButtonNext) + ' | ' + WizardForm.LicenseAcceptedRadio.Caption);
  if WizardForm.LicenseMemo.Lines.Count > 0 then
    Log('NetPulse license: ' + WizardForm.LicenseMemo.Lines[0]);
end;
