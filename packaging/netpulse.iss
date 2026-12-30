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
; 按用户 Windows 系统显示语言自动匹配安装向导语言，无需弹出语言选择框
LanguageDetectionMethod=uilanguage
ShowLanguageDialog=no

[Languages]
; 英文作为非中文系统的默认回退；简体中文优先使用 Inno Setup 6.5+ 官方语言包，旧版编译器自动回退到仓库内嵌文件
Name: "english"; MessagesFile: "compiler:Default.isl"
#if FileExists(AddBackslash(CompilerPath) + "Languages\ChineseSimplified.isl")
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
#else
Name: "chinesesimplified"; MessagesFile: "languages\ChineseSimplified.isl"
#endif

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
