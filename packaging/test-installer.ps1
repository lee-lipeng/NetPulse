#requires -Version 7.0
# 仅在临时托管 Windows 运行器中验证安装、同版本覆盖和卸载。静默安装不会启动 NetPulse。
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Setup,
    [Parameter(Mandatory)][System.IO.FileInfo[]]$Files
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or -not $IsWindows) {
    throw '安装测试限 GitHub 托管的 Windows 运行器'
}
$installDir = Join-Path $env:RUNNER_TEMP ("netpulse-test-" + [Guid]::NewGuid().ToString('N'))
if (Test-Path -LiteralPath $installDir) { throw "测试路径已存在 $installDir" }

function Invoke-InstallerTestProcess {
    param([string]$Executable, [string[]]$Options)
    $process = Start-Process -FilePath $Executable -ArgumentList $Options -Wait -PassThru -WindowStyle Hidden
    if ($process.ExitCode -ne 0) { throw "$Executable 退出码 $($process.ExitCode)" }
}

function Assert-WizardLanguage {
    param([string]$LogPath, [string]$Expected)
    $log = [System.IO.File]::ReadAllText($LogPath)
    $wizard = $log -split '\r?\n' | Where-Object { $_ -match 'NetPulse (wizard|license): ' }
    $wizard | Write-Host
    $text = if ($Expected -eq 'chinesesimplified') {
        @('许可协议', '下一步', '我同意此协议', 'NetPulse license: MIT 许可证')
    } else {
        @('License Agreement', 'Next', 'I accept the agreement', 'NetPulse license: MIT License')
    }
    $captions = ($wizard -join [Environment]::NewLine).Replace('&', '')
    foreach ($part in @("NetPulse wizard: $Expected |") + $text) {
        if (-not $captions.Contains($part)) { throw "向导应显示 $Expected，未找到 $part" }
    }
}

# 先自动检测首次安装，再显式切换两种语言，最后在上次语言与系统相反时无参数覆盖。
$uiCulture = Get-UICulture
$systemLanguage = if ($uiCulture.Name -eq 'zh-Hans' -or $uiCulture.Parent.Name -eq 'zh-Hans') {
    'chinesesimplified'
} else {
    'english'
}
$opposite = if ($systemLanguage -eq 'english') { 'chinesesimplified' } else { 'english' }
Write-Host "Windows UI $($uiCulture.Name)，默认语言 $systemLanguage"
$silent = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART')
$round = 0
foreach ($language in @('auto', $systemLanguage, $opposite, 'auto')) {
    $round++
    $logPath = "$installDir-$round.log"
    $options = $silent + @('/SP-', '/NOICONS', ('/DIR="{0}"' -f $installDir), ('/LOG="{0}"' -f $logPath))
    $expectedLanguage = $systemLanguage
    if ($language -ne 'auto') {
        $options += "/LANG=$language"
        $expectedLanguage = $language
    }
    Invoke-InstallerTestProcess -Executable $Setup -Options $options
    Assert-WizardLanguage -LogPath $logPath -Expected $expectedLanguage
    $record = @(Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*' |
        Where-Object { $_.PSObject.Properties['InstallLocation'] -and ([string]$_.InstallLocation).TrimEnd('\') -eq $installDir })
    if ($record.Count -ne 1 -or $record[0].'Inno Setup: Language' -cne $expectedLanguage) {
        throw "安装记录语言不匹配，期望 $expectedLanguage"
    }
    foreach ($source in $Files) {
        $installed = Join-Path $installDir $source.Name
        $expected = (Get-FileHash -Algorithm SHA256 -LiteralPath $source.FullName).Hash
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath $installed).Hash -ne $expected) {
            throw "已安装文件不匹配 $installed"
        }
    }
    Write-Host "安装验证通过 $round $language -> $expectedLanguage"
}

$uninstaller = @(Get-ChildItem -LiteralPath $installDir -File -Filter 'unins*.exe')
if ($uninstaller.Count -ne 1) { throw '卸载程序数量不符合预期' }
Invoke-InstallerTestProcess -Executable $uninstaller[0].FullName -Options $silent
foreach ($source in $Files) {
    if (Test-Path -LiteralPath (Join-Path $installDir $source.Name)) {
        throw "卸载后文件仍存在 $($source.Name)"
    }
}
Write-Host '卸载验证通过'
