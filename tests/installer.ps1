# Windows PowerShell 5.1, STA. Test in memory, without installing or changing the registry.
$ErrorActionPreference = 'Stop'
$framework = "$env:WINDIR\Microsoft.NET\Framework64\v4.0.30319"
$options = New-Object System.CodeDom.Compiler.CompilerParameters
$options.GenerateInMemory = $true
$options.CompilerOptions = '/codepage:65001 /resource:installer\Window.xaml,Window.xaml /resource:ui\brand.png,brand.png'
foreach ($ref in 'System','System.Core','System.Xml','System.Xaml','System.Windows.Forms','Microsoft.CSharp','WPF\PresentationCore','WPF\PresentationFramework','WPF\WindowsBase') {
    $null = $options.ReferencedAssemblies.Add("$framework\$ref.dll")
}
$provider = New-Object Microsoft.CSharp.CSharpCodeProvider
$files = [string[]]('installer\Window.cs','installer\Data.cs','installer\Deployment.cs','tests\InstallerChecks.cs')
$result = $provider.CompileAssemblyFromFile($options,$files)
if ($result.Errors.HasErrors) { throw ($result.Errors | Out-String) }
$root = Join-Path ([IO.Path]::GetTempPath()) ("aegis-test-" + [Guid]::NewGuid().ToString("N"))
$null = New-Item -ItemType Directory -Path "$root\.codex\account_profiles", "$root\outside"
$link = "$root\.codex\account_profiles\linked"
try {
    $null = New-Item -ItemType Junction -Path $link -Target "$root\outside"
    $result.CompiledAssembly.GetType('InstallerChecks').GetMethod('Run').Invoke($null,@([string]$root))
    Write-Output 'Installer UI, path validation, cleanup scope and junction tests passed'
} finally {
    if ([IO.Directory]::Exists($link)) { [IO.Directory]::Delete($link) }
    if ((Split-Path $root -Leaf) -match '^aegis-test-[0-9a-f]{32}$') { Remove-Item -LiteralPath $root -Recurse -Force }
}
