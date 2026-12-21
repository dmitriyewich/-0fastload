param(
    [ValidateSet('Release', 'Debug')]
    [string] $Configuration = 'Release'
)

$ErrorActionPreference = 'Stop'
$target = 'i686-pc-windows-msvc'
$debugBuild = $Configuration -eq 'Debug'
$profileName = if ($debugBuild) { 'dev' } else { 'release' }
Push-Location -LiteralPath $PSScriptRoot
try {
    cargo build --locked --target $target --target-dir build\cargo --profile $profileName
    if ($LASTEXITCODE -ne 0) { throw "Cargo failed ($LASTEXITCODE)" }

    $source = "build\cargo\$target\$($Configuration.ToLowerInvariant())"
    $output = "build\$Configuration"
    New-Item -ItemType Directory -Force -Path $output | Out-Null
    Copy-Item -LiteralPath "$source\fastload.dll" -Destination "$output\!0fastload.asi"
    if ($debugBuild) {
        Copy-Item -LiteralPath "$source\fastload.pdb" -Destination $output
    }
    Write-Output "Built $output\!0fastload.asi"
}
finally {
    Pop-Location
}
