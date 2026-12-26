# Windows PowerShell 5.1, STA. Test in memory, without installing or changing the registry.
$ErrorActionPreference = 'Stop'
. "$PSScriptRoot\..\installer\payload.ps1"
$framework = "$env:WINDIR\Microsoft.NET\Framework64\v4.0.30319"
$options = New-Object System.CodeDom.Compiler.CompilerParameters
$options.GenerateInMemory = $true
$options.CompilerOptions = '/codepage:65001 /define:INSTALLER_CHECKS /resource:installer\Window.xaml,Window.xaml /resource:ui\brand.png,brand.png'
foreach ($ref in 'System','System.Core','System.Xml','System.Xaml','System.Windows.Forms','System.Runtime.Serialization','Microsoft.CSharp','WPF\PresentationCore','WPF\PresentationFramework','WPF\WindowsBase') {
    $null = $options.ReferencedAssemblies.Add("$framework\$ref.dll")
}
$provider = New-Object Microsoft.CSharp.CSharpCodeProvider
$files = [string[]]('installer\Window.cs','installer\Data.cs','installer\Deployment.cs','tests\InstallerChecks.cs')
$temp = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd('\')
$root = Join-Path $temp ("aegis-test-" + [Guid]::NewGuid().ToString("N"))
$null = New-Item -ItemType Directory -Path "$root\.codex\account_profiles", "$root\outside"
$link = "$root\.codex\account_profiles\linked"
$storageLink = "$root\linked-storage"
try {
    # Non-executable fixtures exercise the same resource writer as GitHub Actions.
    $sample = [byte[]]::new(393216)
    [Random]::new(42).NextBytes($sample)
    [Array]::Clear($sample, 131072, 262144)
    [IO.File]::WriteAllBytes("$root\app.bin", $sample)
    [IO.File]::WriteAllText("$root\remove.bin", 'uninstaller fixture')
    $payloads = @{ 'CodexAegis.exe' = "$root\app.bin"; 'Uninstall.exe' = "$root\remove.bin" }
    $resources = foreach ($name in $payloads.Keys) {
        New-AegisPayload -Source $payloads[$name] -Stage $root -Name $name
    }
    if ((Get-Item -LiteralPath "$root\CodexAegis.exe.gz").Length -ge $sample.Length) { throw 'Compression failed' }
    $resources += "/resource:$root\CodexAegis.exe.gz,mismatch"
    $resources += "/resource:$root\Uninstall.exe.gz.sha256,mismatch.sha256"
    $bytes = [IO.File]::ReadAllBytes("$root\CodexAegis.exe.gz")
    [IO.File]::WriteAllBytes("$root\partial.gz", $bytes[0..8191])
    $resources += "/resource:$root\partial.gz,partial"
    $resources += "/resource:$root\CodexAegis.exe.gz.sha256,partial.sha256"
    foreach ($resource in $resources) { $options.CompilerOptions += ' "' + $resource + '"' }
    $result = $provider.CompileAssemblyFromFile($options,$files)
    if ($result.Errors.HasErrors) { throw ($result.Errors | Out-String) }
    foreach ($name in $payloads.Keys) {
        Assert-AegisPayload -Assembly $result.CompiledAssembly -Name $name -Source $payloads[$name]
    }
    try {
        Assert-AegisPayload -Assembly $result.CompiledAssembly -Name 'mismatch' -Source "$root\app.bin"
        throw 'Expected build verification to reject a mismatched resource'
    } catch {
        if ($_.Exception.Message -ne 'Installer resource verification failed: mismatch') { throw }
    }
    $null = New-Item -ItemType Junction -Path $link -Target "$root\outside"
    $null = New-Item -ItemType Junction -Path $storageLink -Target "$root\outside"
    $result.CompiledAssembly.GetType('InstallerChecks').GetMethod('Run').Invoke($null,@([string]$root))
    Write-Output 'Installer compression, integrity, UI, path validation, data access lock, migration state, cleanup scope and junction tests passed'
} finally {
    if ([IO.Directory]::Exists($link)) { [IO.Directory]::Delete($link) }
    if ([IO.Directory]::Exists($storageLink)) { [IO.Directory]::Delete($storageLink) }
    $resolved = (Resolve-Path -LiteralPath $root).ProviderPath
    if ([IO.Path]::GetDirectoryName($resolved) -eq $temp -and (Split-Path $resolved -Leaf) -match '^aegis-test-[0-9a-f]{32}$') {
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
}
