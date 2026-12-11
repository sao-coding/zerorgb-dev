param(
    [Parameter(Mandatory = $true)]
    [string]$Tag
)

$ErrorActionPreference = "Stop"

$expected = $Tag.TrimStart("v")
$cargoVersion = (Select-String -Path "Cargo.toml" -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1).Matches.Groups[1].Value
$tauriConf = Get-Content "apps/zerorgb/src-tauri/tauri.conf.json" -Raw | ConvertFrom-Json
$pkgJson = Get-Content "apps/zerorgb/package.json" -Raw | ConvertFrom-Json

# Pre-release tags like 0.2.0-rc.1 strip the suffix for Cargo/Tauri semver if needed.
$baseExpected = ($expected -split "-")[0]

if ($cargoVersion -ne $expected -and $cargoVersion -ne $baseExpected) {
    throw "Tag $Tag does not match Cargo.toml version $cargoVersion"
}
if ($tauriConf.version -ne $cargoVersion) {
    throw "tauri.conf.json version ($($tauriConf.version)) does not match Cargo.toml ($cargoVersion)"
}
if ($pkgJson.version -ne $cargoVersion) {
    throw "package.json version ($($pkgJson.version)) does not match Cargo.toml ($cargoVersion)"
}

Write-Output "Tag $Tag matches workspace version $cargoVersion"
