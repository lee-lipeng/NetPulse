#requires -Version 7.0
# 在项目根目录执行。版本和产物路径从当前 Cargo 包解析，CI 与本地共享同一套打包检查。
[CmdletBinding()]
param(
    [string]$Tag,
    [string]$OutputDirectory = (Join-Path $PSScriptRoot '..\dist'),
    [switch]$PortableOnly,
    [switch]$TestInstaller
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw '无法读取 Cargo 元数据' }
$package = $metadata.packages | Where-Object { $_.id -eq $metadata.workspace_default_members[0] }
$version = $package.version
if (-not $Tag) { $Tag = "v$version" }
if ($Tag -cne "v$version" -or $version -notmatch '^\d+\.\d+\.\d+$') {
    throw "发布标签 $Tag 与 Cargo 正式版本 $version 不一致"
}
if ($PortableOnly -and $TestInstaller) { throw '仅构建便携版时无法测试安装程序' }

$root = $metadata.workspace_root
$runtime = Join-Path $metadata.target_directory 'release'
$exe = Get-Item -LiteralPath (Join-Path $runtime "$($package.name).exe")
if ($exe.VersionInfo.ProductVersion -cne $version) {
    throw "程序版本 $($exe.VersionInfo.ProductVersion) 不符合发布版本 $version"
}
$files = @(
    $exe
    Get-Item -LiteralPath (Join-Path $runtime 'WinDivert.dll')
    Get-Item -LiteralPath (Join-Path $runtime 'WinDivert64.sys')
    Get-Item -LiteralPath (Join-Path $runtime 'WinDivert-LICENSE.txt')
    Get-Item -LiteralPath (Join-Path $root 'LICENSE')
)
if ($files.Where({ $_.Length -eq 0 }).Count) { throw '运行时文件为空' }

$output = [System.IO.Directory]::CreateDirectory($OutputDirectory).FullName
$base = "NetPulse-$Tag-win64"
$portable = Join-Path $output "$base-portable.zip"
$setup = Join-Path $output "$base-setup.exe"
$portableFiles = $files + @(Get-Item -LiteralPath (Join-Path $root $package.readme))
Compress-Archive -LiteralPath $portableFiles.FullName -DestinationPath $portable -Force
$archive = [System.IO.Compression.ZipFile]::OpenRead($portable)
try {
    if ($archive.Entries.Count -ne $portableFiles.Count) { throw '便携包中的文件数不匹配' }
    foreach ($source in $portableFiles) {
        $entry = $archive.GetEntry($source.Name)
        if (-not $entry) { throw "便携包缺少 $($source.Name)" }
        $stream = $entry.Open()
        try {
            $actual = (Get-FileHash -Algorithm SHA256 -InputStream $stream).Hash
            if ($actual -ne (Get-FileHash -Algorithm SHA256 -LiteralPath $source.FullName).Hash) {
                throw "便携包文件不一致 $($source.Name)"
            }
        } finally {
            $stream.Dispose()
        }
    }
} finally {
    $archive.Dispose()
}
Write-Host "已核对便携包的 $($portableFiles.Count) 个文件"
if ($PortableOnly) {
    Get-FileHash -Algorithm SHA256 -LiteralPath $portable
    return
}

$compiler = Get-Command ISCC.exe -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source
if (-not $compiler) {
    $compiler = Get-ChildItem -Path "${env:ProgramFiles(x86)}\Inno Setup *\ISCC.exe", "$env:ProgramFiles\Inno Setup *\ISCC.exe" -File -ErrorAction SilentlyContinue |
        Sort-Object -Property FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
}
if (-not $compiler) { throw '未找到 Inno Setup 编译器 ISCC.exe' }
& (Join-Path $PSScriptRoot 'prepare-license.ps1') -RuntimeDirectory $runtime
$compilerLog = & $compiler "/DMyAppVersion=$version" "/DMyRuntimeDir=$runtime" "/DMyRepository=$($package.repository)" "/O$output" (Join-Path $PSScriptRoot 'netpulse.iss')
$compilerLog | Write-Host
if ($LASTEXITCODE -ne 0) { throw "ISCC 编译失败，退出码 $LASTEXITCODE" }
if ($compilerLog -match 'Will use the English message from Default\.isl') { throw '安装向导缺少翻译，已中止打包' }
if (-not (Test-Path -LiteralPath $setup -PathType Leaf)) { throw "缺少安装包 $setup" }
if ($TestInstaller) {
    & (Join-Path $PSScriptRoot 'test-installer.ps1') -Setup $setup -Files $files
}
$lines = foreach ($path in @($setup, $portable)) {
    $digest = (Get-FileHash -Algorithm SHA256 -LiteralPath $path).Hash.ToLowerInvariant()
    "$digest  $(Split-Path -Leaf $path)"
}
$lines | Set-Content -LiteralPath (Join-Path $output 'SHA256SUMS.txt') -Encoding ascii
$lines
