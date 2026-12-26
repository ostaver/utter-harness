# Packages a compiled Utter Harness Windows binary into a portable `.zip` and SHA-256 checksums.
#
# Usage:
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\package-windows.ps1 `
#     -Exe target\release\utter-harness.exe -Out dist
param(
    [string]$Exe = "target\release\utter-harness.exe",
    [string]$Out = "dist",
    [string]$Version = ""
)

$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if (-not [System.IO.Path]::IsPathRooted($Exe)) {
    $Exe = Join-Path $RepoRoot $Exe
}
if (-not (Test-Path -LiteralPath $Exe)) {
    throw "Binary not found: $Exe"
}

if ([string]::IsNullOrWhiteSpace($Version)) {
    $cargoToml = Get-Content -LiteralPath (Join-Path $RepoRoot "Cargo.toml") -Raw
    if ($cargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw "Could not determine package version from Cargo.toml."
    }
}

$BaseName = "Utter-Harness-$Version-windows-x86_64"
$StageRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("utter-win-pkg-" + [guid]::NewGuid().ToString("N"))
$StageDir = Join-Path $StageRoot $BaseName

try {
    New-Item -ItemType Directory -Path $StageDir -Force | Out-Null
    New-Item -ItemType Directory -Path $Out -Force | Out-Null

    Copy-Item -LiteralPath $Exe -Destination (Join-Path $StageDir "Utter Harness.exe")
    Copy-Item -LiteralPath (Join-Path $RepoRoot "assets\chat-start-suggestions.json") -Destination $StageDir
    Copy-Item -LiteralPath (Join-Path $RepoRoot "LICENSE") -Destination (Join-Path $StageDir "LICENSE")
    Copy-Item -LiteralPath (Join-Path $RepoRoot "assets\system\fonts\OFL-Inter.txt") -Destination (Join-Path $StageDir "OFL-Inter.txt")
    Copy-Item -LiteralPath (Join-Path $RepoRoot "assets\system\fonts\OFL-JetBrainsMono.txt") -Destination (Join-Path $StageDir "OFL-JetBrainsMono.txt")

    $readme = @"
Utter Harness — Windows Portable Package
========================================

1. Extract this folder anywhere you like (e.g. Desktop or Programs).
2. Double-click "Utter Harness.exe" to launch.
   (All fonts and icons are embedded inside the single executable.)
3. Because this build is not Authenticode-signed yet, Windows SmartScreen
   may show "Windows protected your PC". Click "More info" -> "Run anyway".

On first launch, click "Sign in with ChatGPT" to use your ChatGPT Plus/Pro
plan directly, or switch to "API Key" for OpenAI, Mistral, OpenRouter,
Ollama, or any OpenAI-compatible endpoint.
"@
    [System.IO.File]::WriteAllText((Join-Path $StageDir "How to Open.txt"), $readme, [System.Text.UTF8Encoding]::new($false))

    $ZipPath = Join-Path $Out "$BaseName.zip"
    if (Test-Path -LiteralPath $ZipPath) {
        Remove-Item -LiteralPath $ZipPath -Force
    }
    Compress-Archive -Path $StageDir -DestinationPath $ZipPath -CompressionLevel Optimal

    $hash = (Get-FileHash -LiteralPath $ZipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    $sumLine = "$hash  $BaseName.zip`n"
    $SumPath = Join-Path $Out "$BaseName-SHA256SUMS.txt"
    [System.IO.File]::WriteAllText($SumPath, $sumLine, [System.Text.UTF8Encoding]::new($false))

    Write-Output "Packaged:"
    Get-Item -LiteralPath $ZipPath, $SumPath | Select-Object Name, Length | Format-Table -AutoSize
}
finally {
    if (Test-Path -LiteralPath $StageRoot) {
        Remove-Item -LiteralPath $StageRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}
