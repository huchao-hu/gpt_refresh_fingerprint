param([Parameter(Mandatory)][string]$Version)
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\payload.ps1"
if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw 'Invalid version' }
$framework = "$env:WINDIR\Microsoft.NET\Framework64\v4.0.30319"
$compiler = "$framework\csc.exe"
$stage = "target\installer"
New-Item -ItemType Directory -Force $stage, dist | Out-Null
$app = 'target\x86_64-pc-windows-msvc\release\gpt-refresh-fingerprint.exe'
if ((Get-Item $app).VersionInfo.ProductVersion -ne $Version) { throw 'Installed app version mismatch' }
@"
using System.Reflection;
[assembly: AssemblyProduct("Codex Aegis")]
[assembly: AssemblyInformationalVersion("$Version")]
[assembly: AssemblyFileVersion("$Version.0")]
"@ | Set-Content "$stage\Version.cs" -Encoding ascii
# .NET Framework csc 要求 /target 和 /out 在首个源文件之前，两个入口都最后传入源码。
$options = @('/nologo','/codepage:65001','/target:winexe','/platform:x64','/optimize+',
    "/lib:$framework\WPF",'/reference:PresentationFramework.dll,PresentationCore.dll,WindowsBase.dll,System.Xml.dll,System.Xaml.dll,System.Windows.Forms.dll,Microsoft.CSharp.dll,System.Runtime.Serialization.dll',
    '/win32icon:src-tauri\icons\icon.ico','/resource:ui\brand.png,brand.png',
    '/resource:installer\Window.xaml,Window.xaml')
$sources = @('installer\Window.cs','installer\Deployment.cs','installer\Data.cs',"$stage\Version.cs")
& $compiler @options "/out:$stage\Uninstall.exe" @sources
if ($LASTEXITCODE) { throw 'Uninstaller compilation failed' }
$setup = "dist\CodexAegis-Setup-v$Version.exe"
$payloads = [ordered]@{ 'CodexAegis.exe' = $app; 'Uninstall.exe' = "$stage\Uninstall.exe" }
$resources = foreach ($name in $payloads.Keys) {
    New-AegisPayload -Source $payloads[$name] -Stage $stage -Name $name
}
& $compiler @options "/out:$setup" @resources @sources
if ($LASTEXITCODE -or (Get-Item $setup).VersionInfo.ProductVersion -ne $Version) { throw 'Setup verification failed' }
$assembly = [Reflection.Assembly]::LoadFile((Resolve-Path $setup).Path)
foreach ($name in 'Window.xaml','brand.png') {
    if ($name -notin $assembly.GetManifestResourceNames()) { throw "Missing resource $name" }
}
foreach ($name in $payloads.Keys) {
    Assert-AegisPayload -Assembly $assembly -Name $name -Source $payloads[$name]
}
$size = (Get-Item -LiteralPath $setup).Length
Write-Host "Verified Setup size: $size bytes"
if ($env:GITHUB_STEP_SUMMARY) {
    "Codex Aegis Setup v$Version · $([math]::Round($size / 1MB, 2)) MiB ($size bytes)" |
        Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Encoding utf8
}
