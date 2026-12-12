param(
    [Parameter(Mandatory = $true)]
    [string]$Version,
    [Parameter(Mandatory = $true)]
    [string]$Out
)

$ErrorActionPreference = "Stop"

$cleanVersion = $Version.TrimStart("v")
$lines = Get-Content "CHANGELOG.md" -ErrorAction SilentlyContinue
$capturing = $false
$section = @()

foreach ($line in $lines) {
    if ($line -match '^##\s+(.+)$') {
        $heading = $Matches[1].Trim()
        if ($capturing) { break }
        if ($heading -eq $cleanVersion -or $heading.StartsWith("$cleanVersion ")) {
            $capturing = $true
            continue
        }
    } elseif ($capturing) {
        $section += $line
    }
}

$notes = @()
if ($section.Count -gt 0) {
    $notes += ($section -join "`n").Trim()
} else {
    $notes += "Release $Version."
}

$notes += ""
$notes += "## Downloads"
$notes += "- **Installer (`*-setup.exe`)**: Standard Windows x64 NSIS installer."
$notes += "- **Portable (`*-windows-x64-portable.zip`)**: Extract anywhere and run `zerorgb-app.exe` (includes `zerorgb.exe` CLI and bundled `plugins/`)."
$notes += "- **CLI only (`*-windows-x64-cli.zip`)**: Standalone `zerorgb.exe` command-line client for headless/scripted control."
$notes += ""
$notes += "> **Note**: USB, HID, and GPU devices require **no PawnIO** and **no administrator privileges**. Only motherboard RAM RGB requires [PawnIO](https://pawnio.eu/) and administrator privileges — see [docs/pawnio-and-ram.md](https://github.com/$env:GH_REPO/blob/$Version/docs/pawnio-and-ram.md)."

($notes -join "`n") | Out-File -FilePath $Out -Encoding utf8
