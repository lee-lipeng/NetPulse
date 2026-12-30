#requires -Version 7.0
# 中文译文仅供阅读。直接追加仓库的完整许可原文，避免另存一份可能与根目录不一致的版权声明。
[CmdletBinding()]
param([Parameter(Mandatory)][string]$RuntimeDirectory)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$translation = [System.IO.File]::ReadAllText((Join-Path $PSScriptRoot 'languages\License.zh-CN.txt'))
$original = [System.IO.File]::ReadAllText((Join-Path $PSScriptRoot '..\LICENSE'))
if ([string]::IsNullOrWhiteSpace($translation) -or [string]::IsNullOrWhiteSpace($original)) {
    throw '许可文件为空'
}
$output = Join-Path $RuntimeDirectory 'License.zh-CN.txt'
$content = $translation.TrimEnd() + [Environment]::NewLine * 2 + $original
[System.IO.File]::WriteAllText($output, $content, [System.Text.UTF8Encoding]::new($true))
