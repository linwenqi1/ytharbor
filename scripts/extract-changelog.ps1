[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Tag,

    [string]$Path = "CHANGELOG.md"
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path -LiteralPath $Path)) {
    throw "Changelog file not found: $Path"
}

$normalized = $Tag.Trim()
$withoutPrefix = $normalized -replace '^[vV]', ''
$candidates = @($normalized, "v$withoutPrefix", $withoutPrefix) | Select-Object -Unique

$lines = Get-Content -LiteralPath $Path -Encoding UTF8
$collecting = $false
$section = New-Object System.Collections.Generic.List[string]

foreach ($line in $lines) {
    if ($line -match '^##\s+\[([^\]]+)\]') {
        $heading = $Matches[1].Trim()
        if ($collecting) {
            break
        }
        if ($candidates -contains $heading) {
            $collecting = $true
            continue
        }
    } elseif ($collecting) {
        $section.Add($line)
    }
}

if (-not $collecting) {
    throw "No changelog entry found for '$Tag' in $Path. Add a '## [$normalized]' section before releasing."
}

$body = ($section -join "`n").Trim()
if ([string]::IsNullOrWhiteSpace($body)) {
    throw "Changelog section for '$Tag' in $Path is empty."
}

Write-Output $body
