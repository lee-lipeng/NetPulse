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

$silent = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART')
foreach ($language in @('english', 'chinesesimplified')) {
    $options = $silent + @('/SP-', '/NOICONS', "/LANG=$language", ('/DIR="{0}"' -f $installDir))
    Invoke-InstallerTestProcess -Executable $Setup -Options $options
    foreach ($source in $Files) {
        $installed = Join-Path $installDir $source.Name
        $expected = (Get-FileHash -Algorithm SHA256 -LiteralPath $source.FullName).Hash
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath $installed).Hash -ne $expected) {
            throw "已安装文件不匹配 $installed"
        }
    }
    Write-Host "安装验证通过 $language"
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
