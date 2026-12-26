# Called by the release build and the in-memory installer tests. Keep the
# existing resource IDs: the wizard uses CodexAegis.exe to identify Setup.
function New-AegisPayload {
    param([string]$Source, [string]$Stage, [string]$Name)
    $level = [IO.Compression.CompressionLevel]::Optimal
    if ([Enum]::IsDefined([IO.Compression.CompressionLevel], 'SmallestSize')) {
        $level = [IO.Compression.CompressionLevel]::SmallestSize
    }
    $compressed = Join-Path (Convert-Path -LiteralPath $Stage) "$Name.gz"
    $inputFile = [IO.File]::OpenRead((Convert-Path -LiteralPath $Source))
    try {
        $hash = (Get-FileHash -InputStream $inputFile -Algorithm SHA256).Hash
        $inputFile.Position = 0
        $outputFile = [IO.File]::Create($compressed)
        try {
            $gzip = [IO.Compression.GZipStream]::new($outputFile, $level)
            try { $inputFile.CopyTo($gzip) } finally { $gzip.Dispose() }
        } finally { $outputFile.Dispose() }
    } finally { $inputFile.Dispose() }
    [IO.File]::WriteAllText("$compressed.sha256", $hash, [Text.Encoding]::ASCII)
    "/resource:$compressed,$Name"
    "/resource:$compressed.sha256,$Name.sha256"
}

# Verify the actual embedded bytes before signing, not just the staging files.
function Assert-AegisPayload {
    param([Reflection.Assembly]$Assembly, [string]$Name, [string]$Source)
    $expected = (Get-FileHash -LiteralPath $Source -Algorithm SHA256).Hash
    $reader = [IO.StreamReader]::new($Assembly.GetManifestResourceStream("$Name.sha256"))
    try { $stored = $reader.ReadToEnd() } finally { $reader.Dispose() }
    $gzip = [IO.Compression.GZipStream]::new($Assembly.GetManifestResourceStream($Name), [IO.Compression.CompressionMode]::Decompress)
    try { $actual = (Get-FileHash -InputStream $gzip -Algorithm SHA256).Hash } finally { $gzip.Dispose() }
    if (!$expected -or $stored -ne $expected -or $actual -ne $expected) {
        throw "Installer resource verification failed: $Name"
    }
}
