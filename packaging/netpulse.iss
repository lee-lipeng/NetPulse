; NetPulse Windows x64 安装包构建脚本（Inno Setup 6）
#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif

[Setup]
AppId={{8E2C6C2B-4F8B-4B9E-9F2A-7B4E3C92D1A5}
AppName=NetPulse
AppVersion={#MyAppVersion}
AppVerName=NetPulse {#MyAppVersion}
AppPublisher=lee-lipeng
AppPublisherURL=https://github.com/lee-lipeng/NetPulse
AppSupportURL=https://github.com/lee-lipeng/NetPulse/issues
AppUpdatesURL=https://github.com/lee-lipeng/NetPulse/releases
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
CloseApplications=force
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
Source: "..\target\release\netpulse.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\vendor\windivert\WinDivert-2.2.2-A\x64\WinDivert.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\vendor\windivert\WinDivert-2.2.2-A\x64\WinDivert64.sys"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\vendor\windivert\WinDivert-2.2.2-A\LICENSE"; DestDir: "{app}"; DestName: "WinDivert-LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{group}\NetPulse"; Filename: "{app}\netpulse.exe"
Name: "{group}\{cm:UninstallProgram,NetPulse}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\NetPulse"; Filename: "{app}\netpulse.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\netpulse.exe"; Description: "{cm:LaunchProgram,NetPulse}"; Flags: nowait postinstall skipifsilent shellexec
